//! 应用内更新：服务器端扫描更新目录、回答查询、发送安装包；客户端查询和下载。协议见 [`peerdesk_core::update`]。
//!
//! 服务器：
//! - 更新目录（默认 `<data_dir>/updates`）由运营者往里拷文件：安装包和它旁边的清单
//!   （`<安装包>.manifest.toml`）。目录里最多往下找两层，所以 `updates/2026-12-07/…` 也行。
//! - 每分钟重新扫一遍。坏的清单、没拷完的包（大小不符）、sha256 对不上的包都不提供，每种问题只在
//!   第一次出现（或原因变了）时记一行日志，不是每分钟记一次。
//! - sha256 只在文件变了（大小或修改时间不同）时重新算，平时每分钟只做几次 `stat`。
//!
//! 客户端：[`check`] 问有没有比自己新的；[`download`] 下载并核对大小和 sha256，不对就删掉半成品。

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use peerdesk_core::update::{
    find_commit, pick_newest, Answer, Hasher, Manifest, Request, DOWNLOAD_BUSY, DOWNLOAD_MISSING,
    DOWNLOAD_OK, MANIFEST_SUFFIX, MAX_ANSWER, MAX_MANIFEST_FILE, MAX_REQUEST,
};
use quinn::{RecvStream, SendStream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::rendezvous::Server;
use crate::stream::{write_kind, StreamKind};
use crate::{NetError, Node};

/// 默认多久重新扫一次更新目录。
pub const RESCAN_EVERY: Duration = Duration::from_secs(60);
/// 更新目录往下找几层（0 层是目录本身）。
pub const MAX_DEPTH: usize = 2;
/// 同时最多有几个下载在发送。
pub const MAX_DOWNLOADS: usize = 8;
/// 查询等回答最多多久。
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// 下载时，这么久收不到（或发不出）一点数据就放弃。
const STALL_TIMEOUT: Duration = Duration::from_secs(30);
/// 每次读写的块大小。
const CHUNK: usize = 64 * 1024;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 清单和安装包的“指纹”：这些都没变，上次算好的 sha256 结果就还有效。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    manifest: (u64, Option<SystemTime>),
    package: (u64, Option<SystemTime>),
}

/// 一个可以提供的安装包。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    manifest: Manifest,
    path: PathBuf,
    stamp: Stamp,
}

type Verdict = Result<Entry, String>;

#[derive(Debug, Default)]
struct Inner {
    /// 每份清单上次的结论和当时的指纹。
    seen: BTreeMap<PathBuf, (Stamp, Verdict)>,
    /// 现在可以提供的包。
    offer: Vec<Entry>,
}

/// 服务器的更新目录。
#[derive(Debug)]
pub struct UpdateStore {
    dir: PathBuf,
    inner: Mutex<Inner>,
    busy: AtomicUsize,
}

impl UpdateStore {
    /// 打开更新目录：不存在就创建，记一行日志，并扫描一次。创建不了也不报错（只记日志，什么都不提供）。
    #[must_use]
    pub fn open(dir: PathBuf) -> Arc<Self> {
        match std::fs::create_dir_all(&dir) {
            Ok(()) => crate::note!(
                info,
                "更新目录：{}（把安装包和清单拷进来即可）",
                dir.display()
            ),
            Err(e) => crate::note!(error, "创建更新目录 {} 失败：{e}", dir.display()),
        }
        let store = Arc::new(Self {
            dir,
            inner: Mutex::new(Inner::default()),
            busy: AtomicUsize::new(0),
        });
        store.rescan();
        store
    }

