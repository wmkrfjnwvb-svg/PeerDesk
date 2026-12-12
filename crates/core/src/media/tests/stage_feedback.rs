use super::*;
use crate::stage_feedback::{
    self as stage, DecodeResult, DurationUs, Envelope, Identity, Latest, Record,
};

fn endpoints() -> (MediaSender, MediaReceiver, Vec<Outgoing>, Identity) {
    let mut tx = MediaSender::new(
        SenderConfig {
            start_bps: 20_000_000,
            max_bps: 20_000_000,
            ..cfg()
        },
        Box::new(TileEncoder::new()),
    );
    tx.enable_stage_timing();
    tx.set_reports(true);
    let mut rx = MediaReceiver::detached(Time::ZERO, 1_000_000);
    rx.set_reports(true);
    let mut screen = Screen::new(64, 64, 0);
    for x in 0..64u16 {
        for y in 0..64u16 {
            screen.fill(x, y, 1, 1, u32::from(x) * 193 + u32::from(y) * 65_537);
        }
    }
    let packets: Vec<_> = tx
        .on_frame(Time::ZERO, &screen, true, 50_000)
        .unwrap()
        .into_iter()
        .filter(|p| p.flags & FLAG_PARITY == 0)
        .collect();
    assert!(packets.len() > 1, "真实分片/重传fixture必须跨多个data包");
    let mut job = None;
    for (i, p) in packets.iter().enumerate() {
        tx.on_packet_sent(Time::ZERO, u32::try_from(i).unwrap(), p);
        for j in rx
            .on_datagram_deferred(
                Time(10_000),
                Time::ZERO,
                u32::try_from(i).unwrap(),
                p.flags,
                &p.body,
            )
            .unwrap()
        {
            job = Some(j);
        }
    }
    let j = job.unwrap();
    assert!(j.header.key);
    let id = Identity {
        frame: j.frame_id,
        reference: j.ref_frame,
        header: j.header,
    };
    (tx, rx, packets, id)
}
fn done(id: Identity) -> Record {
    Record::receive_done(
        id,
        DecodeResult::Picture,
        Some(10_000),
        Some(7),
        Some(40_001),
    )
}
fn envelope(feedback: Option<Vec<u8>>, record: Record) -> Vec<u8> {
    Envelope {
        feedback,
        record,
        report_age: DurationUs::measured(3),
    }
    .encode(65_535)
    .unwrap()
}

#[test]
fn stage_route_is_authorized_once_and_does_not_consume_network_or_retime_duplicate() {
    let (mut tx, _, _, id) = endpoints();
    assert!(tx.stage_identity(id).is_some());
    tx.enable_stage_timing();
    assert!(
        tx.stage_identity(id).is_some(),
        "重复配置不能清掉实际提交身份"
    );
    let mut latest = Latest::default();
    let body = envelope(None, done(id));
    let before = (
        tx.rate_bps(),
        tx.stats(),
        tx.in_flight(),
        tx.last_observation(),
    );
    let result = tx
        .on_control_feedback(Time(60_000), stage::CONTROL_FLAG, &body, &mut latest)
        .unwrap();
    assert_eq!(
        result,
        ControlFeedback {
            network: None,
            stage: StageDisposition::Accepted
        }
    );
    assert_eq!(
        before,
        (
            tx.rate_bps(),
            tx.stats(),
            tx.in_flight(),
            tx.last_observation()
        )
    );
    let first = latest.get();
    assert_eq!(
        tx.on_control_feedback(Time(70_000), stage::CONTROL_FLAG, &body, &mut latest)
            .unwrap()
            .stage,
        StageDisposition::Ignored
    );
    assert_eq!(latest.get(), first);
    let mut unnegotiated = MediaSender::new(cfg(), Box::new(TileEncoder::new()));
    assert!(unnegotiated
        .on_control_feedback(Time(1), stage::CONTROL_FLAG, &body, &mut Latest::default())
        .is_err());
    assert!(tx
        .on_control_feedback(Time(80_000), stage::CONTROL_FLAG | 1, &body, &mut latest)
        .is_err());
    assert!(tx
        .on_control_feedback(Time(80_000), stage::CONTROL_FLAG, &[1], &mut latest)
        .is_err());
    let unknown = done(Identity {
        frame: id.frame + 1,
        reference: id.frame + 1,
        ..id
    });
    assert_eq!(
        tx.on_control_feedback(
            Time(80_000),
            stage::CONTROL_FLAG,
            &envelope(None, unknown),
            &mut latest
        )
        .unwrap()
        .stage,
        StageDisposition::Ignored
    );
    assert_eq!(latest.get(), first);
}

