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
        a.update(Time(at), true, 0, native, None, Some(1_000_000), false);
    }
    assert_eq!((a.fps, a.scale), (30, TEXT_SCALE));
    for at in [400_000, 400_000 + STILL_US] {
        // Cheap prior pictures never veto a frame-rate reduction.
        a.update(Time(at), true, 0, native, None, Some(150_000), true);
    }
    assert_eq!((a.fps, a.scale), (10, scale::START_PERMILLE));
    a.update(
        Time(1_000_000),
        false,
        400_000,
        native,
        None,
        Some(150_000),
        false,
    );
    assert_eq!(a.scale, scale::START_PERMILLE);
    a.update(
        Time(4_000_000),
        false,
        scale::LONG_IDLE_US,
        native,
        None,
        Some(150_000),
        false,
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
            false,
        );
    }
    assert_eq!((a.fps, a.scale), (30, TEXT_SCALE));
}

#[test]
fn motion_cost_requires_recent_continuous_pictures_at_one_size_and_generation() {
    let mut cost = MotionCost::default();
    let size = (1280, 720);
    // The first sample falls just outside a naive 200 ms lookback at the
    // decision tick. The six consecutive pictures still cover six slots.
    let now = Time(4_281_250);
    let samples = [
        (4_080_209, 528),
        (4_114_584, 826),
        (4_147_917, 917),
        (4_181_250, 1127),
        (4_214_584, 1197),
        (4_247_917, 949),
    ];
    for (at, bytes) in samples {
        assert!(!cost.fits(now, 1, size, 30, 1_000_000));
        cost.push(Time(at), 1, size, 30, bytes);
    }
    // 5544 bytes for six pictures at 30 Hz.
    assert!(cost.fits(now, 1, size, 30, 221_760));
    assert!(!cost.fits(now, 1, size, 30, 221_759));
    assert!(!cost.fits(now, 2, size, 30, 1_000_000));
    assert!(!cost.fits(now, 1, (640, 360), 30, 1_000_000));
    assert!(!cost.fits(now, 1, size, 60, 1_000_000));
    assert!(!cost.fits(now.plus(33_334), 1, size, 30, 1_000_000));
    cost.push(now.plus(33_334), 1, size, 30, 100);
    assert_eq!(cost.frames.len(), 1);
    cost.push(now.plus(66_667), 1, (640, 360), 30, 100);
    assert_eq!(cost.frames.len(), 1);
    cost.push(now.plus(100_000), 2, (640, 360), 30, 100);
    assert_eq!(cost.frames.len(), 1);
}

#[test]
fn fitting_motion_defers_only_the_resize_and_keeps_the_original_timer() {
    for overload in [false, true] {
        let (mut d, _) = session();
        let first = offer(&mut d, 0, 1, 0).unwrap();
        acknowledge(&d, &first);
        feedback(&d.feedback).rate = Some(24_000);
        for seq in 2..=7 {
            let sample = offer(&mut d, (seq - 1) * SECOND / 30 + 1, seq, 0).unwrap();
            acknowledge(&d, &sample);
            feedback(&d.feedback).motion_cost.push(
                sample.offered_at,
                sample.generation,
                sample.size(),
                sample.fps,
                100,
            );
        }
        let at = d.next_due();
        assert_eq!(at, Time(233_334));
        let next = offer(&mut d, at.0, if overload { 8 } else { 7 }, 0);
        assert_eq!(d.target_size(), Some((320, 192)));
        assert_eq!(d.adaptation.fps, 30);
        assert_eq!(d.next_due(), Time(266_667));
        if overload {
            let sample = next.unwrap();
            assert!(sample.changed && !sample.force_key);
            acknowledge(&d, &sample);
            feedback(&d.feedback).motion_cost.push(
                sample.offered_at,
                sample.generation,
                sample.size(),
                sample.fps,
                101,
            );
        } else {
            // A nominal change of tier must not open a duplicate encoding job.
            assert!(next.is_none());
        }
        let down = offer(&mut d, 266_667, 9, 0).unwrap();
        assert_eq!((down.scale_permille, down.fps), (scale::START_PERMILLE, 30));
        assert_eq!(d.next_due(), Time(300_000));
    }
}

#[test]
fn only_accepted_content_counts_and_recovery_breaks_the_window() {
    let (mut d, mut e) = session();
    e.h264 = e
        .h264
        .with_hardware(|_, _, _, _| Err("软编测试".to_owned()));
    let first = offer(&mut d, 0, 1, 0).unwrap();
    e.encode(&first, 10, 1, true, 785_000, 30.0, 785_000)
        .unwrap()
        .unwrap();
    e.accepted(10);
    let next = offer(&mut d, 33_334, 2, 1).unwrap();
    let au = e
        .encode(&next, 20, 33_334, false, 785_000, 30.0, 785_000)
        .unwrap()
        .unwrap();
    assert!(!au.key);
    e.accepted(19);
    assert!(feedback(&d.feedback).motion_cost.frames.is_empty());
    e.accepted(20);
    e.accepted(20);
    assert_eq!(d.take_records().len(), 2);
    assert_eq!(
        feedback(&d.feedback).motion_cost.frames,
        [(next.offered_at, u32::try_from(au.annex_b.len()).unwrap())]
    );
    d.refresh();
    let repair = offer(&mut d, 66_667, 2, 1).unwrap();
    assert!(repair.force_key);
    e.encode(&repair, 30, 66_667, true, 785_000, 30.0, 785_000)
        .unwrap()
        .unwrap();
    e.accepted(30);
    assert!(feedback(&d.feedback).motion_cost.frames.is_empty());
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
        a.update(Time(time), true, 0, native, None, Some(bps), false)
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
            false,
        );
    }
    assert_eq!(a.scale, TEXT_SCALE);
    assert!(a.fps < 30);
}
