use super::*;

const SIZE: (u16, u16) = (2240, 1400);
fn delta(ms: u64, source: u64, bytes: u32) -> MotionPicture {
    MotionPicture {
        at: Time(ms * 1000),
        source,
        generation: 1,
        size: SIZE,
        bytes,
    }
}

#[test]
fn typing_can_preserve_native_until_busy_or_budget_limited() {
    let mut m = SparseMotion::default();
    for (i, b) in [5111, 136, 201, 168, 657].into_iter().enumerate() {
        m.observe(delta(i as u64 * 50, i as u64 + 1, b));
    }
    assert!(m.fits(Time(250_000), 6, 1, SIZE, Some(1_142_500), 60));
    assert!(!m.fits(Time(250_000), 7, 1, SIZE, Some(1_142_500), 60));
    assert!(!m.fits(Time(250_000), 6, 2, SIZE, Some(1_142_500), 60));
    assert!(!m.fits(Time(250_000), 6, 1, (1280, 720), Some(1_142_500), 60));
    assert!(!m.fits(Time(250_000), 6, 1, SIZE, None, 60));
    assert!(!m.fits(Time(450_000), 6, 1, SIZE, Some(1_142_500), 60));
    m.observe(delta(250, 6, 17000));
    assert!(!m.fits(Time(270_000), 7, 1, SIZE, Some(1_142_500), 60));
}

#[test]
fn skipped_captures_and_costly_continuous_changes_revoke_native() {
    for missing in [false, true] {
        let mut m = SparseMotion::default();
        for i in 1..=6 {
            if !missing || i != 4 {
                m.observe(delta(20 * i, i, if missing { 80 } else { 2500 }));
            }
        }
        // Same accepted source. With a missing delta the five remaining
        // samples pass the density gate; only continuity can reject them.
        assert!(!m.fits(Time(140_000), 6, 1, SIZE, Some(1_142_500), 60));
    }
}

#[test]
fn revoking_sparse_evidence_preserves_the_original_downgrade_clock() {
    let mut a = Adaptation::new(60, ContentPolicy::OFFICE);
    a.keep_native = true;
    for t in [0, 200_000, 250_000] {
        a.update(Time(t), true, 0, SIZE, None, Some(1_142_500));
        assert_eq!(a.scale, FULL_PERMILLE);
    }
    a.keep_native = false;
    a.update(Time(266_667), true, 0, SIZE, None, Some(1_142_500));
    assert_eq!(a.scale, scale::START_PERMILLE);
}

#[test]
fn current_picture_counts_for_thirty_hz_and_the_last_sparse_burst_must_fit() {
    let mut m = SparseMotion::default();
    for i in 1..=5 {
        m.observe(MotionPicture {
            at: Time(i * SECOND / 30),
            ..delta(0, i, 1500)
        });
    }
    assert!(m.fits(Time(200_000), 6, 1, SIZE, Some(1_142_500), 60));
    assert!(m.fits(Time(200_000), 6, 1, SIZE, Some(1_142_500), 30));
    assert!(!m.fits(Time(200_000), 6, 1, SIZE, Some(1_142_500), 25));
    // At 260 ms there are five deltas in the window. Both series
    // fit on average, only the final picture exceeds a single slot.
    for bytes in [100, 9_500] {
        let mut window = SparseMotion::default();
        for i in 2..=5 {
            window.observe(delta(i * 33, i, 100));
        }
        window.observe(delta(200, 6, bytes));
        assert_eq!(
            window.fits(Time(260_000), 6, 1, SIZE, Some(1_142_500), 60),
            bytes == 100
        );
    }
}

#[test]
fn poll_after_last_key_keeps_the_reference_but_a_capture_gap_revokes_it() {
    for skip in [false, true] {
        let (mut d, _) = Desktop::new(60, 6_000_000, ContentPolicy::OFFICE);
        let frame = Frame::rgb(Screen::new(SIZE.0, SIZE.1, 0x123456ff));
        let push = |d: &mut Desktop, us: u64, seq: u64| {
            d.offer(Time(us), frame.clone(), Some(seq), 1, Some(SIZE), None, 0)
        };
        for i in 0..=8 {
            let s = push(&mut d, i * 50_000, i + 1).unwrap();
            assert_eq!(s.scale_permille, FULL_PERMILLE);
            acknowledge(&d, &s);
            let mut fb = feedback(&d.feedback);
            fb.rate = Some(1_142_500);
            if i > 0 {
                fb.sparse.observe(delta(i * 50, i + 1, 350));
            }
        }
        assert!(d.adaptation.keep_native);
        if skip {
            let next = push(&mut d, 450_000, 12).unwrap();
            assert_eq!(next.scale_permille, scale::START_PERMILLE);
        } else {
            for i in 1..=30 {
                let _ = push(&mut d, 400_000 + i * SECOND / 60, 9);
                assert_eq!(d.target_size(), Some(SIZE), "poll {i}");
            }
        }
    }
}

