#![allow(clippy::unwrap_used)]
use super::*;

fn sample(id: usize, step: u64) -> Sample {
    Sample {
        id,
        rtt: Duration::from_millis(1),
        minimum: Duration::from_millis(1),
        cwnd: 128 * 1024,
        acks: step,
        streamed: step,
        congestion: 0,
    }
}

#[test]
fn zero_rate_does_not_create_future_debt() {
    let now = Instant::now();
    let mut b = Bucket::new(now);
    b.media.insert(
        1,
        Media {
            busy: true,
            available: Some(0),
        },
    );
    assert!(b.reserve(now, 1200, sample(1, 0)).is_some());
    assert_eq!(b.debt, 0);
    b.media.insert(
        1,
        Media {
            busy: true,
            available: Some(10),
        },
    );
    assert_eq!(b.reserve(now, 1200, sample(1, 0)), None);
    let later = now + Duration::from_secs(1);
    b.settle(later);
    b.media.insert(
        1,
        Media {
            busy: true,
            available: Some(10_000_000),
        },
    );
    assert_eq!(
        b.reserve(later, 1200, sample(1, 0)),
        Some(later + Duration::from_micros(9599))
    );
}

#[test]
fn shared_bottleneck_no_stored_burst() {
    let now = Instant::now();
    let mut b = Bucket::new(now);
    for (id, bps) in [(1, 8_000_000), (2, 4_000_000)] {
        b.media.insert(
            id,
            Media {
                busy: true,
                available: Some(bps),
            },
        );
    }
    for at in [now, now + Duration::from_secs(4)] {
        assert_eq!(b.reserve(at, 1000, sample(1, 0)), None);
        assert_eq!(
            b.reserve(at, 1000, sample(2, 0)),
            Some(at + Duration::from_millis(20))
        );
    }
}

#[test]
fn concurrent_writers_share_credit_and_slow_path_feedback() {
    let now = Instant::now();
    let mut b = Bucket::new(now);
    b.media.insert(
        1,
        Media {
            busy: true,
            available: Some(300_000),
        },
    );
    let slow = |n| Sample {
        rtt: Duration::from_millis(40),
        minimum: Duration::from_millis(40),
        ..sample(2, n)
    };
    assert_eq!(b.reserve(now, 1200, slow(0)), None);
    let fast = now + Duration::from_millis(320);
    assert_eq!(b.reserve(fast, 1200, sample(1, 0)), None);
    b.observe(fast + Duration::from_millis(20), sample(1, 1));
    b.observe(fast + Duration::from_millis(40), slow(1));
    assert_eq!(b.rate(), 60_000);
    b.observe(fast + Duration::from_millis(80), sample(1, 2));
    b.observe(
        fast + Duration::from_millis(80),
        Sample {
            congestion: 1,
            ..slow(2)
        },
    );
    assert!(b.rate() <= 30_000);
    assert!(b.debt >= 0);
}

#[test]
fn busy_growth_requires_new_traffic_and_is_bounded() {
    let now = Instant::now();
    let mut b = Bucket::new(now);
    b.media.insert(
        1,
        Media {
            busy: true,
            available: Some(300_000),
        },
    );
    let mut sample = sample(1, 0);
    assert_eq!(b.reserve(now, 1200, sample), None);
    sample.acks = 1;
    b.observe(now + Duration::from_millis(20), sample);
    sample.streamed = 1;
    b.observe(now + Duration::from_millis(40), sample);
    assert_eq!(b.rate(), 30_000);
    sample.acks = 2;
    b.observe(now + Duration::from_millis(60), sample);
    assert_eq!(b.rate(), 60_000);
    sample.acks = 3;
    sample.streamed = 2;
    b.observe(now + Duration::from_millis(80), sample);
    assert_eq!(b.rate(), 60_000);
    b.restart();
    assert_eq!(b.rate(), 30_000);
    assert!(b.debt >= 0);
}

#[test]
fn zero_quic_window_recovers_without_acks_and_rtt_history_expires() {
    let now = Instant::now();
    let mut b = Bucket::new(now);
    let blocked = Sample {
        cwnd: 0,
        ..sample(1, 0)
    };
    assert!(b.reserve(now, 1200, blocked).is_some());
    assert!(b
        .reserve(now + Duration::from_secs(1), 1200, blocked)
        .is_some());
    assert_eq!(
        b.reserve(now + Duration::from_secs(2), 1200, sample(1, 0)),
        None
    );
    for n in 1..=130 {
        let s = Sample {
            rtt: Duration::from_millis(80),
            ..sample(1, n)
        };
        b.reserve(now + Duration::from_millis(2_000 + 100 * n), 1200, s);
    }
    assert!(b.rate() > 100_000);
}

#[test]
fn a_lower_first_estimate_then_gradual_cuts_reduce_the_shared_rate() {
    let key = [41; 32];
    let media = Active::register(key, true);
    let mut state = registry();
    {
        let b = state.peers.get_mut(&key).unwrap();
        let now = Instant::now();
        b.observe(now, sample(1, 0));
    }
    drop(state);
    media.update(Some(300_000));
    {
        let mut state = registry();
        let b = state.peers.get_mut(&key).unwrap();
        assert_eq!(b.rate(), 30_000);
        b.observe(Instant::now(), sample(1, 0));
    }
    media.update(Some(240_000));
    media.update(Some(192_000));
    assert_eq!(registry().peers.get(&key).map(Bucket::rate), Some(19_200));
    // If the estimate rebounds at the same time as congestion, loss cannot increase the rate.
    media.update(Some(1_000_000));
    let mut state = registry();
    let b = state.peers.get_mut(&key).unwrap();
    b.observe(
        Instant::now(),
        Sample {
            congestion: 1,
            ..sample(1, 1)
        },
    );
    assert!(b.rate() <= 19_200);
}

#[test]
fn dropping_the_last_paused_session_unblocks_its_peer() {
    let key = [42; 32];
    let sender = Active::register(key, true);
    let viewer = Active::register(key, false);
    viewer.update(Some(300_000));
    sender.update(Some(0));
    let now = Instant::now();
    {
        let mut state = registry();
        let b = state.peers.get_mut(&key).unwrap();
        for n in 0..20 {
            assert!(b
                .reserve(now + Duration::from_millis(50 * n), 1200, sample(1, n))
                .is_some());
        }
    }
    drop(sender);
    assert_eq!(registry().peers.get(&key).map(Bucket::rate), Some(30_000));
    drop(viewer);
    assert!(!active(&key));
}

#[test]
fn a_sharp_cut_cannot_raise_a_congested_path_limit() {
    let key = [43; 32];
    let sender = Active::register(key, true);
    sender.update(Some(2_000_000));
    {
        let mut state = registry();
        let b = state.peers.get_mut(&key).unwrap();
        b.observe(Instant::now(), sample(1, 0));
        b.restrict(48_000);
    }
    sender.update(Some(1_200_000));
    assert_eq!(registry().peers.get(&key).map(Bucket::rate), Some(48_000));
    sender.video(false);
    sender.video(true);
    assert_eq!(registry().peers.get(&key).map(Bucket::rate), Some(48_000));
}
