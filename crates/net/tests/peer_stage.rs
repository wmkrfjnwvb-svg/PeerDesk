//! 真实 QUIC/H264 的接收阶段反馈。21/40ms 是显式线程压力，不是设备性能声明。
#![cfg(all(feature = "media", feature = "soft"))]

use peerdesk_core::{
    crypto::Policy,
    frame::{Frame, Picture},
    input::InputEvent,
    proto::{Caps, Channel},
    screen::Screen,
    session::SessionConfig,
    stage_feedback::{self as stage, receipt::LastDecode, DecodeResult, Record},
    video::{FrameHeader, VideoDecoder},
};
use peerdesk_net::{
    controller::{self, ControllerOptions, DecoderFactory, ScreenSink},
    host::{self, HostOptions, InputSink, ScreenSource},
    Identity, Node,
};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Source {
    ticks: u32,
    began: Option<Instant>,
    burst: u32,
}
impl ScreenSource for Source {
    fn frame(&mut self) -> Option<Frame> {
        let mut s = Screen::new(320, 240, 0x00e0_e0e0);
        for x in (0..320).step_by(16) {
            s.fill(x, 16, 7, 200, 0x0010_2030);
        }
        if self.burst > 0 {
            let step = if self.burst > 12 {
                0x0003_0201
            } else {
                0x000d_0703
            };
            // 限帧重查可能增加取图次数，滚动必须按墙钟而非调用次数推进。
            if self.burst > 12 {
                let us = self
                    .began
                    .get_or_insert_with(Instant::now)
                    .elapsed()
                    .as_micros();
                self.ticks = u32::try_from(us / 16_667).unwrap_or(u32::MAX);
            }
            s.fill(20, 40, 50, 50, self.ticks.min(self.burst) * step);
            self.ticks = self.ticks.saturating_add(1);
        }
        Some(Frame::rgb(s))
    }
}
struct Input;
impl InputSink for Input {
    fn inject(&mut self, _: &InputEvent) {}
}
struct Sink(Arc<AtomicUsize>);
impl ScreenSink for Sink {
    fn present(&mut self, picture: &Picture) {
        assert!(picture.size().0 > 0);
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
#[derive(Default)]
struct DecodeTrace {
    last: Option<Instant>,
    // 同一线程的实测时长。注入的 sleep 也可能很晚才返回。
    times: Vec<(u128, u128)>,
}

struct ActualDecoder {
    inner: peerdesk_media::H264Decoder,
    calls: Arc<AtomicUsize>,
    pictures: Arc<AtomicUsize>,
    trace: Arc<Mutex<DecodeTrace>>,
    timer: Option<tokio::runtime::Handle>,
    mode: usize,
}
impl VideoDecoder for ActualDecoder {
    fn decode(
        &mut self,
        h: &FrameHeader,
        d: &[u8],
    ) -> Result<Option<&Screen>, peerdesk_core::Error> {
        self.inner.decode(h, d)
    }
    fn screen(&self) -> Option<&Screen> {
        self.inner.screen()
    }
    fn decode_picture(
        &mut self,
        h: &FrameHeader,
        d: &[u8],
    ) -> Result<Option<Picture>, peerdesk_core::Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let start = Instant::now();
        let pressure = Duration::from_millis(if self.mode == 4 { 21 } else { 40 });
        if let Some(timer) = &self.timer {
            // Mac CI 的专用线程直接 sleep(40 ms) 可达 190 ms。仅交给会话的
            // 定时器唤醒。工作线程仍被独占，下一帧不能在此期间解码。
            let deadline = start + pressure;
            let (send, wake) = tokio::sync::oneshot::channel();
            timer.spawn(async move {
                tokio::time::sleep_until(deadline.into()).await;
                let _ = send.send(());
            });
            // 会话退出可能先关闭定时器。仍须占满原来的服务时长。
            let _ = wake.blocking_recv();
        }
        if let Some(left) = pressure.checked_sub(start.elapsed()) {
            std::thread::sleep(left);
        }
        let awake = Instant::now();
        assert!(awake.duration_since(start) >= pressure);
        let decoded = self.inner.decode_picture(h, d);
        let done = Instant::now();
        {
            let mut trace = self
                .trace
                .lock()
                .map_err(|_| peerdesk_core::Error::Inconsistent("测试解码观测锁损坏"))?;
            trace
                .times
                .push(((awake - start).as_micros(), (done - awake).as_micros()));
            if matches!(&decoded, Ok(Some(_))) {
                self.pictures.fetch_add(1, Ordering::SeqCst);
                trace.last = Some(done);
            }
        }
        let picture = decoded?;
        // 真码流成功解码后显式注入 NoPicture/Failed；不是声称 OpenH264 自然产生了它们。
        match self.mode {
            1 => Ok(None),
            2 => Err(peerdesk_core::Error::Inconsistent(
                "真实解码后的测试故障注入",
            )),
            _ => Ok(picture),
        }
    }
    fn synchronous_pixels(&self) -> bool {
        self.inner.synchronous_pixels()
    }
    fn backend(&self) -> String {
        self.inner.backend()
    }
}
fn config(id: &Identity, policy: &Policy, caps: Caps) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps,
        policy: policy.clone(),
        auth: peerdesk_core::auth::Auth::Open,
        binding: vec![],
    }
}
// 只处理会话结束后已有的追踪，不在采集、投递、解码线程上增加日志。
// 每端的时间以本端为准。frame_sent 的 detail 是发送计数，不能跨端当作帧号。
fn frame_times(trace: &str, stage: &str) -> String {
    trace
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let us = fields.next()?.strip_suffix("us")?;
            let _trace = fields.next()?;
            if fields.next()? != stage {
                return None;
            }
            let id = fields.next()?.strip_prefix("detail=")?;
            Some(format!("{id}/{us}"))
        })
        .collect::<Vec<_>>()
        .join(",")
}

