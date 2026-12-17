use super::*;
use peerdesk_core::{media::decode_feedback_v2, proto::VideoHeader, wire::Reader};

const FLOOR_US: u64 = 50_013;

fn scenario(mode: decode_time::DecodeTime) -> Scenario {
    let mut s = Scenario::fixed(
        "receiver-decode-service",
        vec![Phase {
            action: Action::Idle,
            frames: 30,
        }],
    );
    s.width = 320;
    s.height = 240;
    s.start_probe = false;
    s.decode_time = mode;
    s
}

fn initialize<'a>(s: &'a Scenario) -> (Pair<'a>, Shared<Net<Packet>>, H264Encoder) {
    let spec = Spec {
        motion: None,
        s,
        start: Time::ZERO,
        reverse: false,
        extra: 0,
    };
    let mut pair = Pair::new(&spec, 0, false).unwrap();
    pair.clock = Clock::InFrame(Time(1_000_000));
    pair.begin_phase();
    pair.waiting_since = Some(Time::ZERO);
    let mut net = Shared::new(Net::new(s.seed), vec![0]);
    let mut steps = Steps::new(vec![(
        0,
        Link {
            rate_bps: None,
            delay_us: 0,
            jitter_us: 0,
            ..Link::lan()
        },
    )]);
    steps.apply_due(&mut net.inner, Time::ZERO);
    pair.wake(&mut net).unwrap();
    let encoder = H264Encoder::with_max_bps(s.fps, s.max_bps).with_hardware(software_only);
    (pair, net, encoder)
}

/// 真实编码器 → 真实发送端分片 → Pair.deliver 正常路径。
/// 时间参数规定 CPU 和传输事件，不是网络 World 或占位视频。
struct FrameDelivery {
    captured: u64,
    assembled: u64,
    key: bool,
}

fn frame(
    pair: &mut Pair<'_>,
    net: &mut Shared<Net<Packet>>,
    encoder: &mut H264Encoder,
    source: Arc<Screen>,
    event: FrameDelivery,
    seq: &mut u32,
) {
    let FrameDelivery {
        captured,
        assembled,
        key,
    } = event;
    let id = pair.tx.stats().frames + 1;
    let encoded = encoder.encode(id, &source, true, 80_000).unwrap().unwrap();
    assert_eq!(
        encoded.key, key,
        "fixture requires a real H264 Key followed by a real dependent P"
    );
    assert_eq!(
        peerdesk_core::video::FrameHeader::parse(&encoded.payload)
            .unwrap()
            .0
            .key,
        key
    );
    let mut job = pair.tx.start_frame(Time(captured), 1_000);
    job.scale_permille = 1_000;
    assert_eq!(job.frame_id, id);
    pair.stage
        .remember_input(id, CapturedInput::Pixels(source))
        .unwrap();
    pair.captured.push(Time(captured));
    let packets = pair
        .tx
        .finish_frame(Time(captured + 1_000), &job, Some(encoded), false)
        .unwrap();
    assert!(!packets.is_empty());
    let mut submitted = Vec::new();
    for packet in &packets {
        let mut reader = Reader::new(&packet.body);
        let video = VideoHeader::decode(&mut reader).unwrap();
        assert_eq!(
            (video.frame_id, video.ref_frame),
            (id, if key { id } else { id - 1 })
        );
        pair.tx.on_packet_sent(Time(captured + 2_000), *seq, packet);
        submitted.push((*seq, packet));
        *seq += 1;
    }
    pump_to(pair, net, Time(assembled));
    for (packet_seq, packet) in submitted {
        let viewer = pair.viewer;
        pair.deliver(
            net,
            viewer,
            packet.body.len() + peerdesk_core::proto::HEADER_LEN,
            &Header {
                channel: Channel::Video,
                flags: packet.flags,
                conn_id: 0,
                seq: packet_seq,
                send_time: Time(captured + 2_000),
            },
            &packet.body,
        )
        .unwrap();
    }
    assert_eq!(pair.rx.stats().assembled, id);
    // 使用 Pair 的正常反馈计时器，不提前手工构造对端 ACK。
    let feedback_at = Time(assembled.div_ceil(FEEDBACK_US) * FEEDBACK_US);
    pump_to(pair, net, feedback_at);
    let mut acked = false;
    while net.peek_time().is_some_and(|at| at <= feedback_at) {
        let delivery = net.pop().unwrap();
        let (header, body) = decode_datagram(&delivery.payload.bytes).unwrap();
        assert_eq!(header.channel, Channel::Control);
        let (ack, nacks, report) = decode_feedback_v2(body).unwrap();
        assert_eq!(ack.floor, id);
        assert_ne!(ack.delivered & 1, 0);
        assert!(nacks.is_empty());
        assert!(report.is_some());
        pair.now = delivery.at;
        let host = pair.host;
        pair.deliver(net, host, delivery.payload.bytes.len(), &header, body)
            .unwrap();
        encoder.on_feedback(ack.floor, ack.delivered);
        acked = true;
    }
    assert!(
        acked,
        "normal feedback tick must acknowledge assembly before decode service finishes"
    );
    assert!(!pair.tx.key_pending());
}

