//! 新的解码路径不行时换回旧的：真实的连接、被控端会话、解码线程和换路径的逻辑，只有系统解码器是假的。
//! 新路径在每一步失败一遍，会话都要接着出画面、只换一次；重放不成时真的向被控端要到关键帧。
//!
//! 全局日志器每个进程只装一次，所以单独一个文件。
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use peerdesk_core::auth::Auth;
use peerdesk_core::crypto::Policy;
use peerdesk_core::frame::Picture;
use peerdesk_core::proto::Caps;
use peerdesk_core::screen::Workload;
use peerdesk_core::session::SessionConfig;
use peerdesk_mobile::backend::{Backend, OpenError, Platform, Selection, Setup, SystemDecoder};
use peerdesk_mobile::pump::SystemCodec;
use peerdesk_mobile::timing::PhoneTimer;
use peerdesk_mobile::{DecoderFactory, ScreenSink, Session, SinkFactory};
use peerdesk_net::demo::DemoDesktop;
use peerdesk_net::host::{self, HostOptions, InputSink};
use peerdesk_net::viewer::ViewTarget;
use peerdesk_net::{Identity, Node};

/// 旧路径解一帧要多久：比送帧时当场等的 10 毫秒长，“一解完就显示”在旧路径上也要成立。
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

/// 新路径送得进去，取的时候出错或者永远没有。
struct Broken {
    error: bool,
    fed: bool,
}

impl SystemCodec for Broken {
    fn submit(&mut self, _data: &[u8], _pts: u64, _wait: Duration) -> Result<bool, String> {
        self.fed = true;
        Ok(true)
    }

    fn show_next(&mut self, wait: Duration) -> Result<Option<u64>, String> {
        if self.error && self.fed {
            return Err("取解码结果失败：-10000".to_owned());
        }
        std::thread::sleep(wait);
        Ok(None)
    }
}

/// 打开一次：哪条路径、画面多大、什么时候。
type Opening = (Backend, (u16, u16), Instant);
type Opened = Arc<Mutex<Vec<Opening>>>;

/// 桌面的大小。刚连上时被控端先发一个小尺寸的关键帧，再换到这个尺寸。
const FULL: (u16, u16) = (640, 360);

struct Fake {
    fails: &'static str,
    /// 旧路径第一次重放时打不开。
    stubborn: bool,
    frames: Frames,
    opened: Opened,
}

impl Fake {
    fn compat_opens(&self) -> usize {
        let opened = self.opened.lock().unwrap();
        opened.iter().filter(|o| o.0 == Backend::Compat).count()
    }
}

impl Platform for Fake {
    fn default_name(&self) -> Option<String> {
        Some("c2.test.avc.decoder".to_owned())
    }

    fn open(
        &self,
        backend: Backend,
        setup: &Setup<'_>,
    ) -> Result<Box<dyn SystemCodec + Send>, OpenError> {
        // 打开要用关键帧里的参数，所以每次打开都说明来了一个关键帧
        assert!(!setup.sps.is_empty() && !setup.pps.is_empty());
        self.opened
            .lock()
            .unwrap()
            .push((backend, setup.size, Instant::now()));
        // 小尺寸时新路径是好的，到了原尺寸才坏
        if backend == Backend::Raw && setup.size == FULL {
            return match self.fails {
                "first_frames" | "no_output" => Ok(Box::new(Broken {
                    error: self.fails == "first_frames",
                    fed: false,
                })),
                stage => Err(OpenError {
                    stage,
                    detail: "系统不给".to_owned(),
                }),
            };
        }
        // 旧路径前几次也打不开（默认的、两个软件的各一次）：重放不成，只能靠新的关键帧
        if self.stubborn && backend == Backend::Compat && self.compat_opens() <= 3 {
            return Err(OpenError {
                stage: "create",
                detail: "系统还没放开".to_owned(),
            });
        }
        Ok(Box::new(SlowCodec {
            inside: VecDeque::new(),
            frames: Arc::clone(&self.frames),
        }))
    }
}

