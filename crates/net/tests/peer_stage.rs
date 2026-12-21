//! 真实 H.264 接收阶段。旧协议核对远端阶段回执；WebRTC 核对本地解码和末帧像素。
//! 40ms 是显式线程压力，不是设备性能声明。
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
    Arc, Mutex, OnceLock,
};
use std::time::{Duration, Instant};
type TestResult = Result<(), Box<dyn std::error::Error>>;

const SERVICE: Duration = Duration::from_millis(40);
const PAUSE: Duration = Duration::from_millis(1200);

// One monotonic clock for the in-process peers. The source index denotes a
// pixel state, not an encoder submission: RTC may coalesce or refine it.
#[derive(Debug, Default)]
struct Timeline {
    captured: Vec<Duration>,
    pause: Option<(Duration, Duration)>,
    decoded: Vec<(Duration, Option<u32>)>,
    shown: Vec<(Duration, u32, Option<u32>)>,
}

impl Timeline {
    fn check(
        &self,
        end: u32,
        deadline: Duration,
        paused: bool,
    ) -> Result<Vec<u32>, Box<dyn std::error::Error>> {
        let mut decoded = self.decoded.iter().copied();
        let mut visible = Vec::new();
        let mut previous = 0;
        let mut first_end = None;
        for &(shown_at, id, pixels) in &self.shown {
            assert!(id > previous, "受理帧号缺失、重复或倒退 {self:?}");
            previous = id;
            let state = pixels.ok_or_else(|| format!("运动像素不可辨认 {self:?}"))?;
            let captured_at = *self
                .captured
                .get(usize::try_from(state)?)
                .ok_or_else(|| format!("画面没有对应采集 {self:?}"))?;
            // A decoded picture can be skipped but cannot be reused to
            // account for two submissions, even for a same-source refresh.
            assert!(
                decoded
                    .any(|(at, value)| { value == pixels && captured_at <= at && at <= shown_at }),
                "画面没有对应解码 {self:?}"
            );
            visible.push(state);
            if state == end && first_end.is_none() {
                first_end = Some((captured_at, shown_at, id, visible.len()));
            }
        }
        visible.dedup();
        assert!(visible.is_sorted(), "画面倒退 {self:?}");
        assert_eq!(visible.last(), Some(&end), "末态错误 {self:?}");
        let (captured, shown, accepted, delivered) =
            first_end.ok_or_else(|| format!("未呈现末态 {self:?}"))?;
        assert!(shown <= deadline, "末态超过会话期限 {deadline:?} {self:?}");
        if paused {
            let (start, resumed) = self.pause.ok_or("未观测到设备暂停")?;
            assert!(resumed - start >= PAUSE);
            assert!(
                self.captured
                    .iter()
                    .filter(|&&t| start <= t && t <= resumed)
                    .count()
                    >= 2,
                "暂停期间未形成连续运动 {self:?}"
            );
            // Sender IDs start at one and advance only on native acceptance.
            // Compare the same prefix through the first real final picture;
            // a later refresh or a stale RTP sample cannot manufacture a gap.
            assert!(
                delivered < usize::try_from(accepted)?,
                "设备暂停后逐帧回放了所有已受理画面 {self:?}"
            );
            // Skipping one frame is insufficient if a full legacy queue's
            // worth of work is still played out once the final state is ready.
            let limit = SERVICE * u32::try_from(peerdesk_core::media::DECODE_QUEUE_CAPACITY)?;
            let wait = shown
                .checked_sub(resumed.max(captured))
                .ok_or("末态早于恢复")?;
            assert!(
                wait < limit,
                "恢复后末态等待 {wait:?} 达到 {limit:?}，交付 {delivered}/{accepted} 帧 {self:?}"
            );
        }
        Ok(visible)
    }
}

struct Motion {
    origin: Instant,
    events: Mutex<Timeline>,
    diagnostics: Option<Mutex<Vec<String>>>,
}
impl Motion {
    fn events(&self) -> std::sync::MutexGuard<'_, Timeline> {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // Buffer in the test process. In particular, never write to CI's stderr
    // on the capture or native decode worker while the session runs.
    fn observe(&self, line: impl FnOnce() -> String) {
        if let Some(lines) = &self.diagnostics {
            let line = line();
            lines
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(line);
        }
    }

