//! 持续运动只能交付小帧时，用真实原片测试降速后的恢复。接收时钟有独立零点。
use super::*;
use std::num::NonZeroU32;

const START: u64 = 1_000_000;
const FLOOR: u64 = 100_000;

fn meter(path: bool, capacity: u64) -> FrameCc {
    let mut cc = FrameCc::new(Profile::STABLE, START, FLOOR, 30_000_000).for_h264_stream(true);
    cc.set_path_control(path);
    cc.capacity_bps = capacity;
    cc
}

fn original(cc: &mut FrameCc, frame: u32, seq: u32, tx: u64, rx: u64, size: u32) -> PacketResult {
    let sent = SentPacket {
        seq,
        send_time: Time(tx),
        frame: Some(frame),
        kind: PacketKind::Media,
        size,
    };
    cc.on_sent(sent.send_time, &sent);
    cc.on_frame_input(frame, FrameInput::Changed);
    PacketResult {
        sent,
        recv_time: Some(Time(5_000_000 + rx)),
    }
}

fn three(cc: &mut FrameCc, tx_gap: u64, rx_gap: u64, size: u32) -> Vec<PacketResult> {
    (1..=3)
        .map(|id| {
            let n = u64::from(id);
            let packet = original(cc, id, id, n * tx_gap, n * rx_gap, size);
            cc.on_frame_packet_count(id, NonZeroU32::MIN);
            packet
        })
        .collect()
}

#[test]
fn complete_small_frames_raise_once_without_independent_frame_or_probe_evidence() {
    let mut cc = meter(true, FLOOR);
    let packets = three(&mut cc, 50_000, 50_000, 900);
    cc.on_report(Time(170_000), &packets[..2], 100_000);
    assert_eq!(cc.capacity_bps(), FLOOR);
    let now = Time(210_000);
    cc.on_report(now, &packets[2..], 100_000);
    // 第一包只给时间起点。另两包 1800 字节以接收跨度 100 ms 加 250 μs 量化误差计算。
    assert_eq!(cc.capacity_bps(), 143_640);
    assert_eq!(cc.frame_observation(), None);
    assert_eq!(cc.take_frame_bound(), None);
    assert_eq!(cc.take_probe_result(), None);
    assert!(!cc.confirmed_delivery(now));
    assert_eq!(cc.closed_service(now, KEEP_US), None);
    let records = cc.take_measures();
    assert_eq!(records.len(), 3);
    assert!(records.iter().all(|m| {
        !m.probe && m.sent == 1 && m.arrived == 1 && m.bytes == 900 && m.observation.is_none()
    }));
    cc.on_report(Time(220_000), &packets, 100_000);
    cc.on_tick(Time(230_000));
    assert_eq!(cc.capacity_bps(), 143_640);
    assert!(cc.take_measures().is_empty());
}

#[test]
fn slower_clock_caps_the_trial_and_narrow_paths_do_not_raise() {
    for (tx, rx, expected) in [
        (50_000, 60_000, 119_744),
        (60_000, 50_000, 120_000),
        (50_000, 90_000, FLOOR),
        (90_000, 5_000, FLOOR),
        (50_000, 0, FLOOR),
        (1_999, 50_000, FLOOR),
        (50_000, 1_999, FLOOR),
        (2_000, 2_000, 150_000),
    ] {
        let mut cc = meter(true, FLOOR);
        let packets = three(&mut cc, tx, rx, 900);
        cc.on_report(Time(300_000), &packets, 150_000);
        assert_eq!(cc.capacity_bps(), expected, "tx={tx} rx={rx}");
    }
}

#[test]
fn recovery_respects_both_raise_limit_and_path_start() {
    for (before, expected) in [(FLOOR, 150_000), (900_000, START), (START, START)] {
        let mut cc = meter(true, before);
        let packets = three(&mut cc, 5_000, 5_000, 900);
        cc.on_report(Time(40_000), &packets, 20_000);
        assert_eq!(cc.capacity_bps(), expected);
    }
}

