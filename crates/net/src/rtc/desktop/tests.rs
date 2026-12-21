use super::*;
use peerdesk_core::screen::Screen;
use peerdesk_rtc::{Decoder as _, Encoder as _};

fn screen() -> Frame {
    Frame::rgb(Screen::new(320, 192, 0x00af_33ff))
}

fn session() -> (Desktop, Encoder) {
    Desktop::new(30, 6_000_000, ContentPolicy::OFFICE)
}

fn offer(d: &mut Desktop, now: u64, seq: u64, inputs: u32) -> Option<Sample> {
    d.offer(Time(now), screen(), Some(seq), 1, None, None, inputs)
}

fn acknowledge(d: &Desktop, s: &Sample) {
    let mut fb = feedback(&d.feedback);
    fb.emitted_source = s.source;
    if s.force_key {
        fb.last_key = Some(s.offered_at);
    }
}

#[test]
fn absolute_slots_skip_overruns_without_losing_phase() {
    for fps in [30, 60] {
        let mut tick = Ticks {
            base: Time::ZERO,
            next: Time(43),
            fps,
        };
        for index in 0..fps {
            tick.consume(tick.next, fps, index == 0);
        }
        assert_eq!(tick.next, Time(43 + SECOND));
        let late = tick.next.plus(150_000);
        tick.consume(late, fps, false);
        assert!(tick.next > late && tick.next <= late.plus(SECOND.div_ceil(u64::from(fps))));
        let next = tick.next;
        tick.consume(late, fps, false);
        assert_eq!(tick.next, next);
    }
}

#[test]
fn latest_source_keeps_first_observed_input_and_retries_until_encoded() {
    let (mut d, _) = session();
    let first = offer(&mut d, 0, 10, 3).unwrap();
    assert!(first.changed && first.force_key);
    acknowledge(&d, &first);
    assert!(offer(&mut d, 2_000, 11, 4).is_none());
    assert!(offer(&mut d, 9_000, 12, 5).is_none());
    assert_eq!(d.next_due(), Time(33_334));
    let second = offer(&mut d, 33_334, 12, 6).unwrap();
    assert_eq!(
        (second.source, second.inputs, second.captured_at),
        (3, 5, Time(9_000))
    );
    assert!(second.changed && !second.force_key);
    let retry = offer(&mut d, 66_667, 12, 7).unwrap();
    assert_eq!((retry.source, retry.inputs), (3, 5));
    acknowledge(&d, &retry);
    assert!(offer(&mut d, 100_000, 12, 8).is_none());
    let still = offer(&mut d, 300_000, 12, 9).unwrap();
    assert_eq!((still.source, still.inputs), (3, 5));
    assert!(!still.changed && !still.force_key);
    let resumed = offer(&mut d, 300_001, 14, 10).unwrap();
    assert_eq!((resumed.source, resumed.inputs), (4, 10));
    assert_eq!(d.next_due(), Time(333_335));
}

#[test]
fn empty_slot_does_not_delay_new_content_or_allow_catch_up() {
    for fps in [30, 60] {
        let (mut d, _) = Desktop::new(fps, 6_000_000, ContentPolicy::OFFICE);
        let first = offer(&mut d, 0, 1, 0).unwrap();
        acknowledge(&d, &first);
        let period = SECOND.div_ceil(u64::from(fps));
        assert!(offer(&mut d, period, 1, 0).is_none());
        let old_due = d.next_due();
        let arrival = period + 1_000;
        let second = offer(&mut d, arrival, 2, 1).unwrap();
        assert_eq!(second.captured_at, Time(arrival));
        assert_eq!(second.offered_at, second.captured_at);
        assert_eq!(d.next_due(), Time(arrival + period));
        acknowledge(&d, &second);
        assert!(offer(&mut d, old_due.0, 3, 2).is_none());
        let third = offer(&mut d, arrival + period, 4, 3).unwrap();
        assert_eq!((third.source, third.inputs), (4, 3));
    }
}

#[test]
fn no_early_retry_or_poll_after_a_real_submission() {
    let (mut d, _) = session();
    let first = offer(&mut d, 0, 1, 0).unwrap();
    acknowledge(&d, &first);
    assert!(offer(&mut d, 33_334, 1, 0).is_none());
    feedback(&d.feedback).poll_at = Some(Time::ZERO);
    assert!(offer(&mut d, 34_000, 1, 0).is_none());
    let next = offer(&mut d, 35_000, 2, 1).unwrap();
    assert!(next.changed);
    assert!(offer(&mut d, 35_001, 2, 1).is_none());
    assert!(offer(&mut d, 68_333, 3, 2).is_none());
    assert_eq!(d.next_due(), Time(68_334));
    let submitted = offer(&mut d, 68_334, 3, 2).unwrap();
    assert_eq!(submitted.captured_at, Time(68_333));
}

