//! 真机反馈“手机上打字慢”的回归：系统解码器要 15 毫秒才出画面时，停下打字之后的最后一帧也要一解完就显示，
//! 不能压到下一帧到了才取。真实的连接、被控端会话和解码线程，只有系统解码器是假的（按时间吐画面）。
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use peerdesk_core::auth::Auth;
use peerdesk_core::crypto::Policy;
use peerdesk_core::frame::Picture;
use peerdesk_core::proto::Caps;
use peerdesk_core::screen::{Screen, Workload};
use peerdesk_core::session::SessionConfig;
use peerdesk_core::video::{FrameHeader, VideoDecoder};
use peerdesk_mobile::pump::{Pump, SystemCodec};
use peerdesk_mobile::timing::PhoneTimer;
use peerdesk_mobile::{DecoderFactory, ScreenSink, Session, SinkFactory};
use peerdesk_net::demo::DemoDesktop;
use peerdesk_net::host::{self, HostOptions, InputSink};
use peerdesk_net::viewer::ViewTarget;
use peerdesk_net::{Identity, Node};

/// 解一帧要多久：比送帧时当场等的 10 毫秒长。
const DECODE: Duration = Duration::from_millis(15);

struct Quiet;
impl InputSink for Quiet {
    fn inject(&mut self, _event: &peerdesk_core::input::InputEvent) {}
}

struct Nop;
impl ScreenSink for Nop {
    fn present(&mut self, _picture: &Picture) {}
}

/// 每一帧：什么时候该有输出，什么时候真的交给了屏幕。
type Frames = Arc<Mutex<Vec<(Instant, Option<Instant>)>>>;

/// 假的系统解码器。
struct SlowCodec {
    inside: VecDeque<(u64, usize, Instant)>,
    frames: Frames,
}

impl SystemCodec for SlowCodec {
    fn submit(&mut self, _data: &[u8], pts: u64, _wait: Duration) -> Result<bool, String> {
        let ready = Instant::now() + DECODE;
        let mut frames = self.frames.lock().unwrap();
        self.inside.push_back((pts, frames.len(), ready));
        frames.push((ready, None));
        Ok(true)
    }

    fn show_next(&mut self, wait: Duration) -> Result<Option<u64>, String> {
        let Some((pts, index, ready)) = self.inside.front().copied() else {
            std::thread::sleep(wait);
            return Ok(None);
        };
        let left = ready.saturating_duration_since(Instant::now());
        std::thread::sleep(left.min(wait));
        if left > wait {
            return Ok(None);
        }
        self.inside.pop_front();
        if let Some(frame) = self.frames.lock().unwrap().get_mut(index) {
            frame.1 = Some(Instant::now());
        }
        Ok(Some(pts))
    }
}

/// 和 Android 的解码器同一种接法。
struct SlowDecoder {
    pump: Pump,
    codec: SlowCodec,
}

fn picture(shown: u32) -> Option<Picture> {
    (shown > 0).then_some(Picture::Presented {
        width: 640,
        height: 360,
    })
}

impl VideoDecoder for SlowDecoder {
    fn decode(
        &mut self,
        header: &FrameHeader,
        data: &[u8],
    ) -> Result<Option<&Screen>, peerdesk_core::Error> {
        self.decode_picture(header, data).map(|_| None)
    }
    fn screen(&self) -> Option<&Screen> {
        None
    }
    fn decode_picture(
        &mut self,
        _header: &FrameHeader,
        data: &[u8],
    ) -> Result<Option<Picture>, peerdesk_core::Error> {
        Ok(picture(self.pump.feed(&mut self.codec, data).unwrap()))
    }
    fn awaiting_output(&self) -> bool {
        self.pump.awaiting()
    }
    fn wait_output(&mut self, wait: Duration) -> Result<Option<Picture>, peerdesk_core::Error> {
        Ok(picture(self.pump.wait(&mut self.codec, wait).unwrap()))
    }
}

#[test]
fn the_last_frame_before_a_pause_is_shown_as_soon_as_it_is_decoded() {
    let dir = std::env::temp_dir().join(format!("peerdesk-late-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let id = Identity::generate().unwrap();
    let policy = Policy::recommended();
    let node = rt
        .block_on(async { Node::bind(([127, 0, 0, 1], 0).into(), &id, &policy) })
        .unwrap();
    let addr = node.local_addr().unwrap();
    let config = SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: Caps::ALL,
        policy,
        auth: Auth::Open,
        binding: Vec::new(),
    };
    let recv = dir.join("recv");
    rt.spawn(async move {
        let link = node.accept().await.unwrap().unwrap();
        // 打 30 帧的字，然后什么都不动
        let desktop = DemoDesktop::new(640, 360, 1)
            .with_script(vec![(Workload::Typing, 30), (Workload::Idle, 1_000_000)]);
        let options = HostOptions::new(config, 30, recv);
        let _ = host::serve(link, options, Box::new(desktop), Box::new(Quiet)).await;
    });
    let frames = Frames::default();
    let decoded = Arc::clone(&frames);
    let decoder = DecoderFactory(Arc::new(move || {
        Ok(Box::new(SlowDecoder {
            pump: Pump::new(PhoneTimer::new()),
            codec: SlowCodec {
                inside: VecDeque::new(),
                frames: Arc::clone(&decoded),
            },
        }))
    }));
    let sink: SinkFactory = Arc::new(|| Box::new(Nop));
    let session = Session::start(
        dir.join("phone"),
        ViewTarget::Addr {
            addr,
            pin: Some(id.fingerprint()),
        },
        "",
        sink,
        Some(decoder),
    );
    // 等画面停下来：有帧之后连续 700 毫秒没有新的
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "画面没有停下来");
        let _ = session.next_event(Duration::from_millis(50));
        let last = frames.lock().unwrap().last().map(|f| f.0);
        if last.is_some_and(|ready| ready.elapsed() > Duration::from_millis(700)) {
            break;
        }
    }
    let frames = frames.lock().unwrap().clone();
    assert!(frames.len() > 10, "{}", frames.len());
    let last = frames.last().unwrap();
    assert!(last.1.is_some(), "停下之后的最后一帧一直没有显示");
    let mut late: Vec<Duration> = frames
        .iter()
        .map(|(ready, shown)| shown.unwrap().saturating_duration_since(*ready))
        .collect();
    let last = *late.last().unwrap();
    late.sort_unstable();
    println!(
        "{} 帧，解完到显示：中位 {:?}，最后一帧 {last:?}，最慢 {:?}",
        late.len(),
        late[late.len() / 2],
        late[late.len() - 1]
    );
    assert!(late[late.len() / 2] < Duration::from_millis(4), "{late:?}");
    assert!(last < Duration::from_millis(15), "最后一帧晚了 {last:?}");
    session.stop();
    let _ = std::fs::remove_dir_all(dir);
}
