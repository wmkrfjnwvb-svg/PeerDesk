//! 无窗口提示、无尺寸上限。每 100 ms 多一个字，静止恢复和静止探测都等不到。
use peerdesk_core::{
    media::{DecodeWorker, MediaReceiver, MediaSender, Outgoing, SenderConfig},
    pacer::Pacer,
    screen::{SyntheticDesktop, Workload},
    transport::Fec,
    Time,
};
use peerdesk_media::{annexb::has_idr, H264Decoder, H264Encoder};
use std::collections::VecDeque;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const HALF: (u16, u16) = (720, 404);
const FULL: (u16, u16) = (1440, 810);

#[test]
fn paced_typing_can_prove_headroom_after_the_start_gate_times_out() -> Result<()> {
    typing(false)
}

#[test]
fn reading_a_whole_train_at_once_never_proves_headroom() -> Result<()> {
    typing(true)
}

fn typing(batch: bool) -> Result<()> {
    let cfg = SenderConfig::default();
    let encoder = H264Encoder::with_max_bps(cfg.fps, cfg.max_bps)
        .with_policy(&cfg.policy)
        .with_hardware(|_, _, _, _| Err("回归只用软件 H.264".into()));
    let mut tx = MediaSender::new(cfg, Box::new(encoder));
    let mut rx = MediaReceiver::detached(Time::ZERO, cfg.deadline_us);
    let mut decode = DecodeWorker::new(Box::new(H264Decoder::new()?));
    tx.set_fec(Fec::Rs);
    rx.set_fec(Fec::Rs);
    tx.set_reports(true);
    rx.set_reports(true);
    tx.set_probe_ids(true);
    rx.set_probe_ids(true);
    tx.set_idle_probe(true);
    tx.set_start_probe(true);
    let mut desktop = SyntheticDesktop::new(FULL.0, FULL.1, 1);
    let mut pacer = Pacer::new(Time::ZERO);
    let mut seq = 0;
    let mut video = VecDeque::<(Time, Time, u32, Outgoing)>::new();
    let mut control = VecDeque::<(Time, Vec<u8>)>::new();
    let mut dirty = false;
    let mut size = None;
    let mut decoded = 0;
    let mut full_key = false;
    // 发送和接收分别用自己的时刻。单程 2 ms，无抖动、无丢包。
    for ms in 0..3600 {
        let now = Time::from_millis(ms);
        while control.front().is_some_and(|(at, _)| *at <= now) {
            let (_, body) = control.pop_front().ok_or("缺少反馈")?;
            assert!(tx.on_feedback_datagram(now, &body)?.is_empty());
        }
        if ms % 25 == 0 {
            tx.on_tick(now);
            for group in tx.take_probes() {
                pacer.push_probe(group);
            }
        }
        if ms % 100 == 0 {
            desktop.step(Workload::Typing);
            assert!(tx.frame_gate(now, true, pacer.busy(tx.pacing_bps(true), 33_333)));
            pacer.push(tx.on_frame(now, desktop.screen(), true, 4_000)?);
        }
        for packet in pacer.pop_ready(now, tx.pacing_bps(true)) {
            seq += 1;
            tx.on_packet_sent(now, seq, &packet);
            video.push_back((now.plus(2_000), now, seq, packet));
        }
        if !batch || ms % 25 == 24 {
            while video.front().is_some_and(|(at, ..)| *at <= now) {
                let (_, sent, n, packet) = video.pop_front().ok_or("缺少视频包")?;
                dirty = true;
                for job in rx.on_datagram_deferred(now, sent, n, packet.flags, &packet.body)? {
                    let pic = decode.decode(&job)?.ok_or("软件回解没有画面")?;
                    rx.decode_succeeded();
                    assert_eq!(job.header.key, has_idr(&job.data));
                    decoded += 1;
                    assert_eq!(job.frame_id, decoded);
                    size = Some(pic.size());
                    if ms < 2000 || batch {
                        assert_eq!(size, Some(HALF), "第 {ms} ms");
                    }
                    full_key |= job.header.key && pic.size() == FULL;
                }
            }
        }
        if dirty && ms % 20 == 5 {
            control.push_back((now.plus(2_000), rx.feedback_datagram(now)));
            dirty = false;
        }
        if ms < 2000 || batch {
            assert_eq!(tx.rate_bps(), 700_000, "第 {ms} ms");
        }
    }
    assert_eq!(decoded, 36);
    assert!(!tx.start_probing());
    let measures = tx.take_measures();
    let singles = measures
        .iter()
        .filter(|m| !m.probe && m.sent == 1 && m.at < Time::from_millis(2000))
        .count();
    assert!(singles >= 18, "前两秒只有 {singles} 幅单包画面");
    let expected = cfg!(feature = "sparse-probe") && !batch;
    let bytes = tx.stats().probes.bytes();
    assert_eq!(
        full_key,
        expected,
        "末图 {size:?}，目标 {} bps，单包 {singles}，探测 {bytes} B，决定 {:?}",
        tx.rate_bps(),
        tx.take_events()
    );
    assert_eq!(size, Some(if expected { FULL } else { HALF }));
    assert!(bytes <= 3600, "探测流量 {bytes} B");
    if !cfg!(feature = "sparse-probe") {
        assert_eq!(bytes, 0);
    }
    Ok(())
}
