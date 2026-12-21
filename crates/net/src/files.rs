//! 在 QUIC 流上跑文件传输协议。
//!
//! 取消（[`Progress::cancel`]）：两端都在 50 ms 一次地看这个标志，看到就发 `Cancel`、停下、返回，
//! 总共不超过 1 秒；接收方删掉正在写的 `.part`。网络卡死、`Cancel` 发不出去时（写超过 0.3 秒还没写完）
//! 直接重置这条流：本地照样马上返回，但对端会当成连接中断，保留它那边的 `.part`。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use peerdesk_core::file::{
    check_path, check_path_safe, explain, fit_reason, reason_limit, Choice, Conflict, ConflictMode,
    Decision, Deframer, FileMeta, FileMsg, FileReceiver, FileSender, Outcome, ReceiverOptions,
};
use peerdesk_core::proto::{Caps, PeerOs};
use quinn::{RecvStream, SendStream};
use tokio::sync::{mpsc, oneshot};

use crate::fs_store::{FsStore, SkipReason, Skipped};
use crate::stream::{read_file_msgs, write_file_msg, write_kind, StreamKind};
use crate::{Link, NetError};

/// 看取消标志的间隔。
const POLL: Duration = Duration::from_millis(50);
/// 取消时，给正在写的那条消息写完的时间。
const GRACE: Duration = Duration::from_millis(300);

/// 一个文件的最终结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileResult {
    /// 相对路径（Offer 里的路径）。
    pub path: String,
    /// 结果；连接中断等原因导致没有结果时为 `None`。
    pub outcome: Option<Outcome>,
    /// “两个都留”改了名时，文件最终保存的相对路径。
    pub saved_as: Option<String>,
    /// 给用户看的说明（原因加办法）；一切正常时为 `None`。
    pub note: Option<String>,
}

impl FileResult {
    /// 只有路径和结果的记录。
    #[must_use]
    pub fn new(path: impl Into<String>, outcome: Option<Outcome>) -> Self {
        Self {
            path: path.into(),
            outcome,
            saved_as: None,
            note: None,
        }
    }
}

/// 传输进度（界面按它算进度、速度和剩余时间），也是取消的开关。
#[derive(Debug, Default)]
pub struct Progress {
    /// 已经完成的字节（断点续传时已有的部分也算）。
    pub done: std::sync::atomic::AtomicU64,
    /// 总字节（知道文件清单之后才有）。
    pub total: std::sync::atomic::AtomicU64,
    /// 用户要求取消。
    pub cancel: AtomicBool,
    /// 取消各阶段的时刻（诊断用：Windows 上取消曾经用了 1.4 秒，要看时间花在哪一步）。
    marks: std::sync::Mutex<Vec<(&'static str, std::time::Instant)>>,
}

impl Progress {
    /// （已完成, 总数）。
    #[must_use]
    pub fn get(&self) -> (u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        (self.done.load(Relaxed), self.total.load(Relaxed))
    }

    /// 记下取消流程走到了哪一步（同时写进日志）。只在取消的路径上调用，次数很少。
    pub fn mark(&self, stage: &'static str) {
        let now = std::time::Instant::now();
        let mut marks = self
            .marks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let since = marks
            .first()
            .map_or(0, |(_, first)| now.duration_since(*first).as_micros());
        marks.push((stage, now));
        crate::note!(info, "文件传输取消：{stage}（距第一步 {since} µs）");
    }

    /// 取消流程各步的时刻。
    #[must_use]
    pub fn marks(&self) -> Vec<(&'static str, std::time::Instant)> {
        self.marks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// 取消传输：两端 1 秒内停下，接收方删掉正在写的 `.part`。
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// 是否已要求取消。
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// 整条清单共用一轮取消监视。分段取得额度和写入流都不重置计时。
    async fn until_cancelled<T>(&self, write: impl std::future::Future<Output = T>) -> Option<T> {
        let cancelled = async {
            while !self.is_cancelled() {
                tokio::time::sleep(POLL).await;
            }
        };
        tokio::select! {
            biased;
            () = cancelled => None,
            result = write => Some(result),
        }
    }
}

/// 冲突怎么交给应用：每次发来（冲突列表，回答的通道）。回答里每个冲突一个选择，顺序同列表。
/// “应用到全部”是界面的事，这里只按一个冲突一个选择。通道关了、没人回答（回答的一端被丢掉）时按用户取消处理。
pub type ConflictAsk = mpsc::Sender<(Vec<Conflict>, oneshot::Sender<Vec<Choice>>)>;

/// 一次传输的设置。
#[derive(Debug, Clone, Copy)]
pub struct TransferOpts<'a> {
    #[cfg(feature = "webrtc")]
    pub(crate) remote: Option<&'a Link>,
    /// 进度和取消。
    pub progress: &'a Progress,
    /// 会话协商出的能力（只看 `FILE_CONFLICT`）。没有时线上的字节和老版本完全一样。
    pub caps: Caps,
    /// 对端的系统（用来写给用户看的说明）；不知道用 `Unknown`。
    pub peer_os: PeerOs,
    /// 冲突怎么问用户；`None` 时一律“两个都留”（不会覆盖任何文件）。
    pub ask: Option<&'a ConflictAsk>,
    /// 发送前扫描时跳过的文件：对端有 `FILE_CONFLICT` 时在 `Offer` 之前告诉它，让对面的用户知道少了什么
    /// （下载时被控端是发送方，控制端的用户要看到）。
    pub skipped: &'a [Skipped],
}

impl<'a> TransferOpts<'a> {
    /// 没有协商能力（老版本的线上格式）、冲突一律“两个都留”。
    #[must_use]
    pub const fn new(progress: &'a Progress) -> Self {
        Self {
            progress,
            #[cfg(feature = "webrtc")]
            remote: None,
            caps: Caps(0),
            peer_os: PeerOs::Unknown,
            ask: None,
            skipped: &[],
        }
    }

    /// 用连接上协商出的能力（见 [`Link::peer_caps`]）。
    #[must_use]
    pub fn for_link(progress: &'a Progress, link: &'a Link) -> Self {
        let caps = link.peer_caps();
        Self {
            progress,
            caps,
            peer_os: caps.os(),
            #[cfg(feature = "webrtc")]
            remote: Some(link),
            ask: None,
            skipped: &[],
        }
    }

    /// 指定冲突怎么问用户。
    #[must_use]
    pub const fn with_ask(mut self, ask: Option<&'a ConflictAsk>) -> Self {
        self.ask = ask;
        self
    }

    /// 指定要告诉对端的“发送时跳过的文件”。
    #[must_use]
    pub const fn with_skipped(mut self, skipped: &'a [Skipped]) -> Self {
        self.skipped = skipped;
        self
    }

    /// 指定能力。
    #[must_use]
    pub const fn with_caps(mut self, caps: Caps) -> Self {
        self.caps = caps;
        self
    }

