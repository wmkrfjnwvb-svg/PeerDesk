use super::*;
use crate::cc::report::ArrivalReport;
use crate::pacer::Pacer;
use std::collections::VecDeque;

// 用真实分片器、节奏器和逐包回报。编码器输出长度固定，接收时间按单瓶颈串行化计算。
// 返回末个原片交网时刻、最后一个原片到达时刻、最大出队速率和最大排队时延。
fn transfer(bytes: usize, enabled: bool, link: impl Fn(u64) -> u64) -> (u64, u64, u64, u64) {
    let mut sender = MediaSender::detached(
        SenderConfig {
            start_bps: 100_000,
            min_bps: 100_000,
            max_bps: 30_000_000,
            fps: 60,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    sender.set_reports(true);
    sender.set_fec(Fec::Rs);
    let job = sender.start_frame(Time::ZERO, 50_000);
    let parts = sender
        .finish_frame(
            Time::ZERO,
            &job,
            Some(ownership_key_payload(bytes, (1920, 1080))),
            false,
        )
        .unwrap();
    if !enabled {
        // 对照只关闭这一帧的试发，保持控制器和路径状态一致。
        sender.network.end_recovery(parts[0].fragment.unwrap().0);
    }
    let mut pacer = Pacer::new(Time::ZERO);
    pacer.push(parts);
    let mut pending = VecDeque::<(u32, u64)>::new();
    let (mut seq, mut finish, mut last, mut arrival, mut peak, mut queue) =
        (0u32, 0u64, 0, 0, 0, 0);
    for now in (0..30_000_000u64).step_by(2000) {
        if now % 20_000 == 0 {
            let mut report = ArrivalReport::default();
            while pending.front().is_some_and(|(_, at)| *at + 25_000 <= now) {
                let (id, at) = pending.pop_front().unwrap();
                if report.arrivals.is_empty() {
                    report.base_seq = id;
                }
                report.arrivals.push(Some(Time(at)));
            }
            if !report.arrivals.is_empty() {
                let _ = sender.network.feedback(Time(now), Some(&report), 50_000);
            }
        }
        let batch = sender.dispatch_ready(Time(now), &mut pacer, true);
        for o in batch.packets {
            sender.on_packet_dispatched(Time(now), seq, &o, Some(batch.rate_bps));
            queue = queue.max(finish.saturating_sub(now));
            finish = finish.max(now)
                + ((o.body_bytes() + u64::try_from(HEADER_LEN).unwrap()) * 8_000_000)
                    .div_ceil(link(now));
            if o.flags & FLAG_PARITY == 0 {
                last = now;
                arrival = finish + 25_000;
                peak = peak.max(batch.rate_bps);
            }
            pending.push_back((seq, finish + 25_000));
            seq += 1;
        }
        if pacer.is_empty() {
            return (last, arrival, peak, queue);
        }
    }
    panic!("未发完");
}

#[test]
fn a_slow_large_frame_can_recheck_delivery_before_its_last_packet() {
    for bytes in [189_611, 187_617] {
        let old = transfer(bytes, false, |_| 15_000_000);
        let new = transfer(bytes, true, |_| 15_000_000);
        println!("fast {bytes} {old:?} {new:?}");
        assert!(old.0 > 6_000_000 && new.0 * 2 < old.0);
        assert!(new.2 <= 900_000 && new.3 < 10_000);
    }
}

#[test]
fn a_small_frame_keeps_the_original_pace() {
    for (size, rate) in [(80_000, 130_000), (80_000, 15_000_000)] {
        let old = transfer(size, false, |_| rate);
        let new = transfer(size, true, |_| rate);
        println!("unchanged {size} {rate} {old:?} {new:?}");
        assert_eq!(old, new);
    }
}

#[test]
fn a_partial_recovery_must_not_sustain_the_fast_trial() {
    let old = transfer(189_611, false, |_| 300_000);
    let limited = transfer(189_611, true, |_| 300_000);
    println!("partial {old:?} {limited:?}");
    // 起始的一批包已经明显拉长，不能继续增加排队。
    assert_eq!(limited, old);
}

#[test]
fn a_second_slowdown_stops_the_trial_within_the_same_frame() {
    let rate = |t| if t < 1_000_000 { 15_000_000 } else { 300_000 };
    let old = transfer(189_611, false, rate);
    let limited = transfer(189_611, true, rate);
    println!("step {old:?} {limited:?}");
    assert!(limited.2 > 600_000 && limited.2 <= 900_000);
    assert!(limited.0 > 3_000_000 && limited.0 < old.0);
    assert!(limited.3 < 200_000);
}

#[test]
fn low_rate_transition_matrix() {
    for (start, end, transition) in [
        (80_000, 80_000, 0),
        (100_000, 100_000, 0),
        (130_000, 130_000, 0),
        (160_000, 160_000, 0),
        (200_000, 200_000, 0),
        (300_000, 300_000, 0),
        (800_000, 800_000, 0),
        (15_000_000, 15_000_000, 0),
        (130_000, 15_000_000, 1_000_000),
        (130_000, 15_000_000, 3_000_000),
        (130_000, 15_000_000, 5_000_000),
        (300_000, 15_000_000, 1_000_000),
        (130_000, 300_000, 1_000_000),
        (130_000, 300_000, 3_000_000),
        (130_000, 300_000, 5_000_000),
        (130_000, 200_000, 1_000_000),
        (130_000, 250_000, 1_000_000),
        (130_000, 500_000, 1_000_000),
        (130_000, 800_000, 1_000_000),
        (130_000, 1_000_000, 1_000_000),
        (15_000_000, 300_000, 1_000_000),
        (15_000_000, 130_000, 800_000),
        (15_000_000, 100_000, 1_100_000),
    ] {
        let link = |t| if t < transition { start } else { end };
        let old = transfer(189_611, false, link);
        let new = transfer(189_611, true, link);
        println!(
            "case,{start},{end},{transition},{},{},{},{},{},{},{},{}",
            old.0, old.1, old.2, old.3, new.0, new.1, new.2, new.3
        );
        assert!(new.2 <= 900_000);
        if start == end && start <= 160_000 {
            // 比较到达时刻，不能靠提前把整帧塞进瓶颈队列来降低交网耗时。
            assert!(new.1 <= old.1 + 10_000);
            assert!(new.3 * 2 < old.3 && new.2 <= old.2);
        } else if start == end && start < 1_000_000 {
            assert_eq!(new, old);
        } else if start == 130_000 && end > start {
            assert!(new.1 < old.1 && new.3 < old.3);
            assert!(new.2 <= end);
        } else if start == 15_000_000 && end <= 130_000 {
            assert!(new.3 < old.3 && new.1 < old.1);
        }
    }
}
