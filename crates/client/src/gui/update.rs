//! 应用内更新：向自己连的服务器问有没有比本程序新的安装包，有就下载、核对、打开。
//!
//! 服务器的更新目录里放着安装包和清单（见 `docs/deploy-server.md`，协议见 `peerdesk_core::update`）。
//! - 什么时候查：登记到服务器之后查一次，之后每 6 小时一次，用户点“检查更新”时马上查。
//!   后台自动查失败只写日志、不打扰用户；用户自己点的检查才把失败原因写在菜单里。
//! - 什么算新：提交号不同并且提交时间更晚（本程序的提交号和时间在编译时写入，见 `build.rs`）。
//! - 旧版服务器不认识更新请求：记一行日志，当作没有更新，不报错。
//! - 下载：存到用户的“下载”文件夹（没有就用临时目录），先写成 `.part`，核对大小和 sha256 都对了才改名；
//!   不对或出错就删掉，界面上给原因和重试按钮。核对对的才打开（Windows 运行安装程序，macOS 打开 .dmg）。

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use peerdesk_core::crypto::Policy;
use peerdesk_core::update::{Manifest, Request};
use peerdesk_net::rendezvous::Server;
use peerdesk_net::updates::{check, download_dyn, DownloadError, Found};
use peerdesk_net::{Identity, NetError, Node};

use super::i18n::Strings;
use super::session::Repaint;

/// 版本说明：`v0.1.0 · a0607b6`。提交号编译时写入，拿不到时是 `dev`。
#[must_use]
pub fn version_caption() -> String {
    caption(env!("CARGO_PKG_VERSION"), env!("PEERDESK_COMMIT"))
}

/// 拼版本和提交号。
fn caption(version: &str, commit: &str) -> String {
    format!("v{version} · {commit}")
}

/// 官网（产品负责人 12-06 定）。侧栏左下角的 logo 和“更多 → 官网”都打开它；地址只放在这一个常量里，
/// 以后要换（例如由官网下发的配置覆盖）只改这里。
pub const WEBSITE: &str = "https://peerdesk.ai";

/// 自动检查的间隔。
pub const RECHECK: Duration = Duration::from_secs(6 * 60 * 60);
/// 自动检查失败后多久再试。
pub const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(5 * 60);
/// 程序启动后，登记还没成功也开始检查前等多久（只作控制端用、没开被控端的情况）。
pub const REGISTER_GRACE: Duration = Duration::from_secs(20);

/// 本程序是哪一版：问服务器和判断谁新都用它。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ours {
    /// 平台，和安装包清单里的 `platform` 对应。
    pub platform: String,
    /// 版本号。
    pub version: String,
    /// 提交号。
    pub commit: String,
    /// 提交时间（Unix 秒），0 表示不知道（不会提示更新）。
    pub commit_time: u64,
}

/// 平台名：Windows x64 是 `windows-x64`，macOS 是通用包 `macos-universal`，其他是 `系统-架构`。
#[must_use]
pub fn platform_for(os: &str, arch: &str) -> String {
    match (os, arch) {
        ("windows", "x86_64") => "windows-x64".to_owned(),
        ("macos", _) => "macos-universal".to_owned(),
        _ => format!("{os}-{arch}"),
    }
}

impl Ours {
    /// 编译进本程序的版本。
    #[must_use]
    pub fn current() -> Self {
        Self {
            platform: platform_for(std::env::consts::OS, std::env::consts::ARCH),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            commit: env!("PEERDESK_COMMIT").to_owned(),
            commit_time: env!("PEERDESK_COMMIT_TIME").parse().unwrap_or(0),
        }
    }

    fn request(&self) -> Request {
        Request::Check {
            platform: self.platform.clone(),
            version: self.version.clone(),
            commit: self.commit.clone(),
            commit_time: self.commit_time,
        }
    }
}

/// 检查更新的状态：菜单里就地显示，有新版本时主窗口里还有一条提示。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum State {
    /// 还没查过。
    #[default]
    Idle,
    /// 正在查。
    Checking,
    /// 已是最新（带着当前版本号）。
    UpToDate(String),
    /// 服务器没有更新功能（旧版服务器）。
    NoUpdates,
    /// 有新版本，等用户点下载。
    Available(Manifest),
    /// 正在下载。
    Downloading {
        /// 要下载的包。
        manifest: Manifest,
        /// 已下载的字节数。
        done: u64,
    },
    /// 下载没成功（原因已经翻译成界面语言），可以重试。
    DownloadFailed {
        /// 要下载的包。
        manifest: Manifest,
        /// 原因。
        why: String,
    },
    /// 下好了，已经打开安装程序。
    Opened(Manifest),
    /// 没查成：原因（已经翻译成界面语言）。
    Failed(String),
}

