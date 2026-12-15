use super::*;
use crate::trace::network::{observe, Observer, Row};
use crate::trace::TraceId;
use std::{cell::RefCell, rc::Rc};

type AuditRow = (Option<u32>, Option<u32>, String);
#[derive(Default)]
struct Audit(RefCell<Vec<AuditRow>>);

impl Observer for Audit {
    fn clock(&self, _: Time) {}

    fn record(&self, row: Row<'_>) {
        if row.label == "repair.evidence" {
            self.0
                .borrow_mut()
                .push((row.keys.frame, row.keys.media, row.detail.to_owned()));
        }
    }
}

fn sender() -> (MediaSender, Vec<Outgoing>) {
    let mut tx = MediaSender::detached(cfg(), Codec::H264);
    tx.set_reports(true);
    tx.set_profile(Profile::WIRELESS);
    tx.set_fec(Fec::Rs);
    tx.observe_delivery();
    let job = tx.start_frame(Time::ZERO, 50_000);
    let packets = tx
        .finish_frame(
            Time::ZERO,
            &job,
            Some(ownership_key_payload(4100, (640, 360))),
            false,
        )
        .unwrap();
    (tx, packets)
}

fn request(base_seq: u32, arrivals: Vec<Option<Time>>, missing: &[(u32, u16)]) -> Vec<u8> {
    encode_feedback_v2(
        &Feedback::default(),
        missing,
        Some(&ArrivalReport { base_seq, arrivals }),
    )
}

#[test]
fn same_send_time_does_not_mean_same_evidence_and_a_retry_owns_its_packet_number() {
    let log = Rc::new(Audit::default());
    observe(TraceId(11), log.clone(), || {
        let (mut tx, packets) = sender();
        for (seq, packet) in (1195..).zip(packets.iter().take(3)) {
            tx.on_packet_sent(Time(1), seq, packet);
        }
        let first = request(1195, vec![None, Some(Time(22))], &[(1, 0), (1, 2)]);
        let retries = tx.on_feedback_datagram(Time(80_000), &first).unwrap();
        assert_eq!(retries.len(), 2);
        tx.on_packet_sent(Time(81_000), 1198, &retries[0]);
        let next = request(1197, vec![Some(Time(75_000))], &[(1, 0)]);
        let again = tx.on_feedback_datagram(Time(150_000), &next).unwrap();
        assert_eq!(again.len(), 1);
    });
    let rows = log.0.borrow();
    assert_eq!(rows.len(), 3, "每次审批都要能追溯到上一次交网");
    for ((frame, seq, detail), (id, state)) in
        rows.iter()
            .zip([(1195, "Gap"), (1197, "Ahead"), (1198, "Ahead")])
    {
        assert_eq!((*frame, *seq), (Some(1), Some(id)));
        assert!(detail.contains(&format!("coverage={state}")), "{detail}");
    }
    assert!(rows[2].2.contains("kind=Retransmit"));
}

#[test]
fn old_report_cannot_mark_a_retry_and_parity_only_advances_the_frontier() {
    let log = Rc::new(Audit::default());
    observe(TraceId(1), log.clone(), || {
        let (mut tx, packets) = sender();
        let parity = packets.iter().find(|p| p.flags & FLAG_PARITY != 0).unwrap();
        let id = (1, 0);
        tx.on_packet_sent(Time(1), u32::MAX, &packets[0]);
        let missing = encode_feedback_v2(&Feedback::default(), &[id], None);
        let rtx = tx.on_feedback_datagram(Time(80_000), &missing).unwrap();
        tx.on_packet_sent(Time(81_000), 0, &rtx[0]);
        tx.on_packet_sent(Time(82_000), 1, parity);
        for (now, seq, stamp) in [
            (83_000, 1, Some(Time(32))),
            (84_000, u32::MAX, None),
            (85_000, 0, Some(Time(75))),
            (86_000, 0, None),
        ] {
            let wire = request(seq, vec![stamp], &[id]);
            assert!(tx
                .on_feedback_datagram(Time(now), &wire)
                .unwrap()
                .is_empty());
        }
    });
    let records = log.0.borrow();
    assert_eq!(records.len(), 5);
    assert!(records[0].2.contains("coverage=BeforeFirst"));
    for record in records.iter().skip(1) {
        assert_eq!(record.1, Some(0));
        assert!(record.2.contains("high=Some(1)"));
    }
    for record in &records[1..3] {
        assert!(record.2.contains("coverage=Unreported"));
    }
    for record in &records[3..] {
        assert!(record.2.contains("coverage=Received"));
        assert!(record.2.contains("reported_us=Some(85000)"));
    }
}

#[test]
fn rejected_feedback_and_retired_packets_cannot_create_attempts() {
    let (mut tx, packets) = sender();
    let id = (1, 0);
    tx.on_packet_sent(Time(100), 5, &packets[0]);
    let report = request(5, vec![Some(Time(500))], &[]);
    let truncated = report.get(..report.len() - 1).unwrap();
    assert!(tx.on_feedback_datagram(Time(60_000), truncated).is_err());
    assert_eq!(tx.network.evidence(id).unwrap().high, None);
    let ack = encode_feedback_v2(
        &Feedback {
            floor: 1,
            ..Feedback::default()
        },
        &[],
        None,
    );
    tx.on_feedback_datagram(Time(70_000), &ack).unwrap();
    let _job = tx.start_frame(Time(90_000), 50_000);
    assert!(tx.network.evidence(id).is_none());
    tx.on_packet_sent(Time(91_000), 6, &packets[0]);
    assert!(tx
        .on_feedback_datagram(Time(92_000), &report)
        .unwrap()
        .is_empty());
    assert!(tx.network.evidence(id).is_none());
}
