use super::*;

fn sender() -> MediaSender {
    let mut tx = MediaSender::detached(
        SenderConfig {
            fps: 120,
            policy: ContentPolicy::FIXED_TARGET,
            ..cfg()
        },
        Codec::H264,
    );
    tx.enable_stage_timing();
    tx.set_reports(true);
    tx
}

fn submit(tx: &mut MediaSender, now: Time, width: u16, key: bool) -> Identity {
    let job = tx.start_frame(now, 4_000);
    let header = FrameHeader {
        codec: Codec::H264,
        key,
        width,
        height: 720,
    };
    let encoded = EncodedFrame {
        payload: header.frame(&[1]),
        key,
        qp: None,
    };
    let packets = tx.finish_frame(now, &job, Some(encoded), false).unwrap();
    tx.on_packet_sent(now, job.frame_id, &packets[0]);
    Identity {
        frame: job.frame_id,
        reference: if key { job.frame_id } else { job.frame_id - 1 },
        header,
    }
}

fn report(
    tx: &mut MediaSender,
    latest: &mut Latest,
    now: Time,
    record: Record,
) -> StageDisposition {
    let before = (tx.rate_bps(), tx.last_observation(), tx.in_flight());
    let result = tx
        .on_control_feedback(now, stage::CONTROL_FLAG, &envelope(None, record), latest)
        .unwrap();
    assert_eq!(result.network, None);
    assert_eq!(
        before,
        (tx.rate_bps(), tx.last_observation(), tx.in_flight())
    );
    result.stage
}

fn picture(id: Identity, queue: u64, service: u64) -> Record {
    Record::receive_done(
        id,
        DecodeResult::Picture,
        Some(0),
        Some(queue),
        Some(service),
    )
}

#[test]
fn a_serial_decoder_keeps_finishing_pictures_without_unbounded_queue_growth() {
    // 每 8334 µs 有新画面，组帧独立确认。解码串行，完成报告经反向链路送回。
    let mut tx = sender();
    let mut latest = Latest::default();
    let mut pending = VecDeque::new();
    let mut finished = Time::ZERO;
    let mut pictures = 0;
    let mut last_wait = 0;
    for tick in 0..240 {
        let now = Time(tick * 8_334);
        while pending.front().is_some_and(|(at, _)| *at <= now) {
            let (at, record) = pending.pop_front().unwrap();
            pictures += 1;
            report(&mut tx, &mut latest, at, record);
        }
        if tx.frame_gate(now, true, false) {
            let id = submit(&mut tx, now, 1280, tick == 0);
            tx.acknowledge(
                now,
                &Feedback {
                    floor: id.frame,
                    delivered: 1,
                    queue_delay_us: 0,
                    loss_permille: 0,
                    recv_bytes_per_s: 0,
                },
            );
            let arrived = now.plus(2_000);
            last_wait = finished.since(arrived);
            finished = finished.max(arrived).plus(20_000);
            pending.push_back((finished.plus(2_000), picture(id, last_wait, 20_000)));
        }
    }
    assert_eq!(pictures, 99, "接收端不能靠少解出画面来缩短队列");
    assert!(
        last_wait < 100_000,
        "排队 {last_wait} µs，发出 {} 帧",
        tx.stats().frames
    );
    assert_eq!(tx.fps(), 50);
    assert_eq!(
        tx.take_timed_events()
            .into_iter()
            .filter(|(_, note)| note.contains("解码积压"))
            .count(),
        1
    );
}

// 先提交一批 120 fps 的帧，再依次送达完成报告。前一帧的排队不会阻塞发送方。
fn burst() -> (MediaSender, Latest, [Identity; 7]) {
    let mut tx = sender();
    let ids = std::array::from_fn(|i| {
        submit(
            &mut tx,
            Time(u64::try_from(i).unwrap() * 8_334),
            1280,
            i == 0,
        )
    });
    (tx, Latest::default(), ids)
}

fn overloaded() -> (MediaSender, Latest, [Identity; 7]) {
    let (mut tx, mut latest, ids) = burst();
    for (index, id) in ids.iter().take(4).enumerate() {
        let n = u64::try_from(index).unwrap();
        let record = picture(*id, n * 11_666, 20_000);
        assert_eq!(
            report(&mut tx, &mut latest, Time(60_000 + n * 20_000), record),
            StageDisposition::Accepted
        );
        assert_eq!(tx.fps(), if n < 3 { 120 } else { 50 });
    }
    (tx, latest, ids)
}

