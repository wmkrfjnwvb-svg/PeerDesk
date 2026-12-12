//! 诊断用：跑一个世界文件，打开事件记录，把会话的时间线写出来，供两个版本对着看（为什么这里冻结了）。
//!
//! 用法：`cargo run --release -p peerdesk-e2e --example trace -- <世界文件> <输出目录>`
//!
//! 输出目录里：
//! - `trace.txt`：事件（降码率、状态切换、探测、冻结……），每行带仿真时刻；
//! - `features.csv`：每份反馈一行（码率、排队、送达速率、状态，以及仿真知道的真实容量和真实排队）；
//! - `frames.csv`：逐帧微秒时刻、线上字节、解码就绪和实际显示。未观察到的时刻留空。
//! - `packets.csv`：每次媒体分片的发送和首次到达。未观测到达不能直接推断丢失。
//! - `phases.txt`：每个阶段的开始时刻、操作、冻结次数、最长等待。
//!
//! 只读，不改会话：和批量运行器跑同一个世界，结果逐字节相同（指纹一样）。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use peerdesk_e2e::world::World;
use peerdesk_e2e::{fingerprint, FeatureRow};

fn write(path: &Path, text: &str) -> Result<(), String> {
    std::fs::File::create(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| format!("{}：{e}", path.display()))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(world), Some(out)) = (args.first(), args.get(1)) else {
        let _ = writeln!(std::io::stderr(), "用法：trace <世界文件> <输出目录>");
        return ExitCode::from(2);
    };
    match run(Path::new(world), &PathBuf::from(out)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "{e}");
            ExitCode::FAILURE
        }
    }
}

fn run(world: &Path, out: &Path) -> Result<(), String> {
    let mut w = World::load(world).map_err(|e| e.to_string())?;
    w.scenario.trace = true;
    // 和批量运行器一样：PEERDESK_ESTIMATOR 设了就换估计器；旧名字明确报错
    if let Ok(n) = std::env::var("PEERDESK_ESTIMATOR") {
        w.scenario.estimator = peerdesk_core::estimator::EstimatorKind::parse(&n)
            .map_err(|e| format!("PEERDESK_ESTIMATOR：{e}"))?;
    }
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let o = peerdesk_e2e::run(&w.scenario).map_err(|e| e.to_string())?;
    write(&out.join("trace.txt"), &(o.trace.join("\n") + "\n"))?;
    let mut csv = String::from(FeatureRow::HEADER);
    csv.push('\n');
    for f in &o.features {
        csv.push_str(&f.csv());
        csv.push('\n');
    }
    write(&out.join("features.csv"), &csv)?;
    let timeline = o.timeline.as_ref().ok_or("未打开帧跟踪")?;
    write(&out.join("frames.csv"), &frame_csv(timeline))?;
    write(&out.join("packets.csv"), &packet_csv(timeline))?;
    let interval_us = 1_000_000 / u64::from(w.scenario.fps.max(1));
    let mut start_us = 0u64;
    let mut phases = String::from("开始ms\t操作\t冻结\t最长等待ms\t千比特每秒\n");
    for (p, r) in w.scenario.phases.iter().zip(&o.phases) {
        phases.push_str(&format!(
            "{}\t{:?}\t{}\t{:.0}\t{}\n",
            start_us / 1000,
            r.action,
            r.freezes,
            r.max_wait_ms,
            r.kbps
        ));
        start_us = start_us.saturating_add(u64::from(p.frames).saturating_mul(interval_us));
    }
    phases.push_str(&format!(
        "合计冻结 {}，最长等待 {:.0} ms，指纹 {:016x}\n",
        o.freezes,
        o.max_wait_ms,
        fingerprint(&o)
    ));
    write(&out.join("phases.txt"), &phases)?;
    Ok(())
}

fn instant(at: Option<peerdesk_core::Time>) -> String {
    at.map(|v| v.micros().to_string()).unwrap_or_default()
}

fn packet_csv(timeline: &peerdesk_e2e::frame_timeline::Timeline) -> String {
    let mut out = String::from("seq,frame,fragment,retry,parity,sent_us,received_us,bytes\n");
    for packet in timeline.packets() {
        let id = packet.identity;
        let fields = [
            id.seq.to_string(),
            id.frame.to_string(),
            packet.fragment.to_string(),
            id.retransmit.to_string(),
            id.parity.to_string(),
            packet.sent.micros().to_string(),
            instant(packet.received),
            packet.bytes.to_string(),
        ];
        out.push_str(&fields.join(","));
        out.push('\n');
    }
    out
}

fn frame_csv(timeline: &peerdesk_e2e::frame_timeline::Timeline) -> String {
    let mut out = String::from(concat!(
        "frame,key,change_us,capture_us,encoded_us,first_send_us,last_original_us,",
        "first_receive_us,last_retry_us,decode_queued_us,decode_start_us,decode_ready_us,",
        "shown_us,trigger_frame,trigger_seq,trigger_retry,trigger_parity,",
        "sent_bytes,retry_bytes,received_bytes\n"
    ));
    for (id, r) in timeline.rows() {
        let trigger = r.trigger;
        let fields = [
            id.to_string(),
            r.key.to_string(),
            instant(r.change),
            r.captured.micros().to_string(),
            r.encoded.micros().to_string(),
            instant(r.first_send),
            instant(r.last_original),
            instant(r.first_receive),
            instant(r.last_retry),
            instant(r.decoding.map(|d| d.enqueued)),
            instant(r.decoding.map(|d| d.started)),
            instant(r.decoding.map(|d| d.ready)),
            instant(r.shown),
            trigger.map(|p| p.frame.to_string()).unwrap_or_default(),
            trigger.map(|p| p.seq.to_string()).unwrap_or_default(),
            trigger
                .map(|p| p.retransmit.to_string())
                .unwrap_or_default(),
            trigger.map(|p| p.parity.to_string()).unwrap_or_default(),
            r.wire_bytes.to_string(),
            r.retry_bytes.to_string(),
            r.received_bytes.to_string(),
        ];
        out.push_str(&fields.join(","));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_e2e::{Action, Phase, Scenario};
    #[test]
    fn csv_distinguishes_zero_time_from_a_missing_event() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut s = Scenario::fixed(
            "clock",
            vec![Phase {
                action: Action::Typing,
                frames: 12,
            }],
        );
        s.width = 320;
        s.height = 240;
        s.trace = true;
        let o = peerdesk_e2e::run(&s)?;
        let csv = frame_csv(o.timeline.as_ref().ok_or("没有时刻")?);
        let packets = packet_csv(o.timeline.as_ref().ok_or("没有发送")?);
        let data = packets.lines().skip(1);
        assert!(data.clone().count() >= usize::try_from(o.frames)?);
        assert!(data.clone().all(|r| r.split(',').count() == 8));
        assert!(data.clone().any(|r| r.split(',').nth(5) == Some("0")));
        let mut lines = csv.lines();
        let fields = lines.next().ok_or("空表")?.split(',').count();
        assert_eq!(fields, 20);
        assert!(lines.clone().all(|row| row.split(',').count() == fields));
        assert_eq!(lines.clone().count(), usize::try_from(o.frames)?);
        let first = lines.next().ok_or("没有画面")?;
        assert!(first.starts_with("1,true,0,0,0,0,"));
        assert_eq!(first.split(',').nth(8), Some(""));
        Ok(())
    }
}