fn source(pair: &mut Pair<'_>) -> Arc<Screen> {
    let CapturedInput::Pixels(source) = pair.stage.capture_input().unwrap() else {
        panic!("real L1 pixels required")
    };
    source
}

/// 按 Pair 实际选出的计时器推进；不能只因测试在预期完成时手动唤醒，
/// 就让缺失的解码就绪计时器通过检查。
fn pump_to(pair: &mut Pair<'_>, net: &mut Shared<Net<Packet>>, through: Time) {
    let mut wakes = 0;
    while let Some(at) = pair.next_timer().filter(|at| *at <= through) {
        assert!(at >= pair.now);
        pair.now = at;
        net.advance_to(at);
        pair.wake(net).unwrap();
        wakes += 1;
        assert!(wakes < 1_000, "timer loop must make progress");
    }
    pair.now = through;
}

#[test]
fn decode_clock_key_cannot_be_shown_at_assembly_before_service_finishes() {
    let s = scenario(decode_time::DecodeTime::fixed(FLOOR_US).unwrap());
    let (mut pair, mut net, mut encoder) = initialize(&s);
    let source = source(&mut pair);
    let mut seq = 0;
    frame(
        &mut pair,
        &mut net,
        &mut encoder,
        source,
        FrameDelivery {
            captured: 1_000,
            assembled: 10_000,
            key: true,
        },
        &mut seq,
    );
    assert_eq!(
        pair.acc.as_ref().unwrap().shown,
        0,
        "decode-clock: assembled Key must remain unshown until nonzero decoder service completes"
    );
    assert!(pair.first_picture.is_none());
    assert_eq!(pair.rx.stats().decoded, 0);
    let record = pair.decode_summary.records[0].clone();
    assert_eq!(
        (record.enqueued, record.started),
        (Time(10_000), Time(10_000))
    );
    assert_eq!(record.charged_us, FLOOR_US.max(record.wall_us));
    assert_eq!(record.ready, record.started.plus(record.charged_us));
    assert!(!record.completed && !record.shown);
    pump_to(&mut pair, &mut net, Time(record.ready.micros() - 1));
    assert_eq!(pair.acc.as_ref().unwrap().shown, 0);
    assert!(pair.first_picture.is_none());
    pump_to(&mut pair, &mut net, record.ready);
    assert_eq!(pair.acc.as_ref().unwrap().shown, 1);
    assert_eq!(pair.rx.stats().decoded, 1);
    assert_eq!(pair.first_picture, Some(record.ready.micros()));
    assert!(pair.decode_summary.records[0].completed && pair.decode_summary.records[0].shown);
    assert!(
        pair.stage.shown_psnr(1).is_finite(),
        "capture association survived delayed presentation"
    );
}

