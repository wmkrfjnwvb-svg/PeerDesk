//! 同一真实 H.264 源比较解码算力、反馈时延与发送节奏。以外部构建开关做配对，
//! 两侧均启用解码回报并计入反向链路。固定两秒，不在结束后偷偷排空队列。
#![allow(clippy::print_stdout)]
use peerdesk_core::{sim::Link, Error};
use peerdesk_e2e::{
    decode_time::DecodeTime, desktop::FrameTarget, run_with_reports, Action, ContentPolicy,
    NetworkPlan, Phase, Scenario,
};

fn scenario(fps: u32, service: u64, delay: u64) -> Result<Scenario, Error> {
    let mut s = Scenario::fixed(
        "receiver-scroll",
        vec![Phase {
            action: Action::Scrolling,
            frames: fps * 2,
        }],
    );
    s.width = 320;
    s.height = 240;
    s.fps = fps;
    s.target = FrameTarget::Fixed(fps);
    s.policy = ContentPolicy::FIXED_TARGET;
    s.start_bps = 20_000_000;
    s.network = NetworkPlan::Layout1(vec![(
        0,
        Link {
            delay_us: delay,
            rate_bps: Some(100_000_000),
            ..Link::ideal()
        },
    )]);
    s.decode_time = DecodeTime::model(service).ok_or(Error::InvalidArgument("解码时间必须为正"))?;
    Ok(s)
}

fn percentile(sorted: &[u64], percent: usize) -> u64 {
    let rank = (sorted.len() * percent).div_ceil(100);
    sorted.get(rank.saturating_sub(1)).copied().unwrap_or(0)
}

/// 只输出已完整响应的变化。阶段末仍在等待的变化继续按原指标结算。
fn waits(fps: u32, service: u64, delay: u64, out: &peerdesk_e2e::Outcome) {
    let mut first = true;
    for r in &out.decode.records {
        let Some(d) = r.display else { continue };
        let Some(changed) = d.change else { continue };
        let kind = if first { "first" } else { "change" };
        first = false;
        println!(
            "{fps},{service},{delay},{kind},{},{},{},{},{},{},{},{},{}",
            r.frame_id,
            changed.micros(),
            d.captured.since(changed),
            r.enqueued.since(d.captured),
            r.started.since(r.enqueued),
            r.charged_us,
            d.at.since(r.ready),
            d.at.since(changed),
            d.at.micros()
        );
    }
}

fn run(fps: u32, service: u64, delay: u64, show_waits: bool) -> Result<(), Error> {
    let (out, reports) = run_with_reports(&scenario(fps, service, delay)?)?;
    if show_waits {
        waits(fps, service, delay, &out);
        return Ok(());
    }
    let p = out.phases.first().ok_or(Error::Inconsistent("缺少阶段"))?;
    let records = &out.decode.records;
    let mut queue: Vec<_> = records
        .iter()
        .map(|r| r.started.since(r.enqueued))
        .collect();
    let mut wall: Vec<_> = records.iter().map(|r| r.wall_us).collect();
    queue.sort_unstable();
    wall.sort_unstable();
    let completed = records.iter().filter(|r| r.completed).count();
    let first = out
        .first_picture_ms
        .ok_or(Error::Inconsistent("缺少首帧"))?;
    println!(
        "{fps},{service},{delay},{},{},{completed},{},{},{},{},{},{:.3},{:.3},{},{first:.3},{:.5},{:.5},{:.5},{},{},{},{},{},{},{},{},{},{}",
        fps * 2, out.frames, p.frames_shown, out.decode.unfinished.len(),
        percentile(&queue, 50), percentile(&queue, 95), percentile(&queue, 100),
        p.latency_ms.1, p.max_wait_ms, p.freezes, p.shown_psnr_p10, p.shown_psnr_p50, p.end_psnr,
        out.sent_bytes, reports.reverse_bytes, reports.extra_bytes, reports.sent,
        reports.accepted, reports.ignored, reports.rejected, out.bad, out.retransmitted,
        percentile(&wall, 95)
    );
    Ok(())
}

fn main() -> Result<(), Error> {
    let mut args = std::env::args_os().skip(1);
    let show_waits = match (args.next(), args.next()) {
        (None, None) => false,
        (Some(arg), None) if arg == "--waits" => true,
        _ => return Err(Error::InvalidArgument("用法：receiver_budget [--waits]")),
    };
    if show_waits {
        println!("fps,service_us,delay_us,kind,frame_id,change_us,to_capture_us,capture_to_queue_us,queue_us,decode_us,after_ready_us,wait_us,shown_at_us");
    } else {
        println!("fps,service_us,delay_us,source_frames,frames,completed,shown,unfinished,queue_p50_us,queue_p95_us,queue_max_us,latency_p95_ms,max_wait_ms,freezes,first_ms,psnr_p10,psnr_p50,end_psnr,sent_bytes,reverse_bytes,extra_bytes,reports,accepted,ignored,rejected,bad,retransmitted,wall_p95_us");
    }
    for delay in [2_000, 90_000] {
        for service in [2_000, 4_000, 20_000] {
            for fps in [30, 60, 144, 240, 360] {
                run(fps, service, delay, show_waits)?;
            }
        }
    }
    Ok(())
}
