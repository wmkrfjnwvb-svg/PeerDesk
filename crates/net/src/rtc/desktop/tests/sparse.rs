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
fn skipped_captures_and_continuous_changes_cannot_buy_full_size() {
    for missing in [false, true] {
        let mut m = SparseMotion::default();
        for i in 1..=6 {
            if !missing || i != 4 {
                m.observe(delta(20 * i, i, 80));
            }
        }
        assert!(!m.fits(Time(140_000), 7, 1, SIZE, Some(1_142_500), 60));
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
