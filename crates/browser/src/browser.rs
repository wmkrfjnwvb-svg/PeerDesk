//! 一个专属 Chrome：启动、标签、导航、取画面、输入、网页弹框、下载、安全规则。
//!
//! 结构：
//! - [`Browser`] 是调用方拿着的句柄，方法都作用在“当前标签”上（和用户看到的一致）；
//! - 后台一个路由任务读 CDP 事件：维护标签列表、把画面帧交给 [`Frames`]、把弹框和下载等交给
//!   [`BrowserEvents`]、放行或拦截网页的请求（`Fetch`）、转告代理拦下的连接；
//! - 新标签（包括网页 `window.open` 打开的）用 `Target.setAutoAttach` 自动接上，并且停在加载之前
//!   （`waitForDebuggerOnStart`），设好视口、弹框和选文件拦截之后才放行；准备好之后切过去，
//!   和 Chrome 前台打开新标签一样；
//! - 只有当前标签可见（`Target.activateTarget`），screencast 也只开在当前标签上：实测后台标签的
//!   页面是隐藏状态，不出帧。切换标签时停旧的、开新的；
//! - 标签的标题另外查：`Target.targetInfoChanged` 只在地址变化时发（见 [`refresh_titles`]）。
//!
//! 安全规则（启动时设好，所有标签生效）：
//! - 本地过滤代理（[`crate::proxy`]）；
//! - 浏览器级的 `Fetch.enable`：所有标签、弹出窗口的请求都先到这里，只放行 http、https
//!   （实测 `file://` 被拦下，显示 `ERR_BLOCKED_BY_CLIENT`）；
//! - 标签地址守卫：`chrome://` 这类内部页面不经过 `Fetch`，标签的地址一旦变成不允许的，立刻换成空白页；
//! - `Browser.setDownloadBehavior`：下载只落到专属目录的 `downloads/`；
//! - 摄像头、麦克风、定位、通知、屏幕共享、读剪贴板、访问局域网的权限一律拒绝；
//! - 选文件框被拦截，不弹出来（上传以后做），网页的 `<input type=file>` 拿不到主人的文件。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::cdp::{Cdp, Event, Events, Pending, SessionId};
use crate::frame::{base64_decode, decode_jpeg, decode_png, Frame, Image};
use crate::input::BrowserInput;
use crate::launcher::{chrome_args, find_chrome, HostOs, LaunchOptions, Viewport};
use crate::proxy::{self, Blocked};
use crate::spawn::{spawn, ChromeProcess};
use crate::url::{check_url, request_allowed, tab_url_allowed};
use crate::Error;

/// 导航的期限：要等网站应答。
const NAVIGATE_TIMEOUT: Duration = Duration::from_secs(30);
/// 关浏览器时等它自己退出多久。
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// 多久查一次标签的标题（见 [`refresh_titles`]）。
const TITLE_POLL: Duration = Duration::from_secs(1);

/// 默认拒绝的权限（`Browser.setPermission` 的名字，和网页的 Permissions API 一致）。
const DENIED_PERMISSIONS: [&str; 7] = [
    "camera",
    "microphone",
    "geolocation",
    "notifications",
    "display-capture",
    "clipboard-read",
    "local-network-access",
];

/// 一个标签（CDP 的 targetId）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabId(pub String);

/// 标签的信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabInfo {
    /// 标签。
    pub id: TabId,
    /// 地址。
    pub url: String,
    /// 标题。
    pub title: String,
    /// 由哪个标签打开（网页的 `window.open`、`target=_blank`）。
    pub opener: Option<TabId>,
}

/// 网页弹框的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    /// `alert`。
    Alert,
    /// `confirm`。
    Confirm,
    /// `prompt`。
    Prompt,
    /// 离开页面前的确认（`beforeunload`）。
    BeforeUnload,
}

/// 下载的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState {
    /// 下载中。
    InProgress,
    /// 下载完了。
    Completed,
    /// 取消了。
    Canceled,
}

/// 浏览器发生的事，交给界面显示。
#[derive(Debug, Clone, PartialEq)]
pub enum BrowserEvent {
    /// 新开了一个标签。
    TabOpened(TabInfo),
    /// 标签的地址或标题变了。
    TabChanged(TabInfo),
    /// 标签关了。
    TabClosed(TabId),
    /// 切换到了这个标签（画面和输入都跟着它）。
    TabActivated(TabId),
    /// 标签的网页崩溃了。
    TabCrashed(TabId),
    /// 新标签准备失败（设视口、开弹框通知之类出错），这个标签用不了。
    TabFailed {
        /// 标签。
        tab: TabId,
        /// 原因。
        reason: String,
    },
    /// 网页弹框，要用 [`Browser::handle_dialog`] 回答，否则网页一直等着。
    Dialog {
        /// 哪个标签。
        tab: TabId,
        /// 种类。
        kind: DialogKind,
        /// 网页给的文字。
        message: String,
        /// `prompt` 的默认值。
        default_prompt: String,
    },
    /// 弹框关了（回答了，或者网页换了）。
    DialogClosed(TabId),
    /// 网页想打开选文件框，被拦下了（上传还没做）。
    FileChooserBlocked(TabId),
    /// 一次访问被安全规则拦下了。
    Blocked {
        /// 地址或 `主机:端口`。
        target: String,
        /// 原因。
        reason: String,
    },
    /// 开始下载。
    DownloadStarted {
        /// 下载的编号。
        id: String,
        /// 下载的地址。
        url: String,
        /// 文件名。
        file_name: String,
    },
    /// 下载的进度。
    DownloadProgress {
        /// 下载的编号。
        id: String,
        /// 收到的字节数。
        received: u64,
        /// 总字节数（不知道时为 0）。
        total: u64,
        /// 状态。
        state: DownloadState,
    },
    /// 和 Chrome 的连接断了（Chrome 退出、崩溃、被杀），之后什么都做不了。
    Closed(String),
}

/// 事件流。和 Chrome 的连接断了（最后一个事件是 [`BrowserEvent::Closed`]）或者 [`Browser`] 释放之后，
/// [`BrowserEvents::next`] 返回 `None`。
#[derive(Debug)]
pub struct BrowserEvents {
    rx: mpsc::UnboundedReceiver<BrowserEvent>,
}

impl BrowserEvents {
    /// 下一个事件。
    pub async fn next(&mut self) -> Option<BrowserEvent> {
        self.rx.recv().await
    }

    /// 不等待，有就拿一个。
    pub fn try_next(&mut self) -> Option<BrowserEvent> {
        self.rx.try_recv().ok()
    }
}

/// screencast 的参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreencastOptions {
    /// JPEG 质量（0..=100）。
    pub quality: u8,
    /// 画面最大宽度（像素），超过时 Chrome 缩小。
    pub max_width: Option<u32>,
    /// 画面最大高度（像素）。
    pub max_height: Option<u32>,
    /// 每 n 帧发一帧。
    pub every_nth_frame: u32,
}

impl Default for ScreencastOptions {
    fn default() -> Self {
        Self {
            quality: 80,
            max_width: None,
            max_height: None,
            every_nth_frame: 1,
        }
    }
}

impl ScreencastOptions {
    fn params(self) -> Value {
        let mut params = serde_json::Map::new();
        params.insert("format".into(), json!("jpeg"));
        params.insert("quality".into(), json!(self.quality.min(100)));
        params.insert("everyNthFrame".into(), json!(self.every_nth_frame.max(1)));
        if let Some(w) = self.max_width {
            params.insert("maxWidth".into(), json!(w));
        }
        if let Some(h) = self.max_height {
            params.insert("maxHeight".into(), json!(h));
        }
        Value::Object(params)
    }
}

/// 收到的一帧，还没解码。
#[derive(Debug)]
struct RawFrame {
    tab: TabId,
    session: SessionId,
    ack_id: Value,
    data: String,
    captured_at: Option<f64>,
    received_at: Instant,
}

/// 一帧的确认。调用方处理完这一帧（例如编码器编完）再调用 [`FrameAck::ack`]。
/// 丢掉不确认时也会在释放时确认。调用方手里最多压着一帧没确认（见 [`Frames`]）。
#[derive(Debug)]
pub struct FrameAck {
    cdp: Cdp,
    session: SessionId,
    id: Value,
    done: bool,
}

impl FrameAck {
    /// 确认这一帧。
    pub fn ack(mut self) -> Result<(), Error> {
        self.done = true;
        self.send()
    }

