use super::*;
use crate::video::Codec;

fn identity(frame: u32) -> Identity {
    Identity {
        frame,
        reference: frame,
        header: FrameHeader {
            codec: Codec::H264,
            key: true,
            width: 320,
            height: 240,
        },
    }
}
fn record(frame: u32) -> Record {
    Record::receive_done(
        identity(frame),
        DecodeResult::Picture,
        Some(0),
        Some(17),
        Some(40_001),
    )
}

#[test]
fn bounded_schema_preserves_unknown_zero_and_rejects_invalid_envelopes() -> Result<(), Error> {
    assert_eq!(DurationUs::measured(0).get(), Some(0));
    assert_eq!(DurationUs::measured(u64::MAX), DurationUs::UNKNOWN);
    assert_eq!(
        DurationUs::measured(u64::from(u32::MAX)),
        DurationUs::UNKNOWN
    );
    let id = identity(u32::MAX);
    let encoded = Record::Encoded {
        identity: id,
        service: DurationUs::measured(99),
        busy: DurationUs::measured(79),
        scale: DurationUs::measured(3),
        convert: DurationUs::measured(40),
        encode: DurationUs::measured(50),
        wait: DurationUs::UNKNOWN,
    };
    let done = record(u32::MAX);
    for r in [encoded, done] {
        assert_eq!(Record::decode(&r.encode())?, r);
    }
    let invalid = Record::receive_done(
        Identity {
            reference: 123,
            ..id
        },
        DecodeResult::Failed,
        None,
        None,
        None,
    );
    assert!(Record::decode(&invalid.encode()).is_err());
    assert!(Record::decode(&[0; MAX_RECORD + 1]).is_err());
    let env = Envelope {
        feedback: Some(vec![7; 1100]),
        record: done,
        report_age: DurationUs::measured(0),
    };
    let bytes = env
        .encode(1200)
        .ok_or(Error::Inconsistent("测试envelope放不下"))?;
    assert_eq!(Envelope::decode(&bytes)?, env);
    assert!(env.encode(bytes.len().saturating_sub(1)).is_none());
    assert!(Envelope::decode(
        bytes
            .get(..bytes.len().saturating_sub(1))
            .unwrap_or_default()
    )
    .is_err());
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(Envelope::decode(&trailing).is_err());
    let mut bad = bytes;
    if let Some(version) = bad.first_mut() {
        *version = 99;
    }
    assert!(Envelope::decode(&bad).is_err());
    Ok(())
}

#[test]
fn latest_duplicates_and_serial_boundaries_do_not_refresh_age() -> Result<(), Error> {
    let mut latest = Latest::default();
    let r = record(u32::MAX);
    assert!(latest.observe(Time::ZERO, r, DurationUs::measured(1))?);
    let first = latest.get();
    assert!(!latest.observe(Time(90), r, DurationUs::measured(91))?);
    assert_eq!(latest.get(), first);
    assert_eq!(latest.age_lower_bound(Time(100)), Some(101));
    let conflict = Record::receive_done(identity(u32::MAX), DecodeResult::Failed, None, None, None);
    assert!(latest
        .observe(Time(100), conflict, DurationUs::UNKNOWN)
        .is_err());
    assert!(latest.observe(Time(110), record(0), DurationUs::UNKNOWN)?);
    assert_eq!(latest.age_lower_bound(Time(111)), None);
    assert!(!latest.observe(Time(120), r, DurationUs::measured(0))?);
    assert!(!latest.observe(Time(120), record(0x8000_0000), DurationUs::measured(0))?);
    let encoded = Record::Encoded {
        identity: identity(1),
        service: DurationUs::UNKNOWN,
        busy: DurationUs::UNKNOWN,
        scale: DurationUs::UNKNOWN,
        convert: DurationUs::UNKNOWN,
        encode: DurationUs::UNKNOWN,
        wait: DurationUs::UNKNOWN,
    };
    assert!(latest
        .observe(Time(130), encoded, DurationUs::UNKNOWN)
        .is_err());
    assert_eq!(latest.get().map(|v| v.record), Some(record(0)));
    Ok(())
}