#[test]
fn pending_refinement_leaves_the_first_unused_slot_for_real_input() {
    let (mut d, mut e) = session();
    e.h264 = e
        .h264
        .with_hardware(|_, _, _, _| Err("软编测试".to_owned()));
    let first = offer(&mut d, 10_000, 1, 0).unwrap();
    e.encode(&first, 10, 10_000, true, 785_000, 30.0, 785_000)
        .unwrap()
        .unwrap();
    assert_eq!(feedback(&d.feedback).poll_at, Some(Time::ZERO));
    e.accepted(10);
    assert_eq!(feedback(&d.feedback).poll_at, Some(Time(210_000)));
    assert!(d.busy());
    assert!(offer(&mut d, 43_334, 1, 0).is_none());
    let fresh = offer(&mut d, 48_000, 2, 1).unwrap();
    assert_eq!(fresh.captured_at, Time(48_000));
    assert_eq!(fresh.offered_at, fresh.captured_at);
    assert_eq!(d.next_due(), Time(81_334));
}

#[test]
fn refinement_deadline_does_not_block_a_refresh_or_expire_early() {
    let (mut d, _) = session();
    let first = offer(&mut d, 0, 1, 0).unwrap();
    acknowledge(&d, &first);
    feedback(&d.feedback).poll_at = Some(Time(200_000));
    d.refresh();
    let repair = offer(&mut d, 33_334, 1, 0).unwrap();
    assert!(repair.force_key);
    acknowledge(&d, &repair);
    assert!(offer(&mut d, 166_667, 1, 0).is_none());
    assert!(!offer(&mut d, 200_000, 1, 0).unwrap().changed);
}

#[test]
fn unchanged_refresh_and_capture_replacement_have_different_identities() {
    let (mut d, _) = session();
    let first = offer(&mut d, 0, 1, 21).unwrap();
    acknowledge(&d, &first);
    d.refresh();
    let repair = offer(&mut d, 33_334, 1, 22).unwrap();
    assert!(!repair.changed && repair.force_key);
    assert_eq!((repair.source, repair.inputs), (first.source, 21));
    acknowledge(&d, &repair);
    let next = d
        .offer(Time(33_335), screen(), Some(1), 2, None, None, 23)
        .unwrap();
    assert!(next.changed && next.force_key);
    assert_eq!((next.source, next.inputs), (2, 23));
}

#[test]
fn motion_scale_precedes_frame_rate_reduction_and_short_pauses_avoid_new_idrs() {
    let mut a = Adaptation::new(30, ContentPolicy::OFFICE);
    let native = (1920, 1080);
    for at in [0, STILL_US] {
        a.update(Time(at), true, 0, native, None, Some(1_000_000), None);
    }
    assert_eq!((a.fps, a.scale), (30, TEXT_SCALE));
    for at in [400_000, 400_000 + STILL_US] {
        a.update(Time(at), true, 0, native, None, Some(150_000), None);
    }
    assert_eq!((a.fps, a.scale), (10, scale::START_PERMILLE));
    a.update(
        Time(1_000_000),
        false,
        400_000,
        native,
        None,
        Some(150_000),
        None,
    );
    assert_eq!(a.scale, scale::START_PERMILLE);
    a.update(
        Time(4_000_000),
        false,
        scale::LONG_IDLE_US,
        native,
        None,
        Some(150_000),
        None,
    );
    assert_eq!((a.fps, a.scale), (30, FULL_PERMILLE));
    for at in [5_000_000, 5_000_000 + STILL_US] {
        a.update(
            Time(at),
            true,
            0,
            native,
            Some((640, 360)),
            Some(200_000),
            None,
        );
    }
    assert_eq!((a.fps, a.scale), (30, TEXT_SCALE));
}