    #[allow(clippy::print_stderr)]
    fn report(&self, case: &str) {
        if let Some(lines) = &self.diagnostics {
            let lines = lines
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let prefix = format!("RTC_DIAG {case} ");
            eprintln!("{prefix}{}", lines.join(&format!("\n{prefix}")));
        }
    }
}

struct Source {
    ticks: u32,
    burst: u32,
    motion: Arc<Motion>,
}
impl ScreenSource for Source {
    fn frame(&mut self) -> Option<Frame> {
        let tick = self.ticks;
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
            // Only the final desktop state has white on the left and black
            // on the right. A replayed predecessor cannot pass this check.
            if cfg!(feature = "webrtc") {
                let (left, right) = if self.ticks >= self.burst {
                    (0x00ff_ffff, 0)
                } else {
                    (0, 0x00ff_ffff)
                };
                s.fill(80, 96, 64, 48, left);
                s.fill(176, 96, 64, 48, right);
                // The six high-contrast squares encode the actual state
                // (0..=60); a quality-only refresh keeps the same value.
                let state = self.ticks.min(self.burst);
                for bit in 0..6 {
                    let on = state & (1 << bit) != 0;
                    s.fill(64 + 32 * bit, 164, 32, 32, if on { 0x00ff_ffff } else { 0 });
                }
                if self.ticks <= self.burst {
                    self.motion
                        .events()
                        .captured
                        .push(self.motion.origin.elapsed());
                }
            }
            self.ticks = self.ticks.saturating_add(1);
        }
        let frame = Frame::rgb(s);
        self.motion.observe(|| {
            let ns = self.motion.origin.elapsed().as_nanos();
            let markers = match &frame {
                Frame::Rgb(rgb) => pixel_report(&Picture::Rgb(Arc::clone(rgb))),
                Frame::Gpu(_) => "unavailable".to_owned(),
            };
            format!("capture ns={ns} tick={tick} burst={} {markers}", self.burst)
        });
        Some(frame)
    }
}
struct Input;
impl InputSink for Input {
    fn inject(&mut self, _: &InputEvent) {}
}
struct Sink {
    shows: Arc<AtomicUsize>,
    motion: Arc<Motion>,
}
impl ScreenSink for Sink {
    fn deliver(&mut self, id: u32, _ready: bool, picture: &Picture) {
        self.present(picture);
        if cfg!(feature = "webrtc") {
            let at = self.motion.origin.elapsed();
            self.motion
                .events()
                .shown
                .push((at, id, motion_state(picture)));
        }
    }

    fn present(&mut self, picture: &Picture) {
        assert!(picture.size().0 > 0);
        self.shows.fetch_add(1, Ordering::SeqCst);
    }
}

fn sample_level(picture: &Picture, index: usize) -> Option<u8> {
    match picture {
        Picture::Nv12(image) => image.planes().0.get(index).copied(),
        Picture::Rgb(image) => {
            let [_, _, green, _] = image.pixels().get(index)?.to_be_bytes();
            Some(green)
        }
        Picture::Described(_) | Picture::Presented { .. } => None,
    }
}

fn motion_state(picture: &Picture) -> Option<u32> {
    // Read six luma samples without converting the whole desktop. Ambiguous
    // tones and surfaces without actual pixels cannot count as progress.
    let (w, h) = picture.size();
    let w = usize::from(w);
    let row = (usize::from(h) * 3 / 4) * w;
    let mut state = 0;
    for bit in 0..6 {
        let index = row + (5 + 2 * bit) * w / 20;
        let level = sample_level(picture, index)?;
        match level {
            0..=64 => {}
            192..=255 => state |= 1 << bit,
            _ => return None,
        }
    }
    Some(state)
}

// Actual green (source RGB) or luma (decoded NV12), in low-to-high bit
// order. Keep ambiguous values and the two independent final marks visible.
fn pixel_report(picture: &Picture) -> String {
    let (w, h) = picture.size();
    let (w, h) = (usize::from(w), usize::from(h));
    let bits: Option<Vec<_>> = (0..6)
        .map(|bit| sample_level(picture, h * 3 / 4 * w + (5 + 2 * bit) * w / 20))
        .collect();
    let sides = [w / 3, 2 * (w / 3)].map(|x| sample_level(picture, h / 2 * w + x));
    let state = motion_state(picture);
    format!("size={w}x{h} state={state:?} bits={bits:?} left_right={sides:?}")
}