/// 点这个菜单项会做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    /// 开始（重新）检查。
    Check,
    /// 下载并安装。
    Install,
    /// 正在做事，什么都不做。
    Nothing,
}

/// 版本号和提交号：`v0.1.0 · abc1234`。
#[must_use]
pub fn offer_caption(m: &Manifest) -> String {
    caption(&m.version, &m.commit)
}

impl State {
    /// 菜单项上写的字。
    #[must_use]
    pub fn label(&self, s: &Strings) -> String {
        match self {
            Self::Idle => s.check_update.to_owned(),
            Self::Checking => s.update_checking.to_owned(),
            Self::UpToDate(version) => s.update_latest.replace("{version}", version),
            Self::NoUpdates => s.update_none.to_owned(),
            Self::Available(m) => s.update_available.replace("{version}", &offer_caption(m)),
            Self::Downloading { manifest, done } => s
                .update_downloading
                .replace("{percent}", &percent(*done, manifest.size).to_string()),
            Self::DownloadFailed { why, .. } => s.update_download_failed.replace("{why}", why),
            Self::Opened(_) => s.update_opened.to_owned(),
            Self::Failed(why) => s.update_failed.replace("{why}", why),
        }
    }

    /// 点这个菜单项会做什么。
    #[must_use]
    pub const fn click(&self) -> Click {
        match self {
            Self::Checking | Self::Downloading { .. } => Click::Nothing,
            Self::Available(_) | Self::DownloadFailed { .. } | Self::Opened(_) => Click::Install,
            Self::Idle | Self::UpToDate(_) | Self::NoUpdates | Self::Failed(_) => Click::Check,
        }
    }
}

/// 百分比（0 到 100）。
#[must_use]
pub fn percent(done: u64, total: u64) -> u64 {
    (done.saturating_mul(100) / total.max(1)).min(100)
}

/// 把查询结果变成状态。`user` 是用户自己点的检查；后台自动检查失败或服务器不支持时返回 `None`，
/// 表示不改界面（只写日志），不打扰用户。
#[must_use]
pub fn decide(found: Result<Found, String>, user: bool, ours: &Ours) -> Option<State> {
    match found {
        Ok(Found::Newest(m)) if m.is_newer_than(&ours.commit, ours.commit_time) => {
            Some(State::Available(m))
        }
        Ok(Found::Newest(_) | Found::Nothing) => Some(State::UpToDate(ours.version.clone())),
        Ok(Found::Unsupported) => user.then_some(State::NoUpdates),
        Err(why) => user.then_some(State::Failed(why)),
    }
}

/// 下载失败的原因，翻成界面语言。
#[must_use]
pub fn explain_download(e: &DownloadError, s: &Strings) -> String {
    match e {
        DownloadError::Missing => s.update_err_missing.to_owned(),
        DownloadError::Busy => s.update_err_busy.to_owned(),
        DownloadError::SizeMismatch { .. } => s.update_err_size.to_owned(),
        DownloadError::HashMismatch => s.update_err_hash.to_owned(),
        DownloadError::Net(e) => e.to_string(),
        DownloadError::Io(e) => e.clone(),
    }
}

/// 存安装包的文件夹：用户的“下载”文件夹，没有就用临时目录。
#[must_use]
pub fn download_dir(home: Option<&Path>, temp: &Path) -> PathBuf {
    home.map(|h| h.join("Downloads"))
        .filter(|d| d.is_dir())
        .unwrap_or_else(|| temp.to_path_buf())
}

/// 当前用户的主目录（Windows 是 `USERPROFILE`，其余是 `HOME`）。
fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// 打开安装包用哪个系统程序：Windows 的 `explorer`（会按安装程序的要求弹出系统授权框），macOS 的 `open`。
#[must_use]
pub const fn opener_for(os: &str) -> &'static str {
    // 字符串在 const fn 里不能直接比较，逐个字节比
    match os.as_bytes() {
        b"windows" => "explorer",
        b"macos" => "open",
        _ => "xdg-open",
    }
}

/// 一次网络操作要知道的：数据目录（本机身份）和服务器。
#[derive(Debug, Clone)]
pub struct Job {
    /// 数据目录。
    pub data_dir: PathBuf,
    /// 服务器。
    pub server: Server,
}

/// 用本机身份开一个端点（和登记、订阅用同一个身份，服务器看到的是同一台设备）。
fn bind(job: &Job) -> Result<Node, NetError> {
    let identity = Identity::load_or_create(&job.data_dir)?;
    let addr = crate::remote::any_for(job.server.addr);
    Node::bind(addr, &identity, &Policy::recommended())
}