#[test]
fn recovery_preserves_viewer_cap_and_old_or_duplicate_feedback_cannot_renew_it() {
    use crate::view_fps::ViewFps;
    let (mut tx, mut latest, ids) = overloaded();
    tx.set_view_fps(ViewFps::Fps30);
    assert_eq!(tx.fps(), 30);
    for (i, id) in ids[4..].iter().enumerate() {
        report(
            &mut tx,
            &mut latest,
            Time(124_000 + 4_000 * u64::try_from(i).unwrap()),
            picture(*id, 0, 4_000),
        );
    }
    assert_eq!(tx.fps(), 30);
    tx.set_view_fps(ViewFps::Adaptive);
    assert_eq!(tx.fps(), 120);

    let (mut tx, mut latest, ids) = overloaded();
    for i in [2, 3] {
        assert_eq!(
            report(
                &mut tx,
                &mut latest,
                Time(350_000),
                picture(ids[i], u64::try_from(i).unwrap() * 11_666, 20_000)
            ),
            StageDisposition::Ignored
        );
    }
    tx.on_tick(Time(380_000));
    assert!(tx
        .take_timed_events()
        .iter()
        .any(|(at, note)| *at == Time(380_000) && note.contains("解码反馈过期")));
    assert_eq!(tx.fps(), 120);
}

#[test]
fn size_change_resets_immediately_and_late_old_resolution_cannot_restart_it() {
    let (mut tx, mut latest, ids) = overloaded();
    submit(&mut tx, Time(130_000), 640, true);
    assert_eq!(tx.fps(), 120);
    submit(&mut tx, Time(140_000), 1280, true);
    for (i, id) in ids.iter().enumerate().skip(4) {
        let n = u64::try_from(i).unwrap();
        assert_eq!(
            report(
                &mut tx,
                &mut latest,
                Time(150_000 + 20_000 * n),
                picture(*id, n * 11_666, 20_000)
            ),
            StageDisposition::Accepted
        );
    }
    assert_eq!(tx.fps(), 120);
}

#[test]
fn no_budget_from_a_slow_keyframe_alone_or_slow_service_without_backlog() {
    for (service, queue) in [(4_000, 40_000), (20_000, 0)] {
        let (mut tx, mut latest, ids) = burst();
        for (i, id) in ids.into_iter().enumerate() {
            let n = u64::try_from(i).unwrap();
            let record = if i == 0 {
                picture(id, 0, 80_000)
            } else {
                picture(id, queue, service)
            };
            report(&mut tx, &mut latest, Time(90_000 + 20_000 * n), record);
            assert_eq!(tx.fps(), 120);
        }
    }
}

#[test]
fn stale_missing_and_failed_samples_are_not_decoder_capacity() {
    let fresh = DurationUs::measured(0);
    let ok = DecodeResult::Picture;
    let slow = Some(20_000);
    for (age, delay, outcome, queue, service) in [
        (DurationUs::UNKNOWN, 0, ok, true, slow),
        (DurationUs::measured(280_000), 280_000, ok, true, slow),
        (fresh, 500_000, ok, true, slow),
        (fresh, 0, ok, false, slow),
        (fresh, 0, ok, true, None),
        (fresh, 0, DecodeResult::Failed, true, slow),
        (fresh, 0, DecodeResult::NoPicture, true, slow),
    ] {
        let (mut tx, mut latest, ids) = burst();
        for (i, id) in ids.into_iter().enumerate() {
            let n = u64::try_from(i).unwrap();
            let packet = Envelope {
                record: Record::receive_done(
                    id,
                    outcome,
                    None,
                    queue.then_some(n * 11_666),
                    service,
                ),
                feedback: None,
                report_age: age,
            };
            let now = Time(60_000 + n * 20_000 + delay);
            let result = tx
                .on_control_feedback(
                    now,
                    stage::CONTROL_FLAG,
                    &packet.encode(4096).unwrap(),
                    &mut latest,
                )
                .unwrap();
            assert_eq!(result.stage, StageDisposition::Accepted);
            assert_eq!(tx.fps(), 120);
        }
    }
}

