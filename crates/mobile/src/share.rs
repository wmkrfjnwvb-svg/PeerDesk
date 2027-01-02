//! Android 临时远程协助。只有本机完成系统授权后才创建，一个口令只服务一条画面会话。
//! 设备注册、口令证明、视频编码与桌面共用。不能从手机端打开文件、终端、剪贴板或电源服务。
use crate::{caps, json_string, resolve_server, stopped};
use peerdesk_core::auth::{Auth, Limiter};
use peerdesk_core::crypto::Policy;
use peerdesk_core::frame::Frame;
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Purpose;
use peerdesk_core::screen::Screen;
use peerdesk_core::session::SessionConfig;
use peerdesk_net::host::{self, Admission, HostOptions, InputSink, Permissions, ScreenSource};
use peerdesk_net::rendezvous::{answer, register, Server};
use peerdesk_net::{Identity, NetError, Node};
use std::collections::VecDeque;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::watch;

const WAIT: Duration = Duration::from_secs(300);
const MAX_EDGE: u16 = 1280;

struct Pixels {
    frame: Frame,
    generation: u64,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct Projection {
    size: (u16, u16),
    active: AtomicBool,
    pixels: Mutex<Pixels>,
}

impl Projection {
    fn new(width: u16, height: u16) -> Option<Arc<Self>> {
        if [width, height]
            .iter()
            .any(|n| !(2..=MAX_EDGE).contains(n) || n % 2 != 0)
        {
            return None;
        }
        Some(Arc::new(Self {
            size: (width, height),
            active: AtomicBool::new(true),
            pixels: Mutex::new(Pixels {
                frame: Frame::rgb(Screen::new(width, height, 0)),
                generation: 0,
                wake: None,
            }),
        }))
    }
    // ImageReader 的 rowStride 可包含对齐填充，最后一行通常没有末尾填充。绝不保留 Java 的内存。
    fn submit(&self, data: &[u8], row: usize, pixel: usize) -> bool {
        let (w, h) = (usize::from(self.size.0), usize::from(self.size.1));
        if !self.active.load(Ordering::Acquire) || !(4..=16).contains(&pixel) || row < w * pixel {
            return false;
        }
        let Some(last) = row
            .checked_mul(h - 1)
            .and_then(|n| n.checked_add((w - 1) * pixel + 3))
        else {
            return false;
        };
        if data.len() < last {
            return false;
        }
        let mut rgb = Vec::with_capacity(w * h);
        for line in data.chunks(row).take(h) {
            for bytes in line.chunks(pixel).take(w) {
                let [r, g, b, ..] = bytes else {
                    return false;
                };
                rgb.push(u32::from_be_bytes([0, *r, *g, *b]));
            }
        }
        let Ok(screen) = Screen::from_pixels(self.size.0, self.size.1, rgb) else {
            return false;
        };
        let wake = {
            let mut pixels = self.pixels.lock().unwrap_or_else(PoisonError::into_inner);
            if !self.active.load(Ordering::Acquire) {
                return false;
            }
            pixels.frame = Frame::rgb(screen);
            pixels.generation = pixels.generation.wrapping_add(1);
            pixels.wake.clone()
        };
        if let Some(wake) = wake {
            wake();
        }
        true
    }
}
struct Source {
    projection: Arc<Projection>,
    sampled_generation: u64,
}

impl Source {
    fn new(projection: Arc<Projection>) -> Self {
        Self {
            projection,
            sampled_generation: 0,
        }
    }
}

impl ScreenSource for Source {
    fn picture_epoch(&self) -> Option<u64> {
        self.projection.active.load(Ordering::Acquire).then_some(1)
    }
    fn frame(&mut self) -> Option<Frame> {
        let pixels = self
            .projection
            .pixels
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.picture_epoch()?;
        self.sampled_generation = pixels.generation;
        Some(pixels.frame.clone())
    }
    fn native_size(&self) -> Option<(u16, u16)> {
        Some(self.projection.size)
    }
    fn change_seq(&self) -> Option<u64> {
        Some(self.sampled_generation)
    }
    fn on_new_frame(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.projection
            .pixels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .wake = Some(wake);
    }
}

type Events = mpsc::SyncSender<String>;
struct Controls {
    grant_server: Server,
    lease: Arc<Mutex<Option<host::PeerLease>>>,
    input: bool,
    events: Events,
    projection: Arc<Projection>,
    stop: watch::Sender<bool>,
}
impl InputSink for Controls {
    fn inject(&mut self, event: &InputEvent) {
        if !self.input || !self.projection.active.load(Ordering::Acquire) {
            return;
        }
        let body = match event {
            InputEvent::MouseMove { x, y } => format!(r#""type":"move","x":{x},"y":{y}"#),
            InputEvent::MouseRelative { .. } => return,
            InputEvent::MouseButton { button, down } => {
                format!(r#""type":"button","button":{button},"down":{down}"#)
            }
            InputEvent::Wheel { dx, dy } => format!(r#""type":"wheel","dx":{dx},"dy":{dy}"#),
            InputEvent::Key { code, down } => {
                format!(r#""type":"key","code":{code},"down":{down}"#)
            }
            InputEvent::Text(text) => format!(r#""type":"text","text":{}"#, json_string(text)),
            InputEvent::ReleaseAll => r#""type":"release""#.to_owned(),
        };
        // 不能丢掉抬键或把旧操作在积压后重放。接收端不再排空队列时立即结束本次协助。
        if self.events.try_send(format!("{{{body}}}")).is_err() {
            self.projection.active.store(false, Ordering::Release);
            let _ = self.stop.send(true);
        }
    }
}

pub(super) struct Host {
    lease: Arc<Mutex<Option<host::PeerLease>>>,
    projection: Arc<Projection>,
    events: mpsc::Receiver<String>,
    stop: watch::Sender<bool>,
    finished: bool,
}

impl Host {
    pub(super) fn start(
        dir: PathBuf,
        server: String,
        width: u16,
        height: u16,
        input: bool,
    ) -> Option<Self> {
        Self::start_on(
            dir,
            server,
            width,
            height,
            input,
            peerdesk_net::rendezvous::OFFICIAL_SERVER,
        )
    }
    fn start_on(
        dir: PathBuf,
        server: String,
        width: u16,
        height: u16,
        input: bool,
        grant_server: Server,
    ) -> Option<Self> {
        if dir.as_os_str().is_empty() {
            return None;
        }
        let projection = Projection::new(width, height)?;
        let (tx, events) = mpsc::sync_channel(512);
        let (stop, mut cancel) = watch::channel(false);
        let lease = Arc::new(Mutex::new(None));
        let controls = Controls {
            grant_server,
            lease: lease.clone(),
            input,
            events: tx.clone(),
            projection: projection.clone(),
            stop: stop.clone(),
        };
        std::thread::Builder::new()
            .name("peerdesk-assist".into())
            .spawn(move || {
                let run = || -> Result<(), NetError> {
                    let server = resolve_server(&server).map_err(NetError::Connect)?;
                    let runtime = tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(2)
                        .enable_all()
                        .build()
                        .map_err(|e| NetError::Io(e.to_string()))?;
                    runtime.block_on(async move {
                        tokio::select! {biased;
                            ()=stopped(&mut cancel)=>Ok(()),
                            r=serve(dir,server,controls)=>r
                        }
                    })
                };
                let (kind, message) = match run() {
                    Ok(()) => ("ended", String::new()),
                    Err(error) => ("error", error.to_string()),
                };
                let _ = tx.try_send(format!(
                    r#"{{"type":"{kind}","message":{}}}"#,
                    json_string(&message)
                ));
            })
            .ok()?;
        Some(Self {
            lease,
            projection,
            events,
            stop,
            finished: false,
        })
    }
    pub(super) fn set_lease(&self, current: String, next: String, remaining: u64) {
        *self.lease.lock().unwrap_or_else(PoisonError::into_inner) =
            host::PeerLease::new([current, next], remaining);
    }
    pub(super) fn frame(&self, data: &[u8], row: usize, pixel: usize) -> bool {
        self.projection.submit(data, row, pixel)
    }
    pub(super) fn poll(&mut self) -> Option<String> {
        if self.finished {
            return None;
        }
        if !self.projection.active.load(Ordering::Acquire) {
            self.finished = true;
            return Some(r#"{"type":"ended","message":""}"#.into());
        }
        match self.events.try_recv() {
            Ok(event) => Some(event),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.finished = true;
                Some(r#"{"type":"ended","message":""}"#.into())
            }
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.projection.active.store(false, Ordering::Release);
        let _ = self.stop.send(true);
    }
}

fn password() -> Result<String, NetError> {
    // 每次授权重新生成。32 个无歧义字符，不持久化，不记录日志。
    let chars = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
    let mut bytes = [0u8; 10];
    getrandom::getrandom(&mut bytes).map_err(|_| NetError::Io("无法生成临时密码".into()))?;
    Ok(bytes
        .iter()
        .filter_map(|b| chars.get(usize::from(*b & 31)).copied().map(char::from))
        .collect())
}

fn options(identity: &Identity, dir: PathBuf, secret: &str, input: bool) -> HostOptions {
    let config = SessionConfig {
        device_id: identity.device_id(),
        region: String::new(),
        caps: caps(),
        policy: Policy::recommended(),
        auth: Auth::Password(secret.into()),
        binding: Vec::new(),
    };
    let mut opts = HostOptions::new(config, 20, dir);
    opts.name = "Android".into();
    opts.view_only = !input;
    opts.permissions = Permissions {
        input,
        files: false,
        clipboard: false,
        audio: false,
        terminal: false,
    };
    opts
}

async fn serve(dir: PathBuf, server: Server, controls: Controls) -> Result<(), NetError> {
    let identity = Identity::load_or_create(&dir)?;
    let bind = [
        (Ipv6Addr::UNSPECIFIED, 0).into(),
        (Ipv4Addr::UNSPECIFIED, 0).into(),
    ];
    let node = Arc::new(Node::bind_first(&bind, &identity, &Policy::recommended())?);
    let mut registration = tokio::time::timeout(Duration::from_secs(30), register(&node, &server))
        .await
        .map_err(|_| NetError::Timeout("手机协助登记"))??;
    let _hosting = peerdesk_net::connlog::hosting();
    let password = password()?;
    controls
        .events
        .try_send(format!(
            r#"{{"type":"ready","code":"{:09}","password":"{password}","fingerprint":"{}"}}"#,
            registration.code,
            peerdesk_net::identity::to_hex(&identity.fingerprint())
        ))
        .map_err(|_| NetError::Closed("手机已停止共享".into()))?;
    let mut shims = VecDeque::new();
    let limiter = Arc::new(Mutex::new(Limiter::default()));
    let admission = async {
        loop {
            tokio::select! {
                request=registration.incoming.recv()=>{
                    let request=request.ok_or_else(||NetError::Closed("手机协助登记已断开".into()))?;
                    shims.extend(answer(&node,&request).await.ok().flatten());
                    while shims.len()>8 {shims.pop_front();}
                }
                pending=node.accept()=>{
                    let Some(link)=pending else{return Err(NetError::Closed("已停止等待连接".into()));};
                    let Ok(link)=link else{continue;};
                    let id=peerdesk_net::connlog::link_id(&link);
                    let mut opts=options(&identity,dir.clone(),&password,controls.input);
                    opts.limiter=limiter.clone();
                    if server.addr == controls.grant_server.addr {
                        opts.peer_lease=controls.lease.lock().unwrap_or_else(PoisonError::into_inner).clone();
                    }
                    let result=host::admit(link,opts,|purpose|async move{
                        if matches!(purpose,Purpose::PICTURE|Purpose::VIEW_ONLY){Ok(())}
                        else{Err("手机仅允许本次屏幕协助".into())}
                    }).await;
                    if let Ok(Admission::Accepted(session,()))=result{return Ok((session,id));}
                }
            }
        }
    };
    let (session, link_id) = tokio::time::timeout(WAIT, admission)
        .await
        .map_err(|_| NetError::Timeout("手机协助等待已过期，请重新发起"))??;
    // 不再接受新连接。保持当前连接依赖的中继转发器，直至会话结束。
    drop(registration);
    controls
        .events
        .try_send(r#"{"type":"connected"}"#.into())
        .map_err(|_| NetError::Closed("手机已停止共享".into()))?;
    let source = Source::new(controls.projection.clone());
    let started = std::time::Instant::now();
    let result = session
        .serve_picture(Box::new(source), Box::new(controls))
        .await;
    peerdesk_net::connlog::host_end(
        &link_id,
        started.elapsed(),
        result.as_ref().map(|r| r.end.as_str()),
    );
    node.close();
    result.map(|_| ())
}

#[cfg(test)]
mod tests;