#[test]
fn outbox_send_failure_keeps_dirty_and_duplicate_cannot_rearm_or_retime() -> Result<(), Error> {
    let mut outbox = Outbox::default();
    outbox.offer(record(u32::MAX), Time::ZERO);
    assert!(outbox.dirty());
    let env = outbox
        .envelope(Time(50), Some(vec![1; 1100]))
        .ok_or(Error::Inconsistent("测试outbox为空"))?;
    assert!(env.encode(1100).is_none());
    assert!(outbox.dirty(), "MTU不足不能消费待提交快照");
    outbox.offer(record(u32::MAX), Time(40));
    assert_eq!(
        outbox.envelope(Time(50), None).map(|v| v.report_age),
        Some(DurationUs::measured(50))
    );
    outbox.submitted();
    outbox.offer(record(u32::MAX), Time(100));
    assert!(!outbox.dirty());
    outbox.offer(record(0x7fff_ffff), Time(100));
    assert!(!outbox.dirty(), "恰好半序号空间不接受");
    outbox.offer(record(0), Time(110));
    assert!(outbox.dirty());
    assert_eq!(
        outbox
            .envelope(Time(111), None)
            .map(|v| v.record.identity().frame),
        Some(0)
    );
    Ok(())
}

#[test]
fn identity_ring_requires_actual_submit_bounds_history_and_resets_per_session() {
    let mut ring = IdentityRing::default();
    let first = identity(u32::MAX);
    ring.register(first);
    assert!(ring.known_submitted(first).is_none());
    ring.submitted(first.frame, Time::ZERO);
    ring.submitted(first.frame, Time(100));
    assert_eq!(
        ring.known_submitted(first).and_then(|v| v.first_submit),
        Some(Time::ZERO)
    );
    ring.register(identity(0));
    ring.submitted(0, Time(110));
    ring.register(identity(0x8000_0000));
    ring.submitted(0x8000_0000, Time(120));
    assert!(ring.known_submitted(identity(0x8000_0000)).is_none());
    ring.cancel(0);
    assert!(ring.known_submitted(identity(0)).is_none());
    for frame in 1..=65 {
        ring.register(identity(frame));
        ring.submitted(frame, Time(u64::from(frame)));
    }
    assert!(ring.known_submitted(identity(1)).is_none());
    assert!(ring.known_submitted(identity(2)).is_some());
    assert!(ring
        .known_submitted(Identity {
            reference: 1,
            ..identity(2)
        })
        .is_none());
    assert!(IdentityRing::default()
        .known_submitted(identity(65))
        .is_none());
}

#[test]
fn legacy_feedback_vectors_and_cap_intersection_stay_explicit() {
    use crate::{
        adaptive::Feedback, cc::report::ArrivalReport, media::encode_feedback_v2, proto::Caps,
    };
    assert_eq!(
        Caps::ALL.common(Caps::H264.with(Caps::TRANSPORT_CC)).0 & Caps::STAGE_TIMING.0,
        0
    );
    let feedback = Feedback {
        floor: 7,
        delivered: 0b10101,
        queue_delay_us: 1234,
        loss_permille: 22,
        recv_bytes_per_s: 543210,
    };
    let report = ArrivalReport {
        base_seq: 17,
        arrivals: vec![Some(Time(0)), Some(Time(250)), None, Some(Time(750))],
    };
    let wrap = ArrivalReport {
        base_seq: u32::MAX,
        arrivals: vec![Some(Time(0)), None, Some(Time(250))],
    };
    // 与正式 red/green 已逐字相同的三个构造向量一致；不更新任何黄金或旧握手断言。
    let expected = [
        "0000000700000015000004d20016000849ea020000000800020000000900030100000011000000000000000000040b000204",
        "0000000700000015000004d20016000849ea0100000009000400",
        "0000000700000015000004d20016000849ea0001ffffffff00000000000000000003050002",
    ];
    let actual = [
        encode_feedback_v2(&feedback, &[(8, 2), (9, 3)], Some(&report)),
        encode_feedback_v2(&feedback, &[(9, 4)], None),
        encode_feedback_v2(&feedback, &[], Some(&wrap)),
    ];
    for (bytes, expected) in actual.iter().zip(expected) {
        let hex: String = bytes.iter().map(|v| format!("{v:02x}")).collect();
        assert_eq!(hex, expected);
    }
}

