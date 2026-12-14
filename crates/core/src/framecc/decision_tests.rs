use super::*;

fn measurement(extra: Option<Time>, prior_lows: u32, enabled: bool) -> FrameCc {
    let mut cc = FrameCc::new(Profile::STABLE, 10_000_000, 100_000, 30_000_000);
    cc.link_evidence = enabled;
    let mut packets = Vec::new();
    // 两端时钟独立。原帧的 2400 B 跨 6 ms，校验和重传各在中间交付 1200 B。
    for (seq, sent_us, kind, frame, recv_time) in [
        (0, 0, PacketKind::Media, None, Some(Time(102_000))),
        (1, 1, PacketKind::Media, Some(7), Some(Time(100_000))),
        (2, 50, PacketKind::Retransmit, None, Some(Time(101_000))),
        (3, 100, PacketKind::Media, None, extra),
        (4, 150, PacketKind::Media, Some(7), Some(Time(104_000))),
        (5, 200, PacketKind::Media, Some(7), Some(Time(106_000))),
        (6, 210, PacketKind::Retransmit, None, Some(Time(105_000))),
    ] {
        let sent = SentPacket {
            seq,
            send_time: Time(sent_us),
            size: 1200,
            kind,
            frame,
        };
        cc.on_sent(sent.send_time, &sent);
        packets.push(PacketResult { sent, recv_time });
    }
    cc.on_frame_packet_count(7, std::num::NonZeroU32::new(3).unwrap());
    cc.lows = prior_lows;
    cc.samples = 8;
    cc.on_report(Time(11_000), &packets[..4], 5_000);
    cc.on_report(Time(12_000), &packets[4..], 5_000);
    cc
}

#[test]
fn mixed_delivery_keeps_the_frame_measurement_separate_from_link_capacity() {
    let mut cc = measurement(Some(Time(103_000)), JUMP_AFTER - 1, true);
    let m = cc.take_measures()[0];
    assert_eq!((m.arrived, m.sample_bps), (3, 3_200_000));
    assert_eq!(cc.capacity_bps(), 6_400_000);
    assert_eq!(cc.rate_bps(), 4_480_000);
}

#[test]
fn only_known_repairs_in_both_intervals_support_the_link() {
    for recv in [None, Some(Time(100_000)), Some(Time(106_001))] {
        assert_eq!(
            measurement(recv, JUMP_AFTER - 1, true).capacity_bps(),
            4_800_000
        );
    }
}

#[test]
fn disabled_and_ordinary_updates_keep_the_original_estimate() {
    let at = Some(Time(103_000));
    assert_eq!(
        measurement(at, JUMP_AFTER - 1, false).capacity_bps(),
        3_200_000
    );
    assert_eq!(measurement(at, 0, true).capacity_bps(), 7_960_000);
}