#[test]
fn paused_allocations_emit_no_frame_and_the_first_real_output_carries_its_own_stamp() {
    let (mut d, mut e) = session();
    e.h264 = e
        .h264
        .with_hardware(|_, _, _, _| Err("软编测试".to_owned()));
    let first = offer(&mut d, 0, 1, 7).unwrap();
    assert!(e.encode(&first, 10, 1, true, 0, 0.0, 0).unwrap().is_none());
    assert!(d.take_records().is_empty());
    let second = offer(&mut d, 33_334, 2, 8).unwrap();
    let out = e
        .encode(&second, 20, 33_334, false, 6_000_000, 30.0, 6_000_000)
        .unwrap()
        .unwrap();
    assert_eq!((out.rtp_timestamp, out.capture_us), (20, 33_334));
    assert!(out.key);
    assert_eq!(
        Stamp::find(&out.annex_b),
        Some(Stamp {
            id: 1,
            source: 2,
            inputs: 8
        })
    );
    e.accepted(19);
    assert_eq!(e.refinement.debt, 0);
    assert!(d.take_records().is_empty());
    assert_eq!(feedback(&d.feedback).emitted_source, 0);
    e.accepted(20);
    e.accepted(20);
    assert_eq!(e.refinement.debt, out.annex_b.len() as u128 * 8_000_000);
    assert_eq!(feedback(&d.feedback).emitted_source, 2);
    let records = d.take_records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].frame.frame_id, 1);
    assert_eq!(records[0].captured_at, Some(Time(33_334)));
}

#[test]
fn rejected_handoff_does_not_consume_a_frame_id_or_allow_a_delta() {
    let (mut d, mut e) = session();
    e.h264 = e
        .h264
        .with_hardware(|_, _, _, _| Err("软编测试".to_owned()));
    let first = offer(&mut d, 0, 1, 2).unwrap();
    let lost = e
        .encode(&first, 10, 1, true, 6_000_000, 30.0, 6_000_000)
        .unwrap()
        .unwrap();
    let retry = offer(&mut d, 33_334, 1, 4).unwrap();
    assert!(retry.changed && retry.force_key);
    let repaired = e
        .encode(&retry, 20, 33_334, false, 6_000_000, 30.0, 6_000_000)
        .unwrap()
        .unwrap();
    assert!(repaired.key);
    assert_eq!(Stamp::find(&lost.annex_b), Stamp::find(&repaired.annex_b));
    e.accepted(10);
    assert_eq!(e.refinement.debt, 0);
    assert!(d.take_records().is_empty());
    e.accepted(20);
    assert_eq!(d.take_records()[0].frame.frame_id, 1);
}

struct Delayed {
    screen: Screen,
    count: u32,
    age: Option<u64>,
}

impl VideoDecoder for Delayed {
    fn decode(&mut self, _: &FrameHeader, _: &[u8]) -> Result<Option<&Screen>, Error> {
        self.count += 1;
        Ok(self.screen())
    }

    fn screen(&self) -> Option<&Screen> {
        (self.count > 1).then_some(&self.screen)
    }

    fn output_input_age(&self) -> Option<u64> {
        self.age
    }
}

#[test]
fn delayed_picture_selects_its_original_au_or_reports_untrusted_identity() {
    let key = Stamp {
        id: 41,
        source: 30,
        inputs: 8,
    }
    .insert(&[0, 0, 1, 0x65, 7])
    .unwrap();
    let delta = Stamp {
        id: 42,
        source: 31,
        inputs: 9,
    }
    .insert(&[0, 0, 1, 0x41, 2])
    .unwrap();
    for age in [Some(1), None] {
        let mut d = Decoder::new(Box::new(Delayed {
            screen: Screen::new(16, 16, 0),
            count: 0,
            age,
        }));
        assert!(d.decode(&delta, 16, 16, 1, false, 0).is_err());
        assert!(d.decode(&key, 16, 16, 2, true, 101).unwrap().is_none());
        let out = d.decode(&delta, 16, 16, 3, false, 135).unwrap().unwrap();
        assert_eq!(out.attributed, age.is_some());
        if age.is_some() {
            assert_eq!(
                (out.frame_id, out.source, out.inputs),
                (41, Some(30), Some(8))
            );
            assert_eq!((out.rtp_timestamp, out.render_ms), (2, 101));
            // A delayed picture from before a new IDR must not reappear.
            assert!(d.decode(&key, 16, 16, 4, true, 169).unwrap().is_none());
        } else {
            assert_eq!((out.frame_id, out.source, out.inputs), (0, None, None));
        }
    }
}

#[test]
fn device_attribution_is_independent_of_sender_metadata() {
    for age in [Some(0), None] {
        let mut d = Decoder::new(Box::new(Delayed {
            screen: Screen::new(16, 16, 0),
            count: 1,
            age,
        }));
        let out = d
            .decode(&[0, 0, 1, 0x65, 7], 16, 16, 8, true, 0)
            .unwrap()
            .unwrap();
        assert_eq!((out.rtp_timestamp, out.frame_id), (8, 0));
        assert_eq!(out.attributed, age.is_some());
    }
}

