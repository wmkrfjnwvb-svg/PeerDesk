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
    cc.descent.lows = prior_lows;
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
    assert_eq!(cc.capacity_bps(), 3_200_000);
    assert_eq!(cc.rate_bps(), 2_240_000);
    assert_eq!(cc.pacing_bps(), Some(5_600_000));
    assert_eq!(cc.repair_pacing_bps(Time(17_999)), Some(6_400_000));
    // 还没有下一次定时器或发包事件，也不能在到期后借用。
    assert_eq!(cc.repair_pacing_bps(Time(18_000)), None);
    cc.on_sample(Sample::Probed(400_000));
    assert_eq!(cc.repair_pacing_bps(Time(13_000)), None);
    assert_eq!(cc.pacing_bps(), Some(5_600_000));
}

#[test]
fn only_known_repairs_in_both_intervals_support_the_link() {
    for recv in [None, Some(Time(100_000)), Some(Time(106_001))] {
        let cc = measurement(recv, JUMP_AFTER - 1, true);
        assert_eq!(cc.capacity_bps(), 3_200_000);
        assert_eq!(cc.pacing_bps(), Some(5_600_000));
        assert_eq!(cc.repair_pacing_bps(Time(12_000)), None);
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

fn close_batch(cc: &mut FrameCc, id: u32, duration: u64, loss: bool) {
    close_input(cc, id, duration, loss, FrameInput::ChangedAfterExpiry);
}

fn close_input(cc: &mut FrameCc, id: u32, duration: u64, loss: bool, input: FrameInput) {
    let mut span = Span {
        input,
        ..Span::default()
    };
    let send = Time(50_000 * u64::from(id));
    for i in 0..3 {
        span.sent_at(send, 4_000_000, 1200);
        span.record(send, Some(Time(send.0 + 20_000 + i * duration / 2)), 1200);
    }
    if loss {
        span.sent_at(send, 4_000_000, 1200);
        span.record(send, None, 1200);
    }
    cc.apply_frames(
        ClosedFrames {
            at: Time(send.0 + 45_000),
            spans: vec![(id, span)],
        },
        40_000,
    );
}

fn falling_after_peak(enabled: bool, lost: bool) -> FrameCc {
    let mut cc = FrameCc::new(Profile::STABLE, 12_000_000, 100_000, 30_000_000);
    cc.confirm_batches = enabled;
    cc.samples = 10;
    cc.jitter_us = 1_000;
    close_batch(&mut cc, 1, 500, false);
    assert_eq!(cc.capacity_bps(), 18_000_000);
    for n in 2..=4 {
        close_batch(&mut cc, n, 4_800, n == 3 && lost);
    }
    cc
}

#[test]
fn an_unconfirmed_batch_peak_cannot_force_an_instant_reversal() {
    let mut cc = falling_after_peak(true, false);
    assert_eq!(cc.capacity_bps(), 4_000_000);
    assert_eq!(cc.rate_bps(), 4_000_000);
    assert_eq!(cc.pacing_bps(), Some(7_000_000));
    close_batch(&mut cc, 5, 8_000, false);
    assert_eq!(cc.rate_bps(), 1_680_000);
    assert_eq!(cc.capacity_bps(), 2_400_000);
}

#[test]
fn a_lost_packet_or_disabled_guard_preserves_prompt_congestion_response() {
    for (on, lost) in [(true, true), (false, false)] {
        let cc = falling_after_peak(on, lost);
        assert_eq!(cc.capacity_bps(), 4_000_000);
    }
}

#[test]
fn temporary_budget_cannot_change_whether_the_same_receipt_is_fresh() {
    let cc = falling_after_peak(true, false);
    assert_eq!(cc.rate_bps(), 4_000_000);
    assert_eq!(cc.evidence_bps(), 2_800_000);
}

#[test]
fn a_higher_delivery_bound_cannot_reduce_the_live_encoding_allowance() {
    let mut cc = falling_after_peak(true, false);
    cc.on_sample(Sample::AtLeast(600_000));
    assert_eq!(cc.capacity_bps(), 4_800_000);
    assert_eq!(cc.rate_bps(), 4_000_000);
    cc.on_tick(Time(285_000));
    assert_eq!(cc.rate_bps(), 3_360_000);
}

#[test]
fn no_extra_encoding_budget_when_the_pacer_still_covers_the_previous_target() {
    let mut cc = FrameCc::new(Profile::STABLE, 10_000_000, 100_000, 30_000_000);
    cc.confirm_batches = true;
    cc.jitter_us = 1_000;
    cc.samples = 10;
    close_batch(&mut cc, 1, 500, false);
    close_batch(&mut cc, 2, 4_800, false);
    close_batch(&mut cc, 3, 4_800, false);
    let previous = cc.rate_bps();
    close_batch(&mut cc, 4, 4_000, false);
    assert!(cc.pacing_bps().unwrap() > previous);
    assert_eq!(cc.rate_bps(), 3_360_000);
}

#[test]
fn a_delayed_report_gets_at_most_one_extra_round_and_never_renews_credit() {
    let mut cc = FrameCc::new(Profile::STABLE, 12_000_000, 100_000, 30_000_000);
    cc.confirm_batches = true;
    cc.samples = 10;
    cc.jitter_us = 1000;
    cc.on_report(Time(1_000), &[], 40_000);
    close_batch(&mut cc, 1, 500, false);
    for n in 2..=4 {
        close_batch(&mut cc, n, 4_800, false);
    }
    cc.on_tick(Time(324_999));
    assert_eq!(cc.rate_bps(), 4_000_000);
    cc.on_sample(Sample::AtLeast(600_000));
    cc.on_tick(Time(325_000));
    assert_eq!(cc.rate_bps(), 3_360_000);
}

#[test]
fn a_report_for_packets_sent_before_the_cut_cannot_settle_the_new_budget() {
    let mut cc = falling_after_peak(true, false);
    // 第 4 帧在 245 ms 触发降档。旧帧的报告到 280 ms 才处理。
    let mut old = Span::default();
    for i in 0..3 {
        old.sent_at(Time(235_000), 4_000_000, 1200);
        old.record(Time(235_000), Some(Time(260_000 + i * 2_000)), 1200);
    }
    cc.apply_frames(
        ClosedFrames {
            at: Time(280_000),
            spans: vec![(5, old)],
        },
        40_000,
    );
    cc.on_tick(Time(300_000));
    assert_eq!(cc.rate_bps(), 4_000_000);
    cc.on_tick(Time(325_000));
    assert_eq!(cc.rate_bps(), 3_360_000);
}

#[test]
fn experiments_are_independent_and_only_for_h264() {
    for h264 in [false, true] {
        let cc =
            FrameCc::new(Profile::STABLE, 1_000_000, 100_000, 30_000_000).for_h264_stream(h264);
        assert_eq!(
            cc.link_evidence,
            h264 && cfg!(feature = "h264-link-service")
        );
        assert_eq!(
            cc.confirm_batches,
            h264 && cfg!(feature = "h264-batch-confidence")
        );
        assert_eq!(cc.guard_bursts, h264 && cfg!(feature = "h264-burst-guard"));
    }
}

#[test]
fn active_rate_or_static_content_does_not_need_recovery_credit() {
    for input in [FrameInput::Changed, FrameInput::Other] {
        let mut cc = FrameCc::new(Profile::STABLE, 12_000_000, 100_000, 30_000_000);
        cc.confirm_batches = true;
        cc.jitter_us = 1_000;
        cc.samples = 10;
        close_input(&mut cc, 1, 500, false, input);
        for id in 2..=4 {
            close_input(&mut cc, id, 4_800, false, input);
        }
        assert_eq!(cc.rate_bps(), 2_800_000);
    }
}

#[test]
fn a_lone_rebound_cannot_spend_headroom_above_the_previous_delivery() {
    let mut cc = FrameCc::new(Profile::STABLE, 20_000_000, 100_000, 30_000_000);
    cc.confirm_batches = true;
    cc.samples = 10;
    cc.jitter_us = 1_000;
    close_batch(&mut cc, 1, 500, false);
    close_batch(&mut cc, 2, 7_000, false);
    close_batch(&mut cc, 3, 7_000, false);
    // 前一低样本约 2.74 Mbps，连本轮基准目标 2.80 Mbps 都未送到。
    assert!(cc.observed.unwrap().bps < 2_800_000);
    close_batch(&mut cc, 4, 4_800, false);
    assert_eq!(cc.capacity_bps(), 4_000_000);
    assert_eq!(cc.rate_bps(), 2_800_000);
    cc.on_tick(Time(400_000));
    assert_eq!(cc.rate_bps(), 2_800_000);
}

#[test]
fn an_encode_between_ticks_must_check_the_actual_deadline() {
    let cc = falling_after_peak(true, false);
    assert_eq!(cc.encoding_bps_at(Time(284_999)), 4_000_000);
    assert_eq!(cc.encoding_bps_at(Time(285_000)), 2_800_000);
    assert_eq!(cc.rate_bps(), 4_000_000);
}

#[test]
fn a_train_already_in_flight_cannot_validate_the_first_reduction() {
    let mut cc = FrameCc::new(Profile::STABLE, 12_000_000, 100_000, 30_000_000);
    cc.confirm_batches = true;
    cc.jitter_us = 1_000;
    cc.samples = 10;
    close_batch(&mut cc, 1, 500, false);
    // 首次低样本在 145 ms 处理。另两帧此时已经交网。
    close_batch(&mut cc, 2, 4_800, false);
    for (frame, at) in [(3, 120_000), (4, 140_000)] {
        let mut span = Span {
            input: FrameInput::ChangedAfterExpiry,
            ..Span::default()
        };
        for i in 0..3 {
            span.sent_at(Time(at), 4_000_000, 1200);
            span.record(Time(at), Some(Time(at + 20_000 + i * 2_400)), 1200);
        }
        cc.apply_frames(
            ClosedFrames {
                at: Time(at + 45_000),
                spans: vec![(frame, span)],
            },
            40_000,
        );
    }
    assert_eq!(cc.capacity_bps(), 4_000_000);
    assert_eq!(cc.rate_bps(), 2_800_000);
}

#[test]
fn a_small_peak_does_not_explain_a_drop_that_was_already_due() {
    let mut cc = FrameCc::new(Profile::STABLE, 27_000_000, 100_000, 30_000_000);
    cc.confirm_batches = true;
    cc.samples = 10;
    cc.jitter_us = 1_000;
    close_batch(&mut cc, 1, 500, false);
    assert_eq!(cc.capacity_bps(), 30_000_000);
    // 即使跳过上调，连续两次低样本后，原目标也已超过第三次实测可承载的节奏。
    let mut without = FrameCc::new(Profile::STABLE, 27_000_000, 100_000, 30_000_000);
    without.samples = 10;
    without.jitter_us = 1_000;
    for id in 2..=3 {
        close_batch(&mut cc, id, 4_800, false);
        close_batch(&mut without, id, 4_800, false);
    }
    close_batch(&mut cc, 4, 4_800, false);
    assert!(without.rate_bps() > cc.pacing_bps().unwrap());
    assert_eq!(cc.capacity_bps(), 4_000_000);
    assert_eq!(cc.rate_bps(), 2_800_000);
}

#[test]
fn a_slow_pacing_draw_does_not_make_the_old_target_unsustainable() {
    let mut cc = FrameCc::new(Profile::STABLE, 12_000_000, 100_000, 30_000_000);
    cc.confirm_batches = true;
    cc.samples = 10;
    cc.jitter_us = 1_000;
    close_batch(&mut cc, 1, 500, false);
    for id in 2..=3 {
        close_batch(&mut cc, id, 4_800, false);
    }
    // 未上调时两次平滑后的目标是 5.544 Mbps。它在允许的 5–7 Mbps 节奏范围内。
    cc.pace_permille = PACE_PERMILLE.0;
    close_batch(&mut cc, 4, 4_800, false);
    assert_eq!(cc.pacing_bps(), Some(5_000_000));
    assert_eq!(cc.capacity_bps(), 4_000_000);
    assert_eq!(cc.rate_bps(), 4_000_000);
    assert_eq!(cc.evidence_bps(), 2_800_000);
}