async fn actual_session(mode: usize, stage_enabled: bool) -> TestResult {
    with_proof_support(mode, stage_enabled, true, true).await
}

async fn with_proof_support(
    mode: usize,
    stage_enabled: bool,
    host_new: bool,
    viewer_new: bool,
) -> TestResult {
    measured_session(mode, stage_enabled, host_new, viewer_new, false).await
}

async fn measured_session(
    mode: usize,
    stage_enabled: bool,
    host_new: bool,
    viewer_new: bool,
    trial: bool,
) -> TestResult {
    // 各场都实际占用编解码器，过载场还主动阻塞解码线程。隔离墙钟测量，
    // 保持场内的采集、网络、编解码并行，计时从取得测试资源后开始。
    static SESSION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _session = SESSION.lock().await;
    let policy = Policy::recommended();
    let hid = Identity::generate()?;
    let cid = Identity::generate()?;
    let hn = Node::bind(([127, 0, 0, 1], 0).into(), &hid, &policy)?;
    let cn = Node::bind(([127, 0, 0, 1], 0).into(), &cid, &policy)?;
    let pin = hid.fingerprint();
    let (c, h) = tokio::join!(cn.connect(hn.local_addr()?, Some(&pin)), hn.accept());
    let cl = c?;
    let hl = h.ok_or("测试连接未被接受")??;
    let base = Caps::H264.with(Caps::TRANSPORT_CC);
    let caps = if stage_enabled {
        base.with(Caps::STAGE_TIMING)
    } else {
        base
    };
    let caps = if trial {
        caps.with(Caps::INPUT_STAMP)
    } else {
        caps
    };
    let advertised = |supported| {
        if supported {
            caps.with(Caps::H264_SAME_SOURCE)
        } else {
            caps
        }
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let pictures = Arc::new(AtomicUsize::new(0));
    let shows = Arc::new(AtomicUsize::new(0));
    let diagnostics = Arc::new(Mutex::new(DecodeTrace {
        last: None,
        times: Vec::with_capacity(256),
    }));
    let c1 = Arc::clone(&calls);
    let p1 = Arc::clone(&pictures);
    let trace = Arc::clone(&diagnostics);
    let timer = (cfg!(target_os = "macos") || trial).then(tokio::runtime::Handle::current);
    let overload = matches!(mode, 3 | 4);
    let visit_id = peerdesk_net::recorder::new_visit_id()?;
    let path = std::env::temp_dir().join(format!("peer-stage-{:x}", u128::from_le_bytes(visit_id)));
    let mut options = HostOptions::new(
        config(&hid, &policy, advertised(host_new)),
        if overload { 60 } else { 30 },
        std::env::temp_dir().join("peer-stage-feedback-test"),
    );
    options.start_bps = 20_000_000;
    options.max_bps = 20_000_000;
    let source = Box::new(Source {
        ticks: 0,
        began: None,
        burst: match mode {
            0 => 12,
            // 40 ms 解码每秒可处理约 25 帧，队列还能容纳 16 帧。
            // 调度较慢时一秒只发出约 40 帧，旧端也可能全部接收。
            // 两端对照都滚动两秒，保留原会话时限和停手追帧要求。
            3 => 120,
            4 => 150,
            _ => 0,
        },
    });
    let mut client = config(&cid, &policy, advertised(viewer_new));
    let ht = if trial {
        client.caps = client.caps.with_latency_trial(true);
        tokio::spawn(async move {
            match host::admit_with_latency(hl, options, |_, agreed| std::future::ready(Ok(agreed)))
                .await?
            {
                host::Admission::Accepted(accepted, agreed) => {
                    assert_eq!(agreed, Some(true));
                    accepted.serve_picture(source, Box::new(Input)).await
                }
                host::Admission::Refused(reason) => Err(peerdesk_net::NetError::Closed(reason)),
            }
        })
    } else {
        tokio::spawn(host::serve(hl, options, source, Box::new(Input)))
    };
    let (_input_tx, input_rx) = tokio::sync::mpsc::channel(8);
    let duration = Duration::from_millis(if mode == 4 {
        4400
    } else if overload {
        3500
    } else {
        1800
    });
    let options = ControllerOptions {
        session: client,
        deadline_us: 250_000,
        duration: Some(duration),
        clipboard: None,
        on_established: Some(controller::EstablishedHook(Arc::new(move |common, _| {
            assert_eq!(common.h264_proof().is_some(), host_new && viewer_new);
        }))),
        audio: None,
        on_quality: None,
        on_link: None,
        view: None,
        record: overload.then(|| peerdesk_net::recorder::ViewRecordSetup {
            setup: peerdesk_net::recorder::RecordSetup {
                dir: path.clone(),
                retention: peerdesk_net::recorder::Retention::default(),
                program_version: None,
                commit: None,
            },
            visit_id,
            previous: None,
        }),
        decoder: Some(DecoderFactory(Arc::new(move || {
            Ok(Box::new(ActualDecoder {
                inner: peerdesk_media::H264Decoder::new()?,
                calls: Arc::clone(&c1),
                pictures: Arc::clone(&p1),
                trace: Arc::clone(&trace),
                timer: timer.clone(),
                mode,
            }))
        }))),
    };
    let earliest_end = Instant::now() + duration;
    let cr = controller::run(
        cl,
        options,
        Box::new(Sink(Arc::clone(&shows))),
        input_rx,
        None,
    )
    .await?;
    let hr = ht.await??;
    assert!(
        calls.load(Ordering::SeqCst) > 0 && pictures.load(Ordering::SeqCst) > 0,
        "前置：必须真的解码原生H264"
    );
    assert!(hr.frames_sent > 0);
    #[allow(clippy::print_stderr)]
    if mode == 0 || overload {
        let trace = diagnostics.lock().map_err(|_| "测试观测锁损坏")?;
        let splits = trace
            .times
            .iter()
            .map(|(pause, decode)| format!("{pause}/{decode}"))
            .collect::<Vec<_>>();
        eprintln!("trial={trial} sleep_decode_us={}", splits.join(","));
        eprintln!(
            "mode={mode} stage={stage_enabled} sent={} delivered={} expired={} repairs={} bytes={} calls={} pictures={}\nsent_us={}\ndelivered_us={}\nexpired_us={}",
            hr.frames_sent, cr.frames_delivered, cr.frames_expired, hr.frames_repaired, hr.video_bytes,
            calls.load(Ordering::SeqCst), pictures.load(Ordering::SeqCst),
            frame_times(&hr.trace, "frame_sent"), frame_times(&cr.trace, "frame_delivered"),
            frame_times(&cr.trace, "frame_expired"),
        );
    }
    if mode == 0 {
        assert!(shows.load(Ordering::SeqCst) > 0 && cr.screen.is_some());
        let last_at = diagnostics
            .lock()
            .map_err(|_| "测试观测锁损坏")?
            .last
            .ok_or("没有原生解码完成")?;
        let idle = earliest_end
            .checked_duration_since(last_at)
            .unwrap_or_default();
        assert!(
            idle >= Duration::from_millis(200),
            "前置：实际原生工作之后必须有无新帧的静止区间，末次解码后空闲 {idle:?}"
        );
    }
    if overload {
        let mut timing = Vec::new();
        for _ in 0..100 {
            if let Some(p) = std::fs::read_dir(&path)?
                .flatten()
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|e| e == "pdsr"))
            {
                let log = peerdesk_core::record::Recording::parse(&std::fs::read(&p)?)?;
                // 按录制顺序留存首个分歧，排序后的 P95 不能还原积压的开始。
                let mut stages = Vec::new();
                for (at, frame) in log.view_frames() {
                    assert!(frame.assembly_us.is_some() && frame.handoff_us.is_some());
                    let queue = frame.decode_queue_us.ok_or("缺解码排队时长")?;
                    timing.push(queue);
                    stages.push(format!(
                        "{}/{at}/{queue}/{}/{}",
                        frame.frame_id,
                        frame.decode_us,
                        frame.handoff_us.ok_or("缺解码交接时长")?
                    ));
                }
                #[allow(clippy::print_stderr)]
                {
                    eprintln!("frame_at_queue_decode_handoff_us={}", stages.join(","));
                }
                std::fs::remove_file(p)?;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = std::fs::remove_dir(&path);
        timing.sort_unstable();
        assert!(timing.len() >= 12);
        let p95 = *timing
            .get((timing.len() - 1) * 95 / 100)
            .ok_or("缺少排队分位数")?;
        let peak = timing.last().ok_or("缺少排队峰值")?;
        let (frames, delivered) = (hr.frames_sent, cr.frames_delivered);
        let feedback_bytes = cr.stage_added_wire_bytes;
        #[allow(clippy::print_stderr)]
        {
            eprintln!(
                "mode={mode} stage={stage_enabled} frames={frames} delivered={delivered} \
                 peak_us={peak} queue_p95_us={p95} feedback_bytes={feedback_bytes}"
            );
        }
        assert_eq!(cr.bad_frames, 0);
        if stage_enabled {
            assert_eq!(
                cr.frames_delivered,
                u64::from(hr.frames_sent),
                "排队限帧应保留已编码的参考链"
            );
            let ceiling = if mode == 4 { 160_000 } else { 350_000 };
            assert!(p95 < ceiling, "排队 P95 过高，实测 {p95} 微秒");
        } else if mode == 3 {
            assert!(
                cr.frames_delivered < u64::from(hr.frames_sent),
                "旧端应继续触发溢出保护"
            );
        }
    }
    if !stage_enabled {
        assert!(hr.peer_stage.is_none());
        assert_eq!(hr.last_decode, LastDecode::NotNegotiated);
        assert_eq!(cr.stage_added_wire_bytes, 0);
        return Ok(());
    }
    let observed = hr.peer_stage.ok_or("没有收到远端实际解码完成快照")?;
    let Record::ReceiveDone {
        identity,
        result,
        queue,
        service,
        ..
    } = observed.record
    else {
        return Err("远端阶段类型不对".into());
    };
    assert!(
        identity.frame > 0
            && identity.reference > 0
            && identity.header.width > 0
            && identity.header.height > 0
    );
    // 末帧有回执才能使用当帧的解码结果；较早帧的报告仍保留在原字段里。
    if identity.frame == hr.frames_sent {
        let LastDecode::Reported {
            identity: target,
            result: status,
            age: Some(age),
        } = hr.last_decode
        else {
            return Err("真实同帧解码报告没有匹配到末帧".into());
        };
        assert_eq!((target, status), (identity, result));
        assert!(age
            .since_publish_us
            .is_none_or(|v| v >= age.since_received_us));
    } else {
        assert!(!matches!(hr.last_decode, LastDecode::Reported { .. }));
    }
    assert!(queue.get().is_some() && service.get().is_some());
    if mode != 2 {
        let floor = if mode == 4 { 21_000 } else { 40_000 };
        assert!(service.get().is_some_and(|v| v >= floor));
    }
    if overload {
        assert_eq!(cr.bad_frames, 0);
        assert_eq!(identity.frame, hr.frames_sent, "停手后必须追上最后一帧");
        assert!(cr.screen.is_some());
    } else if mode == 0 {
        assert_eq!(
            u64::from(identity.frame),
            cr.frames_delivered,
            "本fixture连续成功帧的最后完成须在无新视频时到达host"
        );
        assert_eq!(
            cr.frames_delivered,
            u64::from(hr.frames_sent),
            "前置：本fixture没有跳过结尾帧"
        );
        assert!(
            queue.get().is_some_and(|v| v >= 1000),
            "真实线程积压不能用占位0冒充"
        );
        assert!(observed.report_age.get().is_some_and(|v| v < 100_000));
    } else {
        assert_eq!(shows.load(Ordering::SeqCst), 0);
        assert!(cr.screen.is_none());
    }
    assert_eq!(
        result,
        match mode {
            1 => DecodeResult::NoPicture,
            2 => DecodeResult::Failed,
            _ => DecodeResult::Picture,
        }
    );
    assert!(
        cr.stage_added_wire_bytes > 0,
        "新协议费用必须计入，非免费telemetry"
    );
    Ok(())
}
#[tokio::test(flavor = "multi_thread")]
async fn slow_decoder_catches_up_after_scrolling_stops() -> TestResult {
    actual_session(3, false).await?;
    actual_session(3, true).await
}

// 单独验收双方同意低延迟时的专用编解码线程。沿用原 40 ms 压力、时限与交付要求。
#[tokio::test(flavor = "multi_thread")]
async fn foreground_decoder_preserves_reference_chain() -> TestResult {
    measured_session(3, true, true, true, true).await
}

// 接近 60 fps 发送、约 21 ms 解码的办公会话。单独运行避免和过载实验互相干扰。
#[tokio::test(flavor = "multi_thread")]
async fn queue_feedback_with_21ms_decoder() -> TestResult {
    actual_session(4, false).await?;
    actual_session(4, true).await
}

#[tokio::test(flavor = "multi_thread")]
async fn peer_stage_actual_h264_idle_completion() -> TestResult {
    actual_session(0, true).await
}
#[tokio::test(flavor = "multi_thread")]
async fn peer_stage_actual_h264_no_picture() -> TestResult {
    actual_session(1, true).await
}
#[tokio::test(flavor = "multi_thread")]
async fn peer_stage_actual_h264_decode_error() -> TestResult {
    actual_session(2, true).await
}
#[tokio::test(flavor = "multi_thread")]
async fn peer_stage_legacy_does_not_emit_stage_bytes() -> TestResult {
    with_proof_support(0, false, false, false).await
}

#[tokio::test(flavor = "multi_thread")]
async fn new_host_legacy_viewer_keeps_standard_header() -> TestResult {
    with_proof_support(0, false, true, false).await
}

#[tokio::test(flavor = "multi_thread")]
async fn legacy_host_new_viewer_keeps_standard_header() -> TestResult {
    with_proof_support(0, false, false, true).await
}

#[tokio::test(flavor = "multi_thread")]
async fn peer_stage_control_keeps_video_sequence_space() -> TestResult {
    let policy = Policy::recommended();
    let hid = Identity::generate()?;
    let cid = Identity::generate()?;
    let hn = Node::bind(([127, 0, 0, 1], 0).into(), &hid, &policy)?;
    let cn = Node::bind(([127, 0, 0, 1], 0).into(), &cid, &policy)?;
    let pin = hid.fingerprint();
    let (c, h) = tokio::join!(cn.connect(hn.local_addr()?, Some(&pin)), hn.accept());
    let cl = c?;
    let hl = h.ok_or("测试连接未被接受")??;
    hl.send_flags(Channel::Control, stage::CONTROL_FLAG, &[0])?;
    assert_eq!(hl.send_flags(Channel::Video, 0, &[0])?, 0);
    let mut got = false;
    for _ in 0..2 {
        let (header, _) = cl.recv().await?;
        if header.channel == Channel::Video {
            assert_eq!(header.seq, 0);
            got = true;
        }
    }
    assert!(got);
    Ok(())
}
