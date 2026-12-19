//! 真实 QUIC/H264 的接收阶段反馈。40ms 是显式线程压力，不是设备性能声明。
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
struct ActualDecoder {
    inner: peerdesk_media::H264Decoder,
    calls: Arc<AtomicUsize>,
    pictures: Arc<AtomicUsize>,
    last: Arc<Mutex<Option<Instant>>>,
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
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        // 30 fps 输入、40 ms 服务的一秒突发不足以填满 16 槽。
        // 首次完成前模拟一次设备暂停，确实触发旧链保护。常规慢解码另测。
        let pause = if self.mode == 3 && call == 0 {
            1200
        } else {
            40
        };
        std::thread::sleep(Duration::from_millis(pause));
        let picture = self.inner.decode_picture(h, d)?;
        if picture.is_some() {
            self.pictures.fetch_add(1, Ordering::SeqCst);
            let mut last = self
                .last
                .lock()
                .map_err(|_| peerdesk_core::Error::Inconsistent("测试解码观测锁损坏"))?;
            *last = Some(Instant::now());
        }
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
async fn actual_session(mode: usize, stage_enabled: bool) -> TestResult {
    with_proof_support(mode, stage_enabled, true, true).await
}

async fn with_proof_support(
    mode: usize,
    stage_enabled: bool,
    host_new: bool,
    viewer_new: bool,
) -> TestResult {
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
    let last = Arc::new(Mutex::new(None));
    let c1 = Arc::clone(&calls);
    let p1 = Arc::clone(&pictures);
    let l1 = Arc::clone(&last);
    let overload = matches!(mode, 3 | 4);
    let mut options = HostOptions::new(
        config(&hid, &policy, advertised(host_new)),
        if overload { 60 } else { 30 },
        std::env::temp_dir().join("peer-stage-feedback-test"),
    );
    options.start_bps = 20_000_000;
    options.max_bps = 20_000_000;
    let ht = tokio::spawn(host::serve(
        hl,
        options,
        Box::new(Source {
            ticks: 0,
            burst: match mode {
                0 => 12,
                3 | 4 => 60,
                _ => 0,
            },
        }),
        Box::new(Input),
    ));
    let (_input_tx, input_rx) = tokio::sync::mpsc::channel(8);
    let duration = Duration::from_millis(if overload { 3500 } else { 1800 });
    let options = ControllerOptions {
        session: config(&cid, &policy, advertised(viewer_new)),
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
        record: None,
        decoder: Some(DecoderFactory(Arc::new(move || {
            Ok(Box::new(ActualDecoder {
                inner: peerdesk_media::H264Decoder::new()?,
                calls: Arc::clone(&c1),
                pictures: Arc::clone(&p1),
                last: Arc::clone(&l1),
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
    if mode == 0 {
        assert!(shows.load(Ordering::SeqCst) > 0 && cr.screen.is_some());
        let last_at = (*last.lock().map_err(|_| "测试观测锁损坏")?).ok_or("没有原生解码完成")?;
        let idle = earliest_end
            .checked_duration_since(last_at)
            .unwrap_or_default();
        assert!(
            idle >= Duration::from_millis(200),
            "前置：实际原生工作之后必须有无新帧的静止区间"
        );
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
        assert!(service.get().is_some_and(|v| v >= 40_000));
    }
    if overload {
        if mode == 3 {
            assert!(
                cr.frames_delivered < u64::from(hr.frames_sent),
                "慢解码应触发队列保护"
            );
        } else {
            assert!(hr.frames_sent >= 10, "持续滚动不能只发送首尾帧");
            assert_eq!(
                cr.frames_delivered,
                u64::from(hr.frames_sent),
                "普通 40 ms 解码不应触发旧链丢弃"
            );
        }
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
    actual_session(3, true).await
}

#[tokio::test(flavor = "multi_thread")]
async fn office_burst_to_40ms_decoder_preserves_all_frames() -> TestResult {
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