    const fn new_peer(&self) -> bool {
        self.caps.has(Caps::FILE_CONFLICT)
    }
}

/// 没传的文件（扫描时跳过的）也要出现在结果里，让界面告诉用户。
#[must_use]
pub fn skipped_results(skipped: Vec<Skipped>) -> Vec<FileResult> {
    skipped
        .into_iter()
        .map(|s| FileResult {
            note: Some(s.describe()),
            path: s.path,
            outcome: Some(Outcome::NotSent),
            saved_as: None,
        })
        .collect()
}

/// 谁取消的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stopped {
    No,
    /// 本机用户。
    Local,
    /// 对方。
    Peer,
}

fn result_note(
    path: &str,
    outcome: Option<Outcome>,
    saved_as: Option<&str>,
    folded: Option<&str>,
    stopped: Stopped,
    abort: Option<&str>,
    peer_os: PeerOs,
) -> Option<String> {
    match outcome {
        Some(Outcome::Done) => match (saved_as, folded) {
            (Some(name), Some(first)) => Some(format!(
                "目标系统不区分大小写，和 {first} 同名，新文件保存为：{name}"
            )),
            (Some(name), None) => Some(format!("同名文件已经存在，两个都留了，新文件保存为：{name}")),
            (None, _) => None,
        },
        Some(Outcome::Skipped) => Some(format!("已有同名文件，按你的选择没有传：{path}")),
        Some(Outcome::Failed) => Some(format!(
            "传完后校验不通过（内容和原文件不一致）：{path}。重新传一次；反复出现请检查两边的磁盘和网络。"
        )),
        Some(Outcome::Refused(reason)) => Some(reason.describe(path, peer_os)),
        Some(Outcome::Cancelled) => Some(match stopped {
            Stopped::Peer => format!("对方取消了传输：{path}"),
            Stopped::No | Stopped::Local => format!("你取消了传输：{path}"),
        }),
        Some(Outcome::NotSent) => None,
        None => Some(match abort {
            Some(why) => format!("对方中止了传输：{why}（{path}）。已传的部分会保留，重新传会从断点继续。"),
            None => format!("连接中断，没传完：{path}。网络恢复后重新传，会从断点继续。"),
        }),
    }
}

fn results(
    files: &[FileMeta],
    outcomes: &[Option<Outcome>],
    saved_as: impl Fn(usize) -> Option<String>,
    folded: impl Fn(usize) -> Option<String>,
    stopped: Stopped,
    abort: Option<&str>,
    peer_os: PeerOs,
) -> Vec<FileResult> {
    files
        .iter()
        .enumerate()
        .map(|(i, file)| {
            let mut outcome = outcomes.get(i).copied().flatten();
            if outcome.is_none() && stopped != Stopped::No {
                outcome = Some(Outcome::Cancelled);
            }
            let saved_as = saved_as(i).filter(|name| *name != file.path);
            FileResult {
                note: result_note(
                    &file.path,
                    outcome,
                    saved_as.as_deref(),
                    folded(i).as_deref(),
                    stopped,
                    abort,
                    peer_os,
                ),
                path: file.path.clone(),
                outcome,
                saved_as,
            }
        })
        .collect()
}

fn advance(progress: &Progress, msg: &FileMsg) {
    use std::sync::atomic::Ordering::Relaxed;
    match msg {
        FileMsg::Offer { files } => {
            let total = files.iter().map(|f| f.size).fold(0u64, u64::saturating_add);
            // 分目录顺序传输时，同一个进度对象已经累计了前面各组的完成字节。
            let previous = progress.done.load(Relaxed);
            progress
                .total
                .store(previous.saturating_add(total), Relaxed);
        }
        FileMsg::Start { offset, .. } => {
            progress.done.fetch_add(*offset, Relaxed);
        }
        FileMsg::Data { data, .. } => {
            let n = u64::try_from(data.len()).unwrap_or(0);
            progress.done.fetch_add(n, Relaxed);
        }
        FileMsg::Answer { .. }
        | FileMsg::End { .. }
        | FileMsg::Result { .. }
        | FileMsg::Abort { .. }
        | FileMsg::Resolve { .. }
        | FileMsg::Cancel
        | FileMsg::Renamed { .. }
        | FileMsg::Skipped { .. } => {}
    }
}

/// 最终的答复里跳过、拒绝的文件不会再传，进度里直接算完成。
fn credit_answer(progress: &Progress, files: &[FileMeta], msg: &FileMsg) {
    let FileMsg::Answer { decisions } = msg else {
        return;
    };
    if decisions
        .iter()
        .any(|d| matches!(d, Decision::Exists { .. }))
    {
        return;
    }
    let skipped: u64 = decisions
        .iter()
        .zip(files)
        .filter(|(d, _)| matches!(d, Decision::Skip | Decision::Refuse { .. }))
        .map(|(_, f)| f.size)
        .fold(0u64, u64::saturating_add);
    progress.done.fetch_add(skipped, Ordering::Relaxed);
}

fn abort_msg(e: &peerdesk_core::Error, new_peer: bool) -> FileMsg {
    FileMsg::Abort {
        reason: fit_reason(&explain(e), reason_limit(new_peer)),
    }
}

/// 发送前挑出对端收不了的文件：安全检查不过的，和（对端是老版本时）老规则不过的。
/// 老版本遇到一个不合格的名字会让整个传输失败，所以我们先把它挑出来、告诉用户。
fn partition(files: Vec<FileMeta>, new_peer: bool) -> (Vec<FileMeta>, Vec<FileResult>) {
    let mut ok = Vec::with_capacity(files.len());
    let mut skipped = Vec::new();
    for file in files {
        let note = if check_path_safe(&file.path).is_err() {
            Some(format!(
                "文件名里有不能传的字符（换行、控制字符、反斜杠）或路径不合规：{}。改名后再传。",
                file.path
            ))
        } else if !new_peer && check_path(&file.path).is_err() {
            Some(format!(
                "对方的 PeerDesk 版本较老，不接受这个文件名（有冒号、以点或空格结尾，或是系统保留名）：{}。改名后再传，或者先升级对方。",
                file.path
            ))
        } else {
            None
        };
        match note {
            None => ok.push(file),
            Some(note) => skipped.push(FileResult {
                path: file.path,
                outcome: Some(Outcome::NotSent),
                saved_as: None,
                note: Some(note),
            }),
        }
    }
    (ok, skipped)
}

/// 读一批消息、用户取消、或流结束。
enum Read {
    Msgs(Vec<FileMsg>),
    Eof,
    Cancelled,
}