#[test]
fn each_raise_needs_a_new_disjoint_window() {
    let mut cc = meter(true, FLOOR);
    for id in 1..=6 {
        let at = u64::from(id) * 5_000;
        let packet = original(&mut cc, id, id, at, at, 900);
        cc.on_frame_packet_count(id, NonZeroU32::MIN);
        cc.on_report(Time(at + 4_000), &[packet], 4_000);
        let expected = match id {
            1 | 2 => FLOOR,
            3..=5 => 150_000,
            _ => 225_000,
        };
        assert_eq!(cc.capacity_bps(), expected, "frame={id}");
    }
}

#[test]
fn no_growth_without_enough_distinct_frames_bytes_or_complete_receipts() {
    for size in [666, 1_200] {
        let mut cc = meter(true, FLOOR);
        let packets = three(&mut cc, 30_000, 30_000, size);
        // 三帧只有 1998 字节，或已收 2400 字节但只有两帧。
        let count = if size == 666 { 3 } else { 2 };
        cc.on_report(Time(150_000), &packets[..count], 100_000);
        assert_eq!(cc.capacity_bps(), FLOOR);
    }
    let mut cc = meter(true, FLOOR);
    let mut packets = three(&mut cc, 50_000, 50_000, 900);
    packets[1].recv_time = None;
    packets.push(original(&mut cc, 4, 4, 200_000, 200_000, 900));
    cc.on_frame_packet_count(4, NonZeroU32::MIN);
    // 即便有三份签收，也不能跨过丢失的第二帧。
    cc.on_report(Time(250_000), &packets, 100_000);
    assert_eq!(cc.capacity_bps(), FLOOR);
}

#[test]
fn old_mode_or_unknown_frame_length_cannot_supply_a_window() {
    for path in [false, true] {
        let mut cc = meter(path, FLOOR);
        let mut packets = Vec::new();
        // 第四帧迫使旧的无总数接口也完成前三帧的结算。
        for id in 1..=4 {
            let at = u64::from(id) * 50_000;
            packets.push(original(&mut cc, id, id, at, at, 900));
            if !path {
                cc.on_frame_packet_count(id, NonZeroU32::MIN);
            }
        }
        cc.on_report(Time(240_000), &packets, 100_000);
        assert!(cc.take_measures().len() >= 3);
        assert_eq!(cc.capacity_bps(), FLOOR);
    }
}

#[test]
fn multiple_reports_for_one_frame_cannot_stand_in_for_three_frames() {
    let mut cc = meter(true, FLOOR);
    let a = original(&mut cc, 1, 1, 10_000, 10_000, 600);
    let b = original(&mut cc, 1, 2, 20_000, 20_000, 600);
    let c = original(&mut cc, 1, 3, 30_000, 30_000, 600);
    cc.on_frame_packet_count(1, NonZeroU32::new(3).unwrap());
    let d = original(&mut cc, 2, 4, 40_000, 40_000, 900);
    cc.on_frame_packet_count(2, NonZeroU32::MIN);
    for packet in [a, b, c, d] {
        cc.on_report(packet.sent.send_time.plus(50_000), &[packet], 50_000);
    }
    assert_eq!(cc.take_measures().len(), 2);
    assert_eq!(cc.capacity_bps(), FLOOR);
}

#[test]
fn path_change_or_congestion_discards_only_the_old_window() {
    for change_route in [false, true] {
        let mut cc = meter(true, FLOOR);
        let old = three(&mut cc, 50_000, 50_000, 900);
        cc.on_report(Time(160_000), &old[..2], 100_000);
        if change_route {
            cc.reset_delivery_proof(Time(170_000));
        } else {
            cc.suspend_growth(Time(170_000));
        }
        cc.on_report(Time(180_000), &old[2..], 100_000);
        assert_eq!(cc.capacity_bps(), FLOOR);
        for id in 4..=6 {
            let at = u64::from(id) * 50_000;
            let packet = original(&mut cc, id, id, at, at, 900);
            cc.on_frame_packet_count(id, NonZeroU32::MIN);
            cc.on_report(Time(at + 30_000), &[packet], 30_000);
            assert_eq!(cc.capacity_bps(), if id == 6 { 143_640 } else { FLOOR });
        }
    }
}