/// 查询一次（会等网络，在后台线程里调用）。
///
/// # Errors
/// 连不上服务器、等回答超时、回答看不懂。
pub fn run_check(job: &Job, ours: &Ours) -> Result<Found, NetError> {
    let runtime = crate::remote::runtime()?;
    runtime.block_on(async {
        let node = bind(job)?;
        let result = check(&node, &job.server, &ours.request()).await;
        node.close();
        result
    })
}

/// 下载 `manifest` 到 `dest`（会等网络，在后台线程里调用）。失败时 `dest` 已被删掉。
///
/// # Errors
/// 见 [`DownloadError`]。
pub fn run_download(
    job: &Job,
    manifest: &Manifest,
    dest: &Path,
    progress: &mut (dyn FnMut(u64) + Send),
) -> Result<(), DownloadError> {
    let runtime = crate::remote::runtime()?;
    runtime.block_on(async {
        let node = bind(job)?;
        let result = download_dyn(&node, &job.server, manifest, dest, progress).await;
        node.close();
        result
    })
}

/// 后台线程交回来的消息。
enum Msg {
    Checked(Result<Found, String>),
    Progress(u64),
    Downloaded(Result<PathBuf, String>),
}

/// 检查更新的整个过程：状态、后台线程、什么时候自动查。界面只管读 [`Updater::state`]、调这几个方法。
#[derive(Debug)]
pub struct Updater {
    /// 现在的状态。
    pub state: State,
    ours: Ours,
    dismissed: Option<String>,
    rx: Option<Receiver<Msg>>,
    /// 正在做的检查是用户点的吗。
    user_check: bool,
    started: Instant,
    next_auto: Option<Instant>,
    /// 下载中的包（下载线程在跑时有）。
    target: Option<Manifest>,
    /// 下好之后怎么打开安装包（测试里换成不真打开的）。
    opener: fn(&Path) -> Result<(), String>,
    /// 用户的主目录：“下载”文件夹在里面。
    home: Option<PathBuf>,
}

impl Updater {
    /// 新的。`now` 是程序启动的时刻。
    #[must_use]
    pub fn new(now: Instant, ours: Ours) -> Self {
        Self {
            state: State::Idle,
            ours,
            dismissed: None,
            rx: None,
            user_check: false,
            started: now,
            next_auto: None,
            target: None,
            opener: super::update_sys::open_installer,
            home: home_dir(),
        }
    }

    /// 用户可以在“更多”里重新开始更新。弹窗只对同一个安装包提醒一次。
    pub(super) fn prompt(&self, in_session: bool) -> Option<&Manifest> {
        match &self.state {
            State::Available(m) if !in_session && self.dismissed.as_ref() != Some(&m.sha256) => {
                Some(m)
            }
            _ => None,
        }
    }

    pub(super) fn dismiss_prompt(&mut self) {
        if let State::Available(m) = &self.state {
            self.dismissed = Some(m.sha256.clone());
        }
    }

    /// 后台线程在跑（检查或下载）。
    #[must_use]
    pub const fn busy(&self) -> bool {
        self.rx.is_some()
    }

    /// 现在该不该自动查一次：不在会话里、没在忙、没在下载、到了时间，并且已经登记到服务器
    /// （或者程序启动超过 [`REGISTER_GRACE`]）。
    #[must_use]
    pub fn auto_due(&self, now: Instant, registered: bool, in_session: bool) -> bool {
        !in_session
            && !self.busy()
            && (registered || now.saturating_duration_since(self.started) >= REGISTER_GRACE)
            && self.next_auto.is_none_or(|at| now >= at)
    }

    /// 开始检查。`user` 是用户点的。已经在忙时什么都不做。
    pub fn start_check(&mut self, now: Instant, job: Job, user: bool, repaint: Repaint) {
        if self.busy() {
            return;
        }
        self.next_auto = Some(now + RECHECK);
        self.user_check = user;
        if user {
            self.state = State::Checking;
        }
        let (tx, rx) = channel();
        self.rx = Some(rx);
        let ours = self.ours.clone();
        std::thread::spawn(move || {
            let found = run_check(&job, &ours).map_err(|e| e.to_string());
            let _ = tx.send(Msg::Checked(found));
            repaint();
        });
    }