    /// 更新目录。
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 重新扫描更新目录。会读文件（文件变了还要算 sha256），不要在异步任务里直接调用，用 `spawn_blocking`。
    pub fn rescan(&self) {
        let mut paths = Vec::new();
        list_manifests(&self.dir, 0, &mut paths);
        paths.sort();
        let mut old = std::mem::take(&mut lock(&self.inner).seen);
        let mut seen = BTreeMap::new();
        let mut offer = Vec::new();
        for path in paths {
            let before = old.remove(&path);
            let (stamp, verdict) = judge(&path, before.as_ref());
            report(&path, before.as_ref().map(|(_, v)| v), &verdict);
            if let Ok(entry) = &verdict {
                offer.push(entry.clone());
            }
            seen.insert(path, (stamp, verdict));
        }
        for gone in old.keys() {
            crate::note!(info, "更新清单 {} 没有了", gone.display());
        }
        let mut inner = lock(&self.inner);
        inner.seen = seen;
        inner.offer = offer;
    }

    /// 之后每隔 `every` 在后台重新扫一次。放弃返回的任务就停止。
    #[must_use]
    pub fn spawn_rescan(self: &Arc<Self>, every: Duration) -> tokio::task::JoinHandle<()> {
        let store = Arc::clone(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let _ = tick.tick().await;
            loop {
                let _ = tick.tick().await;
                let s = Arc::clone(&store);
                let _ = tokio::task::spawn_blocking(move || s.rescan()).await;
            }
        })
    }

    fn manifests(&self) -> Vec<Manifest> {
        lock(&self.inner)
            .offer
            .iter()
            .map(|e| e.manifest.clone())
            .collect()
    }

    /// 回答一次查询：这个平台上最新的包比客户端新就给出清单。
    #[must_use]
    pub fn answer(&self, platform: &str, commit: &str, commit_time: u64) -> Answer {
        let all = self.manifests();
        match pick_newest(&all, platform) {
            Some(m) if m.is_newer_than(commit, commit_time) => Answer::Newest(m.clone()),
            Some(_) | None => Answer::Nothing,
        }
    }

    /// 找要下载的包：同平台同提交号的；文件在扫描之后被动过（大小或修改时间变了）就不给，等下一次扫描。
    fn open_for_download(&self, platform: &str, commit: &str) -> Option<Entry> {
        let entry = {
            let inner = lock(&self.inner);
            let all: Vec<Manifest> = inner.offer.iter().map(|e| e.manifest.clone()).collect();
            let wanted = find_commit(&all, platform, commit)?;
            inner.offer.iter().find(|e| e.manifest == *wanted)?.clone()
        };
        let meta = std::fs::metadata(&entry.path).ok()?;
        (entry.stamp.package == (meta.len(), meta.modified().ok())).then_some(entry)
    }
}

/// 递归找清单文件，最多往下 [`MAX_DEPTH`] 层。读不了的文件夹跳过。
fn list_manifests(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|k| k.is_dir()) {
            if depth < MAX_DEPTH {
                list_manifests(&path, depth + 1, out);
            }
        } else if path.is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(MANIFEST_SUFFIX))
        {
            out.push(path);
        }
    }
}

/// 判断一份清单：能读、字段合理、安装包在、大小对、sha256 对。指纹没变就沿用上次的结论。
fn judge(path: &Path, before: Option<&(Stamp, Verdict)>) -> (Stamp, Verdict) {
    let stat = |p: &Path| {
        std::fs::metadata(p)
            .map(|m| (m.len(), m.modified().ok()))
            .map_err(|e| e.to_string())
    };
    let none = Stamp {
        manifest: (0, None),
        package: (0, None),
    };
    let manifest_stamp = match stat(path) {
        Ok(s) => s,
        Err(e) => return (none, Err(format!("读不了清单：{e}"))),
    };
    if manifest_stamp.0 > MAX_MANIFEST_FILE {
        return (none, Err("清单文件太大".to_owned()));
    }
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => return (none, Err(format!("读不了清单：{e}"))),
    };
    let manifest = match Manifest::parse(&text) {
        Ok(m) => m,
        Err(why) => return (none, Err(format!("清单不合格：{why}"))),
    };
    let package = path.with_file_name(&manifest.file);
    let package_stamp = match stat(&package) {
        Ok(s) => s,
        Err(_) => {
            return (
                Stamp {
                    manifest: manifest_stamp,
                    package: (0, None),
                },
                Err(format!("找不到安装包 {}（还没拷进来？）", manifest.file)),
            )
        }
    };
    let stamp = Stamp {
        manifest: manifest_stamp,
        package: package_stamp,
    };
    if let Some((old, verdict)) = before {
        if *old == stamp {
            return (stamp, verdict.clone());
        }
    }
    if package_stamp.0 != manifest.size {
        return (
            stamp,
            Err(format!(
                "安装包 {} 的大小和清单不符（还没拷完？）",
                manifest.file
            )),
        );
    }
    let verdict = if hash_file(&package).is_ok_and(|hex| hex == manifest.sha256) {
        Ok(Entry {
            manifest,
            path: package,
            stamp: stamp.clone(),
        })
    } else {
        Err(format!(
            "安装包 {} 的 sha256 和清单不符（或读不了）",
            manifest.file
        ))
    };
    (stamp, verdict)
}