#[test]
fn recovering_service_and_draining_backlog_do_not_lock_the_previous_rate() {
    let (mut tx, mut latest, ids) = overloaded();
    for (i, id) in ids.iter().skip(4).enumerate() {
        let n = u64::try_from(i).unwrap();
        report(
            &mut tx,
            &mut latest,
            Time(136_000 + 16_000 * n),
            picture(*id, 30_000 - n * 6_000, 16_000),
        );
        assert_eq!(tx.fps(), if n == 0 { 50 } else { 62 });
    }

    let (mut tx, mut latest, ids) = burst();
    for (i, id) in ids.into_iter().enumerate() {
        let n = u64::try_from(i).unwrap();
        report(
            &mut tx,
            &mut latest,
            Time(100_000 + n * 20_000),
            picture(id, 60_000 - n * 5_000, 20_000),
        );
        assert_eq!(tx.fps(), 120);
    }
}

#[test]
fn interrupted_samples_cannot_keep_a_previous_limit_alive() {
    let (mut tx, mut latest, ids) = overloaded();
    let missing = Record::receive_done(ids[4], DecodeResult::Picture, None, None, Some(20_000));
    report(&mut tx, &mut latest, Time(200_000), missing);
    report(
        &mut tx,
        &mut latest,
        Time(300_000),
        picture(ids[5], 0, 4_000),
    );
    tx.on_tick(Time(380_000));
    assert_eq!(tx.fps(), 120);
}

#[test]
fn unsubmitted_and_conflicting_samples_do_not_complete_an_overload_trend() {
    let (mut tx, mut latest, ids) = burst();
    for (i, id) in ids.iter().enumerate().take(3).skip(1) {
        let n = u64::try_from(i).unwrap();
        report(
            &mut tx,
            &mut latest,
            Time(60_000 + 20_000 * n),
            picture(*id, n * 11_666, 20_000),
        );
    }
    assert_eq!(
        report(
            &mut tx,
            &mut latest,
            Time(110_000),
            picture(ids[2], 30_000, 20_000)
        ),
        StageDisposition::Rejected
    );
    let forged = Identity {
        reference: 0,
        ..ids[3]
    };
    assert_eq!(
        report(
            &mut tx,
            &mut latest,
            Time(119_000),
            picture(forged, 35_000, 20_000)
        ),
        StageDisposition::Ignored
    );
    assert_eq!(tx.fps(), 120);
    assert_eq!(
        report(
            &mut tx,
            &mut latest,
            Time(120_000),
            picture(ids[3], 35_000, 20_000)
        ),
        StageDisposition::Accepted
    );
    assert_eq!(tx.fps(), 50);
}

#[cfg(feature = "receiver-drain")]
#[test]
fn decoder_backlog_releases_before_it_starves_and_expires_after_silence() {
    // 第 4 帧在 25002 µs 提交，排队 34998 µs；后续 12 帧已提交。
    // 预计到第 16 帧完成还需要 13 拍。预留一拍避免空闲，300000 µs 恢复提交。
    let mut tx = sender();
    let ids: [Identity; 16] = std::array::from_fn(|i| {
        submit(
            &mut tx,
            Time(u64::try_from(i).unwrap() * 8_334),
            1280,
            i == 0,
        )
    });
    tx.acknowledge(
        Time(127_000),
        &Feedback {
            floor: ids[15].frame,
            delivered: 65535,
            queue_delay_us: 0,
            loss_permille: 0,
            recv_bytes_per_s: 0,
        },
    );
    let mut latest = Latest::default();
    for (index, &id) in ids.iter().take(4).enumerate() {
        let n = u64::try_from(index).unwrap();
        let record = picture(id, n * 11_666, 20_000);
        report(&mut tx, &mut latest, Time(130_000 + n * 20_000), record);
    }
    assert_eq!(tx.fps(), 50);
    assert!(!tx.due(Time(299_999)));
    assert!(tx.due(Time(300_000)));
    tx.on_tick(Time(450_000));
    assert!(tx.due(Time(450_000)));
    assert_eq!(tx.fps(), 120);
}

