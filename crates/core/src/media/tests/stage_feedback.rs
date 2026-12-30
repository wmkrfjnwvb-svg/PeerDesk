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
            effect: FeedbackEffect::StageOnly,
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
    assert_eq!(result.effect, FeedbackEffect::Network(expected));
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
            .effect
            .network()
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
                effect: FeedbackEffect::Network(expected),
                stage: StageDisposition::Absent
            }
        );
        assert_eq!(
            (routed.rate_bps(), routed.stats(), routed.in_flight()),
            (original.rate_bps(), original.stats(), original.in_flight())
        );
    }
}

#[test]
fn last_decode_never_projects_an_ack_or_an_old_session_onto_a_new_frame() -> Result<(), Error> {
    use stage::receipt::{Age, LastDecode};
    let mut fresh = MediaSender::new(cfg(), Box::new(TileEncoder::new()));
    assert_eq!(fresh.last_decode(Time::ZERO), LastDecode::NotNegotiated);
    fresh.enable_stage_timing();
    assert_eq!(fresh.last_decode(Time::ZERO), LastDecode::NoFrame);

    let (mut tx, mut rx, _, id) = endpoints();
    let mut latest = Latest::default();
    let ack = rx.feedback_datagram(Time(30_000));
    tx.on_control_feedback(Time(40_000), 0, &ack, &mut latest)?;
    assert!(!tx.key_pending());
    assert_eq!(
        tx.last_decode(Time(40_000)),
        LastDecode::NoReport {
            identity: id,
            other: None
        }
    );

    let body = envelope(None, done(id));
    tx.on_control_feedback(Time(60_000), stage::CONTROL_FLAG, &body, &mut latest)?;
    let before = (tx.stats(), tx.rate_bps(), tx.in_flight(), latest.get());
    let age = Age {
        since_received_us: 40_000,
        since_publish_us: Some(100_000),
    };
    assert_eq!(age.within(39_999), Some(false));
    assert_eq!(age.within(40_000), None);
    assert_eq!(age.within(100_000), Some(true));
    let expected = LastDecode::Reported {
        identity: id,
        result: DecodeResult::Picture,
        age: Some(age),
    };
    assert_eq!(tx.last_decode(Time(100_000)), expected);
    assert_eq!(
        before,
        (tx.stats(), tx.rate_bps(), tx.in_flight(), latest.get())
    );
    tx.on_control_feedback(Time(90_000), stage::CONTROL_FLAG, &body, &mut latest)?;
    assert_eq!(
        tx.last_decode(Time(100_000)),
        expected,
        "重复报告不得让结果变新"
    );

    let (other, _, _, same_id) = endpoints();
    assert_eq!(same_id, id, "重连时可能重用帧号、尺寸和参考身份");
    assert_eq!(
        other.last_decode(Time(100_000)),
        LastDecode::NoReport {
            identity: id,
            other: None
        }
    );

    let packets = tx.on_frame(Time(110_000), &Screen::new(64, 64, 9), true, 50_000)?;
    let LastDecode::NotSubmitted(next) = tx.last_decode(Time(111_000)) else {
        return Err(Error::Inconsistent("发布到队列不等于已交网"));
    };
    let first = packets.first().ok_or(Error::Inconsistent("需要真实分片"))?;
    tx.on_packet_sent(Time(120_000), 2000, first);
    assert_eq!(
        tx.last_decode(Time(130_000)),
        LastDecode::NoReport {
            identity: next,
            other: Some(id)
        }
    );
    tx.apply_settlement(
        Time(140_000),
        Settlement {
            id: next.frame,
            result: Outcome::Abandoned,
        },
    );
    assert_eq!(
        tx.last_decode(Time(140_000)),
        LastDecode::UnknownIdentity(next.frame)
    );
    Ok(())
}