#[test]
fn decode_clock_real_key_and_dependent_p_use_one_fifo_worker() {
    let s = scenario(decode_time::DecodeTime::fixed(FLOOR_US).unwrap());
    let (mut pair, mut net, mut encoder) = initialize(&s);
    let first = source(&mut pair);
    let mut second = first.as_ref().clone();
    second.fill(32, 32, 48, 24, first.pixels()[32 * 320 + 32] ^ 0x00ff_ffff);
    assert_ne!(&second, first.as_ref());
    let second = Arc::new(second);
    let mut seq = 0;
    frame(
        &mut pair,
        &mut net,
        &mut encoder,
        Arc::clone(&first),
        FrameDelivery {
            captured: 1_000,
            assembled: 10_000,
            key: true,
        },
        &mut seq,
    );
    frame(
        &mut pair,
        &mut net,
        &mut encoder,
        Arc::clone(&second),
        FrameDelivery {
            captured: 22_000,
            assembled: 30_000,
            key: false,
        },
        &mut seq,
    );
    assert_eq!(
        pair.acc.as_ref().unwrap().shown,
        0,
        "decode-clock: Key and dependent P must not bypass the single nonzero decoder worker"
    );
    assert!(pair.first_picture.is_none());
    assert_eq!(
        pair.decode_summary.records.len(),
        1,
        "P has not executed or changed decoder reference yet"
    );
    let first_ready = pair.decode_summary.records[0].ready;
    assert!(first_ready >= Time(10_000 + FLOOR_US));
    pump_to(&mut pair, &mut net, first_ready);
    assert_eq!(pair.acc.as_ref().unwrap().shown, 1);
    assert_eq!(pair.decode_summary.records.len(), 2);
    let p_record = pair.decode_summary.records[1].clone();
    assert_eq!(
        (p_record.frame_id, p_record.enqueued, p_record.started),
        (2, Time(30_000), first_ready)
    );
    assert_eq!(p_record.charged_us, FLOOR_US.max(p_record.wall_us));
    assert_eq!(p_record.ready, p_record.started.plus(p_record.charged_us));
    assert!(pair.stage.shown_psnr(1).is_finite());
    let key_picture = pair.stage.snapshot().1 .1;
    assert_eq!(
        pair.acc.as_ref().unwrap().latencies,
        vec![first_ready.since(Time(1_000))]
    );
    // 重复的真实控制反馈不能让解码任务提前完成。
    let control = pair.rx.feedback_datagram(first_ready);
    pair.tx.on_feedback_datagram(first_ready, &control).unwrap();
    assert_eq!(pair.acc.as_ref().unwrap().shown, 1);
    pump_to(&mut pair, &mut net, Time(p_record.ready.micros() - 1));
    assert_eq!(pair.acc.as_ref().unwrap().shown, 1);
    pump_to(&mut pair, &mut net, p_record.ready);
    assert_eq!(pair.acc.as_ref().unwrap().shown, 2);
    assert_eq!(pair.rx.stats().bad, 0);
    assert_eq!(pair.rx.stats().decoded, 2);
    assert_eq!(
        pair.acc.as_ref().unwrap().latencies,
        vec![
            first_ready.since(Time(1_000)),
            p_record.ready.since(Time(22_000))
        ]
    );
    let p_picture = pair.stage.snapshot().1 .1;
    assert_ne!(
        p_picture, key_picture,
        "real P must change actual displayed pixels"
    );
    let correct = luma_psnr(&p_picture, &second);
    let wrong = luma_psnr(&p_picture, &first);
    assert!(
        (correct - wrong).abs() > 0.05,
        "fixture must distinguish the two capture sources"
    );
    assert!(
        (pair.stage.shown_psnr(2) - correct).abs() < 1e-9,
        "dependent P retains its own capture, not Key's source or display-time source"
    );
    assert!(pair
        .decode_summary
        .records
        .iter()
        .all(|r| r.completed && r.shown));
}

fn pixels_hash(screen: &Screen) -> u64 {
    screen
        .pixels()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325u64, |h, p| {
            p.to_le_bytes().iter().fold(h, |h, b| {
                (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
            })
        })
}