    fn send(&self) -> Result<(), Error> {
        self.cdp.send_detached(
            "Page.screencastFrameAck",
            &json!({"sessionId": self.id}),
            Some(&self.session),
        )
    }
}

impl Drop for FrameAck {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.send();
        }
    }
}

/// 等着交给调用方的帧：只留最新的一帧。
#[derive(Debug, Default)]
struct FrameSlot {
    latest: Option<RawFrame>,
    /// 当前视口（CSS 像素），用来认出过渡帧（见 [`Frames::next`]）。
    viewport: (u32, u32),
    /// 连接断了或者浏览器释放了：帧流结束。
    closed: bool,
    /// 调用方把帧流丢了：来的帧直接确认。
    abandoned: bool,
}

/// 帧的交接处。
///
/// 为什么只留最新一帧：Chrome 自己限制没确认的帧数，实测 Chrome 153 发出 3 帧没确认就不再发，这期间画面的
/// 变化直接丢掉，确认之后也不补发，停下来的最后画面就再也收不到了（协议里也没有参数能改这个上限）。
/// 所以新帧到了，还没被取走的旧帧马上确认、丢掉：没确认的帧最多两帧（这里一帧、调用方手里一帧），
/// Chrome 不会停，最后的画面一定送到；调用方慢时取到的总是最新画面，内存里也只压着一帧。
#[derive(Debug, Default)]
struct FrameQueue {
    slot: Mutex<FrameSlot>,
    ready: tokio::sync::Notify,
}

impl FrameQueue {
    fn lock(&self) -> MutexGuard<'_, FrameSlot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 放进一帧。返回要马上确认的帧：被顶掉的旧帧，或者没人要的这一帧。
    fn put(&self, frame: RawFrame) -> Option<RawFrame> {
        let mut slot = self.lock();
        if slot.closed || slot.abandoned {
            return Some(frame);
        }
        let old = slot.latest.replace(frame);
        drop(slot);
        self.ready.notify_one();
        old
    }

    /// 切换标签后，丢掉旧标签还没被取走的帧，返回要确认的帧。
    fn discard_other(&self, session: &SessionId) -> Option<RawFrame> {
        let mut slot = self.lock();
        let stale = slot
            .latest
            .as_ref()
            .is_some_and(|frame| &frame.session != session);
        if stale {
            slot.latest.take()
        } else {
            None
        }
    }

    fn set_viewport(&self, viewport: Viewport) {
        self.lock().viewport = (viewport.width, viewport.height);
    }

    /// 结束帧流：等着的调用方醒来拿到 `None`。
    fn close(&self) {
        let mut slot = self.lock();
        slot.closed = true;
        slot.latest = None;
        drop(slot);
        self.ready.notify_one();
    }
}

/// 确认一帧。
fn ack_frame(cdp: &Cdp, session: &SessionId, ack_id: &Value) {
    // 连接断了确认不了，也不用确认了。
    let _ = cdp.send_detached(
        "Page.screencastFrameAck",
        &json!({"sessionId": ack_id}),
        Some(session),
    );
}

/// 连续丢掉几帧过渡帧之后不再丢（宁可尺寸不对，也不能没有画面）。
const MAX_SKIPPED: u32 = 3;

/// 画面的比例和视口（CSS 像素）一致。Chrome 缩小画面时保持比例，允许一个像素的取整误差。
fn matches_viewport(width: u32, height: u32, (css_width, css_height): (u32, u32)) -> bool {
    let cross = u64::from(width) * u64::from(css_height);
    let other = u64::from(height) * u64::from(css_width);
    cross.abs_diff(other) <= u64::from(css_width.max(css_height))
}

/// screencast 的帧流。只交最新的一帧：调用方取得慢时，中间的帧被跳过（理由见 `FrameQueue`）。
/// 画面静止时 Chrome 不发帧（实测静止 1 秒 0 帧）。
#[derive(Debug)]
pub struct Frames {
    queue: Arc<FrameQueue>,
    cdp: Cdp,
    /// 连续丢掉的过渡帧。
    skipped: u32,
}

impl Drop for Frames {
    fn drop(&mut self) {
        let mut slot = self.queue.lock();
        slot.abandoned = true;
        if let Some(raw) = slot.latest.take() {
            ack_frame(&self.cdp, &raw.session, &raw.ack_id);
        }
    }
}

impl Frames {
    /// 下一帧（最新的画面），解码成 BGRA（在阻塞线程里解码）。和 Chrome 的连接断了或者 [`Browser`] 释放之后
    /// 返回 `None`。某一帧解码失败时返回这一帧的错误（这一帧已经确认），可以接着取下一帧。
    ///
    /// 比例和视口对不上的过渡帧不交出去：实测切到刚开的新标签时，第一帧有时是 1280×713（窗口减去浏览器
    /// 界面的大小，模拟的视口还没生效），十几毫秒后的下一帧才是 1280×800；改视口之后也会有旧尺寸的帧。
    /// 连续 3 帧都对不上就照常交出。
    pub async fn next(&mut self) -> Option<Result<(Frame, FrameAck), Error>> {
        loop {
            let (raw, viewport) = self.take().await?;
            let ack = FrameAck {
                cdp: self.cdp.clone(),
                session: raw.session,
                id: raw.ack_id,
                done: false,
            };
            let data = raw.data;
            let decoded = tokio::task::spawn_blocking(move || {
                let bytes = base64_decode(&data)?;
                decode_jpeg(&bytes).map(|image| (image, bytes.len()))
            })
            .await
            .map_err(|e| Error::Decode(format!("解码线程出错：{e}")))
            .and_then(|r| r);
            let (image, encoded_bytes) = match decoded {
                Ok(decoded) => decoded,
                Err(e) => return Some(Err(e)),
            };
            if !matches_viewport(image.width, image.height, viewport) && self.skipped < MAX_SKIPPED
            {
                // 丢掉过渡帧：`ack` 在这里释放，释放时确认。
                self.skipped += 1;
                continue;
            }
            self.skipped = 0;
            let frame = make_frame(
                raw.tab,
                image,
                encoded_bytes,
                raw.captured_at,
                raw.received_at,
                false,
            );
            return Some(Ok((frame, ack)));
        }
    }

    /// 等下一帧，连同取帧时的视口。
    async fn take(&self) -> Option<(RawFrame, (u32, u32))> {
        loop {
            {
                let mut slot = self.queue.lock();
                if let Some(raw) = slot.latest.take() {
                    return Some((raw, slot.viewport));
                }
                if slot.closed {
                    return None;
                }
            }
            self.queue.ready.notified().await;
        }
    }
}

fn make_frame(
    tab: TabId,
    image: Image,
    encoded_bytes: usize,
    captured_at: Option<f64>,
    received_at: Instant,
    lossless: bool,
) -> Frame {
    Frame {
        tab,
        width: image.width,
        height: image.height,
        bgra: image.bgra,
        captured_at,
        received_at,
        encoded_bytes,
        lossless,
    }
}

#[derive(Debug)]
struct Tab {
    info: TabInfo,
    session: Option<SessionId>,
    ready: bool,
}

#[derive(Debug)]
struct State {
    tabs: Vec<Tab>,
    active: Option<TabId>,
    viewport: Viewport,
    screencast: Option<ScreencastOptions>,
    /// screencast 正开在哪个会话上。
    casting: Option<SessionId>,
    /// 正在关浏览器：最后一个标签关了也不再补开空白页。
    closing: bool,
}

impl State {
    fn tab(&self, id: &TabId) -> Option<&Tab> {
        self.tabs.iter().find(|t| &t.info.id == id)
    }

    fn tab_mut(&mut self, id: &TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| &t.info.id == id)
    }

    fn by_session(&self, session: &SessionId) -> Option<&Tab> {
        self.tabs
            .iter()
            .find(|t| t.session.as_ref() == Some(session))
    }

    /// 当前标签和它的会话（准备好的才算）。
    fn active_session(&self) -> Result<(TabId, SessionId), Error> {
        let id = self.active.clone().ok_or(Error::NoTab)?;
        let tab = self.tab(&id).ok_or(Error::NoTab)?;
        match (&tab.session, tab.ready) {
            (Some(session), true) => Ok((id, session.clone())),
            (Some(_) | None, _) => Err(Error::NoTab),
        }
    }
}