#[test]
fn last_decode_reports_only_explicit_outcomes_and_keeps_missing_time_unknown() -> Result<(), Error>
{
    use stage::receipt::{Age, LastDecode};
    for outcome in [DecodeResult::Failed, DecodeResult::NoPicture] {
        let (mut tx, mut rx, _, id) = endpoints();
        let mut latest = Latest::default();
        let body = envelope(
            Some(rx.feedback_datagram(Time(30_000))),
            Record::receive_done(id, outcome, None, None, None),
        );
        tx.on_control_feedback(Time(60_000), stage::CONTROL_FLAG, &body, &mut latest)?;
        assert_eq!(
            tx.last_decode(Time(59_999)),
            LastDecode::Reported {
                identity: id,
                result: outcome,
                age: None,
            }
        );
        // 原媒体包可在确认后释放。不能据此补造发布时间。
        let job = tx.start_frame(Time(70_000), 50_000);
        tx.finish_frame(Time(71_000), &job, None, false)?;
        assert!(tx.recent.is_empty());
        let age = Age {
            since_received_us: 20_000,
            since_publish_us: None,
        };
        assert_eq!(
            tx.last_decode(Time(80_000)),
            LastDecode::Reported {
                identity: id,
                result: outcome,
                age: Some(age),
            }
        );
        assert_eq!(age.within(20_000), None);
        assert_eq!(age.within(19_999), Some(false));
    }
    Ok(())
}

#[test]
fn real_pending_frames_use_only_fresh_distinct_decoder_reports() {
    let mut tx = MediaSender::detached(SenderConfig { fps: 60, ..cfg() }, Codec::H264);
    tx.enable_stage_timing();
    tx.set_reports(true);
    let mut latest = Latest::default();
    let mut records = Vec::new();
    for frame in 1..=7u32 {
        let at = Time(u64::from(frame) * 17_000);
        let identity = Identity {
            frame,
            reference: 1,
            header: FrameHeader {
                codec: Codec::H264,
                width: 1280,
                height: 720,
                key: frame == 1,
            },
        };
        let ring = tx.stage_identities.as_mut().unwrap();
        ring.register(identity);
        ring.submitted(frame, at);
        records.push(envelope(
            None,
            Record::receive_done(
                identity,
                DecodeResult::Picture,
                Some(500),
                Some(36_000),
                Some(21_000),
            ),
        ));
    }
    tx.last_frame = 7;
    tx.sent_start = Some(Time(119_000));
    let rate = tx.rate_bps();
    for t in [120_000, 122_000] {
        tx.on_control_feedback(Time(t), stage::CONTROL_FLAG, &records[0], &mut latest)
            .unwrap();
        assert!(tx.decode_retry_at(Time(t)).is_none());
    }
    tx.on_control_feedback(Time(136_000), stage::CONTROL_FLAG, &records[1], &mut latest)
        .unwrap();
    assert!(
        tx.decoder_work(Time(136_000)).is_none(),
        "旧帧不能替最新帧作预算证明"
    );
    assert!(!tx.due(Time(136_000)));
    let retry = tx.decode_retry_at(Time(136_000)).unwrap();
    assert!(retry <= Time(169_000) && tx.due(retry));
    assert_eq!(tx.rate_bps(), rate);
    tx.delivery_path_changed(Time(137_000));
    assert!(tx.due(Time(137_000)));
}

#[test]
fn mixed_video_and_tiles_preserve_bundled_feedback() {
    let mut tx = MediaSender::detached(cfg(), Codec::H264);
    tx.enable_stage_timing();
    let mut latest = Latest::default();
    for (frame, codec, key, expected) in [
        (1, Codec::H264, true, 1),
        (2, Codec::H264, false, 1),
        (3, Codec::Tile, false, 3),
        (4, Codec::H264, true, 4),
    ] {
        let now = Time(u64::from(frame) * 100_000);
        let job = tx.start_frame(now, 40_000);
        let header = FrameHeader {
            width: 64,
            height: 64,
            codec,
            key,
        };
        let image = EncodedFrame {
            payload: header.frame(&[1, 2, 3]),
            key,
            qp: None,
        };
        let packets = tx.finish_frame(now, &job, Some(image), false).unwrap();
        let packet = packets.first().unwrap();
        tx.on_packet_sent(now, frame, packet);
        let wire = VideoHeader::decode(&mut Reader::new(&packet.body)).unwrap();
        let identity = Identity {
            frame: wire.frame_id,
            reference: wire.ref_frame,
            header,
        };
        let feedback = Feedback {
            floor: frame,
            delivered: 1,
            ..Default::default()
        };
        let body = envelope(
            Some(encode_feedback(&feedback, &Extension::default(), &[])),
            done(identity),
        );
        let report = tx
            .on_control_feedback(now.plus(50_000), stage::CONTROL_FLAG, &body, &mut latest)
            .unwrap();
        assert_eq!(report.stage, StageDisposition::Accepted);
        assert_eq!(wire.ref_frame, expected);
        assert!(tx.oldest_unacked().is_none());
    }
    tx.expire_unacked(Time(5_000_000));
    assert!(!tx.frame_demand(false).loss_notice);
}
