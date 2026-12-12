use super::*;
use crate::estimator::EstimatorKind;

fn fragment(cc: &mut dyn RateEstimator, frame: u32, at: u64) -> PacketResult {
    let sent = SentPacket {
        seq: u32::try_from(at).unwrap(),
        send_time: Time(at),
        size: 1200,
        kind: PacketKind::Media,
        frame: Some(frame),
    };
    cc.on_sent(sent.send_time, &sent);
    cc.on_frame_packet_count(frame, std::num::NonZeroU32::new(3).unwrap());
    PacketResult {
        sent,
        recv_time: Some(sent.send_time.plus(5_000)),
    }
}

fn send(cc: &mut dyn RateEstimator, frame: u32, start: u64) -> [PacketResult; 3] {
    [0, 500, 1000].map(|offset| fragment(cc, frame, start + offset))
}

fn warm(cc: &mut dyn RateEstimator) {
    let first = send(cc, u32::MAX, 0);
    cc.on_report(Time(20_000), &first, 15_000);
    assert_eq!(cc.take_measures().len(), 1);
    assert!(cc.take_frame_bound().is_some());
}

#[test]
fn factory_only_delays_the_steady_frame_in_the_experiment() {
    let mut cc = EstimatorKind::FrameV1.build(Profile::STABLE, 2_000_000, 100_000, 200_000_000);
    warm(cc.as_mut());
    let second = send(cc.as_mut(), 1, 25_000);
    cc.on_report(Time(40_000), &second, 15_000);
    assert_eq!(
        cc.take_measures().is_empty(),
        cfg!(feature = "defer-steady-frame")
    );
}

#[test]
fn a_successor_unlocks_the_measurement_on_report_even_across_wrap() {
    let mut cc = cc().defer_steady_frame();
    warm(&mut cc);
    let second = send(&mut cc, 1, 25_000);
    let before = cc.capacity_bps();
    cc.on_report(Time(40_000), &second, 15_000);
    assert_eq!(cc.capacity_bps(), before);
    assert!(cc.take_measures().is_empty());
    assert!(cc.take_frame_bound().is_some());
    cc.on_report(Time(42_000), &[], 15_000);
    assert!(cc.take_measures().is_empty());
    let _ = send(&mut cc, 2, 43_000);
    cc.on_tick(Time(45_000));
    assert!(cc.take_measures().is_empty());
    cc.on_report(Time(46_000), &[], 15_000);
    let measured = cc.take_measures();
    assert_eq!(measured.len(), 1);
    assert_eq!((measured[0].id, measured[0].at), (1, Time(46_000)));
    assert!(cc.capacity_bps() > before);
    cc.on_tick(Time(55_000));
    assert!(cc.take_measures().is_empty());
    assert!(cc.take_frame_bound().is_none());
}

#[test]
fn no_successor_or_report_needed_after_a_full_rtt() {
    let mut cc = cc().defer_steady_frame();
    warm(&mut cc);
    let second = send(&mut cc, 1, 25_000);
    cc.on_report(Time(40_000), &second, 15_000);
    assert!(cc.take_frame_bound().is_some());
    cc.on_report(Time(50_000), &[], 60_000);
    cc.on_tick(Time(54_999));
    assert!(cc.take_measures().is_empty());
    cc.on_tick(Time(55_000));
    let measured = cc.take_measures();
    assert_eq!(measured.len(), 1);
    assert_eq!((measured[0].id, measured[0].at), (1, Time(55_000)));
    assert!(cc.take_frame_bound().is_none());
    cc.on_report(Time(60_000), &[], 15_000);
    assert!(cc.take_measures().is_empty());
}

#[test]
fn the_timer_never_closes_a_queued_prefix_and_zero_rtt_is_immediate() {
    let mut cc = cc().defer_steady_frame();
    warm(&mut cc);
    let prefix = [fragment(&mut cc, 1, 25_000), fragment(&mut cc, 1, 25_500)];
    cc.on_report(Time(40_000), &prefix, 15_000);
    cc.on_tick(Time(65_000));
    assert!(cc.take_measures().is_empty());
    let last = fragment(&mut cc, 1, 66_000);
    cc.on_tick(Time(90_000));
    assert!(cc.take_measures().is_empty());
    cc.on_report(Time(91_000), &[last], 0);
    let measured = cc.take_measures();
    assert_eq!(measured.len(), 1);
    assert_eq!((measured[0].sent, measured[0].arrived), (3, 3));
}

#[test]
fn late_fragments_do_not_displace_a_newer_pending_frame() {
    let mut cc = cc().defer_steady_frame();
    warm(&mut cc);
    let prefix = [fragment(&mut cc, 1, 22_000), fragment(&mut cc, 1, 22_500)];
    cc.on_report(Time(33_000), &prefix, 15_000);
    let next = send(&mut cc, 2, 34_000);
    cc.on_report(Time(45_000), &next, 15_000);
    assert!(cc.take_measures().is_empty());
    let last = fragment(&mut cc, 1, 46_000);
    cc.on_report(Time(54_000), &[last], 15_000);
    let ids = |cc: &mut FrameCc| {
        cc.take_measures()
            .into_iter()
            .map(|m| m.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&mut cc), [1]);
    cc.on_tick(Time(60_000));
    assert_eq!(ids(&mut cc), [2]);
}
