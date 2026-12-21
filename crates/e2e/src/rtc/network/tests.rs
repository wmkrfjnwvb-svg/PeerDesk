use super::{wrap, Fabric, Link, NetworkPlan, Route, SHIM_KEEPALIVE_US};
use crate::{Layout2, SegmentedPlan};
use peerdesk_core::path::{segments::Segment, Delay, Loss};
use peerdesk_rtc::simulation::Network;

fn wire_report(f: &Fabric) -> Result<String, String> {
    let mut bytes = Vec::new();
    f.write(&mut bytes).map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

#[test]
fn bootstrap_accepts_first_datagram_and_waits_for_native_consumer() -> Result<(), String> {
    let (mut f, _) = Fabric::new(false, false);
    let plan = NetworkPlan::Layout1(vec![(0, Link::ideal())]);
    assert!(f.enqueue(0, 0, 0, 82, 0));
    assert_eq!(f.next(0), Some(0));
    assert!(!f.idle());
    assert!(f.begin(0, &plan, 1).is_err());
    let packet = f.poll(0, 0).ok_or("missing first packet")?;
    assert_eq!(packet.received_us, Some(0));
    assert!(f.idle());
    f.begin(0, &plan, 1)?;
    assert!(f.begin(0, &plan, 2).is_err());
    Ok(())
}

#[test]
fn bootstrap_and_quic_success_cannot_mask_reverse_media_loss() -> Result<(), String> {
    let (mut f, _) = Fabric::new(false, false);
    let plan = NetworkPlan::Layout1(vec![
        (
            0,
            Link {
                up: false,
                ..Link::ideal()
            },
        ),
        (1, Link::ideal()),
    ]);
    // Both protocols receive packets before the measured epoch. Flush the
    // native consumer and the QUIC inbox before installing the test path.
    assert!(f.enqueue(1, 1, 0, 60, 0));
    assert_eq!(f.poll(1, 0).and_then(|d| d.received_us), Some(0));
    f.send(false, vec![5]);
    assert!(f.begin(10, &plan, 11).is_err());
    assert_eq!(f.incoming(10)?, [(false, vec![5])]);
    f.begin(10, &plan, 11)?;

    // A reverse media datagram drops, then an ACK arrives after recovery.
    assert!(f.enqueue(1, 2, 10, 80, 0));
    assert!(f.incoming(11)?.is_empty());
    f.send(false, vec![9]);
    assert_eq!(f.incoming(11)?, [(false, vec![9])]);
    let before_poll = wire_report(&f)?;
    assert!(before_poll
        .lines()
        .any(|row| row == "1\t109\t2\t1\t1\t0\t80\t29\t0\t0\t1"));
    let lost = f.poll(1, 11).ok_or("missing media loss")?;
    assert_eq!((lost.id, lost.received_us), (2, None));
    assert_eq!(wire_report(&f)?, before_poll);
    Ok(())
}

#[test]
fn earlier_arrival_replaces_deadline_without_losing_old_packet() -> Result<(), String> {
    let (mut f, _) = Fabric::new(false, false);
    let plan = NetworkPlan::Layout1(vec![
        (
            0,
            Link {
                delay_us: 10_000,
                ..Link::ideal()
            },
        ),
        (
            100,
            Link {
                delay_us: 1_000,
                ..Link::ideal()
            },
        ),
    ]);
    f.begin(10_000, &plan, 99)?;
    assert!(f.enqueue(0, 10, 10_000, 200, 0));
    assert_eq!(f.next(0), Some(20_000));
    assert!(f.enqueue(0, 11, 10_100, 200, 0));
    assert_eq!(f.next(0), Some(11_100));
    assert!(f.poll(0, 11_099).is_none());
    assert_eq!(f.poll(0, 11_100).map(|p| p.id), Some(11));
    assert_eq!(f.next(0), Some(20_000));
    assert_eq!(f.poll(0, 20_000).map(|p| p.id), Some(10));
    assert_eq!(f.next(0), None);
    Ok(())
}

#[test]
fn quic_shares_only_its_own_direction_and_ip_overhead_is_charged_once() -> Result<(), String> {
    for ipv6 in [false, true] {
        let (mut f, _) = Fabric::new(false, ipv6);
        let link = Link {
            rate_bps: Some(8_000_000),
            ..Link::ideal()
        };
        f.begin(0, &NetworkPlan::Layout1(vec![(0, link)]), 2)?;
        let payload = vec![42; if ipv6 { 952 } else { 972 }];
        f.send(true, payload.clone());
        // 1 byte per microsecond. The reverse route may use the same native id.
        assert!(f.enqueue(0, 7, 0, 1_000, 1));
        assert!(f.enqueue(1, 7, 0, 1_000, 0));
        assert!(f.poll(0, 1_000).is_none());
        assert_eq!(f.incoming(1_000)?, [(true, payload)]);
        assert_eq!(f.poll(1, 1_000).and_then(|p| p.received_us), Some(1_000));
        assert_eq!(f.next(0), Some(2_000));
        assert_eq!(f.poll(0, 2_000).and_then(|p| p.received_us), Some(2_000));
        let text = wire_report(&f)?;
        assert!(text
            .lines()
            .any(|row| row == "0\t2000\t2\t2\t0\t0\t1000\t1000\t0\t1\t1"));
    }
    Ok(())
}

#[test]
fn later_segment_loss_retires_native_id_exactly_once() -> Result<(), String> {
    let mut plan = SegmentedPlan::default();
    plan.start.segment_mut(Segment::ALan).forward.delay = Delay::Fixed(125);
    plan.start.segment_mut(Segment::BEgress).forward.loss = Loss::Independent { ppm: 1_000_000 };
    let (mut f, _) = Fabric::new(false, false);
    f.begin(50, &NetworkPlan::Segmented(Box::new(plan)), 90)?;
    assert!(f.enqueue(0, 42, 50, 100, 0));
    assert_eq!(f.next(0), Some(175));
    assert!(f.poll(0, 174).is_none());
    let dropped = f.poll(0, 175).ok_or("missing retirement")?;
    assert_eq!(dropped.id, 42);
    assert_eq!(dropped.received_us, None);
    assert!(f.poll(0, 175).is_none());
    assert_eq!(f.next(0), None);
    Ok(())
}

fn compare_paths(plan: &NetworkPlan, forward: u64, reverse: u64) -> Result<(), String> {
    const START: u64 = 100_000;
    for relay in [false, true] {
        let (f, _) = Fabric::new(relay, false);
        f.register();
        f.begin(START, plan, 1)?;
        assert_eq!(f.initial_rtt_us()?, forward + reverse);
        f.send(true, vec![11]);
        f.send(false, vec![12]);
        assert!(f.incoming(START + forward - 1)?.is_empty());
        assert_eq!(f.incoming(START + forward)?, [(true, vec![11])]);
        assert!(f.incoming(START + reverse - 1)?.is_empty());
        assert_eq!(f.incoming(START + reverse)?, [(false, vec![12])]);
        assert!(f.idle());
        // One QUIC payload per active hop. Neither warmup registration nor
        // forwarding through the other leg may inflate a direction.
        let bytes = if relay { 46 } else { 29 };
        let report = wire_report(&f)?;
        for route in if relay { 2..6 } else { 0..2 } {
            let expected = format!("{route}\t{bytes}\t1\t1\t0\t0\t0\t{bytes}\t0\t0\t1");
            assert!(report.lines().any(|row| row == expected));
        }
    }
    Ok(())
}

#[test]
fn physical_segments_and_reverse_path_are_never_applied_twice() -> Result<(), String> {
    let mut layers = Layout2::default();
    layers.start.forward.delay = Delay::Fixed(2_000);
    layers.start.reverse.delay = Delay::Fixed(9_000);
    compare_paths(&NetworkPlan::Layout2(Box::new(layers)), 2_000, 9_000)?;
    let mut divided = SegmentedPlan::default();
    divided.start.segment_mut(Segment::ALan).forward.delay = Delay::Fixed(2_000);
    divided.start.segment_mut(Segment::AEgress).reverse.delay = Delay::Fixed(2_500);
    divided.start.segment_mut(Segment::BEgress).forward.delay = Delay::Fixed(7_000);
    divided.start.segment_mut(Segment::BLan).reverse.delay = Delay::Fixed(11_000);
    compare_paths(&NetworkPlan::Segmented(Box::new(divided)), 9_000, 13_500)
}

#[test]
fn independent_media_ticket_and_control_keepalive() -> Result<(), String> {
    for ipv6 in [false, true] {
        let (mut f, grants) = Fabric::new(true, ipv6);
        let [Route::Relay(h), Route::Relay(v)] = grants else {
            return Err("missing relay grants".into());
        };
        f.register();
        assert!(f.incoming(0)?.is_empty());
        let data = wrap(&h.session, h.side, b"packet");
        assert!(f.relay(0, 0, 49_152, &data).is_empty());
        for (role, g) in [(0, &h), (1, &v)] {
            let registration = wrap(&g.session, g.side, &g.ticket);
            assert!(f.relay(0, role, 49_152, &registration).is_empty());
        }
        assert!(f.relay(10, 0, 49_153, &data).is_empty());
        let packets = f.relay(11, 0, 49_152, &data);
        assert_eq!(packets.len(), 1);
        let out = packets.first().ok_or("missing forwarded media")?;
        assert_eq!((out.peer, out.port, &out.data), (1, 49_152, &data));
        // The control lease survives the 30s idle timeout and the 60s ticket.
        let t = SHIM_KEEPALIVE_US * 15;
        assert!(f.incoming(t)?.is_empty());
        f.send(true, vec![42]);
        assert_eq!(f.incoming(t)?, [(true, vec![42])]);
        assert!(f.relay(t, 0, 49_152, &data).is_empty());
    }
    Ok(())
}

#[test]
fn relay_never_falls_back_and_time_cannot_regress() {
    let (mut f, _) = Fabric::new(true, false);
    assert!(!f.enqueue(0, 0, 0, 1_200, 0));
    assert!(f.incoming(1).is_err());
    let (f, _) = Fabric::new(false, false);
    assert!(f.incoming(20).is_ok());
    assert!(f.incoming(19).is_err());
}

#[test]
fn initial_budget_includes_steps_at_zero() -> Result<(), String> {
    let mut path = Layout2::default();
    path.start.forward.delay = Delay::Fixed(500);
    let mut config = path.start.clone();
    config.forward.delay = Delay::Fixed(2_000);
    config.reverse.delay = Delay::Fixed(7_000);
    path.steps.push((
        0,
        crate::PathStep {
            config: config.clone(),
            up: true,
        },
    ));
    compare_paths(&NetworkPlan::Layout2(Box::new(path)), 2_000, 7_000)?;
    let mut segments = SegmentedPlan::default();
    segments.steps.push((
        0,
        crate::SegmentStep {
            config,
            segment: Segment::BEgress,
            up: true,
        },
    ));
    compare_paths(&NetworkPlan::Segmented(Box::new(segments)), 2_000, 7_000)
}

fn trace_report(f: &Fabric) -> Result<String, String> {
    let mut out = Vec::new();
    f.write_datagrams(&mut out).map_err(|e| e.to_string())?;
    String::from_utf8(out).map_err(|e| e.to_string())
}

#[test]
fn datagram_observation_separates_epoch_loss_and_retirement() -> Result<(), String> {
    let (mut f, _) = Fabric::new(false, false);
    assert!(f.enqueue(1, 0, 0, 72, 0));
    assert_eq!(f.poll(1, 1).map(|p| p.id), Some(0));
    let down = Link {
        up: false,
        ..Link::ideal()
    };
    f.begin(
        10,
        &NetworkPlan::Layout1(vec![(0, down), (1, Link::ideal())]),
        11,
    )?;
    assert!(f.enqueue(1, 9, 10, 87, 0));
    f.send(false, vec![1]);
    assert!(f.incoming(20)?.is_empty());
    f.send(false, vec![2, 3]);
    assert_eq!(f.incoming(22)?, [(false, vec![2, 3])]);
    let totals = wire_report(&f)?;
    let before = trace_report(&f)?;
    assert_eq!(trace_report(&f)?, before);
    assert_eq!(wire_report(&f)?, totals);
    assert_eq!(f.poll(1, 23).map(|p| p.received_us), Some(None));
    let after = trace_report(&f)?;
    assert_eq!(
        after.lines().skip(1).collect::<Vec<_>>(),
        [
            "0\t0\t1\t1\tmedia\t0\t72\t0\tdelivered\t0\t1",
            "1\t1\t1\t1\tmedia\t9\t87\t10\tdrop\t10\t23",
            "2\t1\t1\t2\tcontrol\t\t29\t10\tdrop\t20\t",
            "3\t1\t1\t3\tcontrol\t\t30\t20\tdelivered\t20\t22",
        ]
    );
    Ok(())
}

#[test]
fn observation_keeps_inflight_and_distinguishes_relay_legs() -> Result<(), String> {
    let (mut f, _) = Fabric::new(true, true);
    let slow = Link {
        delay_us: 500,
        ..Link::ideal()
    };
    f.begin(0, &NetworkPlan::Layout1(vec![(0, slow)]), 11)?;
    assert!(f.enqueue(2, 1, 4, 80, 0));
    assert!(f.enqueue(5, 1, 4, 80, 0));
    assert_eq!(f.poll(5, 4).map(|d| d.id), Some(1));
    let snap = trace_report(&f)?;
    assert!(snap
        .lines()
        .any(|r| r == "0\t1\t2\t1\tmedia\t1\t80\t4\tpending\t\t"));
    assert!(snap
        .lines()
        .any(|r| r == "1\t1\t5\t1\tmedia\t1\t80\t4\tdelivered\t4\t4"));
    assert_eq!(f.poll(2, 504).and_then(|d| d.received_us), Some(504));
    Ok(())
}