async fn read_or_cancel(
    recv: &mut RecvStream,
    deframer: &mut Deframer,
    progress: &Progress,
) -> Result<Read, NetError> {
    // 数据一直在到（接收方写盘比网络慢时缓冲里总有数据）时，下面的 select 随机挑一个就绪的分支，
    // 取消要等运气；所以每次先直接看一眼标志
    if progress.is_cancelled() {
        return Ok(Read::Cancelled);
    }
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            read = read_file_msgs(recv, deframer) => {
                let msgs = read?;
                return Ok(if msgs.is_empty() { Read::Eof } else { Read::Msgs(msgs) });
            }
            _ = tick.tick() => {
                if progress.is_cancelled() {
                    return Ok(Read::Cancelled);
                }
            }
        }
    }
}

enum Asked {
    Choices(Vec<Choice>),
    Cancelled,
}

/// 把冲突交给应用，等用户选。等的时候用户点取消也能马上出来。
async fn ask_user(opts: &TransferOpts<'_>, conflicts: Vec<Conflict>) -> Result<Asked, NetError> {
    let n = conflicts.len();
    let Some(ask) = opts.ask else {
        return Ok(Asked::Choices(vec![Choice::KeepBoth; n]));
    };
    let (tx, mut rx) = oneshot::channel();
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let sent = ask.send((conflicts, tx));
    tokio::pin!(sent);
    loop {
        tokio::select! {
            r = &mut sent => {
                if r.is_err() {
                    // 界面不收了
                    return Ok(Asked::Cancelled);
                }
                break;
            }
            _ = tick.tick() => {
                if opts.progress.is_cancelled() {
                    return Ok(Asked::Cancelled);
                }
            }
        }
    }
    loop {
        tokio::select! {
            r = &mut rx => {
                return match r {
                    Ok(choices) if choices.len() == n => Ok(Asked::Choices(choices)),
                    Ok(_) => Err(NetError::Protocol("界面给的冲突选择数量不对")),
                    Err(_) => Ok(Asked::Cancelled),
                };
            }
            _ = tick.tick() => {
                if opts.progress.is_cancelled() {
                    return Ok(Asked::Cancelled);
                }
            }
        }
    }
}

/// 接收方回发送方一条消息。
///
/// 发送方取消或中止后会马上返回、丢掉它的读端（QUIC 发 STOP_SENDING），而接收方这时可能还在回前面那批消息，
/// 写就会报“对方停止接收”。这不是错误：对方关读端之前发的 Cancel、Abort 还在路上，接收方要接着读到它们，
/// 交出每个文件的结果。所以这时记下 `peer_stopped`、之后不再回；其他写错误（连接断了）照常报错。
/// 发送方那边对应的处理见 [`send_checked`] 里“写失败，去读对方已发的消息”。
async fn answer(
    send: &mut SendStream,
    msg: &FileMsg,
    peer_stopped: &mut bool,
) -> Result<(), NetError> {
    if *peer_stopped {
        return Ok(());
    }
    let frame = msg.frame()?;
    match send.write_all(&frame).await {
        Ok(()) => Ok(()),
        Err(quinn::WriteError::Stopped(_)) => {
            *peer_stopped = true;
            Ok(())
        }
        Err(e) => Err(NetError::Closed(e.to_string())),
    }
}

/// 写一条消息，最多等 `GRACE`；写不完返回假（调用方去重置这条流）。
async fn write_within_grace(send: &mut SendStream, msg: &FileMsg) -> bool {
    matches!(
        tokio::time::timeout(GRACE, write_file_msg(send, msg)).await,
        Ok(Ok(()))
    )
}

/// 对方中止传输时，错误原文的开头（后面跟对方给的原因，见 [`finished`]）。
pub const PEER_ABORTED: &str = "对方中止了传输";

/// 一次传输收尾：对方中止了、还有文件没有结果时报错，带上对方给的原因（例如对方磁盘满了、
/// 不允许传文件），界面据此说清楚为什么没传完；否则交出每个文件的结果。
/// 文件管理的上传、下载（[`send_checked`]、[`receive_checked`]）经过它；会话里的上传和被控端收发
/// 仍然只交结果，不因为对方中止而让整个会话出错。
///
/// # Errors
/// 对方中止了传输，而且有文件没传完。
pub fn finished(
    results: Vec<FileResult>,
    peer_aborted: Option<String>,
) -> Result<Vec<FileResult>, NetError> {
    match peer_aborted {
        Some(why) if results.iter().any(|r| r.outcome.is_none()) => {
            Err(NetError::Closed(format!("{PEER_ABORTED}：{why}")))
        }
        Some(_) | None => Ok(results),
    }
}

/// 把 `root` 下的 `files` 发给对端。返回每个文件的结果和实际发送的字节数。
/// 用 [`Link::peer_caps`] 里的能力；没有协商过时按老版本的格式。
pub async fn send_files(
    link: &Link,
    root: &Path,
    files: Vec<FileMeta>,
) -> Result<(Vec<FileResult>, u64), NetError> {
    let (mut send, recv) = link.open_stream().await?;
    // 对端拒绝（例如没有文件权限）时会先写 Abort 再停止接收：这时我们写清单可能失败，
    // 但仍要读它的答复，拿到拒绝原因，而不是把整个会话当成出错。
    let kind = write_kind(&mut send, StreamKind::File).await;
    let progress = Progress::default();
    let opts = TransferOpts::for_link(&progress, link);
    send_on(send, recv, root, files, &opts, kind).await
}

/// 在一条已经打开的流上把 `root` 下的 `files` 发给对端（文件管理的上传、被控端的下载也用它）。
/// `wrote` 是之前写流头的结果：写失败时仍读对端的答复，拿到拒绝原因。
///
/// 对端有 `FILE_CONFLICT` 时同名文件由用户决定（见 [`TransferOpts::ask`]）。对端是老版本时，
/// 老接收方会直接覆盖同名文件，我们无从阻止；新接收方遇到老发送方则自己保留两个。
pub async fn send_on(
    send: SendStream,
    recv: RecvStream,
    root: &Path,
    files: Vec<FileMeta>,
    opts: &TransferOpts<'_>,
    wrote: Result<(), NetError>,
) -> Result<(Vec<FileResult>, u64), NetError> {
    send_checked(send, recv, root, files, opts, wrote)
        .await
        .map(|(results, bytes, _)| (results, bytes))
}

/// 发送方取消后，把取消前已经发完的文件的结果收回来：对方照常收完它们（取消只删正在写的那个），
/// 结果排在对方的 `Cancel` 前面送回。不收的话，对方已经写好的文件这边会显示成“已取消”。
/// 限时 [`GRACE`]，到点没回来、对方关流或读出错，就如实当作没有结果。
async fn collect_results_after_cancel(
    sender: &mut FileSender,
    recv: &mut RecvStream,
    deframer: &mut Deframer,
    store: &mut FsStore,
) {
    let _ = tokio::time::timeout(GRACE, async {
        while sender.results_pending() {
            match read_file_msgs(recv, deframer).await {
                Ok(msgs) if !msgs.is_empty() => {
                    for msg in &msgs {
                        let _ = sender.on_msg(msg, store);
                    }
                }
                _ => break,
            }
        }
    })
    .await;
}