    /// 开始下载并安装当前提供的新版本。状态不是“有新版本”“下载失败”“已打开”时什么都不做。
    pub fn start_install(&mut self, job: Job, s: &'static Strings, repaint: Repaint) {
        let manifest = match &self.state {
            State::Available(m) | State::DownloadFailed { manifest: m, .. } | State::Opened(m) => {
                m.clone()
            }
            State::Idle
            | State::Checking
            | State::UpToDate(_)
            | State::NoUpdates
            | State::Downloading { .. }
            | State::Failed(_) => return,
        };
        if self.busy() {
            return;
        }
        self.state = State::Downloading {
            manifest: manifest.clone(),
            done: 0,
        };
        self.target = Some(manifest.clone());
        let (tx, rx) = channel();
        self.rx = Some(rx);
        let opener = self.opener;
        let dir = download_dir(self.home.as_deref(), &std::env::temp_dir());
        std::thread::spawn(move || {
            let result = install(&job, &manifest, &dir, s, opener, &mut |done| {
                let _ = tx.send(Msg::Progress(done));
                repaint();
            });
            let _ = tx.send(Msg::Downloaded(result));
            repaint();
        });
    }

    /// 取后台线程交回的结果；状态变了返回 `true`。
    pub fn poll(&mut self, now: Instant, s: &Strings) -> bool {
        let mut changed = false;
        loop {
            let Some(rx) = &self.rx else {
                return changed;
            };
            let msg = match rx.try_recv() {
                Ok(msg) => msg,
                Err(TryRecvError::Empty) => return changed,
                Err(TryRecvError::Disconnected) => {
                    // 线程没交结果就没了
                    self.rx = None;
                    let why = s.update_aborted.to_owned();
                    self.state = match self.target.take() {
                        Some(manifest) => State::DownloadFailed { manifest, why },
                        None => State::Failed(why),
                    };
                    return true;
                }
            };
            match msg {
                Msg::Progress(got) => {
                    if let State::Downloading { done, .. } = &mut self.state {
                        *done = got;
                        changed = true;
                    }
                }
                Msg::Checked(found) => {
                    self.rx = None;
                    match &found {
                        Ok(Found::Unsupported) => {
                            log::info!("更新服务器不认识更新请求（旧版服务器），当作没有更新");
                        }
                        Ok(Found::Newest(m)) => {
                            log::info!("服务器上有更新：{}（提交 {}）", m.version, m.commit);
                        }
                        Ok(Found::Nothing) => log::info!("检查更新：已是最新"),
                        Err(why) => log::info!("检查更新没成功：{why}"),
                    }
                    if found.is_err() && !self.user_check {
                        self.next_auto = Some(now + RETRY_AFTER_FAILURE);
                    }
                    if let Some(state) = decide(found, self.user_check, &self.ours) {
                        self.state = state;
                        changed = true;
                    }
                }
                Msg::Downloaded(result) => {
                    self.rx = None;
                    let manifest = self.target.take();
                    self.state = match (result, manifest) {
                        (Ok(path), Some(m)) => {
                            log::info!("新版本已下载并打开：{}", path.display());
                            State::Opened(m)
                        }
                        (Err(why), Some(manifest)) => {
                            log::warn!("下载新版本没成功：{why}");
                            State::DownloadFailed { manifest, why }
                        }
                        (Ok(_), None) => State::Idle,
                        (Err(why), None) => State::Failed(why),
                    };
                    changed = true;
                }
            }
        }
    }
}

/// 下载线程做的事：下载到 `.part`，核对通过后改名，再打开。返回最终的文件位置；失败返回给用户看的原因。
fn install(
    job: &Job,
    manifest: &Manifest,
    dir: &Path,
    s: &Strings,
    opener: fn(&Path) -> Result<(), String>,
    progress: &mut (dyn FnMut(u64) + Send),
) -> Result<PathBuf, String> {
    let final_path = dir.join(&manifest.file);
    let part = dir.join(format!("{}.part", manifest.file));
    // 只在百分比变了才通知界面，不要每个数据块都唤醒一次
    let mut last = u64::MAX;
    let total = manifest.size;
    run_download(job, manifest, &part, &mut |done| {
        let now = percent(done, total);
        if now != last {
            last = now;
            progress(done);
        }
    })
    .map_err(|e| explain_download(&e, s))?;
    // 下载过程中核对过了（大小和 sha256）才走到这里；改成正式名字再打开
    let _ = std::fs::remove_file(&final_path);
    std::fs::rename(&part, &final_path).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        format!("{}：{e}", final_path.display())
    })?;
    opener(&final_path).map_err(|why| {
        s.update_open_failed
            .replace("{path}", &final_path.display().to_string())
            .replace("{why}", &why)
    })?;
    Ok(final_path)
}

#[cfg(test)]
mod tests;