#[cfg(feature = "receiver-fresh")]
#[test]
fn recent_decodes_do_not_expire_just_because_the_queued_frames_are_old() {
    // 先在半秒内形成连续的 20 ms 解码，之后旧任务仍在逐帧完成。
    // 发送到报告历时超过 500 ms 的部分都是接收端真实排队。
    let mut tx = sender();
    let mut latest = Latest::default();
    let ids: [Identity; 36] = std::array::from_fn(|i| {
        submit(
            &mut tx,
            Time(u64::try_from(i).unwrap() * 8_334),
            1280,
            i == 0,
        )
    });
    for (index, id) in ids.into_iter().enumerate() {
        let n = u64::try_from(index).unwrap();
        let now = Time(300_000 + n * 20_000);
        let record = picture(id, n * 11_666, 20_000);
        report(&mut tx, &mut latest, now, record);
        if index >= 3 {
            assert_eq!(tx.fps(), 50, "frame {index}, now {now:?}");
        }
    }
    tx.on_tick(Time(1_260_000));
    assert_eq!(tx.fps(), 120);
}

#[cfg(feature = "receiver-fresh")]
#[test]
fn only_a_live_budget_can_distinguish_local_queue_from_late_feedback() {
    let (mut tx, mut latest, ids) = overloaded();
    tx.on_tick(Time(390_000));
    for (offset, id) in ids.into_iter().skip(4).enumerate() {
        let n = u64::try_from(offset).unwrap();
        // 远端回报中有长排队，但本次已失联超过 250 ms。不能凭陈旧的同组记录重建。
        report(
            &mut tx,
            &mut latest,
            Time(700_000 + 20_000 * n),
            picture(id, 500_000 + 10_000 * n, 20_000),
        );
        assert_eq!(tx.fps(), 120);
    }
}

#[cfg(feature = "receiver-confirmed")]
#[test]
fn packet_submission_does_not_prove_there_is_decoder_work_waiting() {
    let mut tx = sender();
    let ids: [Identity; 16] = std::array::from_fn(|i| {
        submit(
            &mut tx,
            Time(u64::try_from(i).unwrap() * 8_334),
            1280,
            i == 0,
        )
    });
    // 第五帧开始仍可能滞留网络或已经丢失。只有前四帧完成解码。
    let mut latest = Latest::default();
    for (index, &id) in ids.iter().take(4).enumerate() {
        let n = u64::try_from(index).unwrap();
        report(
            &mut tx,
            &mut latest,
            Time(130_000 + n * 20_000),
            picture(id, n * 11_666, 20_000),
        );
    }
    assert_eq!(tx.fps(), 50);
    assert!(tx.due(Time(190_000)));
}

#[cfg(feature = "receiver-progress")]
#[test]
fn later_assembly_evidence_keeps_the_same_absolute_release_time() {
    let mut tx = sender();
    let ids: [Identity; 16] = std::array::from_fn(|i| {
        submit(
            &mut tx,
            Time(u64::try_from(i).unwrap() * 8_334),
            1280,
            i == 0,
        )
    });
    let mut latest = Latest::default();
    for (index, &id) in ids.iter().take(4).enumerate() {
        let n = u64::try_from(index).unwrap();
        report(
            &mut tx,
            &mut latest,
            Time(130_000 + n * 20_000),
            picture(id, n * 11_666, 20_000),
        );
    }
    assert!(
        tx.due(Time(190_000)),
        "没有收到组帧确认不能假定在途帧都要解码"
    );
    tx.acknowledge(
        Time(195_000),
        &Feedback {
            floor: ids[15].frame,
            delivered: 65535,
            queue_delay_us: 0,
            loss_permille: 0,
            recv_bytes_per_s: 0,
        },
    );
    // 新证据晚到，不漏掉已收齐的后继，也不在每份新报告上重新叠加同一批工作。
    for (index, &id) in ids.iter().enumerate().take(9).skip(4) {
        let n = u64::try_from(index).unwrap();
        report(
            &mut tx,
            &mut latest,
            Time(130_000 + n * 20_000),
            picture(id, n * 11_666, 20_000),
        );
        assert!(!tx.due(Time(299_999)), "第 {index} 份回报遗漏已收齐的后继");
        assert!(tx.due(Time(300_000)), "第 {index} 份回报重复计算同一段等待");
    }
}
