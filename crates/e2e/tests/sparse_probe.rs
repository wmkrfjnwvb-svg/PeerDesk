//! 无传输尺寸上限，分别测试无窗口提示和普通窗口。每 100 ms 多一个字，静止恢复和静止探测都等不到。
use peerdesk_core::{
    adaptive::Profile,
    cc::report::PacketKind,
    estimator::ProbeVerdict,
    media::{DecodeWorker, MediaReceiver, MediaSender, Outgoing, SenderConfig},
    pacer::Pacer,
    proto::HEADER_LEN,
    screen::{SyntheticDesktop, Workload},
    transport::Fec,
    Time,
};
use peerdesk_media::{annexb::has_idr, H264Decoder, H264Encoder};
use std::collections::VecDeque;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn wan_typing_with_an_ordinary_view_needs_evidence_across_the_round_trip() -> Result<()> {
    run(Link::Paced, true)?;
    run(Link::Finite, true)
}

#[test]
fn paced_typing_can_prove_headroom_after_the_start_gate_times_out() -> Result<()> {
    typing(Link::Paced)
}

#[test]
fn reading_a_whole_train_at_once_never_proves_headroom() -> Result<()> {
    typing(Link::Batch)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Link {
    Paced,
    Batch,
    Drop,
    LateReport,
    Narrow,
    NoId,
    AlreadyQueued,
    LowMtu,
    Stopped,
    Interrupted,
    MissingReport,
    Finite,
}

#[test]
fn no_optimistic_raise_on_missing_report_packet_or_a_bandwidth_drop() -> Result<()> {
    for link in [
        Link::Drop,
        Link::LateReport,
        Link::Narrow,
        Link::NoId,
        Link::AlreadyQueued,
    ] {
        typing(link)?;
    }
    Ok(())
}

#[test]
fn wan_requires_continued_changes_timely_reports_and_a_clean_train() -> Result<()> {
    for link in [
        Link::Drop,
        Link::LateReport,
        Link::Narrow,
        Link::Batch,
        Link::NoId,
        Link::AlreadyQueued,
        Link::LowMtu,
        Link::Stopped,
        Link::Interrupted,
        Link::MissingReport,
    ] {
        run(link, true)?;
    }
    Ok(())
}

fn typing(link: Link) -> Result<()> {
    run(link, false)
}

fn run(link: Link, wan: bool) -> Result<()> {
    let full = if wan { (1440, 900) } else { (1440, 810) };
    let half = if wan { (720, 450) } else { (720, 404) };
    let propagation = if wan { 90_000 } else { 2_000 };
    let batch = link == Link::Batch;
    let first_evidence = if wan { 2295 } else { 2000 };
    let expected = cfg!(feature = "sparse-probe") && matches!(link, Link::Paced | Link::Finite);
    let mut cfg = SenderConfig {
        profile: Profile::select(propagation * 2, false, false),
        ..SenderConfig::default()
    };
    if link == Link::LowMtu {
        cfg.max_payload -= 1;
    }
    let encoder = H264Encoder::with_max_bps(cfg.fps, cfg.max_bps)
        .with_policy(&cfg.policy)
        .with_hardware(|_, _, _, _| Err("回归只用软件 H.264".into()));
    let mut tx = MediaSender::new(cfg, Box::new(encoder));
    if wan {
        tx.set_view(Some((1280, 800)));
    }
    let mut rx = MediaReceiver::detached(Time::ZERO, cfg.deadline_us);
    let mut decode = DecodeWorker::new(Box::new(H264Decoder::new()?));
    tx.set_fec(Fec::Rs);
    rx.set_fec(Fec::Rs);
    tx.set_reports(true);
    rx.set_reports(true);
    tx.set_probe_ids(link != Link::NoId);
    rx.set_probe_ids(link != Link::NoId);
    tx.set_idle_probe(true);
    tx.set_start_probe(true);
    let mut desktop = SyntheticDesktop::new(full.0, full.1, 1);
    let mut pacer = Pacer::new(Time::ZERO);
    let mut seq = 0;
    let mut video = VecDeque::<(Time, Time, u32, Outgoing)>::new();
    let mut control = VecDeque::<(Time, Vec<u8>)>::new();
    let mut dirty = false;
    let mut size = None;
    let mut decoded = 0;
    let mut pending = false;
    let mut changes = 0;
    let mut full_key = false;
    let mut train = Vec::new();
    let mut wire = Time::ZERO;
    let mut shown = vec![];
    // 暂停对照结束于下一次静止探测之前。真实节奏器逐包出队，远程组每两毫秒唤醒。
    let stop = match link {
        Link::Stopped => 2000,
        Link::Interrupted => 2100,
        Link::Paced
        | Link::Batch
        | Link::Drop
        | Link::LateReport
        | Link::Narrow
        | Link::NoId
        | Link::AlreadyQueued
        | Link::LowMtu
        | Link::MissingReport
        | Link::Finite => 3600,
    };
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
        if ms % 100 == 0 && ms < stop {
            desktop.step(Workload::Typing);
            tx.screen_changed(now);
            pending = true;
            changes += 1;
        }
        if pending
            && (!wan || ms % 2 == 0)
            && tx.frame_gate(now, true, pacer.busy(tx.pacing_bps(true), 33_333))
        {
            pacer.push(tx.on_frame(now, desktop.screen(), true, 2 * propagation)?);
            pending = false;
        }
        if !wan {
            assert!(!pending);
        }
        let ready = if wan && ms % 2 != 0 {
            Vec::new()
        } else {
            pacer.pop_ready(now, tx.pacing_bps(true))
        };
        for packet in ready {
            seq += 1;
            tx.on_packet_sent(now, seq, &packet);
            if matches!(packet.kind, PacketKind::Probe(_)) {
                train.push(now);
                if link == Link::Drop && train.len() == 2 {
                    continue;
                }
            }
            wire = wire.max(now);
            if (link == Link::Narrow && !train.is_empty())
                || (link == Link::AlreadyQueued && ms >= if wan { 1600 } else { 2000 })
            {
                let bytes = u64::try_from(packet.body.len() + HEADER_LEN)?;
                wire = wire.plus((bytes * 8_000_000).div_ceil(600_000));
            }
            if link == Link::Finite {
                let bytes = u64::try_from(packet.body.len() + HEADER_LEN)?;
                wire = wire.plus((bytes * 8_000_000).div_ceil(20_000_000));
            }
            video.push_back((wire.plus(propagation), now, seq, packet));
        }
        // 远端把三包留到末包到达再一起读，立即回报，让回报新鲜度独立通过。
        if !batch
            || if wan {
                !(2110..2128).contains(&ms)
            } else {
                ms % 25 == 24
            }
        {
            while video.front().is_some_and(|(at, ..)| *at <= now) {
                let (_, sent, n, packet) = video.pop_front().ok_or("缺少视频包")?;
                dirty = true;
                for job in rx.on_datagram_deferred(now, sent, n, packet.flags, &packet.body)? {
                    let pic = decode.decode(&job)?.ok_or("软件回解没有画面")?;
                    rx.decode_succeeded();
                    assert_eq!(job.header.key, has_idr(&job.data));
                    decoded += 1;
                    shown.push(ms);
                    assert_eq!(job.frame_id, decoded);
                    size = Some(pic.size());
                    if !full_key && pic.size() == full {
                        assert!(job.header.key);
                        if wan {
                            assert!((2390..2400).contains(&ms));
                            assert_eq!(tx.rate_bps(), 875_000);
                        } else {
                            assert!((2100..2200).contains(&ms));
                            assert_eq!(tx.rate_bps(), 840_000);
                        }
                    }
                    if ms < 2000 || !expected {
                        assert_eq!(size, Some(half), "第 {ms} ms");
                    }
                    full_key |= job.header.key && pic.size() == full;
                }
            }
        }
        if dirty && (ms % 20 == 5 || (batch && wan && ms == 2128)) {
            let delay = if link == Link::LateReport
                && (2025 + propagation / 1000..2100 + propagation / 1000).contains(&ms)
            {
                if wan {
                    propagation + 120_000
                } else {
                    120_000
                }
            } else {
                propagation
            };
            let report = rx.feedback_datagram(now);
            if link != Link::MissingReport || ms != 2125 {
                control.push_back((now.plus(delay), report));
            }
            dirty = false;
        }
        if ms < first_evidence || !expected {
            assert_eq!(tx.rate_bps(), 700_000, "第 {ms} ms");
        }
    }
    assert_eq!(
        decoded,
        changes,
        "{link:?} {:?}，{:?}",
        train,
        tx.take_timed_events()
    );
    assert!(!tx.start_probing());
    let measures = tx.take_measures();
    let singles = measures
        .iter()
        .filter(|m| !m.probe && m.sent == 1 && m.at < Time::from_millis(2000))
        .count();
    assert!(
        singles >= if wan { 15 } else { 18 },
        "前两秒只有 {singles} 幅单包画面"
    );

    let bytes = tx.stats().probes.bytes();
    if wan {
        assert!(
            shown.windows(2).all(|w| matches!(w, [a,b] if b-a <= 200)),
            "{link:?} {shown:?}"
        );
    }
    assert_eq!(
        full_key,
        expected,
        "末图 {size:?}，目标 {} bps，单包 {singles}，探测 {bytes} B，决定 {:?}",
        tx.rate_bps(),
        tx.take_events()
    );
    assert_eq!(size, Some(if expected { full } else { half }));
    assert!(bytes <= 3600, "探测流量 {bytes} B");
    if cfg!(feature = "sparse-probe")
        && !matches!(
            link,
            Link::NoId | Link::AlreadyQueued | Link::LowMtu | Link::Stopped
        )
    {
        assert_eq!(train.len(), 3, "{link:?}, {:?}", tx.take_events());
        if wan {
            assert!(train
                .windows(2)
                .all(|w| matches!(w, [a,b] if b.since(*a) == 6_000)));
        } else {
            assert!(train
                .windows(2)
                .all(|w| matches!(w, [a,b] if b.since(*a) == 8_000)));
        }
        let probes = tx.stats().probes;
        assert_eq!((probes.run_sent, probes.run_bytes), (1, 3600));
        let verdict = match link {
            Link::Paced | Link::Finite => ProbeVerdict::Confirmed,
            Link::Batch => ProbeVerdict::Denied,
            Link::Drop | Link::Narrow => ProbeVerdict::Aborted,
            Link::LateReport | Link::Interrupted | Link::MissingReport => ProbeVerdict::TimedOut,
            Link::NoId | Link::AlreadyQueued | Link::LowMtu | Link::Stopped => {
                return Err("不应探测".into())
            }
        };
        assert_eq!(probes.run_verdicts.iter().sum::<u32>(), 1);
        assert_eq!(
            probes.run_verdicts.get(verdict.index()),
            Some(&1),
            "{link:?}"
        );
    } else {
        assert_eq!(bytes, 0);
    }
    Ok(())
}