#[test]
fn decode_clock_zero_preserves_inline_key_p_observations() {
    let s = scenario(decode_time::DecodeTime::Zero);
    let (mut pair, mut net, mut encoder) = initialize(&s);
    let first = source(&mut pair);
    let mut second = first.as_ref().clone();
    second.fill(32, 32, 48, 24, first.pixels()[32 * 320 + 32] ^ 0x00ff_ffff);
    let mut seq = 0;
    frame(
        &mut pair,
        &mut net,
        &mut encoder,
        first,
        FrameDelivery {
            captured: 1_000,
            assembled: 10_000,
            key: true,
        },
        &mut seq,
    );
    assert_eq!(pair.acc.as_ref().unwrap().shown, 1);
    frame(
        &mut pair,
        &mut net,
        &mut encoder,
        Arc::new(second),
        FrameDelivery {
            captured: 22_000,
            assembled: 30_000,
            key: false,
        },
        &mut seq,
    );
    assert_eq!(pair.acc.as_ref().unwrap().shown, 2);
    assert_eq!(pair.acc.as_ref().unwrap().latencies, vec![9_000, 8_000]);
    assert_eq!(pair.first_picture, Some(10_000));
    assert!(pair.decode_summary.records.is_empty());
    pair.now = Time(50_000);
    pair.end_phase();
    let r = &pair.results[0];
    // 分别核对每个阶段的数值和源图/显示像素一致性，不只核对指纹。
    println!("ZERO_PHASE,action={:?},bytes={},kbps={},shown={},latency={:?},max_wait={:?},freezes={},end_psnr={:?},sharp={:?},p10={:?},p50={:?},blurry={:?},source_size={}x{},display_size={}x{},source_hash={},display_hash={}",
        r.action,r.bytes,r.kbps,r.frames_shown,r.latency_ms,r.max_wait_ms,r.freezes,r.end_psnr,r.sharp_ms,
        r.shown_psnr_p10,r.shown_psnr_p50,r.blurry_ms,r.snapshot.0.width(),r.snapshot.0.height(),
        r.snapshot.1.width(),r.snapshot.1.height(),pixels_hash(&r.snapshot.0),pixels_hash(&r.snapshot.1));
    println!(
        "ZERO_ENDPOINTS,tx={:?},rx={:?},first={:?},net={:?}",
        pair.tx.stats(),
        pair.rx.stats(),
        pair.first_picture,
        net.stats()
    );
    let plain = world::to_text(&s).unwrap();
    assert!(!plain.contains("decode_time"));
    let fixed =
        world::to_text(&scenario(decode_time::DecodeTime::fixed(FLOOR_US).unwrap())).unwrap();
    assert_eq!(
        world::from_text(&fixed).unwrap().decode_time,
        decode_time::DecodeTime::fixed(FLOOR_US).unwrap()
    );
}

/// 受控失败用于检查调度，不评估原生解码器的画质或性能。
struct ErrorThenNoPicture {
    calls: Arc<AtomicU64>,
}

impl VideoDecoder for ErrorThenNoPicture {
    fn decode(
        &mut self,
        _header: &peerdesk_core::video::FrameHeader,
        _data: &[u8],
    ) -> Result<Option<&Screen>, Error> {
        if self.calls.fetch_add(1, Ordering::Relaxed) == 0 {
            Err(Error::Inconsistent("intentional receiver decoder error"))
        } else {
            Ok(None)
        }
    }

    fn screen(&self) -> Option<&Screen> {
        None
    }
}

#[test]
fn failed_and_no_picture_decode_jobs_keep_service_time_without_ready() {
    let s = scenario(decode_time::DecodeTime::fixed(FLOOR_US).unwrap());
    let (mut pair, mut net, mut encoder) = initialize(&s);
    let calls = Arc::new(AtomicU64::new(0));
    pair.decoding = Some(decode_clock::Decoder::new(
        Box::new(ErrorThenNoPicture {
            calls: Arc::clone(&calls),
        }),
        s.decode_time.clock().unwrap(),
    ));
    let source = source(&mut pair);
    let mut seq = 0;
    frame(
        &mut pair,
        &mut net,
        &mut encoder,
        Arc::clone(&source),
        FrameDelivery {
            captured: 1_000,
            assembled: 10_000,
            key: true,
        },
        &mut seq,
    );
    let first_ready = pair.decode_summary.records[0].ready;
    assert_eq!(
        pair.rx.stats().bad,
        0,
        "failure is not published before service completion"
    );
    pump_to(&mut pair, &mut net, first_ready);
    assert_eq!(pair.rx.stats().bad, 1);
    assert_eq!(pair.acc.as_ref().unwrap().shown, 0);
    assert!(pair.first_picture.is_none());

    // 独立恢复 Key 可以正常送到已出错的 DecodeWorker；
    // 依赖它的 P 帧会在调用受控解码器之前被拒绝。
    encoder.on_lost(1);
    frame(
        &mut pair,
        &mut net,
        &mut encoder,
        source,
        FrameDelivery {
            captured: first_ready.micros() + 1_000,
            assembled: first_ready.micros() + 10_000,
            key: true,
        },
        &mut seq,
    );
    let second_ready = pair.decode_summary.records[1].ready;
    pump_to(&mut pair, &mut net, Time(second_ready.micros() - 1));
    assert_eq!(pair.acc.as_ref().unwrap().shown, 0);
    pump_to(&mut pair, &mut net, second_ready);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(pair.rx.stats().decoded, 0);
    assert_eq!(pair.rx.stats().bad, 1);
    assert!(pair.first_picture.is_none());
    assert!(pair
        .decode_summary
        .records
        .iter()
        .all(|r| r.completed && !r.shown && r.charged_us == FLOOR_US.max(r.wall_us)));
}