// 每帧一片原片，附包的参数依次为种类、序号增量、交网时间差和抵达时间差。
// 通过真实的发送回调登记每个包，接收端时钟与 original 使用同一个独立零点。
fn small_pairs(
    cc: &mut FrameCc,
    size: u32,
    extra: impl Fn(u32) -> Option<(PacketKind, u32, u64, u64)>,
) -> Vec<PacketResult> {
    let mut packets = Vec::new();
    let mut seq = 0;
    for frame in 1..=3 {
        let at = u64::from(frame) * 80_000;
        seq += 1;
        packets.push(original(cc, frame, seq, at, at, size));
        cc.on_frame_packet_count(frame, NonZeroU32::MIN);
        if let Some((kind, step, tx, rx)) = extra(frame) {
            seq += step;
            let sent = SentPacket {
                seq,
                send_time: Time(at + tx),
                frame: None,
                kind,
                size: 800,
            };
            cc.on_sent(sent.send_time, &sent);
            packets.push(PacketResult {
                sent,
                recv_time: Some(Time(5_000_000 + at + rx)),
            });
        }
    }
    packets
}

#[test]
fn small_window_counts_interior_parity_only_for_rate() {
    for together in [true, false] {
        let mut cc = meter(true, FLOOR);
        let packets = small_pairs(&mut cc, 800, |_| Some((PacketKind::Media, 1, 0, 1_000)));
        let now = Time(300_000);
        if together {
            cc.on_report(now, &packets, 50_000);
        } else {
            for (pair, at) in packets.chunks_exact(2).zip([260_000, 280_000, 300_000]) {
                cc.on_report(Time(at), pair, 50_000);
                if at < 300_000 {
                    assert_eq!(cc.capacity_bps(), FLOOR);
                }
            }
        }
        // 两份原片和两份校验在 160 ms 内，实测速率超过本轮 1.5 倍上限。
        assert_eq!(cc.capacity_bps(), 150_000);
        assert_eq!(cc.frame_observation(), None);
        assert_eq!(cc.take_frame_bound(), None);
        assert_eq!(cc.take_probe_result(), None);
        assert_eq!(cc.closed_service(now, KEEP_US), None);
        assert!(!cc.confirmed_delivery(now));
        let records = cc.take_measures();
        assert_eq!(records.len(), 3);
        assert!(records.iter().all(|m| {
            !m.probe && m.sent == 1 && m.arrived == 1 && m.bytes == 800 && m.observation.is_none()
        }));
    }
}

#[test]
fn last_parity_is_outside_the_small_window_even_when_reported_together() {
    // 有效的一片校验对应 (1600+800) B / 160250 μs，先取整到 B/s。
    for (first, expected) in [(None, FLOOR), (Some(1), 119_808), (Some(2), 119_808)] {
        let mut cc = meter(true, FLOOR);
        let packets = small_pairs(&mut cc, 800, |id| {
            (Some(id) == first || id == 3).then_some((PacketKind::Media, 1, 0, 1_000))
        });
        cc.on_report(Time(300_000), &packets, 50_000);
        assert_eq!(cc.capacity_bps(), expected, "first={first:?}");
    }
}

#[test]
fn wire_rate_uses_separate_host_dispatch_clocks() {
    for delay in [1, 750, 5_000] {
        let mut cc = meter(true, FLOOR);
        let packets = small_pairs(&mut cc, 800, |_| {
            Some((PacketKind::Media, 1, delay, delay + 1_000))
        });
        cc.on_report(Time(350_000), &packets, 50_000);
        assert_eq!(cc.capacity_bps(), 150_000);
    }
}