#[test]
fn combined_control_consumes_real_assembly_ack_like_the_original_route() {
    let (mut combined, mut rx, _, id) = endpoints();
    let (mut original, _, _, _) = endpoints();
    assert!(combined.key_pending() && original.key_pending());
    let feedback = rx.feedback_datagram(Time(30_000));
    let (parsed, _, _) = decode_feedback_v2(&feedback).unwrap();
    assert!(parsed.delivered != 0, "真实Receiver重组后生成交付位");
    let expected = original
        .on_feedback_datagram(Time(40_000), &feedback)
        .unwrap();
    let result = combined
        .on_control_feedback(
            Time(40_000),
            stage::CONTROL_FLAG,
            &envelope(Some(feedback), done(id)),
            &mut Latest::default(),
        )
        .unwrap();
    assert_eq!(result.stage, StageDisposition::Accepted);
    assert_eq!(result.network, Some(expected));
    assert!(!combined.key_pending() && !original.key_pending());
    assert_eq!(
        (combined.rate_bps(), combined.stats(), combined.in_flight()),
        (original.rate_bps(), original.stats(), original.in_flight())
    );
}

#[test]
fn rejected_stage_keeps_real_nack_outgoing_and_invalid_network_never_commits_stage() {
    let (mut tx, _, packets, id) = endpoints();
    let mut partial = MediaReceiver::detached(Time::ZERO, 1_000_000);
    partial.set_reports(true);
    for (i, p) in packets.iter().enumerate().filter(|(i, _)| *i != 1) {
        assert!(partial
            .on_datagram_deferred(
                Time(10_000),
                Time::ZERO,
                u32::try_from(i).unwrap(),
                p.flags,
                &p.body
            )
            .unwrap()
            .is_empty());
    }
    let feedback = partial.feedback_datagram(Time(100_000));
    let (_, nacks, _) = decode_feedback_v2(&feedback).unwrap();
    assert!(nacks.contains(&(id.frame, 1)), "真实缺片需要反馈重传请求");
    let mut latest = Latest::default();
    assert!(latest
        .observe(Time(50_000), done(id), DurationUs::measured(1))
        .unwrap());
    let first = latest.get();
    let conflict = Record::receive_done(id, DecodeResult::Failed, None, None, None);
    let result = tx
        .on_control_feedback(
            Time(110_000),
            stage::CONTROL_FLAG,
            &envelope(Some(feedback), conflict),
            &mut latest,
        )
        .unwrap();
    assert_eq!(result.stage, StageDisposition::Rejected);
    assert!(
        result
            .network
            .unwrap()
            .iter()
            .any(|o| o.kind == PacketKind::Retransmit && o.fragment == Some((id.frame, 1))),
        "拒绝阶段仍返回真实重传给节奏器"
    );
    assert_eq!(latest.get(), first);
    let mut empty = Latest::default();
    assert!(tx
        .on_control_feedback(
            Time(120_000),
            stage::CONTROL_FLAG,
            &envelope(Some(vec![0]), done(id)),
            &mut empty
        )
        .is_err());
    assert!(empty.get().is_none());
}

#[test]
fn unwrapped_control_is_exactly_the_original_legacy_and_report_parser() {
    for reports in [false, true] {
        let (mut routed, mut rx, _, _) = endpoints();
        let (mut original, _, _, _) = endpoints();
        routed.set_reports(reports);
        original.set_reports(reports);
        rx.set_reports(reports);
        let body = rx.feedback_datagram(Time(30_000));
        let expected = original.on_feedback_datagram(Time(40_000), &body).unwrap();
        let result = routed
            .on_control_feedback(Time(40_000), 0, &body, &mut Latest::default())
            .unwrap();
        assert_eq!(
            result,
            ControlFeedback {
                network: Some(expected),
                stage: StageDisposition::Absent
            }
        );
        assert_eq!(
            (routed.rate_bps(), routed.stats(), routed.in_flight()),
            (original.rate_bps(), original.stats(), original.in_flight())
        );
    }
}

#[cfg(feature = "receiver-budget")]
mod receiver_budget;