fn final_marker(screen: &Screen) -> bool {
    let tone = |x| {
        screen.row(x, screen.height() / 2, 1).first().map(|pixel| {
            let [_, r, g, b] = pixel.to_be_bytes();
            (u16::from(r) + u16::from(g) + u16::from(b)) / 3
        })
    };
    let third = screen.width() / 3;
    tone(third).is_some_and(|left| left > 210) && tone(2 * third).is_some_and(|right| right < 45)
}

struct Completion {
    at: Instant,
    service: Duration,
    outcome: DecodeResult,
}

struct ActualDecoder {
    inner: peerdesk_media::H264Decoder,
    calls: Arc<AtomicUsize>,
    pictures: Arc<AtomicUsize>,
    last: Arc<Mutex<Option<Completion>>>,
    motion: Arc<Motion>,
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
        let start = Instant::now();
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let paused = self.mode == 3 && call == 0;
        std::thread::sleep(if paused { PAUSE } else { SERVICE });
        if paused && cfg!(feature = "webrtc") {
            let resumed = self.motion.origin.elapsed();
            self.motion.events().pause = Some((start - self.motion.origin, resumed));
        }
        let decoded = self.inner.decode_picture(h, d);
        self.motion.observe(|| {
            let ns = self.motion.origin.elapsed().as_nanos();
            let enter = start.duration_since(self.motion.origin).as_nanos();
            let markers = match &decoded {
                Ok(Some(picture)) => pixel_report(picture),
                Ok(None) => "no_picture".to_owned(),
                Err(_) => "decoder_error".to_owned(),
            };
            let nals: Vec<_> = peerdesk_media::annexb::nal_units(d)
                .into_iter()
                .map(|nal| (peerdesk_media::annexb::nal_type(nal), nal.len()))
                .collect();
            format!(
                "decoded ns={ns} entry_ns={enter} call={call} header={h:?} bytes={} nals={nals:?} {markers}",
                d.len()
            )
        });
        let Some(picture) = decoded? else {
            return Ok(None);
        };
        self.pictures.fetch_add(1, Ordering::SeqCst);
        if cfg!(feature = "webrtc") {
            let at = self.motion.origin.elapsed();
            self.motion
                .events()
                .decoded
                .push((at, motion_state(&picture)));
        }
        // 真码流成功解码后显式注入 NoPicture/Failed；不是声称 OpenH264 自然产生了它们。
        let result = match self.mode {
            1 => Ok(None),
            2 => Err(peerdesk_core::Error::Inconsistent(
                "真实解码后的测试故障注入",
            )),
            _ => Ok(Some(picture)),
        };
        let mut last = self
            .last
            .lock()
            .map_err(|_| peerdesk_core::Error::Inconsistent("测试解码观测锁损坏"))?;
        let at = Instant::now();
        *last = Some(Completion {
            at,
            service: at.duration_since(start),
            outcome: match &result {
                Ok(Some(_)) => DecodeResult::Picture,
                Ok(None) => DecodeResult::NoPicture,
                Err(_) => DecodeResult::Failed,
            },
        });
        result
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
    let motion = Arc::new(Motion {
        origin: Instant::now(),
        events: Mutex::new(Timeline::default()),
        diagnostics: (std::env::var("PEERDESK_RTC_DIAG").as_deref() == Ok("1"))
            .then(Mutex::default),
    });
    let decoder_motion = Arc::clone(&motion);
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
            motion: Arc::clone(&motion),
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
    let established = Arc::new(OnceLock::new());
    let started = Arc::clone(&established);
    let options = ControllerOptions {
        session: config(&cid, &policy, advertised(viewer_new)),
        deadline_us: 250_000,
        duration: Some(duration),
        clipboard: None,
        on_established: Some(controller::EstablishedHook(Arc::new(move |common, _| {
            assert!(started.set(Instant::now()).is_ok());
            if cfg!(feature = "webrtc") {
                assert!(common.rtc_h264());
                assert!(common.h264_proof().is_none());
                for retired in [
                    Caps::STAGE_TIMING,
                    Caps::H264_SAME_SOURCE,
                    Caps::TRANSPORT_CC,
                ] {
                    assert!(!common.has(retired));
                }
            } else {
                assert_eq!(common.h264_proof().is_some(), host_new && viewer_new);
            }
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
                motion: Arc::clone(&decoder_motion),
                mode,
            }))
        }))),
    };
    let cr = controller::run(
        cl,
        options,
        Box::new(Sink {
            shows: Arc::clone(&shows),
            motion: Arc::clone(&motion),
        }),
        input_rx,
        None,
    )
    .await?;
    let hr = ht.await??;
    if motion.diagnostics.is_some() {
        motion.observe(|| {
            format!(
                "end sent={} delivered={} bad={} final_marker={} shown={:?}",
                hr.frames_sent,
                cr.frames_delivered,
                cr.bad_frames,
                cr.screen.as_ref().is_some_and(final_marker),
                motion.events().shown
            )
        });
        motion.report(&format!(
            "mode={mode} stage={stage_enabled} host_new={host_new} viewer_new={viewer_new}"
        ));
    }
    assert!(
        calls.load(Ordering::SeqCst) > 0 && pictures.load(Ordering::SeqCst) > 0,
        "前置：必须真的解码原生H264"
    );
    assert!(hr.frames_sent > 0);
    let earliest_end = *established.get().ok_or("缺少建连通知")? + duration;
    let completed = last
        .lock()
        .map_err(|_| "测试观测锁损坏")?
        .take()
        .ok_or("没有原生解码完成")?;
    assert!(completed.service >= SERVICE);
    assert_eq!(
        completed.outcome,
        match mode {
            1 => DecodeResult::NoPicture,
            2 => DecodeResult::Failed,
            _ => DecodeResult::Picture,
        }
    );
    if mode == 0 {
        assert!(shows.load(Ordering::SeqCst) > 0 && cr.screen.is_some());
        let idle = earliest_end
            .checked_duration_since(completed.at)
            .unwrap_or_default();
        assert!(
            idle >= Duration::from_millis(200),
            "前置：实际原生工作之后必须有无新帧的静止区间"
        );
    }
    if cfg!(feature = "webrtc") {
        // Native frames_sent is a sampled RTP count. The viewer hands off
        // the newest decoded image, so exact delivery is checked against
        // actual sink callbacks and the final desktop pixels.
        assert_eq!(hr.profile, "webrtc");
        assert!(hr.video_bytes > 0);
        assert_eq!(
            cr.frames_delivered,
            u64::try_from(shows.load(Ordering::SeqCst))?
        );
        assert!(cr.frames_delivered <= u64::try_from(pictures.load(Ordering::SeqCst))?);
        if matches!(mode, 1 | 2) {
            assert_eq!(cr.frames_delivered, 0);
            assert!(cr.screen.is_none());
        } else {
            assert_eq!(cr.bad_frames, 0);
            assert!(cr.video_bytes > 0);
            let events = motion.events();
            assert!(
                cr.screen.as_ref().is_some_and(final_marker),
                "未追上停手后的最后一帧 {events:?}"
            );
            assert_eq!(u64::try_from(events.shown.len())?, cr.frames_delivered);
            let end = if overload { 60 } else { 12 };
            let visible = events.check(end, earliest_end - motion.origin, mode == 3)?;
            if overload {
                assert!(hr.frames_sent >= 10, "持续滚动不能只发送首尾帧");
            }
            if mode == 4 {
                assert!(cr.frames_delivered >= 10, "普通慢解码必须保持运动画面");
                assert!(visible.len() >= 10, "不能用同源补清代替动作 {visible:?}");
                for band in [0..20, 20..40, 40..60] {
                    assert!(
                        visible.iter().any(|state| band.contains(state)),
                        "缺少运动阶段 {band:?}，实见 {visible:?}"
                    );
                }
            } else if mode == 3 {
                assert!(visible.len() < 61, "暂停后应跳过部分源状态 {visible:?}");
            } else if mode == 0 {
                assert!(cr.frames_delivered >= 2, "短突发必须产生多帧");
                assert!(visible.len() >= 2, "短突发没有可见变化 {visible:?}");
            }
        }
    }
    if cfg!(feature = "webrtc") || !stage_enabled {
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
async fn office_burst_to_40ms_decoder_keeps_motion_and_final_picture() -> TestResult {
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