#[test]
fn small_window_rejects_other_packet_kinds_and_ambiguous_pairing() {
    for (kind, step, tx, rx) in [
        (PacketKind::Retransmit, 1, 0, 1_000),
        (PacketKind::Probe(1), 1, 0, 1_000),
        (PacketKind::Media, 2, 0, 1_000),
        (PacketKind::Media, 1, 80_000, 1_000),
        (PacketKind::Media, 1, 0, 0),
        (PacketKind::Media, 1, 0, 80_000),
        (PacketKind::Media, 1, 0, 81_000),
    ] {
        let mut cc = meter(true, FLOOR);
        let packets = small_pairs(&mut cc, 800, |id| {
            // 每个探测组只发一个包，排除探测组本身提速。
            let kind = if matches!(kind, PacketKind::Probe(_)) {
                PacketKind::Probe(id)
            } else {
                kind
            };
            Some((kind, step, tx, rx))
        });
        cc.on_report(Time(350_000), &packets, 50_000);
        assert_eq!(
            cc.capacity_bps(),
            FLOOR,
            "{kind:?} step={step} tx={tx} rx={rx}"
        );
    }
}

#[test]
fn small_window_requires_same_report_and_enough_original_bytes() {
    let mut cc = meter(true, FLOOR);
    let packets = small_pairs(&mut cc, 800, |_| Some((PacketKind::Media, 1, 0, 1_000)));
    for (i, packet) in (0..).zip(packets) {
        cc.on_report(Time(250_000 + i * 10_000), &[packet], 50_000);
    }
    assert_eq!(cc.capacity_bps(), FLOOR);
    let mut cc = meter(true, FLOOR);
    let short = small_pairs(&mut cc, 666, |_| Some((PacketKind::Media, 1, 0, 1_000)));
    cc.on_report(Time(300_000), &short, 50_000);
    assert_eq!(cc.capacity_bps(), FLOOR, "三帧原片仅有 1998 B");
}

#[test]
fn two_separately_dispatched_pairs_can_verify_recovery_without_probe_bytes() {
    let mut cc = meter(true, 250_000);
    let packets = small_pairs(&mut cc, 800, |_| Some((PacketKind::Media, 1, 2_000, 2_250)));
    cc.on_measured_parity(1);
    cc.on_measured_parity(2);
    cc.on_report(Time(350_000), &packets, 80_000);
    assert_eq!(cc.capacity_bps(), 375_000);
    assert_eq!(cc.frame_observation(), None);
    assert_eq!(cc.take_probe_result(), None);
    assert_eq!(cc.take_frame_bound(), None);
    assert!(!cc.confirmed_delivery(Time(350_000)));
}

#[test]
fn one_pair_or_one_slow_interval_does_not_verify_recovery() {
    for (delay, arrival) in [
        (0, 2_000),
        (1_999, 2_000),
        (2_000, 30_000),
        (30_000, 2_000),
        (2_000, 0),
    ] {
        let mut cc = meter(true, 250_000);
        let packets = small_pairs(&mut cc, 800, |id| {
            if id == 2 {
                Some((PacketKind::Media, 1, delay, arrival))
            } else {
                Some((PacketKind::Media, 1, 2_000, 2_000))
            }
        });
        cc.on_measured_parity(1);
        cc.on_measured_parity(2);
        cc.on_report(Time(350_000), &packets, 80_000);
        assert_eq!(cc.capacity_bps(), 250_000);
    }
}

#[test]
fn natural_splits_and_compressed_arrivals_do_not_qualify_as_trials() {
    for (measured, rx) in [(false, 4000), (true, 250), (true, 1999)] {
        let mut cc = meter(true, 250_000);
        let packets = small_pairs(&mut cc, 800, |_| Some((PacketKind::Media, 1, 4000, rx)));
        if measured {
            cc.on_measured_parity(1);
            cc.on_measured_parity(2);
        }
        cc.on_report(Time(350_000), &packets, 80_000);
        assert_eq!(cc.capacity_bps(), 250_000);
    }
}
