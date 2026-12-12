//! 手机低流量回环。首图已确认，持续打字，无主动探测，不借静止补帧或涨码率升档。
use peerdesk_core::{
    adaptive::Profile,
    media::{DecodeWorker, MediaReceiver, MediaSender, SenderConfig},
    scale::ViewLimit,
    screen::{SyntheticDesktop, Workload},
    time::Time,
    transport::Fec,
    video::Codec,
};
use peerdesk_media::{annexb::has_idr, H264Decoder, H264Encoder};

const HALF: (u16, u16) = (720, 404);
const HD: (u16, u16) = (1280, 720);

#[test]
fn typing_reaches_only_the_fixed_limit_after_ack() -> Result<(), Box<dyn std::error::Error>> {
    let limit = ViewLimit::ALL
        .into_iter()
        .find(|v| v.size() == HD)
        .ok_or("缺少 720p 档位")?;
    // 同尺寸的普通窗口提示不能改变原有预算。只有协商后的传输上限可以。
    for (view, target) in [(None, HALF), (Some(HD), HALF), (Some(limit.request()), HD)] {
        let cfg = SenderConfig {
            start_bps: 1_000_000,
            profile: Profile::WIRELESS,
            ..SenderConfig::default()
        };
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
        let mut desktop = SyntheticDesktop::new(1440, 810, 1);
        let mut seq = 0;
        let frames = [(HALF, true), (target, target == HD), (target, false)];
        for (tick, (size, key)) in (0u32..).zip(frames) {
            let now = Time(u64::from(tick) * 1_000_000 / u64::from(cfg.fps));
            let before = desktop.screen().clone();
            desktop.step(Workload::Typing);
            assert!((1..=8 * 14).contains(&desktop.screen().diff(&before)));
            tx.on_tick(now);
            assert!(tx.take_probes().is_empty());
            assert!(tx.frame_gate(now, true, false));
            assert_eq!(tx.rate_bps(), 700_000);
            let packets = tx.on_frame(now, desktop.screen(), true, 4_000)?;
            // 同帧分片成批到达，报告没有可测包间距。保留真实反馈，不钳制估计器。
            let mut jobs = Vec::new();
            for packet in packets {
                seq += 1;
                tx.on_packet_sent(now, seq, &packet);
                jobs.extend(rx.on_datagram_deferred(
                    now.plus(2_000),
                    now,
                    seq,
                    packet.flags,
                    &packet.body,
                )?);
            }
            let [job] = jobs.as_slice() else {
                return Err("每拍必须重组出一帧".into());
            };
            let pic = decode.decode(job)?.ok_or("软件回解没有画面")?;
            rx.decode_succeeded();
            assert_eq!(job.frame_id, tick + 1);
            assert_eq!(job.header.codec, Codec::H264);
            assert_eq!(job.header.key, has_idr(&job.data));
            assert_eq!(pic.size(), (job.header.width, job.header.height));
            assert_eq!(pic.size(), size, "请求 {view:?}，第 {tick} 拍");
            assert_eq!(job.header.key, key);
            assert_eq!(tx.key_pending(), key);
            let feedback = rx.feedback_datagram(now.plus(16_000));
            assert!(tx
                .on_feedback_datagram(now.plus(18_000), &feedback)?
                .is_empty());
            assert!(!tx.key_pending());
            assert_eq!(tx.rate_bps(), 700_000);
            if tick == 0 {
                tx.set_view(view);
            }
        }
    }
    Ok(())
}
