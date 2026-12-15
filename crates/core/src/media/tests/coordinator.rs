use super::activity::awaiting_receipt;
use super::*;
use crate::pacer::Pacer;

fn request(tx: &mut MediaSender, at: Time) -> Vec<Outgoing> {
    let ask = encode_feedback_v2(&Feedback::default(), &[(1, 0)], None);
    tx.on_feedback_datagram(at, &ask).unwrap()
}

#[test]
fn expired_approval_cannot_spend_tokens_or_block_a_fresh_request() {
    let mut tx = awaiting_receipt();
    let mut pacer = Pacer::new(Time::ZERO);
    let at = Time(70_000);
    let repair = request(&mut tx, at);
    assert_eq!(repair.len(), 1);
    FeedbackEffect::Network(repair).apply(&mut tx, &mut pacer);
    let due = at.plus(tx.cfg.deadline_us);
    let batch = tx.dispatch_ready(due, &mut pacer, true);
    assert!(batch.packets.is_empty());
    assert_eq!(batch.credit.ready, batch.credit.after);
    assert!(pacer.is_empty());
    assert_eq!(request(&mut tx, due).len(), 1);
}

#[test]
fn one_credit_cannot_be_promised_to_a_probe_a_repair_and_new_video() {
    let mut tx = awaiting_receipt();
    let mut pacer = Pacer::new(Time::ZERO);
    let probe = ProbeCluster {
        id: 5,
        target_bps: 1_000_000,
        packets: 512,
    };
    pacer.push_probe(probe);
    let at = Time(70_000);
    let budget = tx.send_budget(&pacer);
    assert_eq!(budget.available(), 0);
    assert!(budget.busy(1_000_000, 33_333));
    let repair = request(&mut tx, at);
    assert_eq!(repair.len(), 1);
    FeedbackEffect::Network(repair).apply(&mut tx, &mut pacer);
    assert_eq!(pacer.reserved().repair, 0);
    assert_eq!(request(&mut tx, at.plus(1)).len(), 1);
    assert_eq!(tx.submitted().probe, 0);
}

#[test]
fn packetizer_keeps_the_protection_price_from_the_encoding_job() {
    let mut tx = awaiting_receipt();
    let now = Time(70_000);
    let ack = Feedback {
        floor: 1,
        delivered: 1,
        ..Feedback::default()
    };
    tx.on_feedback_datagram(now, &encode_feedback_v2(&ack, &[], None))
        .unwrap();
    let job = tx.start_frame(now, 50_000);
    let ratio = tx.fec_permille();
    let loss = Feedback {
        loss_permille: 300,
        ..ack
    };
    tx.on_feedback_datagram(now.plus(1), &encode_feedback_v2(&loss, &[], None))
        .unwrap();
    assert!(tx.fec_permille() > ratio);
    let packed = tx
        .finish_frame(
            now.plus(2),
            &job,
            Some(closed_service_payload(4100, false, 24)),
            false,
        )
        .unwrap();
    let count = packed.iter().filter(|p| p.flags & FLAG_PARITY == 0).count();
    assert_eq!(
        packed.len() - count,
        crate::transport::rs_count(count, ratio)
    );
}

#[test]
fn frame_settlement_between_feedback_and_dispatch_drops_the_queued_packet() {
    let mut tx = awaiting_receipt();
    let mut pacer = Pacer::new(Time::ZERO);
    let now = Time(70_000);
    let approved = request(&mut tx, now);
    FeedbackEffect::Network(approved).apply(&mut tx, &mut pacer);
    let delivery = Feedback {
        floor: 1,
        delivered: 1,
        ..Feedback::default()
    };
    tx.on_feedback_datagram(now.plus(1), &encode_feedback_v2(&delivery, &[], None))
        .unwrap();
    assert!(tx
        .dispatch_ready(now.plus(2), &mut pacer, true)
        .packets
        .is_empty());
}

#[test]
fn probe_waits_as_a_whole_and_cannot_outlive_its_verdict() {
    for expired in [false, true] {
        let mut tx = awaiting_receipt();
        tx.set_idle_probe(true);
        let now = Time(2_000_000);
        tx.on_tick(now);
        assert_eq!(tx.stats().probes.idle_sent, 1);
        let mut pacer = Pacer::new(now);
        pacer.push_probe(ProbeCluster {
            id: 10,
            target_bps: 1_000_000,
            packets: 512,
        });
        assert!(tx.take_probes_for(&pacer).is_empty());
        if expired {
            tx.on_tick(now.plus(IDLE_PROBE_TIMEOUT_US));
        }
        let empty = Pacer::new(now);
        let train = tx.take_probes_for(&empty);
        assert_eq!(train.len(), usize::from(!expired));
        assert!(tx.take_probes_for(&empty).is_empty());
    }
}

#[test]
fn repair_precedes_queued_video_without_erasing_its_cost() {
    let mut tx = awaiting_receipt();
    let mut pacer = Pacer::new(Time::ZERO);
    let at = Time(70_000);
    let retry = request(&mut tx, at);
    let mut video = retry[0].clone();
    video.kind = PacketKind::Media;
    video.fragment = Some((1, 1));
    let bytes = video.body_bytes();
    let count = tx.send_budget(&pacer).limit / bytes + 1;
    pacer.push(vec![video; usize::try_from(count).unwrap()]);
    let before = tx.send_budget(&pacer);
    assert_eq!(before.available(), 0);
    FeedbackEffect::Network(retry).apply(&mut tx, &mut pacer);
    let after = tx.send_budget(&pacer);
    assert_eq!(after.reserved.repair, bytes);
    assert_eq!(after.committed(), before.committed() + bytes);
    assert_eq!(after.available(), 0);
    let batch = tx.dispatch_ready(at, &mut pacer, true);
    assert_eq!(batch.packets[0].kind, PacketKind::Retransmit);
}

#[test]
fn queued_repairs_cannot_borrow_from_each_other() {
    let mut slot = SendBudget {
        reserved: Traffic::default(),
        limit: 1000,
    };
    assert!(slot.reserve_repair(900));
    assert!(!slot.reserve_repair(101));
    assert!(slot.reserve_repair(100));
    assert!(!slot.reserve_repair(1));
    assert_eq!(slot.committed(), 1000);
}