#[test]
fn terminal_reports_unfinished_decode_without_showing_or_extending_time() {
    let mut s = scenario(decode_time::DecodeTime::fixed(FLOOR_US).unwrap());
    s.phases[0].frames = 1;
    let (mut pair, mut net, mut encoder) = initialize(&s);
    let end = 1_000_000 / u64::from(s.fps);
    // 辅助函数直接进入一个已打开的阶段，因此将唯一帧标记为已打开。
    pair.clock = Clock::InFrame(Time(end));
    pair.frames_left = 0;
    let source = source(&mut pair);
    let mut seq = 0;
    frame(
        &mut pair,
        &mut net,
        &mut encoder,
        source,
        FrameDelivery {
            captured: 1_000,
            assembled: 10_000,
            key: true,
        },
        &mut seq,
    );
    assert!(pair.decode_summary.records[0].ready > Time(end));
    pair.arrive_at(Time(end));
    pair.on_boundary(&mut net, &mut Steps::new(vec![(0, Link::lan())]))
        .unwrap();
    let finished = pair.outcome.take().unwrap();
    assert_eq!(finished.end, Time(end));
    assert!(finished.outcome.first_picture_ms.is_none());
    assert_eq!(finished.outcome.phases[0].frames_shown, 0);
    assert_eq!(finished.outcome.decode.unfinished, vec![1]);
    assert!(!finished.outcome.decode.records[0].completed);
    assert!(!finished.outcome.decode.records[0].shown);
}

/// 同一幅 H.264 画面、同一份缺片报告，只切换它与肯定回执抵达发送端的顺序。
fn reordered_request(ack_first: bool) -> usize {
    let s = scenario(decode_time::DecodeTime::Zero);
    let (mut pair, _, mut encoder) = initialize(&s);
    let input = source(&mut pair);
    let encoded = encoder.encode(1, &input, true, 80_000).unwrap().unwrap();
    pair.tx.set_max_payload(320);
    let job = pair.tx.start_frame(Time::ZERO, 10_000);
    let packets = pair
        .tx
        .finish_frame(Time(1_000), &job, Some(encoded), false)
        .unwrap();
    let mut originals = Vec::new();
    for (seq, packet) in (0..).zip(&packets) {
        pair.tx.on_packet_sent(Time(2_000), seq, packet);
        if packet.kind == peerdesk_core::cc::report::PacketKind::Media {
            originals.push((seq, packet));
        }
    }
    assert!(originals.len() > 2);
    let (late_seq, late) = originals.remove(1);
    for (seq, p) in originals {
        assert!(pair
            .rx
            .on_datagram(Time(5_000), Time(2_000), seq, p.flags, &p.body)
            .unwrap()
            .is_none());
    }
    let gap = pair.rx.feedback_datagram(Time(20_000));
    assert!(decode_feedback_v2(&gap).unwrap().1.contains(&(1, 1)));
    let shown = pair
        .rx
        .on_datagram(Time(30_000), Time(2_000), late_seq, late.flags, &late.body)
        .unwrap()
        .unwrap();
    assert_eq!(shown.frame_id, 1);
    let ack = pair.rx.feedback_datagram(Time(40_000));
    assert!(decode_feedback_v2(&ack).unwrap().0.confirms(1));
    if ack_first {
        pair.tx.on_feedback_datagram(Time(50_000), &ack).unwrap();
    }
    let repairs = pair.tx.on_feedback_datagram(Time(60_000), &gap).unwrap();
    if !ack_first {
        pair.tx.on_feedback_datagram(Time(70_000), &ack).unwrap();
    }
    assert!(repairs.iter().all(|packet| !pair.tx.wanted(packet)));
    assert_eq!(pair.tx.in_flight(), 0);
    let approved = repairs.len();
    // 审批与入队分离，后来的 ACK 必须能撤销已经批准但尚未入队的补片。
    FeedbackEffect::Network(repairs).apply(&mut pair.tx, &mut pair.pacer);
    assert!(pair.pacer.is_empty());
    approved
}