struct Bulk<'a> {
    progress: &'a Progress,
    #[cfg(feature = "webrtc")]
    path: Option<(crate::Fingerprint, crate::node::LinkTap)>,
}

async fn write_bulk(send: &mut SendStream, msg: &FileMsg, bulk: &Bulk<'_>) -> Result<(), NetError> {
    let write = write_frame(send, msg, bulk);
    // Start/Data/End 的写入由发送循环持有，取消时要给正在写的帧留出 GRACE。
    if !matches!(
        msg,
        FileMsg::Offer { .. } | FileMsg::Skipped { .. } | FileMsg::Resolve { .. }
    ) {
        return write.await;
    }
    if let Some(result) = bulk.progress.until_cancelled(write).await {
        return result;
    }
    // 清单可能只写出了前缀，不能在后面追加 Cancel 或重试写入。
    let _ = send.reset(quinn::VarInt::from_u32(0));
    Err(NetError::Closed("文件传输已取消".into()))
}

// Bulk traffic across both the picture stream and stand-alone FILES
// connections uses one direction's allowance. Tiny control messages bypass it.
async fn write_frame(
    send: &mut SendStream,
    msg: &FileMsg,
    _bulk: &Bulk<'_>,
) -> Result<(), NetError> {
    #[cfg(feature = "webrtc")]
    if let Some((peer, tap)) = _bulk
        .path
        .as_ref()
        .filter(|(peer, _)| crate::rtc::bulk::active(peer))
    {
        let data = msg.frame()?;
        if data.len() > crate::rtc::bulk::CHUNK || matches!(msg, FileMsg::Data { .. }) {
            send.set_priority(-1)
                .map_err(|e| NetError::Closed(e.to_string()))?;
            for chunk in data.chunks(crate::rtc::bulk::CHUNK) {
                let len =
                    u32::try_from(chunk.len()).map_err(|_| NetError::Protocol("文件分段过长"))?;
                crate::rtc::bulk::acquire(peer, len, tap).await;
                send.write_all(chunk)
                    .await
                    .map_err(|e| NetError::Closed(e.to_string()))?;
            }
            return Ok(());
        }
        return send
            .write_all(&data)
            .await
            .map_err(|e| NetError::Closed(e.to_string()));
    }
    write_file_msg(send, msg).await
}

/// 同 [`send_on`]，另外交出对方中止传输时给的原因（交给 [`finished`]，文件管理的上传用）。
pub async fn send_checked(
    mut send: SendStream,
    mut recv: RecvStream,
    root: &Path,
    files: Vec<FileMeta>,
    opts: &TransferOpts<'_>,
    wrote: Result<(), NetError>,
) -> Result<(Vec<FileResult>, u64, Option<String>), NetError> {
    let bulk = Bulk {
        progress: opts.progress,
        #[cfg(feature = "webrtc")]
        path: opts.remote.map(Link::bulk_path),
    };
    let progress = bulk.progress;
    let new_peer = opts.new_peer();
    let (files, mut unsent) = partition(files, new_peer);
    let skipped_msg = (new_peer && !opts.skipped.is_empty()).then(|| FileMsg::Skipped {
        items: opts
            .skipped
            .iter()
            .take(peerdesk_core::file::MAX_FILES)
            .map(|s| {
                (
                    fit_reason(&s.path, peerdesk_core::file::MAX_PATH_LEN),
                    s.reason.code(),
                )
            })
            .collect(),
    });
    if files.is_empty() {
        // 没有能发的：不开始传输，对端读到流结束就正常返回（但跳过了什么还是要告诉它）
        if let Some(msg) = &skipped_msg {
            let _ = write_bulk(&mut send, msg, &bulk).await;
        }
        let _ = send.finish();
        return Ok((unsent, 0, None));
    }
    let mut store = FsStore::new(root);
    let mut sender = FileSender::with_peer(files.clone(), new_peer)?;
    let offer = sender.offer()?;
    advance(progress, &offer);
    let wrote = async {
        wrote?;
        if let Some(msg) = &skipped_msg {
            write_bulk(&mut send, msg, &bulk).await?;
        }
        write_bulk(&mut send, &offer, &bulk).await
    }
    .await;

    let mut deframer = Deframer::new();
    let mut cancelled_here = false;
    // 等对方的答复；有冲突时问用户，再发 Resolve，等最终的答复
    while !sender.is_sending() && !sender.is_aborted() && !sender.is_cancelled() {
        if let Some(conflicts) = sender.conflicts().map(<[Conflict]>::to_vec) {
            match ask_user(opts, conflicts).await? {
                Asked::Choices(choices) => {
                    let resolve = sender.resolve(choices)?;
                    write_bulk(&mut send, &resolve, &bulk).await?;
                }
                Asked::Cancelled => {
                    cancelled_here = true;
                    break;
                }
            }
            continue;
        }
        match read_or_cancel(&mut recv, &mut deframer, progress).await {
            Ok(Read::Msgs(msgs)) => {
                for msg in &msgs {
                    sender.on_msg(msg, &mut store)?;
                    credit_answer(progress, &files, msg);
                }
            }
            Ok(Read::Eof) => {
                return Err(wrote
                    .err()
                    .unwrap_or_else(|| NetError::Closed("对端在答复前关闭了文件流".into())));
            }
            Ok(Read::Cancelled) => {
                cancelled_here = true;
                break;
            }
            Err(e) => return Err(wrote.err().unwrap_or(e)),
        }
    }

    // 发数据，同时读对方的消息（结果、改名、对方取消或中止），同时看本机用户有没有取消
    let mut recv_done = false;
    let mut stalled = false;
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    'send: while !cancelled_here {
        if progress.is_cancelled() {
            cancelled_here = true;
            break;
        }
        let msg = match sender.poll(&mut store) {
            Ok(Some(msg)) => msg,
            Ok(None) => break,
            Err(e) => {
                let _ = write_file_msg(&mut send, &abort_msg(&e, new_peer)).await;
                let _ = send.finish();
                return Err(e.into());
            }
        };
        let write = write_bulk(&mut send, &msg, &bulk);
        tokio::pin!(write);
        loop {
            tokio::select! {
                // write_all 在对端来不及收时会等待，所以读盘速度自然跟随网络速度。
                written = &mut write => {
                    match written {
                        Ok(()) => advance(progress, &msg),
                        // 对方已经取消或中止、不再收了：不是我们的错
                        Err(e) => {
                            progress.mark("发送方：写失败，去读对方已发的消息");
                            // 对方可能刚发了 Cancel 或 Abort 就关了流：先把已经到的消息读完
                            if let Ok(Ok(msgs)) =
                                tokio::time::timeout(GRACE, read_file_msgs(&mut recv, &mut deframer)).await
                            {
                                for m in &msgs {
                                    sender.on_msg(m, &mut store)?;
                                }
                            }
                            progress.mark("发送方：读完对方已发的消息");
                            if !(sender.is_cancelled() || sender.is_aborted()) {
                                return Err(e);
                            }
                            stalled = true;
                            break 'send;
                        }
                    }
                    break;
                }
                incoming = read_file_msgs(&mut recv, &mut deframer), if !recv_done => {
                    let msgs = incoming?;
                    if msgs.is_empty() {
                        recv_done = true;
                    }
                    for m in &msgs {
                        sender.on_msg(m, &mut store)?;
                    }
                    if sender.is_cancelled() || sender.is_aborted() {
                        progress.mark("发送方：收到对方的 Cancel/Abort");
                        // 对方不要了：正在写的这条不必写完
                        stalled = true;
                        break 'send;
                    }
                }
                _ = tick.tick() => {
                    if progress.is_cancelled() {
                        cancelled_here = true;
                        // 让正在写的这条写完（写一半的帧会让对方解不出 Cancel）；写不完就重置这条流
                        stalled = tokio::time::timeout(GRACE, &mut write).await.is_err();
                        break 'send;
                    }
                }
            }
        }
    }

    if cancelled_here || sender.is_cancelled() {
        progress.mark("发送方：开始收尾");
    }
    if cancelled_here && sender.is_sending_or_waiting() {
        let cancel = sender.cancel();
        if stalled {
            let _ = send.reset(quinn::VarInt::from_u32(0));
        } else {
            let _ = write_within_grace(&mut send, &cancel).await;
            let _ = send.finish();
        }
        collect_results_after_cancel(&mut sender, &mut recv, &mut deframer, &mut store).await;
    } else if stalled {
        // 对方取消或中止了
        let _ = send.reset(quinn::VarInt::from_u32(0));
    } else {
        // 数据发完了，等每个文件的结果（流先不关：用户在这时取消还要能发 Cancel）
        while !sender.is_finished() && !sender.is_aborted() && !sender.is_cancelled() && !recv_done
        {
            match read_or_cancel(&mut recv, &mut deframer, progress).await? {
                Read::Msgs(msgs) => {
                    for msg in &msgs {
                        sender.on_msg(msg, &mut store)?;
                    }
                }
                Read::Eof => recv_done = true,
                Read::Cancelled => {
                    cancelled_here = true;
                    let cancel = sender.cancel();
                    let _ = write_within_grace(&mut send, &cancel).await;
                    // 数据都发完了、正在等结果时取消：在路上的结果同样要收回来
                    collect_results_after_cancel(&mut sender, &mut recv, &mut deframer, &mut store)
                        .await;
                    break;
                }
            }
        }
        let _ = send.finish();
    }

    if cancelled_here || sender.is_cancelled() {
        progress.mark("发送方：收尾完成，准备返回");
    }
    let stopped = if cancelled_here {
        Stopped::Local
    } else if sender.is_cancelled() {
        Stopped::Peer
    } else {
        Stopped::No
    };
    let mut out = results(
        &files,
        sender.outcomes(),
        |i| sender.saved_as().get(i).cloned().flatten(),
        |_| None,
        stopped,
        sender.abort_reason(),
        opts.peer_os,
    );
    out.append(&mut unsent);
    let bytes = sender.bytes_sent();
    Ok((out, bytes, sender.abort_reason().map(str::to_owned)))
}