#[derive(Debug)]
struct Shared {
    cdp: Cdp,
    state: Mutex<State>,
    /// 状态每变一次加一，等待者用它醒来重新检查。
    changed: watch::Sender<u64>,
    /// 连接断开后清空：事件流随之结束，等着的调用方不会一直挂着。
    events: Mutex<Option<mpsc::UnboundedSender<BrowserEvent>>>,
    frames: Arc<FrameQueue>,
    /// 切换标签、开关 screencast 一次只做一件，免得两边交错。
    switching: tokio::sync::Mutex<()>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn emit(&self, event: BrowserEvent) {
        // 调用方把事件流丢了、连接已经断了就不发。
        if let Some(events) = self
            .events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            let _ = events.send(event);
        }
    }

    /// 连接断了、浏览器释放了：结束事件流和帧流。
    fn end_streams(&self) {
        self.frames.close();
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }

    fn bump(&self) {
        self.changed.send_modify(|v| *v = v.wrapping_add(1));
    }

    /// 等状态满足条件。
    async fn wait_until<T>(
        &self,
        what: &str,
        timeout: Duration,
        mut check: impl FnMut(&State) -> Option<T>,
    ) -> Result<T, Error> {
        let mut changed = self.changed.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Some(value) = check(&self.lock()) {
                return Ok(value);
            }
            if let Some(reason) = self.cdp.closed_reason() {
                return Err(Error::Disconnected(reason));
            }
            if tokio::time::timeout_at(deadline, changed.changed())
                .await
                .is_err()
            {
                return Err(Error::Timeout {
                    method: format!("等{what}"),
                    after_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                });
            }
        }
    }
}

/// 建共享状态和交给调用方的事件流、帧流。
fn new_shared(cdp: Cdp, viewport: Viewport) -> (Arc<Shared>, BrowserEvents, Frames) {
    let (events_tx, events_rx) = mpsc::unbounded_channel();
    let frames = Arc::new(FrameQueue::default());
    frames.set_viewport(viewport);
    let shared = Arc::new(Shared {
        cdp: cdp.clone(),
        state: Mutex::new(State {
            tabs: Vec::new(),
            active: None,
            viewport,
            screencast: None,
            casting: None,
            closing: false,
        }),
        changed: watch::channel(0).0,
        events: Mutex::new(Some(events_tx)),
        frames: Arc::clone(&frames),
        switching: tokio::sync::Mutex::new(()),
    });
    let frames = Frames {
        queue: frames,
        cdp,
        skipped: 0,
    };
    (shared, BrowserEvents { rx: events_rx }, frames)
}

/// 设好安全规则：发现标签、下载目录、拒绝的权限、请求拦截、自动接上新标签。
async fn set_rules(cdp: &Cdp, downloads: &Path) -> Result<(), Error> {
    cdp.call(
        "Target.setDiscoverTargets",
        json!({"discover": true, "filter": [{"type": "page"}]}),
        None,
    )
    .await?;
    cdp.call(
        "Browser.setDownloadBehavior",
        json!({"behavior": "allow", "downloadPath": downloads, "eventsEnabled": true}),
        None,
    )
    .await?;
    for name in DENIED_PERMISSIONS {
        let denied = cdp
            .call(
                "Browser.setPermission",
                json!({"permission": {"name": name}, "setting": "denied"}),
                None,
            )
            .await;
        // 这个版本的 Chrome 还没有这种权限（参数错误）：没有可拒绝的，跳过；别的错误照常报。
        match denied {
            Ok(_) | Err(Error::Protocol { code: -32602, .. }) => {}
            Err(e) => return Err(e),
        }
    }
    // 浏览器级的 Fetch：所有标签和弹出窗口的请求都先到这里。
    cdp.call(
        "Fetch.enable",
        json!({"patterns": [{"urlPattern": "*", "requestStage": "Request"}]}),
        None,
    )
    .await?;
    cdp.call(
        "Target.setAutoAttach",
        json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true,
               "filter": [{"type": "page"}]}),
        None,
    )
    .await?;
    Ok(())
}

/// 后台任务：浏览器释放时停下。
#[derive(Debug)]
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// 一个专属 Chrome。释放时杀掉 Chrome 进程（不留孤儿进程）；想让 Chrome 正常退出用 [`Browser::close`]。
#[derive(Debug)]
pub struct Browser {
    shared: Arc<Shared>,
    process: Arc<ChromeProcess>,
    downloads: PathBuf,
    _tasks: Vec<AbortOnDrop>,
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.process.kill();
        self.shared.end_streams();
    }
}

impl Browser {
    /// 启动一个专属 Chrome：建专属目录、起本地过滤代理、启动 Chrome、设好安全规则，等第一个标签准备好。
    pub async fn launch(options: LaunchOptions) -> Result<(Browser, BrowserEvents, Frames), Error> {
        options.viewport.check()?;
        let chrome = match &options.chrome {
            Some(path) if path.is_file() => path.clone(),
            Some(path) => {
                return Err(Error::Launch {
                    reason: format!("指定的 Chrome（{}）不存在", path.display()),
                    stderr: String::new(),
                })
            }
            None => find_chrome()?,
        };
        let profile = options.profile_dir();
        let downloads = options.downloads_dir();
        for dir in [&profile, &downloads] {
            std::fs::create_dir_all(dir).map_err(|e| Error::io("建专属目录", &e))?;
        }

        let (blocked_tx, blocked_rx) = mpsc::unbounded_channel();
        let policy = proxy::Policy {
            #[cfg(test)]
            allow: options.test_allow.clone(),
        };
        let (proxy_addr, proxy_task) = proxy::start(policy, blocked_tx).await?;
        let proxy_task = AbortOnDrop(proxy_task);

        #[cfg(test)]
        let no_sandbox = options.no_sandbox;
        #[cfg(not(test))]
        let no_sandbox = false;
        let args = chrome_args(
            &profile,
            proxy_addr,
            options.viewport,
            HostOs::current(),
            no_sandbox,
        );
        let spawned = spawn(&chrome, &args)?;
        let process = spawned.process;
        let weak = Arc::downgrade(&process);
        let started = Cdp::start(
            spawned.from_chrome,
            spawned.to_chrome,
            options.request_timeout,
            Box::new(move |reason| {
                weak.upgrade()
                    .map_or_else(|| reason.clone(), |p| p.describe_close(&reason))
            }),
        );
        let (cdp, cdp_events) = started?;

        // 第一个请求兼作“起来了没有”。
        let launched = cdp
            .call_with_timeout(
                "Browser.getVersion",
                json!({}),
                None,
                options.launch_timeout,
            )
            .await;
        if let Err(e) = launched {
            return Err(launch_error(&e, &process));
        }

        let (shared, events, frames) = new_shared(cdp, options.viewport);
        let router = AbortOnDrop(tokio::spawn(route(
            Arc::clone(&shared),
            cdp_events,
            blocked_rx,
        )));
        let titles = AbortOnDrop(tokio::spawn(poll_titles(Arc::clone(&shared))));
        let browser = Browser {
            shared,
            process,
            downloads,
            _tasks: vec![router, titles, proxy_task],
        };
        set_rules(&browser.shared.cdp, &browser.downloads).await?;
        // 等第一个标签（启动参数里的空白页）准备好。
        browser
            .shared
            .wait_until("第一个标签", options.launch_timeout, |s| {
                s.active_session().ok().map(|_| ())
            })
            .await?;
        Ok((browser, events, frames))
    }

