use super::*;
use crate::sim::{Link, Net};

const END: Time = Time(10_000_000);
const LIMIT: u64 = 200_000;

#[test]
fn each_recovery_finishes_the_packet_at_the_integrated_rate() -> Result<(), Error> {
    let at = Time(5_000_000);
    // ms24-00859、02806、04305、04694 第一次恢复。两种时钟在下一次变速前都能发完。
    for (rate, exact, on_frame) in [
        (250_340, 6_030_167, 6_063_175),
        (257_972, 6_029_275, 6_062_290),
        (260_955, 6_028_940, 6_061_958),
        (335_336, 6_022_521, 6_055_596),
    ] {
        let link = |bps| Link {
            rate_bps: Some(bps),
            ..Link::ideal()
        };
        let mut old = Net::new(1);
        old.set_link(0, 1, link(2_000));
        old.advance_to(at);
        old.send(0, 1, 1194, ());
        old.advance_to(Time(6_000_000));
        old.set_link(0, 1, link(rate));
        assert_eq!(old.peek_time(), Some(Time(9_776_000)));
        for (recovery, done) in [(6_000_000, exact), (6_033_273, on_frame)] {
            let changes = [(Time::ZERO, 2_000), (Time(recovery), rate)];
            let mut q = FluidLink::new(&changes, END)?;
            assert_eq!(q.arrive(at, 1194, LIMIT)?, Serialization::Done(Time(done)));
            assert_eq!(q.rng.drawn(), 0);
        }
    }
    Ok(())
}

#[test]
fn a_pause_preserves_partial_service_and_queue_delay_is_before_service() -> Result<(), Error> {
    // 首包发 100 字节，断流一秒，再发剩余 100 字节。首包立即占用队首。
    let changes = [
        (Time::ZERO, 8_000),
        (Time(100_000), 0),
        (Time(1_100_000), 16_000),
    ];
    let mut q = FluidLink::new(&changes, END)?;
    assert_eq!(
        q.arrive(Time::ZERO, 200, 0)?,
        Serialization::Done(Time(1_150_000))
    );
    assert_eq!(
        q.arrive(Time(949_999), 500, LIMIT)?,
        Serialization::QueueDropped
    );
    assert_eq!(
        q.arrive(Time(950_000), 10, LIMIT)?,
        Serialization::Done(Time(1_155_000))
    );
    assert_eq!(
        q.arrive(Time(1_155_000), 2, 0)?,
        Serialization::Done(Time(1_156_000))
    );
    Ok(())
}

#[test]
fn high_rates_keep_sub_microsecond_debt_and_never_publish_early() -> Result<(), Error> {
    let mut q = FluidLink::new(&[(Time::ZERO, 1_000_000_000)], END)?;
    // 每包 8 ns。只在输出时向上取整，不能把每一包都算作 1 µs。
    for _ in 0..125 {
        assert_eq!(q.arrive(Time::ZERO, 1, 1)?, Serialization::Done(Time(1)));
    }
    assert_eq!(q.arrive(Time::ZERO, 1, 1)?, Serialization::Done(Time(2)));
    assert_eq!(q.arrive(Time::ZERO, 1, 1)?, Serialization::QueueDropped);
    Ok(())
}

#[test]
fn end_of_observation_is_not_a_fake_delivery_or_a_queue_drop() -> Result<(), Error> {
    let mut q = FluidLink::new(&[(Time::ZERO, 0)], END)?;
    assert_eq!(q.arrive(Time::ZERO, 1, 0)?, Serialization::Unfinished);
    assert_eq!(q.arrive(Time(1), 1, LIMIT)?, Serialization::QueueDropped);
    assert_eq!(
        q.arrive(Time(9_999_999), 1, LIMIT)?,
        Serialization::Unfinished
    );
    assert!(q.arrive(Time(1), 1, LIMIT).is_err());
    let mut exact = FluidLink::new(&[(Time::ZERO, 8)], END)?;
    assert_eq!(exact.arrive(Time::ZERO, 10, 0)?, Serialization::Done(END));
    assert_eq!(
        exact.arrive(Time(9_999_999), 1, LIMIT)?,
        Serialization::Unfinished
    );
    Ok(())
}

#[test]
fn extreme_input_does_not_wrap_or_spin_after_the_last_segment() -> Result<(), Error> {
    let horizon = Time(u64::MAX / 1000);
    let mut slow = FluidLink::new(&[(Time::ZERO, 1)], horizon)?;
    assert_eq!(
        slow.arrive(Time::ZERO, u64::MAX, u64::MAX)?,
        Serialization::Unfinished
    );
    let mut fast = FluidLink::new(&[(Time::ZERO, u64::MAX)], horizon)?;
    assert_eq!(
        fast.arrive(Time::ZERO, u64::MAX, 0)?,
        Serialization::Done(Time(8_000_000))
    );
    assert_eq!(
        fast.arrive(Time(horizon.0 - 1), 1, 0)?,
        Serialization::Done(horizon)
    );
    Ok(())
}

#[test]
fn reject_ambiguous_or_out_of_range_timelines() -> Result<(), Error> {
    let change = (Time::ZERO, 80);
    for invalid in [
        vec![],
        vec![(Time(1), 9)],
        vec![change, change],
        vec![change, (Time(9), 1), (Time(2), 9)],
        vec![change, (END, 1)],
    ] {
        assert!(FluidLink::new(&invalid, END).is_err());
    }
    assert!(FluidLink::new(&[change], Time::ZERO).is_err());
    assert!(FluidLink::new(&[change], Time(u64::MAX)).is_err());
    let mut q = FluidLink::new(&[change], END)?;
    assert!(q.arrive(END, 1, 0).is_err());
    assert!(q.arrive(Time(9), 0, 0).is_err());
    assert_eq!(q.arrive(Time(8), 1, 0)?, Serialization::Done(Time(100_008)));
    assert!(q.arrive(Time(7), 1, 0).is_err());
    Ok(())
}