#[test]
fn refinement_uses_observed_rates_without_banking_or_backdating() {
    let mut r = RefinementBudget::default();
    r.observe(Time(0), 16_000_000);
    r.observe(Time(4_000_000), 16_000_000);
    r.accepted(true, 1000);
    r.observe(Time(4_000_100), 8_000_000);
    assert_eq!(r.debt, 900 * 8_000_000);
    r.observe(Time(3_000_000), 0);
    r.observe(Time(4_000_200), 16_000_000);
    assert_eq!(r.debt, 800 * 8_000_000);
    r.observe(Time(4_000_201), 0);
    r.observe(Time(6_000_000), 8_000_000);
    assert_eq!(r.debt, 800 * 8_000_000);
    r.accepted(false, 300);
    assert_eq!(r.debt, 1100 * 8_000_000);
    r.accepted(true, 5);
    assert_eq!(r.debt, 5 * 8_000_000);
    r.observe(Time(6_000_005), 8_000_000);
    assert_eq!(r.debt, 0);
}

#[test]
fn motion_tier_uses_exact_cost_and_recovers_only_after_sustained_capacity() {
    let mut a = Adaptation::new(30, ContentPolicy::OFFICE);
    let native = (1280, 720);
    let (w, h) = scale::encode_size(native, TEXT_SCALE, None);
    let threshold = u32::try_from(
        (u64::from(w) * u64::from(h) * scale::UP_MIN_BPS_PER_MEGAPIXEL).div_ceil(1_000_000),
    )
    .unwrap();
    let step = |a: &mut Adaptation, time, bps| {
        a.update(Time(time), true, 0, native, None, Some(bps), None)
    };
    step(&mut a, 0, threshold);
    step(&mut a, STILL_US, threshold);
    assert_eq!((a.scale, a.fps), (TEXT_SCALE, 30));
    step(&mut a, 300_000, threshold - 1);
    step(&mut a, 500_000, threshold - 1);
    assert_eq!((a.scale, a.fps), (scale::START_PERMILLE, 30));
    step(&mut a, 600_000, threshold);
    step(&mut a, 1_599_999, threshold);
    assert_eq!(a.scale, scale::START_PERMILLE);
    step(&mut a, 1_600_000, threshold);
    assert_eq!(a.scale, TEXT_SCALE);
}

#[test]
fn viewer_limited_motion_never_selects_a_redundant_resize() {
    let mut a = Adaptation::new(30, ContentPolicy::OFFICE);
    for at in [0, STILL_US] {
        a.update(
            Time(at),
            true,
            0,
            (1280, 720),
            Some((320, 180)),
            Some(20_000),
            None,
        );
    }
    assert_eq!(a.scale, TEXT_SCALE);
    assert!(a.fps < 30);
}

fn switch_cost() -> SwitchCost {
    // P1 4G direct. The last six accepted full-resolution updates before
    // frame 48, in the source clock. Byte counts include the SEI.
    SwitchCost {
        key: Some((
            PictureFormat {
                generation: 1,
                size: (1280, 720),
                view: None,
            },
            24_383,
        )),
        content: [
            (0, 528),
            (33_333, 826),
            (66_666, 917),
            (100_000, 1127),
            (133_333, 1197),
            (166_666, 1275),
        ]
        .map(|(at, bytes)| (Time(at), bytes))
        .into(),
    }
}

#[test]
fn expensive_half_size_requires_a_paid_window_and_latest_p() {
    let mut cost = switch_cost();
    assert_eq!(SwitchCost::samples(30), 6);
    assert_eq!(SwitchCost::samples(60), 12);
    let holds =
        |c: &SwitchCost| c.keep_full(Time(STILL_US), (1280, 720), (640, 360), 30, 324_000, 66_668);
    assert!(holds(&cost));
    assert!(!cost.keep_full(
        Time(STILL_US + 1),
        (1280, 720),
        (640, 360),
        30,
        324_000,
        66_668
    ));
    assert!(!cost.keep_full(
        Time(STILL_US),
        (1280, 720),
        (1280, 720),
        30,
        324_000,
        66_668
    ));
    assert!(!cost.keep_full(Time(STILL_US), (1066, 600), (640, 360), 30, 324_000, 66_668));
    assert!(!cost.keep_full(Time(STILL_US), (1280, 720), (640, 360), 30, 324_000, 0));
    // 320 kbps over 50 ms buys 2,000 bytes. A quarter of 8,000 fits exactly.
    cost.key.as_mut().unwrap().1 = 8_000;
    let exceeds =
        |c: &SwitchCost| c.keep_full(Time(STILL_US), (1280, 720), (640, 360), 30, 320_000, 50_000);
    assert!(!exceeds(&cost));
    cost.key.as_mut().unwrap().1 += 1;
    assert!(exceeds(&cost));
    let mut cost = switch_cost();
    cost.content[5].1 = 1350;
    assert!(holds(&cost));
    cost.content[5].1 += 1;
    assert!(!holds(&cost));
    cost.content[5].1 = 1200;
    cost.content[4].1 = 1501;
    assert!(!holds(&cost)); // One byte still due, despite an affordable mean.
    cost.content[4].1 -= 1;
    assert!(holds(&cost));
    cost.content.pop_front();
    assert!(!holds(&cost));
}

