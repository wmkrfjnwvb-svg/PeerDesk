use super::*;

const SIZE: (u16, u16) = (2240, 1400);
fn change(now: Time, source: u64) -> MotionCheck {
    MotionCheck {
        now,
        source,
        changed: true,
    }
}

fn delta(ms: u64, source: u64, bytes: u32) -> MotionPicture {
    MotionPicture {
        at: Time(ms * 1000),
        source,
        generation: 1,
        size: SIZE,
        bytes,
        synchronous_software: true,
    }
}

#[test]
fn typing_can_preserve_native_until_busy_or_budget_limited() {
    let mut m = SparseMotion::default();
    for (i, b) in [5111, 136, 201, 168, 657].into_iter().enumerate() {
        m.observe(delta(i as u64 * 50, i as u64 + 1, b));
    }
    assert!(m.fits(change(Time(250_000), 6), 1, SIZE, Some(1_142_500), 60));
    assert!(!m.fits(change(Time(250_000), 7), 1, SIZE, Some(1_142_500), 60));
    assert!(!m.fits(change(Time(250_000), 6), 2, SIZE, Some(1_142_500), 60));
    assert!(!m.fits(
        change(Time(250_000), 6),
        1,
        (1280, 720),
        Some(1_142_500),
        60
    ));
    assert!(!m.fits(change(Time(250_000), 6), 1, SIZE, None, 60));
    assert!(!m.fits(change(Time(450_000), 6), 1, SIZE, Some(1_142_500), 60));
    m.observe(delta(250, 6, 17000));
    assert!(!m.fits(change(Time(270_000), 7), 1, SIZE, Some(1_142_500), 60));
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
        assert!(!m.fits(change(Time(140_000), 6), 1, SIZE, Some(1_142_500), 60));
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
    assert!(m.fits(change(Time(200_000), 6), 1, SIZE, Some(1_142_500), 60));
    assert!(!m.fits(change(Time(200_000), 6), 1, SIZE, Some(1_142_500), 30));
    // At 260 ms there are five deltas in the window. Both series
    // fit on average, only the final picture exceeds a single slot.
    for bytes in [100, 9_500] {
        let mut window = SparseMotion::default();
        for i in 2..=5 {
            window.observe(delta(i * 33, i, 100));
        }
        window.observe(delta(200, 6, bytes));
        assert_eq!(
            window.fits(change(Time(260_000), 6), 1, SIZE, Some(1_142_500), 60),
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
    let fits = |bps| m.fits(change(Time(199_999), 13), 1, SIZE, Some(bps), 60);
    let at_budget = sizes.iter().sum::<u32>() * 8 * 60 / 12;
    assert!(fits(1_489_000));
    assert!(fits(at_budget));
    assert!(!fits(at_budget - 1));
    assert!(!m.fits(change(Time(199_999), 14), 1, SIZE, Some(1_489_000), 60));
    assert!(!m.fits(change(Time(199_999), 13), 1, SIZE, Some(1_489_000), 30));
    m.observe(delta(199, 13, 100));
    assert!(!m.fits(change(Time(199_999), 13), 1, SIZE, Some(1_489_000), 60));
}

#[test]
fn dense_motion_can_borrow_one_slot_only_when_the_window_has_paid_for_it() {
    // 480 kbps at 60 Hz buys 1,000 bytes per picture including SEI.
    let fits = |sizes: &[u32], bps| {
        let mut m = SparseMotion::default();
        for (i, bytes) in sizes.iter().enumerate() {
            m.observe(delta(16 * i as u64, i as u64 + 1, *bytes));
        }
        m.fits(
            change(Time(100_000), sizes.len() as u64),
            1,
            SIZE,
            Some(bps),
            60,
        )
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
fn two_typing_intervals_can_cross_the_window_by_less_than_one_tick() {
    // 240 kbps at 30 Hz buys exactly 1,000 bytes, SEI included.
    let mut m = SparseMotion::default();
    m.observe(delta(0, 1, 1000));
    m.observe(delta(104, 2, 1000));
    let fits = |us, source, rate, fps| m.fits(change(Time(us), source), 1, SIZE, rate, fps);
    for us in [199_999, 200_000, 202_083, 233_333] {
        assert!(fits(us, 3, Some(240_000), 30), "{us}");
    }
    assert!(!fits(233_334, 3, Some(240_000), 30));
    assert!(!fits(216_667, 3, Some(480_000), 60));
    assert!(!fits(202_083, 2, Some(240_000), 30));
    assert!(!fits(202_083, 4, Some(240_000), 30));
    assert!(!fits(202_083, 3, Some(119_999), 30));
    assert!(!fits(202_083, 3, None, 30));
    assert!(!fits(202_083, 3, Some(240_000), 0));
    for hz in [5, 8, 10, 15, 20, 30, 60] {
        assert_eq!(fits(202_083, 3, Some(480_000), hz), hz > 15);
    }
}

#[test]
fn a_boundary_pair_never_pools_slots_or_bridges_a_discontinuity() {
    let fits = |prev: MotionPicture, latest: MotionPicture| {
        let mut m = SparseMotion::default();
        m.observe(prev);
        m.observe(latest);
        m.fits(change(Time(202_083), 3), 1, SIZE, Some(240_000), 30)
    };
    let older = || delta(0, 1, 100);
    let latest = || delta(104, 2, 100);
    assert!(fits(older(), latest()));
    assert!(!fits(delta(0, 1, 2001), latest()));
    assert!(!fits(older(), delta(104, 2, 2001)));
    assert!(!fits(older(), delta(200, 2, 100)));
    assert!(!fits(delta(0, 0, 100), latest()));
    assert!(!fits(
        MotionPicture {
            generation: 2,
            ..older()
        },
        latest()
    ));
    assert!(!fits(
        MotionPicture {
            size: (320, 200),
            ..older()
        },
        latest()
    ));
    let mut single = SparseMotion::default();
    single.observe(latest());
    assert!(!single.fits(change(Time(202_083), 3), 1, SIZE, Some(240_000), 30));
}

#[test]
fn sparse_typing_preserves_resolution_but_expensive_content_revokes_it() {
    let (mut d, _) = session();
    let size = (1280, 720);
    let frame = Frame::rgb(Screen::new(size.0, size.1, 0x00af_33ff));
    for (ms, seq, bytes) in [
        (0, 1, 0),
        (100, 2, 539),
        (204, 3, 512),
        (302, 4, 3736),
        (402, 5, 5000),
        (502, 6, 0),
    ] {
        let sample = d
            .offer(
                Time(ms * 1000),
                frame.clone(),
                Some(seq),
                1,
                Some(size),
                None,
                0,
            )
            .unwrap();
        assert_eq!(
            sample.scale_permille,
            if seq == 6 { TEXT_SCALE } else { FULL_PERMILLE }
        );
        acknowledge(&d, &sample);
        let mut fb = feedback(&d.feedback);
        fb.rate = Some(536_667);
        if bytes != 0 {
            fb.sparse.observe(MotionPicture {
                size,
                ..delta(ms, seq, bytes)
            });
        }
    }
}

#[test]
fn elapsed_sparse_cost_is_bounded_by_each_following_interval() {
    let fits = |a: u32, b: u32, last: u64, now: u64, sync: bool, changed: bool| {
        let mut m = SparseMotion::default();
        m.observe(delta(0, 1, a));
        m.observe(MotionPicture {
            synchronous_software: sync,
            ..delta(last, 2, b)
        });
        m.fits(
            MotionCheck {
                now: Time(now),
                source: 3,
                changed,
            },
            1,
            SIZE,
            Some(240_000),
            30,
        )
    };
    // A nominal slot buys 1000 B. 50 ms buys exactly 1500 B.
    assert!(fits(1500, 1500, 50, 100_000, true, true));
    assert!(!fits(1500, 1500, 50, 99_999, true, true));
    assert!(!fits(1501, 1500, 50, 170_000, true, true));
    assert!(!fits(100, 1500, 120, 125_000, true, true));
    assert!(fits(2000, 2000, 100, 202_083, true, true));
    assert!(!fits(2001, 2000, 100, 202_083, true, true));
    assert!(!fits(2000, 2000, 100, 202_083, false, true));
    assert!(!fits(2000, 2000, 100, 202_083, true, false));
}
