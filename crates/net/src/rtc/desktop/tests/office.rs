use super::*;

const OFFICE_DESKTOP: (u16, u16) = (2240, 1400);

// Dec 21 fb6fb2e, Windows -> macOS. PDSR post-overhead allocations only.
// These are observations, not a reconstructed network or pixel verdict.
#[test]
fn measured_office_allocations_restore_text_before_optional_high_refresh() {
    let mut a = Adaptation::new(60, ContentPolicy::OFFICE);
    let mut step = |us, moving, idle, bps| {
        a.update(Time(us), moving, idle, OFFICE_DESKTOP, None, bps);
        (a.scale, a.fps)
    };
    assert_eq!(step(0, false, 0, None), (FULL_PERMILLE, 30));
    // A 1.1 Mbps plateau used to consume all spare capacity on half-size 60 Hz.
    for t in [6_000_000, 6_200_000, 14_000_000] {
        step(t, true, 0, Some(1_074_000));
    }
    assert_eq!(step(14_500_000, true, 0, Some(1_074_000)), (707, 30));
    step(16_000_000, true, 0, Some(1_777_000));
    assert_eq!(step(17_000_000, true, 0, Some(1_777_000)), (TEXT_SCALE, 30));
    assert_eq!(
        step(20_600_000, false, 620_000, Some(1_859_000)),
        (TEXT_SCALE, 30)
    );
    assert_eq!(
        step(21_481_000, false, 494_000, Some(2_971_000)),
        (TEXT_SCALE, 30)
    );
    assert_eq!(
        step(21_539_000, false, 551_000, Some(2_971_000)),
        (FULL_PERMILLE, 30)
    );
    step(32_753_000, true, 0, Some(11_849_000));
    assert_eq!(
        step(33_753_000, true, 0, Some(11_849_000)),
        (FULL_PERMILLE, 60)
    );
    assert_eq!(
        step(93_000_000, true, 0, Some(15_761_000)),
        (FULL_PERMILLE, 60)
    );
}

#[test]
fn full_size_at_thirty_survives_a_budget_that_cannot_pay_for_sixty() {
    let mut a = Adaptation::new(60, ContentPolicy::OFFICE);
    let mut step = |t, rate| {
        a.update(Time(t), true, 0, OFFICE_DESKTOP, None, rate);
        (a.scale, a.fps)
    };
    step(0, Some(2_300_000));
    assert_eq!(step(STILL_US, Some(2_300_000)), (FULL_PERMILLE, 30));
    step(300_000, Some(6_000_000));
    step(400_000, None);
    step(500_000, Some(6_000_000));
    assert_eq!(step(1_499_999, Some(6_000_000)), (FULL_PERMILLE, 30));
    assert_eq!(step(1_500_000, Some(6_000_000)), (FULL_PERMILLE, 60));
}

#[test]
fn native_motion_recovery_does_not_require_a_pause_or_sixty_hz_capacity() {
    let mut a = Adaptation::new(60, ContentPolicy::OFFICE);
    for t in [0, STILL_US] {
        a.update(Time(t), true, 0, OFFICE_DESKTOP, None, Some(700_000));
    }
    assert_eq!((a.scale, a.fps), (scale::START_PERMILLE, 30));
    for t in [300_000, 1_300_000] {
        a.update(Time(t), true, 0, OFFICE_DESKTOP, None, Some(3_000_000));
    }
    assert_eq!((a.scale, a.fps), (FULL_PERMILLE, 30));
    assert_eq!(
        a.motion_target(OFFICE_DESKTOP, None, 60_000),
        (scale::START_PERMILLE, 5)
    );
}

#[test]
fn motion_operating_points_respect_the_session_cap_and_the_measured_allocation() {
    for cap in [1, 5, 15, 24, 30, 45, 59, 60] {
        let a = Adaptation::new(cap, ContentPolicy::OFFICE);
        for view in [None, Some((640, 360))] {
            for rate in [
                1, 150_000, 925_000, 1_110_000, 1_780_000, 2_900_000, 10_000_000,
            ] {
                let (tier, fps) = a.motion_target(OFFICE_DESKTOP, view, rate);
                let size = scale::encode_size(OFFICE_DESKTOP, tier, view);
                assert!((1..=cap).contains(&fps));
                assert!(
                    fps <= a.policy.min_fps()
                        || Adaptation::cost(size) * u64::from(fps) <= rate * 30
                );
            }
        }
    }
}

#[test]
fn view_rounding_does_not_trigger_keyframes_between_equivalent_tiers() {
    let mut a = Adaptation::new(60, ContentPolicy::OFFICE);
    for (n, bps) in [151_000, 151_000, 149_000, 149_000, 151_000, 151_000]
        .into_iter()
        .enumerate()
    {
        a.update(
            Time(u64::try_from(n).unwrap() * SECOND),
            true,
            0,
            (1280, 720),
            Some((640, 360)),
            Some(bps),
        );
        if n > 0 {
            assert_eq!(a.scale, TEXT_SCALE);
        }
    }
}

#[test]
fn refresh_headroom_jitter_cannot_starve_a_sustainable_size_upgrade() {
    let mut a = Adaptation::new(60, ContentPolicy::OFFICE);
    for t in [0, STILL_US] {
        a.update(Time(t), true, 0, OFFICE_DESKTOP, None, Some(1_074_000));
    }
    for n in 0..=10 {
        let bps = if n % 2 == 0 { 4_200_000 } else { 3_100_000 };
        a.update(
            Time(300_000 + 100_000 * n),
            true,
            0,
            OFFICE_DESKTOP,
            None,
            Some(bps),
        );
    }
    assert_eq!((a.scale, a.fps), (FULL_PERMILLE, 30));
    assert_eq!(
        a.motion_target(OFFICE_DESKTOP, Some((1866, 1164)), 2_300_000),
        (FULL_PERMILLE, 30)
    );
}

#[test]
fn cold_cadence_respects_the_configured_start_rate_and_maximum() {
    let fast = ContentPolicy {
        start_bps: 6_000_000,
        ..ContentPolicy::OFFICE
    };
    for (limit, expected) in [(8_000_000, 60), (2_000_000, 30)] {
        let (mut d, _) = Desktop::new(60, limit, fast);
        d.adaptation
            .update(Time(0), false, 0, OFFICE_DESKTOP, None, None);
        assert_eq!(d.adaptation.fps, expected);
    }
}