#[test]
fn a_reordered_h264_request_cannot_requeue_a_confirmed_fragment() {
    assert_eq!(reordered_request(false), 1);
    assert_eq!(reordered_request(true), 0);
}

#[test]
fn stage_timing_belongs_to_the_world_and_requires_an_actual_decode_clock() {
    use crate::world;
    let s = scenario(decode_time::DecodeTime::fixed(FLOOR_US).unwrap());
    let plain = world::to_text(&s).unwrap();
    assert!(!plain.contains("stage_timing"));
    let input = format!("{plain}stage_timing 1\n");
    let timed = world::from_text(&input).unwrap();
    assert!(world::to_text(&timed).unwrap().contains("stage_timing 1\n"));
    assert_ne!(
        world::session_key(&s).unwrap(),
        world::session_key(&timed).unwrap()
    );
    assert!(
        world::from_text(&input.replace("decode_time fixed/50013", "decode_time zero")).is_err()
    );
    let mut low_tier = timed.clone();
    low_tier.codec = CodecKind::Tile;
    assert!(world::to_text(&low_tier).is_err());
    assert!(world::from_text(&input.replace("codec h264", "codec tile")).is_err());
    low_tier.decode_time = decode_time::DecodeTime::Zero;
    low_tier.stage_timing = false;
    assert!(world::to_text(&low_tier).is_ok());
    let mut no_clock = timed;
    no_clock.decode_time = decode_time::DecodeTime::Zero;
    assert!(world::to_text(&no_clock).is_err());
    let spec = Spec {
        motion: None,
        s: &no_clock,
        start: Time::ZERO,
        reverse: false,
        extra: 0,
    };
    assert!(Pair::new(&spec, 0, false).is_err());
}

