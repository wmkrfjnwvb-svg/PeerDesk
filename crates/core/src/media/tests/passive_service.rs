//! 每帧两原片和一个校验。逐包报告可跨消息，单帧或重复报告都不凑够三帧。
use super::*;

#[derive(Clone, Copy)]
enum Mode {
    Normal,
    Replayed,
    Discounted,
    Split,
    Lost,
    Batched,
    Hardware,
    Late,
    Retry,
}

fn stream(mode: Mode) -> Vec<u64> {
    let mut sender = MediaSender::detached(
        SenderConfig {
            start_bps: 200_000,
            fps: if matches!(mode, Mode::Discounted) {
                5
            } else {
                30
            },
            profile: Profile::WIRELESS,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    sender.set_reports(true);
    sender.set_fec(Fec::Rs);
    let mut rates = vec![sender.rate_bps()];
    for step in 0..3u32 {
        let at = Time(
            u64::from(step)
                * if matches!(mode, Mode::Late) {
                    700_000
                } else {
                    100_000
                },
        );
        if matches!(mode, Mode::Discounted) {
            sender.on_feedback(
                at,
                &Feedback {
                    floor: step,
                    delivered: 1,
                    loss_permille: 0,
                    queue_delay_us: 50_000,
                    recv_bytes_per_s: 0,
                },
            );
            assert_eq!(sender.frame_budget_at(at).frame.after_profile_bytes, 2800);
            assert_eq!(sender.frame_budget_at(at).frame.bytes, 700);
        }
        let job = sender.start_frame(at, 50_000);
        sender.set_encode_time(0, matches!(mode, Mode::Hardware));
        let payload = EncodedFrame {
            payload: vec![0; 1612],
            key: false,
            qp: None,
        };
        let mut out = sender.finish_frame(at, &job, Some(payload), false).unwrap();
        assert_eq!(out.len(), 3);
        if matches!(mode, Mode::Retry) {
            out[2].kind = PacketKind::Retransmit;
        }
        let seq = step * 3;
        for (i, p) in (0u32..).zip(&out) {
            if matches!(mode, Mode::Split) {
                sender.observe_dispatch(std::slice::from_ref(p));
            } else if i == 0 {
                sender.observe_dispatch(&out);
            }
            sender.on_packet_sent(at.plus(u64::from(i)), seq + i, p);
        }
        let feedback = Feedback {
            floor: job.frame_id,
            delivered: 1,
            loss_permille: 0,
            queue_delay_us: 0,
            recv_bytes_per_s: 0,
        };
        let first = at.plus(10_000);
        let report = ArrivalReport {
            base_seq: seq,
            arrivals: vec![Some(first), Some(first.plus(6_000))],
        };
        let wire = encode_feedback_v2(&feedback, &[], Some(&report));
        let delivered = at.plus(if matches!(mode, Mode::Late) {
            550_000
        } else {
            60_000
        });
        sender.on_feedback_datagram(delivered, &wire).unwrap();
        let parity = match mode {
            Mode::Lost => None,
            Mode::Batched => Some(first.plus(6_000)),
            Mode::Normal
            | Mode::Replayed
            | Mode::Discounted
            | Mode::Split
            | Mode::Hardware
            | Mode::Late
            | Mode::Retry => Some(first.plus(21_000)),
        };
        let report = ArrivalReport {
            base_seq: seq + 2,
            arrivals: vec![parity],
        };
        let wire = encode_feedback_v2(&feedback, &[], Some(&report));
        for _ in 0..if matches!(mode, Mode::Replayed) { 3 } else { 1 } {
            sender.on_feedback_datagram(delivered, &wire).unwrap();
        }
        rates.push(sender.rate_bps());
        assert!(sender.take_probes().is_empty());
    }
    rates
}

#[test]
fn three_distinct_paid_batches_are_one_bounded_measurement() {
    let last = if cfg!(feature = "h264-passive-service") {
        210_000
    } else {
        140_000
    };
    for kind in [Mode::Normal, Mode::Replayed] {
        assert_eq!(stream(kind), [140_000, 140_000, 140_000, last]);
    }
}

#[test]
fn unrelated_incomplete_or_stale_batches_do_not_raise() {
    for kind in [
        Mode::Discounted,
        Mode::Hardware,
        Mode::Split,
        Mode::Lost,
        Mode::Batched,
        Mode::Late,
        Mode::Retry,
    ] {
        assert_eq!(stream(kind), [140_000; 4]);
    }
}