#[test]
fn keep_original_feedback_intact_and_count_only_extra_wire_bytes() -> Result<(), Error> {
    use crate::proto::HEADER_LEN;
    let mut out = Outbox::default();
    let network = Some(vec![9; 90]);
    let ordinary = out.prepare(Time(50), network.clone(), 90);
    assert_eq!(ordinary.network, network);
    assert!(ordinary.stage.is_none());
    assert_eq!(ordinary.added, 0);

    out.offer(record(1), Time(10));
    let merged = out.prepare(Time(50), network.clone(), 150);
    assert!(merged.network.is_none());
    let body = merged
        .stage
        .as_deref()
        .ok_or(Error::Inconsistent("未合并"))?;
    let len = body.len();
    assert_eq!(Envelope::decode(body)?.feedback, network);
    assert_eq!(merged.added, len - 90);
    assert!(out.dirty());
    let separate = out.prepare(Time(55), network.clone(), len - 1);
    assert_eq!(separate.network, network);
    let body = separate
        .stage
        .as_deref()
        .ok_or(Error::Inconsistent("未单发"))?;
    assert_eq!(separate.added, HEADER_LEN + body.len());
    let envelope = Envelope::decode(body)?;
    assert_eq!(envelope.feedback, None);
    assert_eq!(envelope.report_age.get(), Some(45));
    assert_eq!(envelope.record, record(1));

    let tiny = out.prepare(Time(56), network.clone(), 1);
    assert_eq!(tiny.network, network);
    assert!(tiny.stage.is_none());
    assert_eq!(tiny.added, 0);
    let retry = out.prepare(Time(60), None, body.len());
    assert_eq!(retry.added, separate.added);
    assert!(retry.stage.is_some());
    out.submitted();
    assert_eq!(out.prepare(Time(65), None, 150).added, 0);
    Ok(())
}

#[test]
fn high_rate_history_keeps_half_a_second_without_changing_legacy_limits() {
    for (fps, limit) in [
        (0, 64),
        (30, 64),
        (60, 64),
        (144, 73),
        (240, 121),
        (360, 181),
        (u32::MAX, 181),
    ] {
        let mut ring = IdentityRing::for_sender(fps);
        let start = u32::MAX - 8;
        for step in 0..limit {
            let frame = start.wrapping_add(step);
            ring.register(identity(frame));
            ring.submitted(frame, Time(u64::from(step)));
        }
        assert!(ring.known_submitted(identity(start)).is_some());
        ring.register(identity(start.wrapping_add(limit)));
        assert!(ring.known_submitted(identity(start)).is_none());
        assert!(ring
            .known_submitted(identity(start.wrapping_add(1)))
            .is_some());
        assert!(ring
            .known_submitted(identity(start.wrapping_add(limit)))
            .is_none());
    }
}

#[cfg(feature = "receiver-drain")]
#[test]
fn queued_work_requires_an_unbroken_submitted_chain() {
    let mut ring = IdentityRing::default();
    let delta = |frame: u32| {
        let mut id = identity(frame);
        id.header.key = false;
        id.reference = frame - 1;
        id
    };
    assert_eq!(ring.successors(delta(10)).0, 0);
    for i in 10..=13 {
        ring.register(delta(i));
        if i != 12 {
            ring.submitted(i, Time(u64::from(i)));
        }
    }
    assert_eq!(ring.successors(delta(10)).0, 1);
    ring.submitted(12, Time(15));
    assert_eq!(ring.successors(delta(10)).0, 3);
    ring.register(identity(14));
    ring.submitted(14, Time(17));
    assert_eq!(ring.successors(delta(10)).0, 3);
    ring.assembled(12);
    assert_eq!(ring.successors(delta(10)), (3, 0));
    ring.assembled(11);
    assert_eq!(ring.successors(delta(10)), (3, 2));
    ring.assembled(13);
    assert_eq!(ring.successors(delta(10)), (3, 3));
    ring.cancel(11);
    assert_eq!(ring.successors(delta(10)).0, 0);
}