#[test]
fn stage_timing_reports_only_completed_work_without_replaying_network_feedback() {
    use peerdesk_core::stage_feedback::{
        receipt::LastDecode, DecodeResult, Envelope, Record, CONTROL_FLAG,
    };
    let mut s = scenario(decode_time::DecodeTime::fixed(FLOOR_US).unwrap());
    s.stage_timing = true;
    let (mut pair, mut net, mut encoder) = initialize(&s);
    let input = source(&mut pair);
    frame(
        &mut pair,
        &mut net,
        &mut encoder,
        input,
        FrameDelivery {
            captured: 1_000,
            assembled: 10_000,
            key: true,
        },
        &mut 0,
    );
    let task = pair.decode_summary.records[0].clone();
    pump_to(&mut pair, &mut net, Time(task.ready.micros() - 1));
    assert!(net.peek_time().is_none());
    assert!(
        matches!(
            pair.tx.last_decode(pair.now),
            LastDecode::NoReport { other: None, .. }
        ),
        "{:?}",
        pair.tx.last_decode(pair.now)
    );
    let sent_at = Time(task.ready.micros().div_ceil(FEEDBACK_US) * FEEDBACK_US);
    pump_to(&mut pair, &mut net, sent_at);
    let delivery = net.pop().expect("decode result on next feedback tick");
    let (h, body) = decode_datagram(&delivery.payload.bytes).unwrap();
    assert_eq!(
        (h.channel, h.flags, h.send_time),
        (Channel::Control, CONTROL_FLAG, sent_at)
    );
    assert_eq!(
        pair.decode_summary.stage_added_wire_bytes,
        u64::try_from(delivery.payload.bytes.len()).unwrap()
    );
    assert_eq!(pair.decode_summary.receipts.len(), 0);
    let msg = Envelope::decode(body).unwrap();
    assert_eq!(msg.feedback, None);
    assert_eq!(
        msg.report_age.get().map(u64::from),
        Some(sent_at.since(task.ready))
    );
    let Record::ReceiveDone {
        identity,
        result,
        queue,
        service,
        assembly,
    } = msg.record
    else {
        panic!()
    };
    assert_eq!((identity.frame, identity.reference), (1, 1));
    assert_eq!(result, DecodeResult::Picture);
    assert_eq!((assembly.get(), queue.get()), (Some(0), Some(0)));
    assert_eq!(service.get().map(u64::from), Some(task.charged_us));
    let network = |p: &Pair<'_>| {
        (
            p.tx.last_observation().map(|o| o.feedback),
            p.tx.in_flight(),
            p.tx.rate_bps(),
            p.pacer.queued_bytes(),
        )
    };
    let before = network(&pair);
    let host = pair.host;
    pair.deliver(&mut net, host, delivery.payload.bytes.len(), &h, body)
        .unwrap();
    assert!(
        matches!(pair.tx.last_decode(pair.now), LastDecode::Reported {identity: i, result: DecodeResult::Picture, ..} if i == identity)
    );
    assert_eq!(network(&pair), before);
    assert_eq!(
        pair.decode_summary.receipts,
        vec![decode_time::DecodeReceipt {
            frame: 1,
            seq: h.seq,
            sent: sent_at,
            received: sent_at,
            latest: true,
        }]
    );
    pump_to(&mut pair, &mut net, sent_at.plus(FEEDBACK_US));
    assert!(net.peek_time().is_none());
}

#[test]
fn stage_timing_combines_an_ordinary_report_and_accounts_only_the_extra_bytes() {
    use peerdesk_core::stage_feedback::{
        receipt::LastDecode, DecodeResult, Envelope, CONTROL_FLAG,
    };
    let mut s = scenario(decode_time::DecodeTime::fixed(FLOOR_US).unwrap());
    s.stage_timing = true;
    let (mut pair, mut net, mut encoder) = initialize(&s);
    let input = source(&mut pair);
    frame(
        &mut pair,
        &mut net,
        &mut encoder,
        input,
        FrameDelivery {
            captured: 1_000,
            assembled: 10_000,
            key: true,
        },
        &mut 0,
    );
    let ready = pair.decode_summary.records[0].ready;
    pump_to(&mut pair, &mut net, Time(ready.micros() - 1));
    pair.feedback_schedule.received();
    let prior = pair.flow.feedback_bytes;
    let at = Time(ready.micros().div_ceil(FEEDBACK_US) * FEEDBACK_US);
    pump_to(&mut pair, &mut net, at);
    let delivery = net.pop().unwrap();
    assert!(net.peek_time().is_none());
    let (h, body) = decode_datagram(&delivery.payload.bytes).unwrap();
    assert_eq!(h.flags, CONTROL_FLAG);
    let envelope = Envelope::decode(body).unwrap();
    let original = envelope.feedback.as_deref().unwrap();
    let (ack, _, _) = decode_feedback_v2(original).unwrap();
    assert_eq!(ack.floor, 1);
    let added = u64::try_from(body.len() - original.len()).unwrap();
    assert_eq!(pair.decode_summary.stage_added_wire_bytes, added);
    let len = delivery.payload.bytes.len();
    assert_eq!(
        pair.flow.feedback_bytes - prior,
        u64::try_from(len).unwrap()
    );
    let host = pair.host;
    pair.deliver(&mut net, host, len, &h, body).unwrap();
    assert!(matches!(
        pair.tx.last_decode(pair.now),
        LastDecode::Reported {
            result: DecodeResult::Picture,
            ..
        }
    ));
    assert_eq!(pair.decode_summary.receipts.len(), 1);
    assert_eq!(pair.tx.last_observation().unwrap().feedback.floor, 1);
}