#[test]
fn dense_small_deltas_preserve_native_when_the_full_window_fits() {
    let mut m = SparseMotion::default();
    let sizes = [
        542, 774, 975, 1148, 1186, 1241, 893, 1026, 1252, 670, 1135, 697,
    ];
    for (i, bytes) in sizes.into_iter().enumerate() {
        m.observe(MotionPicture {
            at: Time(i as u64 * SECOND / 60),
            ..delta(0, i as u64 + 1, bytes)
        });
    }
    let fits = |bps| m.fits(Time(199_999), 13, 1, SIZE, Some(bps), 60);
    let at_budget = sizes.iter().sum::<u32>() * 8 * 60 / 12;
    assert!(fits(1_489_000));
    assert!(fits(at_budget));
    assert!(!fits(at_budget - 1));
    assert!(!m.fits(Time(199_999), 14, 1, SIZE, Some(1_489_000), 60));
    assert!(!m.fits(Time(199_999), 13, 1, SIZE, Some(1_489_000), 30));
    m.observe(delta(199, 13, 100));
    assert!(!m.fits(Time(199_999), 13, 1, SIZE, Some(1_489_000), 60));
}

#[test]
fn dense_motion_can_borrow_one_slot_only_when_the_window_has_paid_for_it() {
    // 480 kbps at 60 Hz buys 1,000 bytes per picture including SEI.
    let fits = |sizes: &[u32], bps| {
        let mut m = SparseMotion::default();
        for (i, bytes) in sizes.iter().enumerate() {
            m.observe(delta(16 * i as u64, i as u64 + 1, *bytes));
        }
        m.fits(Time(100_000), sizes.len() as u64, 1, SIZE, Some(bps), 60)
    };
    assert!(fits(&[800, 800, 800, 800, 800, 2000], 480_000));
    assert!(!fits(&[800, 800, 800, 800, 800, 2000], 479_999));
    assert!(!fits(&[400, 400, 400, 400, 400, 2001], 480_000));
    assert!(fits(&[400, 400, 400, 400, 1500, 1500], 480_000));
    assert!(!fits(&[400, 400, 400, 400, 1501, 1500], 480_000));
    assert!(fits(&[1501, 1500, 400, 400, 400, 400], 480_000));
    assert!(!fits(&[400, 400, 400, 400, 1500], 480_000));
}

#[test]
fn thirty_hz_uses_actual_native_cost_and_reprices_the_whole_window() {
    // 240 kbps allows 1,000 bytes per slot, with a one-slot suffix limit.
    let fits = |sizes: &[u32], rate| {
        let mut m = SparseMotion::default();
        for (i, &bytes) in sizes.iter().enumerate() {
            m.observe(MotionPicture {
                at: Time(i as u64 * SECOND / 30),
                ..delta(0, i as u64 + 1, bytes)
            });
        }
        m.fits(
            Time(199_999),
            sizes.len() as u64 + 1,
            1,
            SIZE,
            Some(rate),
            30,
        )
    };
    assert!(fits(&[1000; 6], 240_000));
    assert!(!fits(&[1000; 6], 239_999));
    assert!(!fits(&[1000, 1001, 1000, 1000, 1000, 1000], 240_000));
    assert!(!fits(&[400, 400, 400, 400, 400, 1001], 240_000));
    assert!(fits(&[300, 300, 300, 300, 2000, 1000], 240_000));
    assert!(!fits(&[300, 300, 300, 300, 2001, 1000], 240_000));
}

#[test]
fn affordable_thirty_hz_preserves_reference_until_a_cut_or_capture_gap() {
    let native = (1280, 720);
    let mut m = SparseMotion::default();
    let mut a = Adaptation::new(30, ContentPolicy::OFFICE);
    let rate = Some(319_000);
    a.update(Time(0), true, 0, native, None, rate);
    for (i, bytes) in [514, 819, 891, 1136, 1201, 960].into_iter().enumerate() {
        m.observe(MotionPicture {
            at: Time(1_000 + i as u64 * SECOND / 30),
            size: native,
            ..delta(0, i as u64 + 1, bytes)
        });
    }
    a.keep_native = m.fits(Time(200_000), 7, 1, native, rate, 30);
    assert!(a.keep_native);
    a.update(Time(200_000), true, 0, native, None, rate);
    assert_eq!((a.scale, a.fps), (FULL_PERMILLE, 30));
    assert!(!m.fits(Time(200_000), 8, 1, native, rate, 30));
    assert!(!m.fits(Time(200_000), 7, 2, native, rate, 30));
    a.keep_native = m.fits(Time(200_000), 7, 1, native, Some(220_000), 30);
    assert!(!a.keep_native);
    a.update(Time(200_001), true, 0, native, None, Some(220_000));
    assert_eq!((a.scale, a.fps), (scale::START_PERMILLE, 30));
}
