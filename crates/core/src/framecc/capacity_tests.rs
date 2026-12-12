use super::*;

/// 5c7f0b1 的逐步输出。先记录拆分前的整数结果，避免用新公式验证自己。
#[test]
fn mixed_samples_and_live_limits_preserve_each_integer_decision() {
    use Sample::{AtLeast, Capacity, Probed};
    fn replay(cc: &mut FrameCc, trace: &[(Sample, u64, u64, u64)]) {
        for &(sample, capacity, rate, pace) in trace {
            cc.on_sample(sample);
            assert_eq!(cc.capacity_bps(), capacity, "{sample:?}");
            assert_eq!(cc.rate_bps(), rate, "{sample:?}");
            assert_eq!(cc.pacing_bps(), Some(pace), "{sample:?}");
        }
    }

    let mut cc = FrameCc::new(Profile::STABLE, 1_000_003, 71_011, 9_000_013);
    replay(
        &mut cc,
        &[
            (AtLeast(3_000_000), 1_500_004, 1_050_002, 2_625_007),
            (Probed(888_889), 7_111_112, 4_977_778, 12_444_446),
            (Capacity(400_004, 59_999), 5_808_722, 4_066_105, 10_165_263),
            (Capacity(300_009, 131_999), 3_562_421, 2_493_694, 6_234_236),
            (AtLeast(1), 3_562_421, 2_493_694, 6_234_236),
            (Capacity(100_004, 60_200), 2_730_941, 1_911_658, 4_779_146),
        ],
    );
    cc.set_bounds(141_459, 1_800_007);
    replay(
        &mut cc,
        &[
            (Capacity(100_012, 0), 1_500_033, 1_050_023, 2_625_057),
            (Capacity(100_001, 100), 800_008, 560_005, 1_400_014),
        ],
    );
    cc.set_bounds(161_239, 9_000_013);
    replay(
        &mut cc,
        &[
            (Probed(999_983), 7_999_864, 5_599_904, 13_999_762),
            (Capacity(234_567, 199_999), 1_882_659, 1_317_861, 3_294_653),
            (Capacity(111_111, 200_000), 888_888, 622_221, 1_555_554),
        ],
    );
}

#[test]
fn initial_and_dynamic_limits_have_one_normalization_rule() {
    let mut estimate = CapacityEstimate::new(800_003, 900_001, 500_000);
    assert_eq!(estimate.bps(), 500_000);
    assert_eq!(estimate.min_bps(), 500_000);
    estimate.on_sample(Sample::Probed(3_000_000));
    estimate.set_bounds(0, 5_000_000);
    assert_eq!(estimate.bps(), 500_000);
    assert_eq!(estimate.samples(), 1);
    estimate.on_sample(Sample::Capacity(25_000, 0));
    assert_eq!(estimate.bps(), 350_000);
    estimate.set_bounds(400_000, 0);
    assert_eq!((estimate.bps(), estimate.min_bps()), (0, 0));
}

#[test]
fn saturating_products_are_taken_before_division() {
    let mut estimate = CapacityEstimate::new(1, 0, u64::MAX);
    estimate.on_sample(Sample::Probed(u64::MAX));
    assert_eq!(estimate.bps(), u64::MAX);
    estimate.on_sample(Sample::Capacity(1, 0));
    assert_eq!(estimate.bps(), u64::MAX / 1000);
}