fn hash_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Hasher::new();
    let mut buf = vec![0_u8; CHUNK];
    loop {
        let n = file.read(&mut buf)?;
        let Some(chunk) = buf.get(..n).filter(|c| !c.is_empty()) else {
            return Ok(hasher.finish_hex());
        };
        hasher.update(chunk);
    }
}

/// 结论变了才记日志：同一个问题不每分钟重复。
fn report(path: &Path, before: Option<&Verdict>, now: &Verdict) {
    match (before, now) {
        (Some(Ok(a)), Ok(b)) if a.manifest == b.manifest => {}
        (_, Ok(entry)) => crate::note!(
            info,
            "可提供的更新：{} {} {}（提交 {}）",
            entry.manifest.platform,
            entry.manifest.version,
            entry.manifest.file,
            entry.manifest.commit
        ),
        (Some(Err(a)), Err(b)) if a == b => {}
        (_, Err(why)) => crate::note!(warn, "更新清单 {} 不提供：{why}", path.display()),
    }
}

/// 同时发送的下载数；离开作用域自动减一。
struct Slot<'a>(&'a AtomicUsize);

impl<'a> Slot<'a> {
    fn take(count: &'a AtomicUsize) -> Option<Self> {
        if count.fetch_add(1, Ordering::AcqRel) < MAX_DOWNLOADS {
            Some(Self(count))
        } else {
            let _ = count.fetch_sub(1, Ordering::AcqRel);
            None
        }
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let _ = self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn closed(e: impl fmt::Display) -> NetError {
    NetError::Closed(e.to_string())
}

/// 服务器处理一条更新流（流的用途字节已读走）。没有配置更新目录（`store` 是 `None`）时，
/// 查询回答“没有更新”，下载回答“没有这个包”。
///
/// # Errors
/// 请求读不出来、连接断了。
pub(crate) async fn serve(
    store: Option<Arc<UpdateStore>>,
    from: std::net::SocketAddr,
    mut send: SendStream,
    mut recv: RecvStream,
) -> Result<(), NetError> {
    let bytes = recv.read_to_end(MAX_REQUEST).await.map_err(closed)?;
    let request = Request::decode(&bytes).map_err(NetError::Core)?;
    match request {
        Request::Check {
            platform,
            version,
            commit,
            commit_time,
        } => {
            let answer = store.map_or(Answer::Nothing, |s| {
                s.answer(&platform, &commit, commit_time)
            });
            if let Answer::Newest(m) = &answer {
                crate::note!(
                    info,
                    "更新查询：{from} 是 {platform} {version}（{commit}），告诉它有新版 {}（{}）",
                    m.version,
                    m.commit
                );
            }
            send.write_all(&answer.encode().map_err(NetError::Core)?)
                .await
                .map_err(closed)?;
            let _ = send.finish();
            let _ = tokio::time::timeout(Duration::from_secs(5), send.stopped()).await;
            Ok(())
        }
        Request::Download { platform, commit } => {
            let result = match store.as_ref() {
                None => refuse(&mut send, DOWNLOAD_MISSING).await,
                Some(s) => match Slot::take(&s.busy) {
                    None => refuse(&mut send, DOWNLOAD_BUSY).await,
                    Some(_slot) => match s.open_for_download(&platform, &commit) {
                        Some(entry) => send_file(&mut send, &entry, from).await,
                        None => refuse(&mut send, DOWNLOAD_MISSING).await,
                    },
                },
            };
            let _ = tokio::time::timeout(Duration::from_secs(60), send.stopped()).await;
            result
        }
    }
}

/// 下载请求不能满足：只回一个状态字节。
async fn refuse(send: &mut SendStream, status: u8) -> Result<(), NetError> {
    send.write_all(&[status]).await.map_err(closed)?;
    let _ = send.finish();
    Ok(())
}

async fn send_file(
    send: &mut SendStream,
    entry: &Entry,
    from: std::net::SocketAddr,
) -> Result<(), NetError> {
    let mut file = tokio::fs::File::open(&entry.path)
        .await
        .map_err(|e| NetError::Io(format!("打开更新包 {}：{e}", entry.path.display())))?;
    let mut head = vec![DOWNLOAD_OK];
    head.extend_from_slice(&entry.manifest.size.to_be_bytes());
    send.write_all(&head).await.map_err(closed)?;
    crate::note!(
        info,
        "更新包下载开始：{} → {from}（{} 字节）",
        entry.manifest.file,
        entry.manifest.size
    );
    let mut buf = vec![0_u8; CHUNK];
    let mut sent = 0_u64;
    loop {
        let n = file
            .read(&mut buf)
            .await
            .map_err(|e| NetError::Io(format!("读更新包 {}：{e}", entry.path.display())))?;
        let Some(chunk) = buf.get(..n).filter(|c| !c.is_empty()) else {
            break;
        };
        // 对方不读了（流量控制卡住）：放弃，别让这个下载名额一直被占着
        tokio::time::timeout(STALL_TIMEOUT, send.write_all(chunk))
            .await
            .map_err(|_| NetError::Timeout("发送更新包时对方不再接收"))?
            .map_err(closed)?;
        sent = sent.saturating_add(n as u64);
    }
    send.finish().map_err(closed)?;
    crate::note!(
        info,
        "更新包下载发完：{} → {from}（{sent} 字节）",
        entry.manifest.file
    );
    Ok(())
}

/// 查询的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// 服务器上没有比自己新的。
    Nothing,
    /// 有更新：最新的清单。
    Newest(Manifest),
    /// 服务器不认识更新请求（旧版服务器）：当作没有更新，不算错误。
    Unsupported,
}

/// 向 `server` 查询有没有更新。
///
/// # Errors
/// 连不上服务器、等回答超时、回答看不懂。服务器关掉流不回答时（旧版服务器不认识这种流）返回 [`Found::Unsupported`]。
pub async fn check(node: &Node, server: &Server, request: &Request) -> Result<Found, NetError> {
    let work = async {
        let link = node.connect(server.addr, server.pin.as_ref()).await?;
        let exchange = ask(&link, request).await;
        link.close("done");
        Ok::<_, NetError>(exchange)
    };
    let exchange = tokio::time::timeout(CHECK_TIMEOUT, work)
        .await
        .map_err(|_| NetError::Timeout("等更新服务器回答"))??;
    // 连上了、握手也对（指纹核对过），却在这条流上被关掉：服务器不认识这种流（旧版）
    let bytes = match exchange {
        Err(NetError::Closed(_)) => return Ok(Found::Unsupported),
        other => other?,
    };
    Ok(match Answer::decode(&bytes).map_err(NetError::Core)? {
        Answer::Nothing => Found::Nothing,
        Answer::Newest(m) => Found::Newest(m),
    })
}

/// 在已连上的 `link` 上发查询，读回答的原始字节。
async fn ask(link: &crate::Link, request: &Request) -> Result<Vec<u8>, NetError> {
    let (mut send, mut recv) = link.open_stream().await?;
    write_kind(&mut send, StreamKind::Update).await?;
    send.write_all(&request.encode().map_err(NetError::Core)?)
        .await
        .map_err(closed)?;
    send.finish().map_err(closed)?;
    recv.read_to_end(MAX_ANSWER).await.map_err(closed)
}

/// 下载失败的原因。
#[derive(Debug)]
pub enum DownloadError {
    /// 网络出错（连不上、断线、停住了）。
    Net(NetError),
    /// 服务器上已经没有这个包（运营者换了新版）。
    Missing,
    /// 服务器正忙。
    Busy,
    /// 收到的大小和清单不符。
    SizeMismatch {
        /// 清单里写的。
        expected: u64,
        /// 实际收到的。
        got: u64,
    },
    /// sha256 和清单不符。
    HashMismatch,
    /// 写本机文件失败。
    Io(String),
}

impl fmt::Display for DownloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Net(e) => write!(f, "{e}"),
            Self::Missing => write!(f, "服务器上已经没有这个安装包"),
            Self::Busy => write!(f, "服务器正忙"),
            Self::SizeMismatch { expected, got } => {
                write!(f, "大小不符：应为 {expected} 字节，收到 {got} 字节")
            }
            Self::HashMismatch => write!(f, "sha256 校验不符"),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for DownloadError {}

impl From<NetError> for DownloadError {
    fn from(e: NetError) -> Self {
        Self::Net(e)
    }
}

/// 从 `server` 下载 `manifest` 指的安装包到 `dest`，边下边算 sha256；`progress` 收到已下载的字节数。
/// 下完核对大小和 sha256；任何失败（包括不符）都会删掉写了一半的文件。
///
/// # Errors
/// 见 [`DownloadError`]。
pub async fn download(
    node: &Node,
    server: &Server,
    manifest: &Manifest,
    dest: &Path,
    mut progress: impl FnMut(u64) + Send,
) -> Result<(), DownloadError> {
    // 真正的逻辑不带泛型：同一份代码只生成一份，不会因为每个调用方的闭包类型不同而复制
    download_dyn(node, server, manifest, dest, &mut progress).await
}

/// 同 [`download`]，进度回调用 trait 对象。
///
/// # Errors
/// 见 [`DownloadError`]。
pub async fn download_dyn(
    node: &Node,
    server: &Server,
    manifest: &Manifest,
    dest: &Path,
    progress: &mut (dyn FnMut(u64) + Send),
) -> Result<(), DownloadError> {
    let result = download_inner(node, server, manifest, dest, progress).await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(dest).await;
    }
    result
}