/// 跑一次访问，直到旧路径上有了画面并且停下来。返回打开过的路径、每一帧、最后的选择、这次的日志。
fn visit(
    case: &str,
    fails: &'static str,
    manual: bool,
    script: Vec<(Workload, u32)>,
) -> (Vec<Opening>, (Backend, String), String) {
    let dir = std::env::temp_dir().join(format!("peerdesk-fallback-{}-{case}", std::process::id()));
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
    let stubborn = case == "stubborn";
    let recv = dir.join("recv");
    rt.spawn(async move {
        let link = node.accept().await.unwrap().unwrap();
        let desktop = DemoDesktop::new(FULL.0, FULL.1, 1).with_script(script);
        let options = HostOptions::new(config, 30, recv);
        let _ = host::serve(link, options, Box::new(desktop), Box::new(Quiet)).await;
    });
    let (frames, opened) = (Frames::default(), Opened::default());
    let (shown, seen) = (Arc::clone(&frames), Arc::clone(&opened));
    let selection = Selection::new(manual);
    let chosen = selection.clone();
    let timer = PhoneTimer::new();
    let decoding = timer.clone();
    let decoder = DecoderFactory(Arc::new(move || {
        let platform = Fake {
            fails,
            stubborn,
            frames: Arc::clone(&shown),
            opened: Arc::clone(&seen),
        };
        Ok(Box::new(SystemDecoder::new(
            platform,
            chosen.clone(),
            decoding.clone(),
        )))
    }));
    let sink: SinkFactory = Arc::new(|| Box::new(Nop));
    let target = ViewTarget::Addr {
        addr,
        pin: Some(id.fingerprint()),
    };
    // 日志器只装一次，写在第一次访问的目录里：几次访问共用一个目录
    let logs = std::env::temp_dir().join(format!("peerdesk-fallback-{}", std::process::id()));
    let before = read(&logs).len();
    let session = Session::start_timed(
        logs.clone(),
        move || Ok(target),
        "",
        sink,
        Some(decoder),
        timer,
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "{case}：换了以后没有画面");
        let _ = session.next_event(Duration::from_millis(50));
        let compat = opened
            .lock()
            .unwrap()
            .iter()
            .find(|o| o.0 == Backend::Compat)
            .map(|o| o.2);
        let last = frames.lock().unwrap().last().map(|f| f.0);
        // 旧路径上有了画面，并且已经停下来一会了
        if compat.zip(last).is_some_and(|(since, ready)| {
            ready > since && ready.elapsed() > Duration::from_millis(700)
        }) {
            break;
        }
    }
    session.stop();
    while !matches!(
        session.next_event(Duration::from_secs(5)),
        Some(peerdesk_mobile::Event::Ended { .. })
    ) {}
    // 只看旧路径上的：换尺寸时关掉的解码器里可能还有一帧，本来就不会再显示
    let compat = opened
        .lock()
        .unwrap()
        .iter()
        .find(|o| o.0 == Backend::Compat)
        .unwrap()
        .2;
    for (ready, shown) in frames.lock().unwrap().iter().filter(|f| f.0 > compat) {
        let late = shown.unwrap().saturating_duration_since(*ready);
        assert!(late < Duration::from_millis(15), "{case}：晚了 {late:?}");
    }
    let log = read(&logs).get(before..).unwrap().to_owned();
    let opened = opened.lock().unwrap().clone();
    let _ = std::fs::remove_dir_all(dir);
    (opened, selection.current(), log)
}

fn read(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join("logs").join("peerdesk.log")).unwrap_or_default()
}

fn lines<'a>(log: &'a str, name: &str) -> Vec<&'a str> {
    log.lines()
        .filter_map(|l| l.split_once(&format!("stats: {name} v=1 ")).map(|x| x.1))
        .collect()
}

#[test]
fn every_failure_of_the_new_path_continues_on_the_old_one() {
    let typing = || vec![(Workload::Typing, 60), (Workload::Idle, 1_000_000)];
    let idle = || vec![(Workload::Idle, 1_000_000)];
    for (case, fails, script) in [
        ("create", "create", typing()),
        ("configure", "configure", typing()),
        ("start", "start", typing()),
        ("error", "first_frames", typing()),
        ("silent", "no_output", typing()),
        // 桌面一直不动，没有下一帧来推一把：也要自己发现、自己重放
        ("silent-idle", "no_output", idle()),
        ("error-idle", "first_frames", idle()),
        ("create-idle", "create", idle()),
        ("stubborn", "create", typing()),
    ] {
        let (opened, chosen, log) = visit(case, fails, false, script);
        let first_bad = opened
            .iter()
            .position(|o| o.0 == Backend::Raw && o.1 == FULL)
            .unwrap();
        let tries = if matches!(fails, "configure" | "start") {
            6
        } else {
            1
        };
        // 坏了以后：新路径的各档试完，旧路径打开一次，再没有别的。重放不成的那次多三下；这时尺寸已经到顶，
        // 被控端不会自己再发关键帧，旧路径后来能打开就说明关键帧是我们要来的
        let after: Vec<Backend> = opened.iter().skip(first_bad).map(|o| o.0).collect();
        let mut want = vec![Backend::Raw; tries];
        let stubborn = case == "stubborn";
        want.extend(vec![Backend::Compat; if stubborn { 4 } else { 1 }]);
        assert_eq!(after, want, "{case}：{opened:?}");
        assert_eq!(chosen, (Backend::Compat, format!("fallback:{fails}")));
        let fallback = lines(&log, "phone_decoder_fallback");
        assert_eq!(fallback.len(), 1, "{case}：{log}");
        let line = fallback.first().unwrap();
        println!("{case}：{line}");
        assert!(line.starts_with(&format!("from=raw to=compat reason={fails} ")));
        let gap = opened.last().unwrap().2 - opened.get(first_bad).unwrap().2;
        println!("{case}：从打开新路径到打开旧路径 {gap:?}");
        assert!(gap < Duration::from_secs(2), "{case}：{gap:?}");
        let replay = lines(&log, "phone_decoder_replay");
        println!("{case}：{replay:?}");
        assert_eq!(replay.len(), 1);
        let ok = replay.first().unwrap().starts_with("ok=true ");
        assert_eq!(ok, !stubborn, "{case}");
        let decoders = lines(&log, "phone_decoder");
        assert!(decoders
            .last()
            .unwrap()
            .ends_with(&format!("backend=compat why=fallback:{fails}")));
        assert!(lines(&log, "phone_end")
            .first()
            .unwrap()
            .ends_with(" backend=compat"));
    }

    // 用户在设置里选了旧路径：从头到尾不碰新的
    let (opened, chosen, log) = visit("manual", "create", true, typing());
    assert!(opened.iter().all(|o| o.0 == Backend::Compat), "{opened:?}");
    assert_eq!(chosen, (Backend::Compat, "manual".to_owned()));
    assert!(lines(&log, "phone_decoder_fallback").is_empty());
    assert!(lines(&log, "phone_decoder")
        .first()
        .unwrap()
        .ends_with("backend=compat why=manual"));
    let logs = std::env::temp_dir().join(format!("peerdesk-fallback-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(logs);
}