/// 处理对端发起的一次文件传输，文件写到 `root` 下。`caps` 是会话协商出的能力。
/// 用户在对面（上传）：同名文件由对方决定（对方是老版本时保留两个）。
pub async fn receive_files(
    send: SendStream,
    recv: RecvStream,
    root: &Path,
    caps: Caps,
) -> Result<Vec<FileResult>, NetError> {
    let progress = Progress::default();
    let opts = TransferOpts::new(&progress).with_caps(caps);
    receive_on(send, recv, root, &opts, ConflictMode::AskPeer).await
}

/// 同 [`receive_files`]，并记下收到的字节数（文件管理的下载、被控端的上传用）。
/// `mode`：[`ConflictMode::AskPeer`] 是被控端收上传；[`ConflictMode::Local`] 是控制端收下载，
/// 同名文件通过 [`TransferOpts::ask`] 问本机用户。
pub async fn receive_on(
    send: SendStream,
    recv: RecvStream,
    root: &Path,
    opts: &TransferOpts<'_>,
    mode: ConflictMode,
) -> Result<Vec<FileResult>, NetError> {
    receive_checked(send, recv, root, opts, mode)
        .await
        .map(|(results, _)| results)
}

/// 同 [`receive_on`]，另外交出对方中止传输时给的原因（交给 [`finished`]，文件管理的下载用）。
pub async fn receive_checked(
    mut send: SendStream,
    mut recv: RecvStream,
    root: &Path,
    opts: &TransferOpts<'_>,
    mode: ConflictMode,
) -> Result<(Vec<FileResult>, Option<String>), NetError> {
    let progress = opts.progress;
    let new_peer = opts.new_peer();
    let paste = crate::clipsync::destination_activity(root);
    let mut store = FsStore::new(root);
    let mut receiver = FileReceiver::with_options(ReceiverOptions {
        mode,
        new_peer,
        os: PeerOs::current(),
    });
    let mut deframer = Deframer::new();
    let mut files: Vec<FileMeta> = Vec::new();
    let mut cancelled_here = false;
    // 对方已经不收了（见 [`answer`]）：之后不再回，接着读完它关之前发来的消息
    let mut peer_stopped = false;
    while !receiver.is_finished() && receiver.aborted().is_none() && !receiver.is_cancelled() {
        if mode == ConflictMode::Local {
            if let Some(conflicts) = receiver.conflicts().map(<[Conflict]>::to_vec) {
                match ask_user(opts, conflicts).await? {
                    Asked::Choices(choices) => match receiver.resolve(&choices, &mut store) {
                        Ok(replies) => {
                            for reply in &replies {
                                credit_answer(progress, &files, reply);
                                answer(&mut send, reply, &mut peer_stopped).await?;
                            }
                        }
                        Err(e) => {
                            let _ = write_file_msg(&mut send, &abort_msg(&e, new_peer)).await;
                            let _ = send.finish();
                            return Err(e.into());
                        }
                    },
                    Asked::Cancelled => {
                        cancelled_here = true;
                        break;
                    }
                }
                continue;
            }
        }
        match read_or_cancel(&mut recv, &mut deframer, progress).await? {
            Read::Msgs(msgs) => {
                for msg in msgs {
                    // 一批消息里每条写盘都可能很慢（Windows 上每块都要开、写、关一次文件）：每条之前看一眼取消
                    if progress.is_cancelled() {
                        cancelled_here = true;
                        break;
                    }
                    if let FileMsg::Offer { files: offered } = &msg {
                        files.clone_from(offered);
                    }
                    advance(progress, &msg);
                    let received = matches!(&msg, FileMsg::Data { data, .. } if !data.is_empty());
                    match receiver.on_msg(msg, &mut store) {
                        Ok(replies) => {
                            if let Some(timer) = paste.as_ref().filter(|_| received) {
                                timer.progress(std::time::Instant::now());
                            }
                            for reply in &replies {
                                credit_answer(progress, &files, reply);
                                answer(&mut send, reply, &mut peer_stopped).await?;
                            }
                        }
                        Err(e) => {
                            let _ = write_file_msg(&mut send, &abort_msg(&e, new_peer)).await;
                            let _ = send.finish();
                            return Err(e.into());
                        }
                    }
                }
                if cancelled_here {
                    break;
                }
            }
            Read::Eof => break,
            Read::Cancelled => {
                cancelled_here = true;
                break;
            }
        }
    }
    if cancelled_here {
        progress.mark("接收方：看到取消标志");
        // 删掉正在写的 .part，再告诉对方
        match receiver.cancel(&mut store) {
            Ok(cancel) => {
                progress.mark("接收方：.part 已删除");
                let _ = write_within_grace(&mut send, &cancel).await;
                progress.mark("接收方：Cancel 已写出");
            }
            Err(e) => {
                let _ = write_file_msg(&mut send, &abort_msg(&e, new_peer)).await;
                let _ = send.finish();
                return Err(e.into());
            }
        }
    }
    let _ = send.finish();
    if cancelled_here || receiver.is_cancelled() {
        progress.mark("接收方：流已 finish，准备返回");
    }
    let stopped = if cancelled_here {
        Stopped::Local
    } else if receiver.is_cancelled() {
        Stopped::Peer
    } else {
        Stopped::No
    };
    let targets = receiver.targets().to_vec();
    let folded = receiver.folded().to_vec();
    let mut out = results(
        &files,
        receiver.outcomes(),
        |i| targets.get(i).cloned(),
        |i| folded.get(i).cloned().flatten(),
        stopped,
        receiver.aborted(),
        PeerOs::current(),
    );
    // 发送方那边跳过的文件，也让用户看到
    out.extend(skipped_results(
        receiver
            .peer_skipped()
            .iter()
            .map(|(path, code)| Skipped {
                path: path.clone(),
                reason: SkipReason::from_code(*code),
            })
            .collect(),
    ));
    Ok((out, receiver.aborted().map(str::to_owned)))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn a_peer_abort_with_missing_results_is_an_error() {
        let done = FileResult::new("a", Some(Outcome::Done));
        let missing = FileResult::new("b", None);
        // 对方中止、有文件没传完：说出对方的原因
        assert_eq!(
            finished(
                vec![done.clone(), missing.clone()],
                Some("磁盘空间不足：写入".into())
            ),
            Err(NetError::Closed(
                "对方中止了传输：磁盘空间不足：写入".into()
            ))
        );
        // 都有结果，或者对方没中止：照常交出结果
        assert_eq!(
            finished(vec![done.clone()], Some("晚到的中止".into())),
            Ok(vec![done.clone()])
        );
        assert_eq!(finished(vec![missing.clone()], None), Ok(vec![missing]));
    }

    /// 两端点与连接一起交还，测试结束一起释放。
    pub(crate) async fn loopback() -> (Link, Link, crate::Node, crate::Node) {
        use crate::{Identity, Node};
        use peerdesk_core::crypto::Policy;
        let policy = Policy::recommended();
        let addr = ([127, 0, 0, 1], 0).into();
        let host = Node::bind(addr, &Identity::generate().unwrap(), &policy).unwrap();
        let ctrl = Node::bind(addr, &Identity::generate().unwrap(), &policy).unwrap();
        let (out, inc) = tokio::join!(
            ctrl.connect(host.local_addr().unwrap(), None),
            host.accept()
        );
        (out.unwrap(), inc.unwrap().unwrap(), ctrl, host)
    }

    fn meta(path: &str) -> FileMeta {
        FileMeta {
            path: path.into(),
            size: 3,
            mtime: 1,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn short_credit_waits_do_not_restart_the_metadata_cancellation_timer() {
        let progress = Progress::default();
        let started = tokio::time::Instant::now();
        let mut written = 0;
        let write = async {
            for _ in 0..32 {
                tokio::time::sleep(POLL / 5).await;
                written += 1;
                if written == 1 {
                    progress.cancel();
                }
            }
        };
        assert!(progress.until_cancelled(write).await.is_none());
        assert!((1..5).contains(&written));
        assert!((POLL..POLL * 2).contains(&started.elapsed()));
    }

    #[tokio::test]
    async fn cancelling_a_backpressured_manifest_resets_the_partial_frame() {
        let (ctrl, host, _c, _h) = loopback().await;
        let (mut send, _recv) = ctrl.open_stream().await.unwrap();
        let progress = Progress::default();
        let bulk = Bulk {
            progress: &progress,
            #[cfg(feature = "webrtc")]
            path: None,
        };
        // 比 QUIC 的单流接收窗口大。对端只等到第一批数据就取消，不读出任何字节。
        let offer = FileMsg::Offer {
            files: vec![meta(&"a".repeat(1000)); 1800],
        };
        let cancel = async {
            let (_back, mut incoming) = host.accept_stream().await.unwrap();
            progress.cancel();
            assert_eq!(
                incoming.received_reset().await.unwrap(),
                Some(quinn::VarInt::from_u32(0))
            );
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(write_bulk(&mut send, &offer, &bulk), cancel)
        })
        .await
        .unwrap();
        assert_eq!(result, Err(NetError::Closed("文件传输已取消".into())));
    }

    #[tokio::test]
    async fn only_metadata_can_be_interrupted_inside_write_bulk() {
        let (ctrl, host, _c, _h) = loopback().await;
        let progress = Progress::default();
        progress.cancel();
        let bulk = Bulk {
            progress: &progress,
            #[cfg(feature = "webrtc")]
            path: None,
        };
        // 正在写的 Data 仍能由发送循环在 GRACE 内完整交付。
        let (mut send, _recv) = ctrl.open_stream().await.unwrap();
        let data = FileMsg::Data {
            index: 0,
            data: vec![7; 4096],
        };
        write_bulk(&mut send, &data, &bulk).await.unwrap();
        send.finish().unwrap();
        let (_back, mut incoming) = host.accept_stream().await.unwrap();
        assert_eq!(
            read_file_msgs(&mut incoming, &mut Deframer::new())
                .await
                .unwrap(),
            [data]
        );
        for msg in [
            FileMsg::Skipped {
                items: vec![("pipe".into(), 5); 1024],
            },
            FileMsg::Resolve {
                choices: vec![Choice::KeepBoth; 2048],
            },
        ] {
            let (mut send, _recv) = ctrl.open_stream().await.unwrap();
            assert_eq!(
                write_bulk(&mut send, &msg, &bulk).await,
                Err(NetError::Closed("文件传输已取消".into()))
            );
        }
    }

    #[test]
    fn unsafe_names_do_not_hide_valid_files_or_depend_on_peer_version() {
        for modern in [true, false] {
            let (files, rejected) =
                partition(vec![meta("ok"), meta("../escape"), meta("a\\b")], modern);
            assert_eq!(files, [meta("ok")]);
            assert_eq!(rejected.len(), 2);
            for item in rejected {
                assert_eq!(item.outcome, Some(Outcome::NotSent));
                let why = item.note.unwrap();
                assert!(why.contains(&item.path) && why.contains("改名"));
            }
        }
    }

    #[test]
    fn transfer_results_distinguish_case_collisions_failed_checks_and_unsent_files() {
        let notes = results(
            &[meta("A"), meta("bad"), meta("unsent"), meta("lost")],
            &[
                Some(Outcome::Done),
                Some(Outcome::Failed),
                Some(Outcome::NotSent),
            ],
            |i| (i == 0).then(|| "A (2)".into()),
            |i| (i == 0).then(|| "a".into()),
            Stopped::No,
            None,
            PeerOs::Windows,
        );
        let note = |i: usize| notes[i].note.as_deref().unwrap();
        assert!(note(0).contains("和 a 同名") && note(0).contains("A (2)"));
        assert!(note(1).contains("校验") && note(1).contains("bad"));
        assert!(notes[2].note.is_none());
        assert!(note(3).contains("lost") && note(3).contains("断点继续"));
    }

    #[tokio::test]
    async fn a_blocked_or_closed_conflict_queue_cannot_hold_up_cancellation() {
        let (tx, rx) = mpsc::channel(1);
        let progress = Progress::default();
        let opts = TransferOpts::new(&progress).with_ask(Some(&tx));
        let (reply, _wait) = oneshot::channel();
        tx.try_send((Vec::new(), reply)).unwrap();
        progress.cancel();
        let answer = tokio::time::timeout(Duration::from_secs(2), ask_user(&opts, Vec::new()))
            .await
            .unwrap();
        assert!(matches!(answer, Ok(Asked::Cancelled)));
        drop(rx);
        let next = Progress::default();
        let opts = TransferOpts::new(&next).with_ask(Some(&tx));
        assert!(matches!(
            ask_user(&opts, Vec::new()).await,
            Ok(Asked::Cancelled)
        ));
    }

    #[tokio::test]
    async fn mismatched_choices_are_not_silently_applied() {
        let (tx, mut rx) = mpsc::channel(1);
        let progress = Progress::default();
        let opts = TransferOpts::new(&progress).with_ask(Some(&tx));
        let ui = async {
            let (_, reply) = rx.recv().await.unwrap();
            reply.send(vec![Choice::Replace]).unwrap();
        };
        let (result, ()) = tokio::join!(ask_user(&opts, Vec::new()), ui);
        assert!(matches!(result, Err(NetError::Protocol(_))));
    }

    #[tokio::test]
    async fn closed_reply_stream_only_ignores_known_peer_stops() {
        let (ctrl, host, _c, _h) = loopback().await;
        let (mut send, _) = ctrl.open_stream().await.unwrap();
        send.finish().unwrap();
        assert!(!write_within_grace(&mut send, &FileMsg::Cancel).await);
        let mut stopped = true;
        answer(&mut send, &FileMsg::Cancel, &mut stopped)
            .await
            .unwrap();
        stopped = false;
        assert!(matches!(
            answer(&mut send, &FileMsg::Cancel, &mut stopped).await,
            Err(NetError::Closed(_))
        ));
        let (_, mut recv) = host.accept_stream().await.unwrap();
        assert!(recv.read_to_end(1).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn receiving_a_conflict_checks_the_destination_again_after_the_dialog() {
        use std::fs;
        let (ctrl, host, _c, _h) = loopback().await;
        let root = temp_root("dialog");
        fs::write(root.join("a"), b"original").unwrap();
        let progress = Progress::default();
        for replace in [false, true] {
            let (tx, mut rx) = mpsc::channel(1);
            let opts = TransferOpts::new(&progress)
                .with_caps(Caps::FILE_CONFLICT)
                .with_ask(Some(&tx));
            let (mut send, mut recv) = ctrl.open_stream().await.unwrap();
            write_file_msg(
                &mut send,
                &FileMsg::Offer {
                    files: vec![meta("a")],
                },
            )
            .await
            .unwrap();
            let (back, incoming) = host.accept_stream().await.unwrap();
            let ui = async {
                let (conflicts, reply) = rx.recv().await.unwrap();
                assert_eq!(conflicts.len(), 1);
                if replace {
                    // 用户作决定期间，接收位置变化。不能覆盖原文件或谎报成功。
                    fs::create_dir(root.join("a.part")).unwrap();
                    reply.send(vec![Choice::Replace]).unwrap();
                }
            };
            let receive = receive_checked(back, incoming, &root, &opts, ConflictMode::Local);
            let (result, ()) =
                tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(receive, ui) })
                    .await
                    .unwrap();
            let messages = read_file_msgs(&mut recv, &mut Deframer::new())
                .await
                .unwrap();
            if replace {
                assert!(matches!(
                    result,
                    Err(NetError::Core(peerdesk_core::Error::Storage(_)))
                ));
                assert!(
                    matches!(messages.as_slice(), [FileMsg::Abort { reason }] if !reason.is_empty())
                );
                assert!(root.join("a.part").is_dir());
            } else {
                let (files, _) = result.unwrap();
                assert_eq!(files[0].outcome, Some(Outcome::Cancelled));
                assert_eq!(messages, [FileMsg::Cancel]);
            }
            assert_eq!(fs::read(root.join("a")).unwrap(), b"original");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn failed_cancel_cleanup_reports_abort_and_never_deletes_a_directory() {
        use std::fs;
        let (ctrl, host, _c, _h) = loopback().await;
        let root = temp_root("cancel");
        let part = root.join("a.part");
        let progress = Progress::default();
        let opts = TransferOpts::new(&progress).with_caps(Caps::FILE_CONFLICT);
        let (mut send, mut recv) = ctrl.open_stream().await.unwrap();
        write_file_msg(
            &mut send,
            &FileMsg::Offer {
                files: vec![meta("a")],
            },
        )
        .await
        .unwrap();
        let (back, incoming) = host.accept_stream().await.unwrap();
        let sender = async {
            let mut decoder = Deframer::new();
            let messages = read_file_msgs(&mut recv, &mut decoder).await.unwrap();
            assert!(matches!(messages.as_slice(), [FileMsg::Answer { .. }]));
            write_file_msg(
                &mut send,
                &FileMsg::Start {
                    index: 0,
                    offset: 0,
                },
            )
            .await
            .unwrap();
            // 以真实 .part 文件出现为同步点，不用固定等待猜测收端进度。
            while !part.is_file() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            fs::remove_file(&part).unwrap();
            fs::create_dir(&part).unwrap();
            fs::write(part.join("keep"), b"keep").unwrap();
            progress.cancel();
            read_file_msgs(&mut recv, &mut decoder).await.unwrap()
        };
        let receive = receive_checked(back, incoming, &root, &opts, ConflictMode::Local);
        let (result, replies) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(receive, sender)
        })
        .await
        .unwrap();
        assert!(matches!(
            result,
            Err(NetError::Core(peerdesk_core::Error::Storage(_)))
        ));
        assert!(
            matches!(replies.as_slice(), [FileMsg::Abort { reason }] if reason.contains("删除"))
        );
        assert_eq!(fs::read(part.join("keep")).unwrap(), b"keep");
        assert!(!root.join("a").exists());
        fs::remove_dir_all(root).unwrap();
    }

    fn temp_root(tag: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("pd-{tag}-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn skipped_only_batch_delivers_reasons_without_an_offer() {
        let (ctrl, host, _c, _h) = loopback().await;
        let progress = Progress::default();
        let skipped = [Skipped {
            path: "pipe".into(),
            reason: SkipReason::Special,
        }];
        let opts = TransferOpts::new(&progress)
            .with_caps(Caps::FILE_CONFLICT)
            .with_skipped(&skipped);
        let (send, recv) = ctrl.open_stream().await.unwrap();
        let root = temp_root("skip");
        let result = send_checked(send, recv, &root, Vec::new(), &opts, Ok(()))
            .await
            .unwrap();
        assert_eq!(result, (Vec::new(), 0, None));
        let (_, mut incoming) = host.accept_stream().await.unwrap();
        let mut decoder = Deframer::new();
        assert_eq!(
            read_file_msgs(&mut incoming, &mut decoder).await.unwrap(),
            [FileMsg::Skipped {
                items: vec![("pipe".into(), 5)]
            }]
        );
        assert!(read_file_msgs(&mut incoming, &mut decoder)
            .await
            .unwrap()
            .is_empty());
        std::fs::remove_dir(root).unwrap();
    }

    #[tokio::test]
    async fn stream_reset_while_awaiting_decisions_fails_without_sending_data() {
        let (ctrl, host, _c, _h) = loopback().await;
        let progress = Progress::default();
        let opts = TransferOpts::new(&progress);
        let (send, recv) = ctrl.open_stream().await.unwrap();
        let root = temp_root("reset");
        let receive = async {
            let (mut back, mut incoming) = host.accept_stream().await.unwrap();
            let messages = read_file_msgs(&mut incoming, &mut Deframer::new())
                .await
                .unwrap();
            assert!(matches!(messages.as_slice(), [FileMsg::Offer { .. }]));
            back.reset(quinn::VarInt::from_u32(1)).unwrap();
        };
        let transfer = send_checked(send, recv, &root, vec![meta("a")], &opts, Ok(()));
        let (result, ()) = tokio::join!(transfer, receive);
        assert!(matches!(result, Err(NetError::Closed(_))));
        assert_eq!(progress.done.load(Ordering::Relaxed), 0);
        std::fs::remove_dir(root).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_backlogged_dialog_still_delivers_the_selected_choice() {
        use peerdesk_core::file::FileStat;
        let (tx, mut rx) = mpsc::channel(1);
        let progress = Progress::default();
        let opts = TransferOpts::new(&progress).with_ask(Some(&tx));
        let (prior, _wait) = oneshot::channel();
        tx.try_send((vec![], prior)).unwrap();
        let stat = FileStat { size: 3, mtime: 7 };
        let conflict = Conflict {
            index: 0,
            path: "item".into(),
            sender: stat,
            receiver: stat,
        };
        let ui = async {
            // 留出多个检查取消状态的周期，再让上一份对话结束。
            tokio::time::sleep(POLL * 3).await;
            let (old, _) = rx.recv().await.unwrap();
            assert!(old.is_empty());
            let (items, answer) = rx.recv().await.unwrap();
            assert_eq!(items.as_slice(), std::slice::from_ref(&conflict));
            answer.send(vec![Choice::Skip]).unwrap();
        };
        let ask = ask_user(&opts, vec![conflict.clone()]);
        let (result, ()) =
            tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(ask, ui) })
                .await
                .unwrap();
        assert!(matches!(result, Ok(Asked::Choices(choices)) if choices == [Choice::Skip]));
    }

    #[tokio::test]
    async fn a_peer_eof_after_the_last_byte_does_not_acknowledge_the_file() {
        use peerdesk_core::file::MemStore;
        let (ctrl, host, _c, _h) = loopback().await;
        let root = temp_root("missing-receipt");
        std::fs::write(root.join("a"), b"abc").unwrap();
        let progress = Progress::default();
        let opts = TransferOpts::new(&progress);
        let (send, recv) = ctrl.open_stream().await.unwrap();
        let peer = async {
            let (mut back, mut incoming) = host.accept_stream().await.unwrap();
            let mut decoder = Deframer::new();
            let mut store = MemStore::default();
            let mut receiver = FileReceiver::default();
            loop {
                let messages = read_file_msgs(&mut incoming, &mut decoder).await.unwrap();
                assert!(!messages.is_empty());
                for msg in messages {
                    for response in receiver.on_msg(msg, &mut store).unwrap() {
                        if let FileMsg::Result { ok, .. } = response {
                            assert!(ok);
                            assert_eq!(store.finished["a"].0, b"abc");
                            // 接收端已落盘，但在发回逐文件确认之前断开写端。
                            back.finish().unwrap();
                            return;
                        }
                        write_file_msg(&mut back, &response).await.unwrap();
                    }
                }
            }
        };
        let transfer = send_checked(send, recv, &root, vec![meta("a")], &opts, Ok(()));
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(transfer, peer)
        })
        .await
        .unwrap();
        std::fs::remove_dir_all(root).unwrap();
        let (files, bytes, abort) = result.unwrap();
        assert_eq!((bytes, abort), (3, None));
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].outcome, None);
        assert!(files[0].note.as_ref().unwrap().contains("断点继续"));
    }

    #[tokio::test]
    async fn all_rejected_legacy_batch_finishes_without_opening_any_files() {
        let (ctrl, host, _c, _h) = loopback().await;
        let (send, recv) = ctrl.open_stream().await.unwrap();
        let root = temp_root("all-rejected");
        let progress = Progress::default();
        let opts = TransferOpts::new(&progress);
        let (reports, bytes, abort) =
            send_checked(send, recv, &root, vec![meta("bad:name")], &opts, Ok(()))
                .await
                .unwrap();
        std::fs::remove_dir(root).unwrap();
        assert_eq!((bytes, abort), (0, None));
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].outcome, Some(Outcome::NotSent));
        let (_, mut incoming) = host.accept_stream().await.unwrap();
        assert!(incoming.read_to_end(1).await.unwrap().is_empty());
    }
}