async fn download_inner(
    node: &Node,
    server: &Server,
    manifest: &Manifest,
    dest: &Path,
    progress: &mut (dyn FnMut(u64) + Send),
) -> Result<(), DownloadError> {
    let link = node.connect(server.addr, server.pin.as_ref()).await?;
    let (mut send, mut recv) = link.open_stream().await?;
    write_kind(&mut send, StreamKind::Update).await?;
    let request = Request::Download {
        platform: manifest.platform.clone(),
        commit: manifest.commit.clone(),
    };
    send.write_all(&request.encode().map_err(NetError::Core)?)
        .await
        .map_err(closed)?;
    send.finish().map_err(closed)?;
    let mut status = [0_u8; 1];
    recv.read_exact(&mut status).await.map_err(closed)?;
    match status {
        [DOWNLOAD_OK] => {}
        [DOWNLOAD_BUSY] => return Err(DownloadError::Busy),
        _ => return Err(DownloadError::Missing),
    }
    let mut size = [0_u8; 8];
    recv.read_exact(&mut size).await.map_err(closed)?;
    let announced = u64::from_be_bytes(size);
    if announced != manifest.size {
        return Err(DownloadError::SizeMismatch {
            expected: manifest.size,
            got: announced,
        });
    }
    let io = |e: std::io::Error| DownloadError::Io(format!("{}：{e}", dest.display()));
    let mut file = tokio::fs::File::create(dest).await.map_err(io)?;
    let mut hasher = Hasher::new();
    let mut got = 0_u64;
    let mut buf = vec![0_u8; CHUNK];
    loop {
        let n = tokio::time::timeout(STALL_TIMEOUT, recv.read(&mut buf))
            .await
            .map_err(|_| NetError::Timeout("下载停住了"))?
            .map_err(closed)?;
        let Some(n) = n.filter(|n| *n > 0) else {
            break;
        };
        let Some(chunk) = buf.get(..n) else { break };
        got = got.saturating_add(n as u64);
        if got > manifest.size {
            return Err(DownloadError::SizeMismatch {
                expected: manifest.size,
                got,
            });
        }
        hasher.update(chunk);
        file.write_all(chunk).await.map_err(io)?;
        progress(got);
    }
    file.flush().await.map_err(io)?;
    drop(file);
    link.close("done");
    if got != manifest.size {
        return Err(DownloadError::SizeMismatch {
            expected: manifest.size,
            got,
        });
    }
    if hasher.finish_hex() != manifest.sha256 {
        return Err(DownloadError::HashMismatch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 临时目录，用完删掉。
    struct Tmp(PathBuf);

    impl Tmp {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("peerdesk-upd-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 在 `dir` 里放一个包和它的清单，返回清单。
    fn put(dir: &Path, platform: &str, commit: &str, time: u64, body: &[u8]) -> Manifest {
        std::fs::create_dir_all(dir).unwrap();
        let mut h = Hasher::new();
        h.update(body);
        let m = Manifest {
            platform: platform.to_owned(),
            version: "0.1.0".to_owned(),
            commit: commit.to_owned(),
            commit_time: time,
            file: format!("peerdesk-{commit}-{platform}.pkg"),
            size: body.len() as u64,
            sha256: h.finish_hex(),
        };
        std::fs::write(dir.join(&m.file), body).unwrap();
        std::fs::write(
            dir.join(format!("{}{MANIFEST_SUFFIX}", m.file)),
            m.to_toml(),
        )
        .unwrap();
        m
    }

    fn offered(store: &UpdateStore) -> Vec<String> {
        let mut v: Vec<String> = store.manifests().into_iter().map(|m| m.commit).collect();
        v.sort();
        v
    }

    #[test]
    fn scans_date_folders_but_only_two_levels_down() {
        let tmp = Tmp::new("depth");
        put(&tmp.0, "windows-x64", "c0", 10, b"zero");
        put(&tmp.0.join("2026-12-07"), "windows-x64", "c1", 11, b"one");
        put(&tmp.0.join("a").join("b"), "windows-x64", "c2", 12, b"two");
        put(
            &tmp.0.join("a").join("b").join("c"),
            "windows-x64",
            "c3",
            13,
            b"three",
        );
        let store = UpdateStore::open(tmp.0.clone());
        assert_eq!(offered(&store), ["c0", "c1", "c2"]);
        assert_eq!(store.dir(), tmp.0);
    }

    #[test]
    fn open_creates_the_directory_and_survives_failure() {
        let tmp = Tmp::new("create");
        let dir = tmp.0.join("not").join("yet");
        let store = UpdateStore::open(dir.clone());
        assert!(dir.is_dir());
        assert!(offered(&store).is_empty());
        // 位置被一个文件占了：创建失败，只记日志，什么都不提供
        let file = tmp.0.join("file");
        std::fs::write(&file, b"x").unwrap();
        let broken = UpdateStore::open(file.join("sub"));
        assert!(offered(&broken).is_empty());
        assert_eq!(broken.answer("windows-x64", "x", 1), Answer::Nothing);
    }

    #[test]
    fn bad_or_incomplete_packages_are_not_offered() {
        let tmp = Tmp::new("bad");
        let d = &tmp.0;
        // 好的
        put(d, "windows-x64", "good", 100, b"good package");
        // 清单是坏的
        std::fs::write(
            d.join(format!("junk{MANIFEST_SUFFIX}")),
            "this is not toml = =",
        )
        .unwrap();
        // 清单里的文件名想跳出文件夹
        let evil = put(d, "windows-x64", "evil", 200, b"evil");
        let lie = Manifest {
            file: "../escape.pkg".into(),
            ..evil.clone()
        };
        std::fs::write(
            d.join(format!("{}{MANIFEST_SUFFIX}", evil.file)),
            lie.to_toml(),
        )
        .unwrap();
        // 安装包还没拷进来
        let missing = put(d, "windows-x64", "missing", 300, b"missing");
        std::fs::remove_file(d.join(&missing.file)).unwrap();
        // 大小不符（没拷完）
        let short = put(d, "windows-x64", "short", 400, b"short package");
        std::fs::write(d.join(&short.file), b"sho").unwrap();
        // 大小对但内容不对
        let flipped = put(d, "windows-x64", "flipped", 500, b"AAAA");
        std::fs::write(d.join(&flipped.file), b"AAAB").unwrap();
        // 清单文件太大
        std::fs::write(
            d.join(format!("huge{MANIFEST_SUFFIX}")),
            vec![b' '; usize::try_from(MAX_MANIFEST_FILE + 1).unwrap()],
        )
        .unwrap();
        // 不是清单的文件和名字像清单的文件夹，都不理
        std::fs::write(d.join("notes.txt"), b"hi").unwrap();
        std::fs::create_dir_all(d.join(format!("dir{MANIFEST_SUFFIX}"))).unwrap();
        let store = UpdateStore::open(d.clone());
        assert_eq!(offered(&store), ["good"]);
        // 最新的坏包不会顶掉好包
        assert_eq!(
            store.answer("windows-x64", "old", 1),
            Answer::Newest(store.manifests().remove(0))
        );
    }

    #[test]
    fn answers_pick_the_newest_per_platform_and_need_a_newer_client_gap() {
        let tmp = Tmp::new("answer");
        put(&tmp.0, "windows-x64", "w1", 100, b"w1");
        let w2 = put(&tmp.0.join("2026-12-07"), "windows-x64", "w2", 200, b"w2!");
        put(&tmp.0, "macos-universal", "m1", 150, b"m1");
        let store = UpdateStore::open(tmp.0.clone());
        assert_eq!(
            store.answer("windows-x64", "w0", 50),
            Answer::Newest(w2.clone())
        );
        // 已经是最新、比服务器的还新、同一个提交、不知道自己的提交时间、别的平台没有
        assert_eq!(store.answer("windows-x64", "w2", 200), Answer::Nothing);
        assert_eq!(store.answer("windows-x64", "w9", 999), Answer::Nothing);
        assert_eq!(store.answer("windows-x64", "w2", 100), Answer::Nothing);
        assert_eq!(store.answer("windows-x64", "w0", 0), Answer::Nothing);
        assert_eq!(store.answer("linux-x64", "x", 1), Answer::Nothing);
        assert!(matches!(
            store.answer("macos-universal", "x", 1),
            Answer::Newest(m) if m.commit == "m1"
        ));
    }

    #[test]
    fn rescan_notices_new_changed_and_removed_files() {
        let tmp = Tmp::new("rescan");
        let store = UpdateStore::open(tmp.0.clone());
        assert!(offered(&store).is_empty());
        // 新放进来的包，下一次扫描就提供
        let m = put(&tmp.0, "windows-x64", "n1", 10, b"first");
        store.rescan();
        assert_eq!(offered(&store), ["n1"]);
        // 没变：沿用上次的结论（不重新算 sha256）
        store.rescan();
        assert_eq!(offered(&store), ["n1"]);
        // 内容被换成同样大小的别的东西：必须重新核对，不能再提供
        let path = tmp.0.join(&m.file);
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(0).unwrap();
        std::fs::write(&path, b"other").unwrap();
        file.set_modified(SystemTime::now() + Duration::from_secs(5))
            .unwrap();
        store.rescan();
        assert!(offered(&store).is_empty());
        // 同一个问题再扫一次：结论不变（日志不重复由 report 保证）
        store.rescan();
        assert!(offered(&store).is_empty());
        // 换回正确的内容：又提供
        std::fs::write(&path, b"first").unwrap();
        file.set_modified(SystemTime::now() + Duration::from_secs(10))
            .unwrap();
        store.rescan();
        assert_eq!(offered(&store), ["n1"]);
        // 清单删了：不再提供
        std::fs::remove_file(tmp.0.join(format!("{}{MANIFEST_SUFFIX}", m.file))).unwrap();
        store.rescan();
        assert!(offered(&store).is_empty());
    }

    #[test]
    fn a_package_touched_after_the_scan_is_not_downloadable() {
        let tmp = Tmp::new("touched");
        let m = put(&tmp.0, "windows-x64", "t1", 10, b"package");
        let store = UpdateStore::open(tmp.0.clone());
        assert!(store.open_for_download("windows-x64", "t1").is_some());
        assert!(store.open_for_download("windows-x64", "zzz").is_none());
        assert!(store.open_for_download("macos-universal", "t1").is_none());
        // 扫描之后文件又被改了（还没到下一次扫描）
        std::fs::write(tmp.0.join(&m.file), b"package, longer now").unwrap();
        assert!(store.open_for_download("windows-x64", "t1").is_none());
        // 文件没了
        std::fs::remove_file(tmp.0.join(&m.file)).unwrap();
        assert!(store.open_for_download("windows-x64", "t1").is_none());
    }

    #[test]
    fn download_slots_are_limited_and_released() {
        let count = AtomicUsize::new(0);
        let slots: Vec<_> = (0..MAX_DOWNLOADS).map(|_| Slot::take(&count)).collect();
        assert!(slots.iter().all(Option::is_some));
        assert!(Slot::take(&count).is_none(), "满了");
        assert_eq!(count.load(Ordering::Acquire), MAX_DOWNLOADS);
        drop(slots);
        assert_eq!(count.load(Ordering::Acquire), 0);
        assert!(Slot::take(&count).is_some());
    }

    #[test]
    fn judging_a_manifest_that_cannot_be_read() {
        let tmp = Tmp::new("judge");
        // 不存在、是个文件夹：读不了，给出原因，不 panic
        for path in [tmp.0.join("none.manifest.toml"), tmp.0.clone()] {
            let (_, verdict) = judge(&path, None);
            assert!(verdict.unwrap_err().contains("读不了清单"));
        }
    }

    #[test]
    fn hash_file_reports_errors() {
        let tmp = Tmp::new("hash");
        assert!(hash_file(&tmp.0.join("none")).is_err());
        std::fs::write(tmp.0.join("empty"), b"").unwrap();
        assert_eq!(
            hash_file(&tmp.0.join("empty")).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        // 文件夹读不了
        assert!(hash_file(&tmp.0).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn the_background_task_rescans_every_interval() {
        let tmp = Tmp::new("task");
        let store = UpdateStore::open(tmp.0.clone());
        let task = store.spawn_rescan(Duration::from_secs(60));
        put(&tmp.0, "windows-x64", "late", 10, b"late");
        assert!(offered(&store).is_empty());
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_secs(61)).await;
            if !offered(&store).is_empty() {
                break;
            }
        }
        assert_eq!(offered(&store), ["late"]);
        task.abort();
    }

    #[test]
    fn download_errors_read_well() {
        assert!(DownloadError::Missing.to_string().contains("没有"));
        assert!(DownloadError::Busy.to_string().contains("忙"));
        assert!(DownloadError::HashMismatch.to_string().contains("sha256"));
        assert!(DownloadError::SizeMismatch {
            expected: 1,
            got: 2
        }
        .to_string()
        .contains('2'));
        assert_eq!(DownloadError::Io("x".into()).to_string(), "x");
        let net: DownloadError = NetError::Protocol("p").into();
        assert!(net.to_string().contains('p'));
    }
}