    /// Chrome 的进程号。
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.process.pid()
    }

    /// 下载目录。
    #[must_use]
    pub fn downloads_dir(&self) -> &Path {
        &self.downloads
    }

    /// 所有标签，按打开的顺序。
    #[must_use]
    pub fn tabs(&self) -> Vec<TabInfo> {
        self.shared
            .lock()
            .tabs
            .iter()
            .map(|t| t.info.clone())
            .collect()
    }

    /// 当前标签。
    #[must_use]
    pub fn active_tab(&self) -> Option<TabId> {
        self.shared.lock().active.clone()
    }

    /// 当前的视口。
    #[must_use]
    pub fn viewport(&self) -> Viewport {
        self.shared.lock().viewport
    }

    fn active(&self) -> Result<(TabId, SessionId), Error> {
        self.shared.lock().active_session()
    }

    /// 开一个新标签并切过去。只允许 http、https。
    pub async fn new_tab(&self, url: &str) -> Result<TabId, Error> {
        check_url(url)?;
        let created = self
            .shared
            .cdp
            .call("Target.createTarget", json!({"url": url}), None)
            .await?;
        let id = TabId(string_at(&created, "targetId"));
        let timeout = self.shared.cdp.timeout();
        self.shared
            .wait_until("新标签准备好", timeout, |s| {
                s.tab(&id).filter(|t| t.ready).map(|_| ())
            })
            .await?;
        self.activate(&id).await?;
        Ok(id)
    }

    /// 关掉一个标签。关的是当前标签时自动切到别的标签；最后一个标签关了会补开一个空白页。
    pub async fn close_tab(&self, tab: &TabId) -> Result<(), Error> {
        self.shared
            .cdp
            .call("Target.closeTarget", json!({"targetId": tab.0}), None)
            .await
            .map(|_| ())
    }

    /// 切到一个标签：画面和输入都跟着它。
    pub async fn activate(&self, tab: &TabId) -> Result<(), Error> {
        activate(&self.shared, tab).await
    }

    /// 当前标签打开一个地址。只允许 http、https。网络错误（被代理拦下、连不上）返回 [`Error::Navigation`]，
    /// 网页上同时显示 Chrome 的出错页。
    pub async fn navigate(&self, url: &str) -> Result<(), Error> {
        check_url(url)?;
        let (_, session) = self.active()?;
        let result = self
            .shared
            .cdp
            .call_with_timeout(
                "Page.navigate",
                json!({"url": url}),
                Some(&session),
                NAVIGATE_TIMEOUT,
            )
            .await?;
        match result.get("errorText").and_then(Value::as_str) {
            Some(error) if !error.is_empty() => Err(Error::Navigation {
                url: url.to_owned(),
                error: error.to_owned(),
            }),
            Some(_) | None => Ok(()),
        }
    }

    /// 后退。没有可以后退的返回 `false`。
    pub async fn go_back(&self) -> Result<bool, Error> {
        self.go_history(-1).await
    }

    /// 前进。没有可以前进的返回 `false`。
    pub async fn go_forward(&self) -> Result<bool, Error> {
        self.go_history(1).await
    }

    async fn go_history(&self, step: i64) -> Result<bool, Error> {
        let (_, session) = self.active()?;
        let history = self
            .shared
            .cdp
            .call("Page.getNavigationHistory", json!({}), Some(&session))
            .await?;
        let current = history
            .get("currentIndex")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let target = usize::try_from(current.saturating_add(step)).ok();
        let entry = target.and_then(|i| {
            history
                .get("entries")
                .and_then(Value::as_array)
                .and_then(|entries| entries.get(i))
        });
        let Some(entry_id) = entry.and_then(|e| e.get("id")).and_then(Value::as_i64) else {
            return Ok(false);
        };
        self.shared
            .cdp
            .call(
                "Page.navigateToHistoryEntry",
                json!({"entryId": entry_id}),
                Some(&session),
            )
            .await?;
        Ok(true)
    }

    /// 刷新当前标签。
    pub async fn reload(&self) -> Result<(), Error> {
        let (_, session) = self.active()?;
        self.shared
            .cdp
            .call("Page.reload", json!({}), Some(&session))
            .await
            .map(|_| ())
    }

    /// 给当前标签发一个输入。等 Chrome 处理完才返回（网页弹框开着时会一直等到期限）。
    pub async fn dispatch(&self, input: &BrowserInput) -> Result<(), Error> {
        let (_, session) = self.active()?;
        let (method, params) = input.to_cdp();
        self.shared
            .cdp
            .call(method, params, Some(&session))
            .await
            .map(|_| ())
    }

    /// 回答网页弹框：`accept` 是确定还是取消，`prompt_text` 是 `prompt` 里填的文字。
    pub async fn handle_dialog(
        &self,
        tab: &TabId,
        accept: bool,
        prompt_text: Option<&str>,
    ) -> Result<(), Error> {
        let session = {
            let state = self.shared.lock();
            state.tab(tab).and_then(|t| t.session.clone())
        }
        .ok_or(Error::NoTab)?;
        let mut params = json!({"accept": accept});
        if let (Some(text), Some(map)) = (prompt_text, params.as_object_mut()) {
            map.insert("promptText".into(), json!(text));
        }
        self.shared
            .cdp
            .call("Page.handleJavaScriptDialog", params, Some(&session))
            .await
            .map(|_| ())
    }

    /// 改视口的大小（CSS 像素），所有标签一起改，画面跟着变。设备像素比要和启动时一样：
    /// 画面的像素比由启动参数 `--force-device-scale-factor` 定下，运行中改只会让网页按新像素比渲染、画面再被缩放，
    /// 字反而糊，所以拒绝；要换像素比就关掉重新启动（登录状态在专属目录里，不会丢）。
    pub async fn set_viewport(&self, viewport: Viewport) -> Result<(), Error> {
        viewport.check()?;
        let sessions: Vec<SessionId> = {
            let mut state = self.shared.lock();
            let launched = state.viewport.device_scale_factor;
            if (viewport.device_scale_factor - launched).abs() > f64::EPSILON {
                return Err(Error::Invalid(format!(
                    "设备像素比在启动时定为 {launched}，运行中不能改成 {}，要换请重新启动",
                    viewport.device_scale_factor
                )));
            }
            state.viewport = viewport;
            state
                .tabs
                .iter()
                .filter_map(|t| t.session.clone())
                .collect()
        };
        self.shared.frames.set_viewport(viewport);
        for session in sessions {
            self.shared
                .cdp
                .call(
                    "Emulation.setDeviceMetricsOverride",
                    metrics(viewport),
                    Some(&session),
                )
                .await?;
        }
        Ok(())
    }

    /// 开始取画面（当前标签；切换标签时自动跟过去）。帧从 [`Frames`] 出来。
    pub async fn start_screencast(&self, options: ScreencastOptions) -> Result<(), Error> {
        let _switching = self.shared.switching.lock().await;
        let (old, session) = {
            let mut state = self.shared.lock();
            let (_, session) = state.active_session()?;
            state.screencast = Some(options);
            (state.casting.replace(session.clone()), session)
        };
        if let Some(old) = old {
            let _ = self
                .shared
                .cdp
                .call("Page.stopScreencast", json!({}), Some(&old))
                .await;
        }
        self.shared
            .cdp
            .call("Page.startScreencast", options.params(), Some(&session))
            .await
            .map(|_| ())
    }

    /// 停止取画面。
    pub async fn stop_screencast(&self) -> Result<(), Error> {
        let _switching = self.shared.switching.lock().await;
        let casting = {
            let mut state = self.shared.lock();
            state.screencast = None;
            state.casting.take()
        };
        match casting {
            Some(session) => self
                .shared
                .cdp
                .call("Page.stopScreencast", json!({}), Some(&session))
                .await
                .map(|_| ()),
            None => Ok(()),
        }
    }

    /// 取当前标签的一张无损画面（PNG 截图解码成 BGRA）。画面静止之后用它补清晰。
    pub async fn capture_lossless(&self) -> Result<Frame, Error> {
        let (tab, session) = self.active()?;
        let shot = self
            .shared
            .cdp
            .call(
                "Page.captureScreenshot",
                json!({"format": "png", "fromSurface": true, "optimizeForSpeed": true}),
                Some(&session),
            )
            .await?;
        let received_at = Instant::now();
        let data = string_at(&shot, "data");
        let (image, encoded_bytes) = tokio::task::spawn_blocking(move || {
            let bytes = base64_decode(&data)?;
            decode_png(&bytes).map(|image| (image, bytes.len()))
        })
        .await
        .map_err(|e| Error::Decode(format!("解码线程出错：{e}")))??;
        Ok(make_frame(
            tab,
            image,
            encoded_bytes,
            None,
            received_at,
            true,
        ))
    }

    /// 在当前标签里执行一段脚本，返回结果（JSON）。被控端用它读选中的文字，测试用它读回网页状态。
    pub async fn evaluate(&self, expression: &str) -> Result<Value, Error> {
        let (_, session) = self.active()?;
        let reply = self
            .shared
            .cdp
            .call(
                "Runtime.evaluate",
                json!({"expression": expression, "returnByValue": true, "awaitPromise": true}),
                Some(&session),
            )
            .await?;
        if let Some(details) = reply.get("exceptionDetails") {
            let text = details
                .pointer("/exception/description")
                .and_then(Value::as_str)
                .or_else(|| details.get("text").and_then(Value::as_str))
                .unwrap_or("脚本出错");
            return Err(Error::Script(text.to_owned()));
        }
        Ok(reply
            .pointer("/result/value")
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// 让 Chrome 正常退出（保存好 Cookie 等），等它退出；超过 5 秒还没退出就杀掉。
    pub async fn close(self) {
        self.shared.lock().closing = true;
        // Chrome 可能来不及回话就退出了：断开也算关上了。
        let _ = self.shared.cdp.call("Browser.close", json!({}), None).await;
        let process = Arc::clone(&self.process);
        let _ = tokio::task::spawn_blocking(move || process.wait_for_exit(CLOSE_WAIT)).await;
        // 释放时没退出的会被杀掉。
    }

    /// 测试用：直接发 CDP 请求（绕过地址检查，用来验证后面几道规则）。
    #[cfg(test)]
    pub(crate) fn cdp(&self) -> &Cdp {
        &self.shared.cdp
    }

    /// 测试用：当前标签的会话。
    #[cfg(test)]
    pub(crate) fn active_session_for_tests(&self) -> Result<SessionId, Error> {
        self.active().map(|(_, s)| s)
    }
}

/// 启动失败的说明：带上 Chrome 自己最后的输出。
fn launch_error(error: &Error, process: &ChromeProcess) -> Error {
    let stderr = process.stderr_tail(20);
    // 实测 headless 的 Chrome 发现目录被占用时打印“Failed to create a ProcessSingleton”并退出（退出码 21）；
    // 有窗口的 Chrome 打印“Opening in existing browser session”，把请求交给已经在跑的那个。
    let in_use = ["ProcessSingleton", "Opening in existing browser session"]
        .iter()
        .any(|marker| stderr.contains(marker));
    let reason = if in_use {
        "这个专属目录已经有一个 Chrome 在用（同一个目录不能同时开两个）".to_owned()
    } else {
        error.to_string()
    };
    Error::Launch { reason, stderr }
}

fn string_at(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn metrics(viewport: Viewport) -> Value {
    json!({"width": viewport.width, "height": viewport.height,
           "deviceScaleFactor": viewport.device_scale_factor, "mobile": false})
}

fn tab_info(target: &Value) -> Option<TabInfo> {
    (target.get("type").and_then(Value::as_str) == Some("page")).then(|| TabInfo {
        id: TabId(string_at(target, "targetId")),
        url: string_at(target, "url"),
        title: string_at(target, "title"),
        opener: target
            .get("openerId")
            .and_then(Value::as_str)
            .map(|s| TabId(s.to_owned())),
    })
}

/// 切到一个标签。
async fn activate(shared: &Arc<Shared>, tab: &TabId) -> Result<(), Error> {
    let _switching = shared.switching.lock().await;
    let (session, old, screencast) = {
        let mut state = shared.lock();
        let session = state
            .tab(tab)
            .filter(|t| t.ready)
            .and_then(|t| t.session.clone())
            .ok_or(Error::NoTab)?;
        state.active = Some(tab.clone());
        let old = state.casting.clone();
        if state.screencast.is_some() {
            state.casting = Some(session.clone());
        }
        (session, old, state.screencast)
    };
    shared.bump();
    shared
        .cdp
        .call("Target.activateTarget", json!({"targetId": tab.0}), None)
        .await?;
    // 旧标签还没被取走的帧不再交出去。
    if let Some(stale) = shared.frames.discard_other(&session) {
        ack_frame(&shared.cdp, &stale.session, &stale.ack_id);
    }
    // screencast 已经开在这个标签上（重复切到同一个标签）时不用重开。
    if let (Some(options), false) = (screencast, old.as_ref() == Some(&session)) {
        if let Some(old) = old {
            // 旧标签可能已经关了：停不了也没关系。
            let _ = shared
                .cdp
                .call("Page.stopScreencast", json!({}), Some(&old))
                .await;
        }
        shared
            .cdp
            .call("Page.startScreencast", options.params(), Some(&session))
            .await?;
    }
    shared.emit(BrowserEvent::TabActivated(tab.clone()));
    Ok(())
}

/// 新接上的标签：设好视口、弹框和选文件拦截，再放它加载，然后切过去。
///
/// 准备的命令先全部发出，紧接着发放行（`Runtime.runIfWaitingForDebugger`），最后才等它们的应答：同一个会话的
/// 命令按顺序处理，放行之前设置已经交给 Chrome；网页打开的弹出窗口（`target=_blank`、`window.open`）上
/// `Page.enable` 要等放行之后才应答（实测：先等它的应答再放行，10 秒超时），所以不能一个一个等。
async fn prepare_tab(shared: Arc<Shared>, tab: TabId, session: SessionId) {
    let viewport = shared.lock().viewport;
    let cdp = &shared.cdp;
    let steps = [
        ("Page.enable", json!({})),
        (
            "Page.setInterceptFileChooserDialog",
            json!({"enabled": true}),
        ),
        ("Emulation.setDeviceMetricsOverride", metrics(viewport)),
    ];
    let sent: Vec<Result<Pending, Error>> = steps
        .iter()
        .map(|(method, params)| cdp.request(method, params, Some(&session)))
        .collect();
    // 不管准备成功没有都要放行，否则网页一直停在加载之前。
    let _ = cdp.send_detached(
        "Runtime.runIfWaitingForDebugger",
        &json!({}),
        Some(&session),
    );
    let mut failed = None;
    for pending in sent {
        let done = match pending {
            Ok(pending) => pending.wait(cdp.timeout()).await,
            Err(e) => Err(e),
        };
        if let Err(e) = done {
            failed = Some(e);
            break;
        }
    }
    if let Some(e) = failed {
        // 准备到一半标签就关了的不算失败。
        if shared.lock().tab(&tab).is_some() {
            shared.emit(BrowserEvent::TabFailed {
                tab,
                reason: e.to_string(),
            });
        }
        return;
    }
    if let Some(t) = shared.lock().tab_mut(&tab) {
        t.ready = true;
    }
    shared.bump();
    let _ = activate(&shared, &tab).await;
}

/// 路由任务：读 CDP 事件和代理的拦截通知，直到连接断开。
async fn route(
    shared: Arc<Shared>,
    mut events: Events,
    mut blocked: mpsc::UnboundedReceiver<Blocked>,
) {
    loop {
        tokio::select! {
            event = events.next() => match event {
                Some(event) => on_event(&shared, event),
                None => break,
            },
            Some(b) = blocked.recv() => shared.emit(BrowserEvent::Blocked {
                target: host_port(&b.host, b.port),
                reason: b.reason.reason().to_owned(),
            }),
        }
    }
    let reason = shared
        .cdp
        .closed_reason()
        .unwrap_or_else(|| "连接已关闭".to_owned());
    shared.emit(BrowserEvent::Closed(reason));
    shared.end_streams();
    shared.bump();
}

/// `主机:端口`，IPv6 地址加方括号（`[::1]:8080`）。
fn host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn on_event(shared: &Arc<Shared>, event: Event) {
    let Event {
        method,
        params,
        session,
    } = event;
    match method.as_str() {
        "Target.targetCreated" => target_created(shared, &params),
        "Target.attachedToTarget" => attached(shared, &params),
        "Target.targetInfoChanged" => target_changed(shared, &params),
        "Target.targetDestroyed" => target_destroyed(shared, &params),
        "Target.detachedFromTarget" => {
            let session = SessionId(string_at(&params, "sessionId"));
            let mut state = shared.lock();
            for tab in state
                .tabs
                .iter_mut()
                .filter(|t| t.session.as_ref() == Some(&session))
            {
                tab.session = None;
                tab.ready = false;
            }
            // screencast 开在这个会话上：会话没了，screencast 也没了（下次切换标签时重开）。
            if state.casting.as_ref() == Some(&session) {
                state.casting = None;
            }
        }
        // 网页加载好了、页内跳转了：标题多半变了，马上查一次。
        "Page.domContentEventFired" | "Page.loadEventFired" | "Page.navigatedWithinDocument" => {
            let shared = Arc::clone(shared);
            tokio::spawn(async move {
                let _ = refresh_titles(&shared).await;
            });
        }
        "Target.targetCrashed" => {
            shared.emit(BrowserEvent::TabCrashed(TabId(string_at(
                &params, "targetId",
            ))));
        }
        "Page.screencastFrame" => screencast_frame(shared, session, params),
        "Fetch.requestPaused" => request_paused(shared, session.as_ref(), &params),
        "Page.javascriptDialogOpening" => {
            if let Some(tab) = tab_of(shared, session.as_ref()) {
                let kind = match params.get("type").and_then(Value::as_str) {
                    Some("confirm") => DialogKind::Confirm,
                    Some("prompt") => DialogKind::Prompt,
                    Some("beforeunload") => DialogKind::BeforeUnload,
                    Some(_) | None => DialogKind::Alert,
                };
                shared.emit(BrowserEvent::Dialog {
                    tab,
                    kind,
                    message: string_at(&params, "message"),
                    default_prompt: string_at(&params, "defaultPrompt"),
                });
            }
        }
        "Page.javascriptDialogClosed" => {
            if let Some(tab) = tab_of(shared, session.as_ref()) {
                shared.emit(BrowserEvent::DialogClosed(tab));
            }
        }
        "Page.fileChooserOpened" => {
            if let Some(tab) = tab_of(shared, session.as_ref()) {
                shared.emit(BrowserEvent::FileChooserBlocked(tab));
            }
        }
        "Browser.downloadWillBegin" => shared.emit(BrowserEvent::DownloadStarted {
            id: string_at(&params, "guid"),
            url: string_at(&params, "url"),
            file_name: string_at(&params, "suggestedFilename"),
        }),
        "Browser.downloadProgress" => {
            let state = match params.get("state").and_then(Value::as_str) {
                Some("completed") => DownloadState::Completed,
                Some("canceled") => DownloadState::Canceled,
                Some(_) | None => DownloadState::InProgress,
            };
            // Chrome 把整数的字节数写成整数（实测 `"receivedBytes":1000`）。
            let number = |key| params.get(key).and_then(Value::as_u64).unwrap_or(0);
            shared.emit(BrowserEvent::DownloadProgress {
                id: string_at(&params, "guid"),
                received: number("receivedBytes"),
                total: number("totalBytes"),
                state,
            });
        }
        // 其他事件（加载进度、网络等）现在不用。
        _ => {}
    }
}

/// 刷新标签的标题，变了的发 [`BrowserEvent::TabChanged`]。
///
/// Chrome 的 `Target.targetInfoChanged` 只在地址变化时发，网页的标题变了不发（实测 Chrome 153：加载完、
/// 脚本改 `document.title` 都没有事件，`Target.getTargetInfo` 能读到新标题）。所以网页加载完时查一次，
/// 平时每秒查一次（一个浏览器级的请求，很便宜），网页自己改标题（例如未读数）最多晚一秒。
async fn refresh_titles(shared: &Shared) -> Result<(), Error> {
    let reply = shared
        .cdp
        .call(
            "Target.getTargets",
            json!({"filter": [{"type": "page"}]}),
            None,
        )
        .await?;
    let infos: Vec<TabInfo> = reply
        .get("targetInfos")
        .and_then(Value::as_array)
        .map(|targets| targets.iter().filter_map(tab_info).collect())
        .unwrap_or_default();
    let changed: Vec<TabInfo> = {
        let mut state = shared.lock();
        infos
            .into_iter()
            .filter_map(|info| {
                let tab = state.tab_mut(&info.id)?;
                (tab.info.title != info.title).then(|| {
                    tab.info.title = info.title;
                    tab.info.clone()
                })
            })
            .collect()
    };
    for info in changed {
        shared.emit(BrowserEvent::TabChanged(info));
    }
    Ok(())
}

/// 后台任务：每秒查一次标题，连接断了就停。
async fn poll_titles(shared: Arc<Shared>) {
    let mut ticker = tokio::time::interval(TITLE_POLL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        if refresh_titles(&shared).await.is_err() && shared.cdp.closed_reason().is_some() {
            break;
        }
    }
}

fn tab_of(shared: &Shared, session: Option<&SessionId>) -> Option<TabId> {
    let session = session?;
    shared.lock().by_session(session).map(|t| t.info.id.clone())
}

fn target_created(shared: &Shared, params: &Value) {
    let Some(info) = params.get("targetInfo").and_then(tab_info) else {
        return;
    };
    {
        let mut state = shared.lock();
        if state.tab(&info.id).is_some() {
            return;
        }
        state.tabs.push(Tab {
            info: info.clone(),
            session: None,
            ready: false,
        });
    }
    shared.bump();
    shared.emit(BrowserEvent::TabOpened(info));
}

fn attached(shared: &Arc<Shared>, params: &Value) {
    let Some(target) = params.get("targetInfo") else {
        return;
    };
    let Some(info) = tab_info(target) else {
        return;
    };
    let session = SessionId(string_at(params, "sessionId"));
    // 一般先收到 targetCreated；万一顺序反了，这里补上。
    target_created(shared, &json!({"targetInfo": target}));
    if let Some(tab) = shared.lock().tab_mut(&info.id) {
        tab.session = Some(session.clone());
    }
    tokio::spawn(prepare_tab(Arc::clone(shared), info.id, session));
}

fn target_changed(shared: &Shared, params: &Value) {
    let Some(info) = params.get("targetInfo").and_then(tab_info) else {
        return;
    };
    let session = {
        let mut state = shared.lock();
        let Some(tab) = state.tab_mut(&info.id) else {
            return;
        };
        tab.info.url.clone_from(&info.url);
        tab.info.title.clone_from(&info.title);
        tab.session.clone()
    };
    shared.bump();
    if !tab_url_allowed(&info.url) {
        // 守卫：内部页面不经过 Fetch，地址变成不允许的就换成空白页。
        if let Some(session) = &session {
            let _ = shared.cdp.send_detached(
                "Page.navigate",
                &json!({"url": "about:blank"}),
                Some(session),
            );
        }
        shared.emit(BrowserEvent::Blocked {
            target: info.url.clone(),
            reason: "专属 Chrome 不能打开浏览器的内部页面和本机文件".to_owned(),
        });
    }
    shared.emit(BrowserEvent::TabChanged(info));
}

fn target_destroyed(shared: &Arc<Shared>, params: &Value) {
    let id = TabId(string_at(params, "targetId"));
    let (next, empty, closing) = {
        let mut state = shared.lock();
        let Some(index) = state.tabs.iter().position(|t| t.info.id == id) else {
            return;
        };
        let closed = state.tabs.remove(index);
        let was_active = state.active.as_ref() == Some(&id);
        if was_active {
            state.active = None;
        }
        // 关的是当前标签：切到打开它的标签，没有就切到最后一个。
        let next = was_active
            .then(|| {
                closed
                    .info
                    .opener
                    .filter(|o| state.tab(o).is_some())
                    .or_else(|| state.tabs.last().map(|t| t.info.id.clone()))
            })
            .flatten();
        (next, state.tabs.is_empty(), state.closing)
    };
    shared.bump();
    shared.emit(BrowserEvent::TabClosed(id));
    if let Some(next) = next {
        let shared = Arc::clone(shared);
        tokio::spawn(async move {
            let _ = activate(&shared, &next).await;
        });
    }
    if empty && !closing {
        // 最后一个标签关了：补开一个空白页，画面不会没有内容。
        let _ =
            shared
                .cdp
                .send_detached("Target.createTarget", &json!({"url": "about:blank"}), None);
    }
}

fn screencast_frame(shared: &Shared, session: Option<SessionId>, params: Value) {
    let Some(session) = session else {
        return;
    };
    let ack_id = params.get("sessionId").cloned().unwrap_or(Value::Null);
    let (current, tab) = {
        let state = shared.lock();
        (
            state.casting.as_ref() == Some(&session),
            state.by_session(&session).map(|t| t.info.id.clone()),
        )
    };
    let (true, Some(tab)) = (current, tab) else {
        // 已经切走的标签发来的帧：确认掉，不交出去。
        ack_frame(&shared.cdp, &session, &ack_id);
        return;
    };
    let mut params = params;
    let data = match params.get_mut("data").map(Value::take) {
        Some(Value::String(data)) => data,
        Some(_) | None => String::new(),
    };
    let raw = RawFrame {
        tab,
        session,
        ack_id,
        data,
        captured_at: params
            .pointer("/metadata/timestamp")
            .and_then(Value::as_f64),
        received_at: Instant::now(),
    };
    // 被顶掉的旧帧、没人要的帧：确认掉，Chrome 不会卡在等确认上。
    if let Some(done) = shared.frames.put(raw) {
        ack_frame(&shared.cdp, &done.session, &done.ack_id);
    }
}

fn request_paused(shared: &Shared, session: Option<&SessionId>, params: &Value) {
    let id = params.get("requestId").cloned().unwrap_or(Value::Null);
    let url = params
        .pointer("/request/url")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if request_allowed(url) {
        let _ =
            shared
                .cdp
                .send_detached("Fetch.continueRequest", &json!({"requestId": id}), session);
    } else {
        let _ = shared.cdp.send_detached(
            "Fetch.failRequest",
            &json!({"requestId": id, "errorReason": "BlockedByClient"}),
            session,
        );
        shared.emit(BrowserEvent::Blocked {
            target: url.to_owned(),
            reason: "专属 Chrome 只能访问 http 和 https 地址".to_owned(),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, PipeWriter, Write};
    use std::sync::mpsc as std_mpsc;

    use super::*;
    use crate::addr::Forbidden;
    use crate::frame::JPEG_16X8;

    type Answer = fn(&Value) -> Option<Value>;

    /// 假的 Chrome：一个线程按 `answer` 回每个请求（返回 `None` 就不回）并记下请求；测试用 `event` 发事件。
    struct FakeChrome {
        out: Arc<Mutex<Option<PipeWriter>>>,
        requests: std_mpsc::Receiver<Value>,
    }

    fn write_message(out: &Mutex<Option<PipeWriter>>, message: &Value) {
        if let Some(writer) = out.lock().unwrap().as_mut() {
            let mut bytes = message.to_string().into_bytes();
            bytes.push(0);
            let _ = writer.write_all(&bytes);
        }
    }

    impl FakeChrome {
        fn start(answer: Answer) -> (Cdp, Events, FakeChrome) {
            let (cdp_read, fake_write) = std::io::pipe().unwrap();
            let (fake_read, cdp_write) = std::io::pipe().unwrap();
            let (cdp, events) = Cdp::start(
                cdp_read,
                cdp_write,
                Duration::from_millis(300),
                Box::new(|reason| reason),
            )
            .unwrap();
            let out = Arc::new(Mutex::new(Some(fake_write)));
            let (tx, requests) = std_mpsc::channel();
            let writer = Arc::clone(&out);
            std::thread::spawn(move || {
                let mut reader = BufReader::new(fake_read);
                let mut buf = Vec::new();
                while reader.read_until(0, &mut buf).unwrap_or(0) > 0 {
                    buf.pop();
                    let request: Value = serde_json::from_slice(&buf).unwrap();
                    buf.clear();
                    if let Some(mut reply) = answer(&request) {
                        reply["id"] = request["id"].clone();
                        write_message(&writer, &reply);
                    }
                    let _ = tx.send(request);
                }
            });
            (cdp, events, FakeChrome { out, requests })
        }

        fn event(&self, method: &str, params: Value, session: Option<&str>) {
            let mut message = json!({"method": method, "params": params});
            if let Some(session) = session {
                message["sessionId"] = json!(session);
            }
            write_message(&self.out, &message);
        }

        /// 关掉 Chrome 那头：连接断开。
        fn close(&self) {
            self.out.lock().unwrap().take();
        }

        /// 等一个这个方法的请求（其他请求跳过）。
        fn expect(&self, method: &str) -> Value {
            loop {
                let request = self.requests.recv_timeout(Duration::from_secs(5)).unwrap();
                if request["method"] == method {
                    return request;
                }
            }
        }
    }

    fn ok(_: &Value) -> Option<Value> {
        Some(json!({"result": {}}))
    }

    fn harness(answer: Answer) -> (Arc<Shared>, BrowserEvents, Frames, FakeChrome, Events) {
        let (cdp, cdp_events, fake) = FakeChrome::start(answer);
        let (shared, events, frames) = new_shared(cdp, Viewport::default());
        (shared, events, frames, fake, cdp_events)
    }

    fn add_tab(shared: &Shared, id: &str, session: &str, ready: bool) {
        shared.lock().tabs.push(Tab {
            info: TabInfo {
                id: TabId(id.into()),
                url: String::new(),
                title: String::new(),
                opener: None,
            },
            session: Some(SessionId(session.into())),
            ready,
        });
    }

    async fn until_closed(shared: &Shared) {
        while shared.cdp.closed_reason().is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn raw(session: &str, data: &str) -> RawFrame {
        RawFrame {
            tab: TabId("A".into()),
            session: SessionId(session.into()),
            ack_id: json!(1),
            data: data.into(),
            captured_at: None,
            received_at: Instant::now(),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn odd_events_are_ignored_and_closing_ends_the_streams() {
        let (shared, mut events, mut frames, fake, cdp_events) = harness(ok);
        let (blocked_tx, blocked_rx) = mpsc::unbounded_channel();
        let router = tokio::spawn(route(Arc::clone(&shared), cdp_events, blocked_rx));
        add_tab(&shared, "B", "SB", true);
        let page = |id: &str| json!({"targetInfo": {"targetId": id, "type": "page", "url": "about:blank", "title": ""}});
        let worker = json!({"targetId": "W", "type": "worker", "url": "", "title": ""});
        fake.event("Target.targetCreated", json!({}), None);
        fake.event("Target.targetCreated", json!({"targetInfo": worker}), None);
        fake.event("Target.targetCreated", page("A"), None);
        fake.event("Target.targetCreated", page("A"), None);
        fake.event("Target.attachedToTarget", json!({"sessionId": "S"}), None);
        fake.event(
            "Target.attachedToTarget",
            json!({"sessionId": "S", "targetInfo": worker}),
            None,
        );
        fake.event("Target.targetInfoChanged", json!({}), None);
        fake.event("Target.targetInfoChanged", page("Z"), None);
        fake.event("Target.targetDestroyed", json!({"targetId": "Z"}), None);
        fake.event("Page.screencastFrame", json!({"sessionId": 1}), None);
        fake.event("Page.javascriptDialogOpening", json!({}), Some("没有"));
        fake.event("Page.javascriptDialogClosed", json!({}), Some("没有"));
        fake.event("Page.fileChooserOpened", json!({}), None);
        fake.event(
            "Page.javascriptDialogOpening",
            json!({"type": "beforeunload", "message": "要走吗"}),
            Some("SB"),
        );
        fake.event(
            "Browser.downloadProgress",
            json!({"guid": "g", "state": "canceled"}),
            None,
        );
        fake.event(
            "Browser.downloadProgress",
            json!({"guid": "g", "state": "inProgress", "receivedBytes": 5, "totalBytes": 10}),
            None,
        );
        fake.event(
            "Fetch.requestPaused",
            json!({"requestId": "r1", "request": {"url": "file:///etc/passwd"}}),
            None,
        );
        fake.event(
            "Fetch.requestPaused",
            json!({"requestId": "r2", "request": {"url": "https://a/"}}),
            None,
        );
        fake.event("Some.otherEvent", json!({}), None);
        blocked_tx
            .send(Blocked {
                host: "::1".into(),
                port: 80,
                reason: Forbidden::Loopback,
            })
            .unwrap();
        let failed = fake.expect("Fetch.failRequest");
        assert_eq!(failed["params"]["errorReason"], "BlockedByClient");
        assert_eq!(
            fake.expect("Fetch.continueRequest")["params"]["requestId"],
            "r2"
        );

        // Chrome 断开：最后一个事件是关闭，之后事件流、帧流都结束。
        fake.close();
        router.await.unwrap();
        let mut seen = Vec::new();
        while let Some(event) = events.next().await {
            seen.push(event);
        }
        assert!(frames.next().await.is_none());
        let opened = TabInfo {
            id: TabId("A".into()),
            url: "about:blank".into(),
            title: String::new(),
            opener: None,
        };
        let expected = [
            BrowserEvent::TabOpened(opened),
            BrowserEvent::Dialog {
                tab: TabId("B".into()),
                kind: DialogKind::BeforeUnload,
                message: "要走吗".into(),
                default_prompt: String::new(),
            },
            BrowserEvent::DownloadProgress {
                id: "g".into(),
                received: 0,
                total: 0,
                state: DownloadState::Canceled,
            },
            BrowserEvent::DownloadProgress {
                id: "g".into(),
                received: 5,
                total: 10,
                state: DownloadState::InProgress,
            },
            BrowserEvent::Blocked {
                target: "file:///etc/passwd".into(),
                reason: "专属 Chrome 只能访问 http 和 https 地址".into(),
            },
            BrowserEvent::Blocked {
                target: "[::1]:80".into(),
                reason: Forbidden::Loopback.reason().into(),
            },
        ];
        for event in &expected {
            assert!(seen.contains(event), "缺 {event:?}，收到 {seen:?}");
        }
        assert_eq!(seen.len(), expected.len() + 1, "{seen:?}");
        assert!(matches!(seen.last(), Some(BrowserEvent::Closed(_))));
        assert!(events.try_next().is_none());
    }

    fn page_enable_fails(request: &Value) -> Option<Value> {
        if request["method"] == "Page.enable" {
            Some(json!({"error": {"code": -32000, "message": "坏了"}}))
        } else {
            ok(request)
        }
    }

    #[tokio::test]
    async fn failed_preparation_is_reported_unless_the_tab_is_gone() {
        let (shared, mut events, _frames, fake, _cdp_events) = harness(page_enable_fails);
        add_tab(&shared, "A", "S", false);
        prepare_tab(
            Arc::clone(&shared),
            TabId("A".into()),
            SessionId("S".into()),
        )
        .await;
        // 准备失败也照样放行，网页不会一直停着。
        fake.expect("Runtime.runIfWaitingForDebugger");
        let failed = events.try_next();
        assert!(
            matches!(&failed, Some(BrowserEvent::TabFailed { tab, reason }) if tab.0 == "A" && reason.contains("坏了")),
            "{failed:?}"
        );
        assert!(!shared.lock().tab(&TabId("A".into())).unwrap().ready);

        // 准备到一半标签就关了：不报。
        shared.lock().tabs.clear();
        prepare_tab(
            Arc::clone(&shared),
            TabId("A".into()),
            SessionId("S".into()),
        )
        .await;
        assert!(events.try_next().is_none());

        // 连接断了：请求发不出去，报失败。
        add_tab(&shared, "B", "S2", false);
        fake.close();
        until_closed(&shared).await;
        prepare_tab(
            Arc::clone(&shared),
            TabId("B".into()),
            SessionId("S2".into()),
        )
        .await;
        assert!(matches!(
            events.try_next(),
            Some(BrowserEvent::TabFailed { reason, .. }) if reason.contains("连接断了")
        ));
    }

    #[tokio::test]
    async fn waiting_ends_on_timeout_and_on_disconnect() {
        let (shared, _events, _frames, fake, _cdp_events) = harness(ok);
        let timed_out = shared
            .wait_until("永远不会的事", Duration::from_millis(50), |_| None::<()>)
            .await;
        assert!(
            matches!(&timed_out, Err(Error::Timeout { method, after_ms: 50 }) if method == "等永远不会的事"),
            "{timed_out:?}"
        );
        assert_eq!(
            shared
                .wait_until("马上满足的事", Duration::from_secs(1), |_| Some(7))
                .await
                .unwrap(),
            7
        );
        // 没有标签、标签还没准备好：都算没有当前标签。
        assert!(matches!(shared.lock().active_session(), Err(Error::NoTab)));
        add_tab(&shared, "A", "S", false);
        shared.lock().active = Some(TabId("A".into()));
        assert!(matches!(shared.lock().active_session(), Err(Error::NoTab)));

        fake.close();
        until_closed(&shared).await;
        let gone = shared
            .wait_until("断开之后", Duration::from_secs(1), |_| None::<()>)
            .await;
        assert!(matches!(gone, Err(Error::Disconnected(_))), "{gone:?}");
    }

    fn permission(code: i64) -> Option<Value> {
        Some(json!({"error": {"code": code, "message": "不认识的权限"}}))
    }

    #[tokio::test]
    async fn unknown_permissions_are_skipped_other_errors_are_not() {
        let (cdp, _events, _fake) = FakeChrome::start(|r| {
            if r["method"] == "Browser.setPermission" {
                permission(-32602)
            } else {
                ok(r)
            }
        });
        set_rules(&cdp, Path::new("/d")).await.unwrap();
        let (cdp, _events, _fake) = FakeChrome::start(|r| {
            if r["method"] == "Browser.setPermission" {
                permission(-32000)
            } else {
                ok(r)
            }
        });
        let failed = set_rules(&cdp, Path::new("/d")).await;
        assert!(
            matches!(failed, Err(Error::Protocol { code: -32000, .. })),
            "{failed:?}"
        );
    }

    #[test]
    fn only_the_latest_frame_waits() {
        let queue = FrameQueue::default();
        assert!(queue.put(raw("S", "1")).is_none());
        // 新帧顶掉还没被取走的旧帧，旧帧交回去确认。
        assert_eq!(queue.put(raw("S", "2")).unwrap().data, "1");
        assert!(queue.discard_other(&SessionId("S".into())).is_none());
        assert_eq!(
            queue.discard_other(&SessionId("T".into())).unwrap().data,
            "2"
        );
        assert!(queue.discard_other(&SessionId("T".into())).is_none());
        queue.close();
        assert_eq!(queue.put(raw("S", "3")).unwrap().data, "3");
    }

    #[test]
    fn frame_proportions() {
        assert!(matches_viewport(1280, 800, (1280, 800)));
        assert!(matches_viewport(2560, 1600, (1280, 800)));
        assert!(matches_viewport(683, 384, (1366, 768)));
        assert!(!matches_viewport(1280, 713, (1280, 800)));
        assert!(!matches_viewport(800, 1280, (1280, 800)));
    }

    #[tokio::test]
    async fn transitional_frames_are_skipped_but_not_forever() {
        let (shared, _events, mut frames, fake, _cdp_events) = harness(ok);
        // 视口 100×100，测试图 16×8：比例对不上，算过渡帧。
        let square = Viewport {
            width: 100,
            height: 100,
            device_scale_factor: 1.0,
        };
        shared.frames.set_viewport(square);
        let queue = Arc::clone(&shared.frames);
        let feeder = tokio::spawn(async move {
            for _ in 0..4 {
                while queue.lock().latest.is_some() {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                assert!(queue.put(raw("S", JPEG_16X8)).is_none());
            }
        });
        let (frame, ack) = frames.next().await.unwrap().unwrap();
        assert_eq!((frame.width, frame.height), (16, 8));
        assert!(!frame.lossless);
        ack.ack().unwrap();
        feeder.await.unwrap();
        // 丢掉的 3 帧在释放时确认了，加上交出的这一帧。
        for _ in 0..4 {
            fake.expect("Page.screencastFrameAck");
        }

        // 比例对的帧直接交出。
        shared.frames.set_viewport(Viewport {
            width: 32,
            height: 16,
            ..square
        });
        shared.frames.put(raw("S", JPEG_16X8));
        assert!(frames.next().await.unwrap().is_ok());
        // 坏数据：这一帧报错，可以接着取。
        shared.frames.put(raw("S", "!!"));
        assert!(matches!(frames.next().await, Some(Err(Error::Decode(_)))));
        // 调用方丢掉帧流：等着的帧确认掉，之后来的帧交回去确认。
        shared.frames.put(raw("S", JPEG_16X8));
        drop(frames);
        fake.expect("Page.screencastFrameAck");
        assert!(shared.frames.put(raw("S", "x")).is_some());
    }

    fn titles(request: &Value) -> Option<Value> {
        if request["method"] == "Target.getTargets" {
            Some(json!({"result": {"targetInfos": [
                {"targetId": "A", "type": "page", "url": "https://a/", "title": "新标题"},
                {"targetId": "Z", "type": "page", "url": "https://z/", "title": "不认识的标签"},
                {"targetId": "W", "type": "worker", "url": "", "title": ""},
            ]}}))
        } else {
            ok(request)
        }
    }

    #[tokio::test]
    async fn titles_are_polled_until_the_connection_closes() {
        let (shared, mut events, _frames, fake, _cdp_events) = harness(titles);
        add_tab(&shared, "A", "S", true);
        let poller = tokio::spawn(poll_titles(Arc::clone(&shared)));
        let changed = tokio::time::timeout(Duration::from_secs(5), events.next())
            .await
            .unwrap();
        assert!(
            matches!(&changed, Some(BrowserEvent::TabChanged(info)) if info.id.0 == "A" && info.title == "新标题"),
            "{changed:?}"
        );
        assert_eq!(shared.lock().tabs[0].info.title, "新标题");
        // 标题没变：不再发。
        refresh_titles(&shared).await.unwrap();
        assert!(events.try_next().is_none());
        fake.close();
        tokio::time::timeout(Duration::from_secs(5), poller)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn screencast_parameters() {
        let all = ScreencastOptions {
            quality: 200,
            max_width: Some(640),
            max_height: Some(480),
            every_nth_frame: 0,
        };
        assert_eq!(
            all.params(),
            json!({"format": "jpeg", "quality": 100, "everyNthFrame": 1,
                   "maxWidth": 640, "maxHeight": 480})
        );
        assert_eq!(
            ScreencastOptions::default().params(),
            json!({"format": "jpeg", "quality": 80, "everyNthFrame": 1})
        );
        assert_eq!(host_port("::1", 80), "[::1]:80");
        assert_eq!(host_port("a.com", 443), "a.com:443");
    }
}