#[test]
fn decode_service_trace_replays_the_charge_by_worker_order_and_keeps_wall_separate() {
    use crate::world;
    let plain = world::to_text(&scenario(decode_time::DecodeTime::Zero)).unwrap();
    let input = format!("{plain}decode_time trace/50013/1:150703,3:100000\n");
    let timed = world::from_text(&input).unwrap();
    assert!(world::to_text(&timed)
        .unwrap()
        .contains("decode_time trace/50013/1:150703,3:100000\n"));
    let (mut pair, mut net, mut encoder) = initialize(&timed);
    let input = source(&mut pair);
    frame(
        &mut pair,
        &mut net,
        &mut encoder,
        input,
        FrameDelivery {
            captured: 1_000,
            assembled: 10_000,
            key: true,
        },
        &mut 0,
    );
    let r = &pair.decode_summary.records[0];
    assert_eq!((r.charged_us, r.ready), (150_703, Time(160_703)));
    pump_to(&mut pair, &mut net, Time(160_702));
    assert!(pair.first_picture.is_none());
    pump_to(&mut pair, &mut net, Time(160_703));
    assert_eq!(pair.first_picture, Some(160_703));
}

#[test]
fn delivery_only_updates_the_receipt_but_cannot_dispatch_an_unrelated_probe() {
    use peerdesk_core::{
        adaptive::Feedback,
        cc::probe::ProbeCluster,
        media::encode_feedback_v2,
        video::{Codec, EncodedFrame, FrameHeader},
    };
    let s = scenario(decode_time::DecodeTime::Zero);
    let (mut pair, mut net, _) = initialize(&s);
    let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
    tx.set_reports(true);
    tx.set_fec(peerdesk_core::transport::Fec::Rs);
    let encoded = |key| EncodedFrame {
        payload: FrameHeader {
            codec: Codec::H264,
            key,
            width: 1440,
            height: 900,
        }
        .frame(&[0; 100]),
        key,
        qp: Some(41),
    };
    let key = tx.start_frame(Time::ZERO, 180_000);
    tx.finish_frame(Time(1), &key, Some(encoded(true)), false)
        .unwrap();
    let mut borrowed = tx.start_frame(Time(2), 180_000);
    borrowed.burst_limit = Some(borrowed.budget);
    let pending = tx
        .finish_frame(Time(3), &borrowed, Some(encoded(false)), true)
        .unwrap();
    for (index, packet) in (4..).zip(&pending) {
        tx.on_packet_sent(Time(4), index, packet);
    }
    tx.on_feedback(
        Time(5),
        &Feedback {
            floor: 1,
            delivered: 1,
            loss_permille: 111,
            ..Feedback::default()
        },
    );
    tx.screen_changed(Time(65_000));
    let job = tx.start_frame(Time(70_000), 180_000);
    assert!(job.burst_limit.is_some());
    let current = tx
        .finish_frame(Time(181_900), &job, Some(encoded(false)), false)
        .unwrap();
    for (index, packet) in (10..).zip(&current) {
        tx.on_packet_sent(Time(182_000), index, packet);
    }
    assert_eq!(tx.oldest_unacked(), Some(2));
    pair.tx = tx;
    pair.now = Time(300_000);
    net.advance_to(pair.now);
    let host = pair.host;
    pair.pacer.push_probe(ProbeCluster {
        id: 9,
        target_bps: 2_000_000,
        packets: 3,
    });
    let echo = encode_feedback_v2(
        &Feedback {
            floor: 3,
            delivered: 3,
            ..Feedback::default()
        },
        &[],
        None,
    );
    let h = Header {
        channel: Channel::Control,
        flags: reports::DELIVERY_ONLY,
        conn_id: 0,
        seq: 99,
        send_time: Time(290_000),
    };
    pair.deliver(
        &mut net,
        host,
        echo.len() + peerdesk_core::proto::HEADER_LEN,
        &h,
        &echo,
    )
    .unwrap();
    assert_eq!(pair.tx.oldest_unacked(), None);
    assert!(pair.features.is_empty());
    assert!(
        net.peek_time().is_none(),
        "the host only calls send_paced for network reports"
    );
    pair.send(&mut net).unwrap();
    assert!(
        net.peek_time().is_some(),
        "normal pacing still owns the probe"
    );
}