#[test]
fn holding_a_resize_leaves_the_downgrade_armed_and_never_delays_a_fps_cut() {
    let mut a = Adaptation::new(30, ContentPolicy::OFFICE);
    let cost = switch_cost();
    let update = |a: &mut Adaptation, at, bps| {
        a.update(Time(at), true, 0, (1280, 720), None, Some(bps), Some(&cost));
    };
    update(&mut a, 0, 324_000);
    update(&mut a, STILL_US, 324_000);
    assert_eq!(a.scale, FULL_PERMILLE);
    assert_eq!(a.candidate, Some((Time::ZERO, scale::START_PERMILLE, 30)));
    update(&mut a, STILL_US, 300_000); // 1,275 B no longer fits.
    assert_eq!(a.scale, scale::START_PERMILLE);

    for (bps, scale) in [(125_000, scale::START_PERMILLE), (500_000, TEXT_SCALE)] {
        let mut a = Adaptation::new(30, ContentPolicy::OFFICE);
        update(&mut a, 0, bps);
        update(&mut a, STILL_US, bps);
        assert_eq!(a.scale, scale);
        assert_eq!(a.fps < 30, bps == 125_000);
    }
}

#[test]
fn switch_evidence_requires_the_last_offer_current_view_and_uninterrupted_stream() {
    for case in [
        "paid",
        "unconfirmed",
        "generation",
        "view",
        "refresh",
        "pending",
    ] {
        let (mut d, _) = session();
        d.generation = Some(1);
        d.captured_at = Time(166_666);
        d.previous_offer = Some(Time(if case == "unconfirmed" {
            190_000
        } else {
            166_666
        }));
        d.adaptation.candidate = Some((Time::ZERO, scale::START_PERMILLE, 30));
        {
            let mut fb = feedback(&d.feedback);
            fb.rate = Some(324_000);
            fb.switch = switch_cost();
            if case == "generation" {
                fb.switch.key.as_mut().unwrap().0.generation = 2;
            }
            if case == "pending" {
                fb.poll_at = Some(Time::ZERO);
            }
        }
        if case == "refresh" {
            d.refresh();
        }
        let view = (case == "view").then_some((1280, 720));
        let s = d
            .offer(
                Time(STILL_US),
                Frame::rgb(Screen::new(1280, 720, 0)),
                Some(7),
                1,
                None,
                view,
                0,
            )
            .unwrap();
        assert_eq!(s.scale_permille == FULL_PERMILLE, case == "paid", "{case}");
        assert_eq!(s.force_key, case == "refresh");
    }
}

#[test]
fn only_accepted_deltas_survive_record_collection_and_recovery_starts_fresh() {
    let (mut d, mut e) = session();
    e.h264 = e
        .h264
        .with_hardware(|_, _, _, _| Err("软编测试".to_owned()));
    // Skip slot 3 without skipping a source. The next P starts a new window.
    for (index, slot, count) in [
        (0_u32, 0_u64, 0),
        (1, 1, 1),
        (2, 2, 2),
        (3, 4, 1),
        (4, 5, 0),
    ] {
        let at = slot * 33_334;
        let s = offer(&mut d, at, u64::from(index), 0).unwrap();
        let out = e
            .encode(&s, index, 0, index == 4, 6_000_000, 30.0, 6_000_000)
            .unwrap()
            .unwrap();
        assert_eq!(out.key, index == 0 || index == 4);
        if index == 1 {
            e.accepted(99);
            assert!(feedback(&d.feedback).switch.content.is_empty());
        }
        e.accepted(index);
        assert_eq!(d.take_records().len(), 1);
        let fb = feedback(&d.feedback);
        assert_eq!(fb.switch.key.is_some(), index != 4);
        assert_eq!(fb.switch.content.len(), count);
    }
}
