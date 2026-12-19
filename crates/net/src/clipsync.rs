//! 剪贴板绑定到已认证的画面，内容只在该设备的文件会话上交换。
pub(crate) mod channel;
pub use channel::ClipboardChannel;
mod demand;
mod offer;
mod selection;
pub use selection::validate_files;
mod transfer;
pub(crate) use demand::Side;
pub(crate) use offer::destination_activity;
pub use offer::FileOffer;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
pub use transfer::FileTransfer;

use peerdesk_core::clipboard::{
    Clip, ClipKind, ClipMsg, Deframer, Limits, Offered, Received, Receiver, Sender,
};
use quinn::{RecvStream, SendStream};

use crate::side::SideGate;
use crate::NetError;

/// 多久看一次本机剪贴板有没有变（只读一个计数，开销可以忽略）。
pub const POLL: Duration = Duration::from_millis(100);

// 同一条剪贴板连接、同一复制方向内按代次对齐。禁止传入路径、内容或原始错误。
fn file_stage(id: u32, stage: &'static str) {
    crate::note!(info, "clip_file id={id} stage={stage}");
}

/// 给界面看的剪贴板事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipNote {
    /// 请求可复用的文件会话。仅处理连接，不启动文件操作。
    Channel(ClipboardChannel),
    /// 实际粘贴任务，显示进度或取消。
    Transfer(FileTransfer),
    /// 本机复制的内容太大，没有同步过去。
    LocalTooLarge {
        /// 种类。
        kind: ClipKind,
        /// 大小（字节）。
        size: u64,
    },
    /// 对方复制的内容太大，没有同步过来。
    RemoteTooLarge {
        /// 种类。
        kind: ClipKind,
        /// 大小（字节）。
        size: u64,
    },
    /// 首次复制时文件连接不可用。不得改走画面连接重发。
    ChannelFailed,
    /// 此会话未授权或不能提供文件粘贴。
    FilesUnsupported,
    /// 收到对方的内容，已写进本机剪贴板。
    Received {
        /// 种类。
        kind: ClipKind,
        /// 大小（字节）。
        size: u64,
    },
}

/// 读本机剪贴板的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Copied {
    /// 内容。
    Clip(Clip),
    /// 太大，没有读出内容，只有大小。
    TooLarge {
        /// 种类。
        kind: ClipKind,
        /// 大小（字节，可能只算到超过上限为止）。
        size: u64,
    },
}

/// 一个系统剪贴板版本的采样。暂时被占用时保留之前的序号，下一次轮询再试。
#[derive(Debug, PartialEq, Eq)]
pub enum Sample {
    /// 当前无法打开剪贴板，不能判断格式。
    Occupied,
    /// 只登记路径，远端真正粘贴时再读取文件。
    Paths(Vec<PathBuf>),
    /// 内容已读取。敏感、空白或不支持的格式为 None，不重试。
    Read(Option<Copied>),
}

/// 本机剪贴板。真实实现在平台层；测试用 [`MemClipboard`]（测试不碰开发者电脑的剪贴板）。
pub trait SystemClipboard: Send + Sync {
    /// 会话权限代次。仅观看期间返回 None，恢复后也不能使用旧代提供器或已缓存的文件。
    fn access_epoch(&self) -> Option<u64> {
        Some(0)
    }
    /// 剪贴板的变化计数：内容一变就不同。
    fn change_count(&self) -> u64;
    /// 读当前文本或图片；空的、读不了或是别的格式时为 `None`。
    fn read(&self) -> Option<Copied>;
    /// 只读本机复制的路径，不扫描目录或读取文件。
    fn file_paths(&self) -> Vec<PathBuf> {
        Vec::new()
    }
    /// 读取一次变化。系统实现可以在同一次采样中区分占用、文件路径和普通数据。
    fn sample(&self) -> Sample {
        let paths = self.file_paths();
        if !paths.is_empty() {
            return Sample::Paths(paths);
        }
        Sample::Read(self.read())
    }
    /// 真正取数前再次核对清单，不读取文件正文。
    fn validate_files(&self, paths: &[PathBuf]) -> bool {
        validate_files(paths)
    }
    /// 返回本次登记时取得的版本。不得重新查询后来的本地复制。
    fn publish(&self, _offer: FileOffer) -> Result<u64, String> {
        Err("没有文件提供器".into())
    }
    /// 成功时返回这次写入对应的变化计数。返回前用户就可能再次复制，
    /// 同步线程不能再另读一次计数，把用户的新内容误认为已经处理。
    fn write(&self, clip: &Clip) -> Result<u64, String>;
    /// 剪贴板事件（给界面提示用）。默认不处理。
    fn note(&self, _note: ClipNote) {}
}

/// 本机剪贴板的句柄，可以放进会话选项里。
#[derive(Clone)]
pub struct ClipboardHandle(pub Arc<dyn SystemClipboard>);

impl std::fmt::Debug for ClipboardHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClipboardHandle")
    }
}

/// 内存剪贴板的状态：（变化计数，内容，收到的事件，模拟“太大”的复制）。
type MemState = (u64, Option<Clip>, Vec<ClipNote>, Option<Copied>);

/// 内存里的剪贴板，用于测试和仿真。
#[derive(Debug, Default)]
pub struct MemClipboard {
    state: Mutex<MemState>,
    /// 接下来这么多次写入失败（模拟剪贴板被别的程序占着）。
    failing: std::sync::atomic::AtomicU32,
}

impl MemClipboard {
    /// 模拟用户复制。
    pub fn copy(&self, clip: Clip) {
        self.replace(clip);
    }

    fn replace(&self, clip: Clip) -> u64 {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.0 = s.0.wrapping_add(1);
        s.1 = Some(clip);
        s.3 = None;
        s.0
    }

    /// 模拟用户复制了太大的内容。
    pub fn copy_too_large(&self, kind: ClipKind, size: u64) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.0 = s.0.wrapping_add(1);
        s.3 = Some(Copied::TooLarge { kind, size });
    }

    /// 接下来 `n` 次写入失败。
    pub fn fail_next_writes(&self, n: u32) {
        self.failing.store(n, std::sync::atomic::Ordering::Relaxed);
    }

    /// 当前内容。
    #[must_use]
    pub fn get(&self) -> Option<Clip> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .1
            .clone()
    }

    /// 收到过的事件。
    #[must_use]
    pub fn notes(&self) -> Vec<ClipNote> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .2
            .clone()
    }
}

impl SystemClipboard for MemClipboard {
    fn change_count(&self) -> u64 {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).0
    }
    fn read(&self) -> Option<Copied> {
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.3.clone().or_else(|| st.1.clone().map(Copied::Clip))
    }
    fn write(&self, clip: &Clip) -> Result<u64, String> {
        let failing = &self.failing;
        if failing
            .fetch_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |n| n.checked_sub(1),
            )
            .is_ok()
        {
            return Err("剪贴板被占用".into());
        }
        Ok(self.replace(clip.clone()))
    }
    fn note(&self, note: ClipNote) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .2
            .push(note);
    }
}

/// 在一条流上双向同步，直到流断开。开始时本机剪贴板里已有的内容不发（只同步之后复制的）。
/// `files`：对方支持复制文件（[`Caps::CLIPBOARD_FILES`](peerdesk_core::proto::Caps::CLIPBOARD_FILES)）。
/// `gate`：发送闸门，给画面和输入让路（见 [`crate::side`]）。
pub async fn run(
    send: SendStream,
    recv: RecvStream,
    clipboard: Arc<dyn SystemClipboard>,
    limits: Limits,
    files: bool,
    gate: SideGate,
) -> Result<(), NetError> {
    let baseline = blocking(&clipboard, |c| c.change_count()).await?;
    let side = files.then_some(Side::Host { files });
    negotiated(send, recv, clipboard, limits, gate, side, baseline).await
}

pub(crate) async fn negotiated(
    mut send: SendStream,
    mut recv: RecvStream,
    clipboard: Arc<dyn SystemClipboard>,
    limits: Limits,
    mut gate: SideGate,
    side: Option<Side>,
    mut seen: u64,
) -> Result<(), NetError> {
    let mut demand = demand::Demand::new(side, Arc::clone(&clipboard));
    let mut sender = Sender::new(limits);
    let mut receiver = Receiver::new(limits);
    let mut deframer = Deframer::default();
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut buf = vec![0u8; 64 * 1024];
    // 正在写的一条消息（编码后的字节，已写到第几个字节）。一条消息一旦开始写就要写完，
    // 否则流里的数据就错位了；新的复制只作废还没开始写的消息。
    let mut outgoing: Option<(Vec<u8>, usize)> = None;
    // 正在发的一份内容：开始时刻、大小（发完写一行日志：用时和让路后的速率）
    let mut transfer: Option<(std::time::Instant, u64)> = None;
    loop {
        if outgoing.is_none() {
            demand.tick().await?;
            outgoing = demand.next_msg().or_else(||sender.next_msg()).map(|msg| {
                match &msg {
                    ClipMsg::Offer { size, .. } => transfer = Some((std::time::Instant::now(), *size)),
                    ClipMsg::Done { .. } => {
                        if let Some((started, size)) = transfer.take() {
                            let (rate, queue) = gate.state();
                            crate::note!(
                                info,
                                "剪贴板：发完 {size} 字节，用时 {} ms（给画面让路，最后速率 {} kbps、排队 {} ms）",
                                started.elapsed().as_millis(),
                                rate / 1000,
                                queue / 1000
                            );
                        }
                    }
                    ClipMsg::Chunk { .. } | ClipMsg::TooLarge { .. } | ClipMsg::Files(_) => {}
                }
                (msg.frame(), 0)
            });
        }
        tokio::select! {
            biased;
            read = recv.read(&mut buf) => {
                let Some(n) = read.map_err(|e| NetError::Closed(e.to_string()))? else {
                    return Ok(());
                };
                for msg in deframer.push(buf.get(..n).unwrap_or_default())? {
                    if let ClipMsg::Files(bytes) = &msg {
                        demand.control(bytes, &mut sender, &mut seen).await?;
                        continue;
                    }
                    if matches!(msg, ClipMsg::Offer {kind: ClipKind::Files,..} | ClipMsg::TooLarge {kind: ClipKind::Files,..}) {
                        return Err(NetError::Protocol("剪贴板不接受推送文件包"));
                    }
                    match receiver.on_msg(msg)? {
                        Some(Received::Clip(clip)) => {
                            let (kind, size) = (clip.kind, len64(&clip));
                            // 和本机剪贴板现在的内容比一下（对方的内容可能比本机这边的轮询先到）
                            let hash = clip.hash();
                            // 已登记的虚拟文件若在这里读出来，就会反过来向本条流要数据。
                            let current = if demand.enabled() {
                                demand.changed(seen, Vec::new(), &mut sender)?;
                                None
                            } else {
                                blocking(&clipboard, |c| match c.sample() {
                                    Sample::Read(clip) => clip,
                                    Sample::Occupied | Sample::Paths(_) => None,
                                }).await?
                            };
                            let same_now = matches!(&current, Some(Copied::Clip(c)) if c.hash() == hash);
                            if same_now {
                                sender.applied_remote(&clip);
                                // 本机已经是这份内容（例如另一个同步工具已经同步过来），不再写
                                crate::note!(info, "剪贴板：收到 {kind:?} {size} 字节，和本机相同，不再写入");
                                continue;
                            }
                            let started = std::time::Instant::now();
                            let (clip, written) = blocking(&clipboard, move |c| {
                                let result = write_with_retry(c, &clip);
                                (clip, result)
                            }).await?;
                            let took = started.elapsed().as_millis();
                            match written {
                                Ok(count) => {
                                    // 系统可能转换图片格式。只有写入成功才更新已读版本和防回声状态。
                                    seen = count;
                                    sender.applied_remote(&clip);
                                    crate::note!(info, "剪贴板：收到 {kind:?} {size} 字节，写入用时 {took} ms");
                                    clipboard.note(ClipNote::Received { kind, size });
                                }
                                // 写不进去（剪贴板被别的程序占着）：记下原因，继续同步后面的内容
                                Err(e) => crate::note!(warn, "剪贴板：收到 {kind:?} {size} 字节，写入失败（{took} ms）：{e}"),
                            }
                        }
                        Some(Received::TooLarge { kind, size }) => {
                            crate::note!(info, "剪贴板：对方复制的 {kind:?} {size} 字节超过上限，没有同步");
                            clipboard.note(ClipNote::RemoteTooLarge { kind, size });
                        }
                        None => {}
                    }
                }
            }
            Some(pull) = demand.pulls.recv() => { demand.request(pull)?; }
            _ = tick.tick() => {
                let count = blocking(&clipboard, |c| c.change_count()).await?;
                if count != seen {
                    let started = std::time::Instant::now();
                    let deferred = demand.enabled();
                    let sample = blocking(&clipboard, |c| c.sample()).await?;
                    let copied = match sample {
                        Sample::Occupied => continue,
                        Sample::Paths(paths) => {
                            if deferred {
                                demand.changed(count, paths, &mut sender)?;
                            } else {
                                clipboard.note(ClipNote::FilesUnsupported);
                            }
                            seen = count;
                            continue;
                        }
                        Sample::Read(data) => data,
                    };
                    seen = count;
                    if deferred {
                        demand.changed(count, Vec::new(), &mut sender)?;
                    }
                    match copied {
                        None => {}
                        Some(Copied::TooLarge {kind:ClipKind::Files,..} | Copied::Clip(Clip {kind:ClipKind::Files,..})) => {
                            // 无论大小，文件都只能由系统适配器返回路径清单，不能作为普通数据发送。
                            clipboard.note(ClipNote::FilesUnsupported);
                        }
                        Some(Copied::TooLarge { kind, size }) => {
                            crate::note!(info, "剪贴板：本机复制的 {kind:?} {size} 字节超过上限，没有同步");
                            sender.announce_too_large(kind, size);
                            clipboard.note(ClipNote::LocalTooLarge { kind, size });
                        }
                        Some(Copied::Clip(clip)) => {
                        let took = started.elapsed().as_millis();
                        match sender.offer(&clip) {
                            Offered::TooLarge => {
                                crate::note!(info, "剪贴板：本机复制的 {:?} {} 字节超过上限，没有同步", clip.kind, clip.data.len());
                                clipboard.note(ClipNote::LocalTooLarge { kind: clip.kind, size: len64(&clip) });
                            }
                            Offered::Sending => {
                                crate::note!(info, "剪贴板：发送 {:?} {} 字节（读取用时 {took} ms）", clip.kind, clip.data.len());
                            }
                            Offered::Skip => {}
                        }
                        }
                    }
                }
            }
            // 用可以取消的 write（没写进去就是一个字节都没写），记着写到哪里：
            // 其他分支先就绪时这次写被取消，下一轮接着写。原来用 write_all，被取消时已经写了一部分，
            // 下一轮又整条重写，流里的数据错位，剪贴板同步就断了（慢网络、大图片、文件时出现）。
            // 先向闸门要额度，一次只写额度内的字节（画面在发时只给很少，排队升高时减速）
            written = async {
                match &outgoing {
                    Some((bytes, at)) => {
                        let rest = bytes.get(*at..).unwrap_or_default();
                        let n = gate.grant(rest.len()).await;
                        send.write(rest.get(..n).unwrap_or(rest)).await
                    }
                    None => std::future::pending().await,
                }
            } => {
                let n = written.map_err(|e| NetError::Closed(e.to_string()))?;
                if let Some((bytes, at)) = outgoing.as_mut() {
                    *at += n;
                    if *at >= bytes.len() {
                        outgoing = None;
                    }
                }
            }
        }
    }
}

/// 读写系统剪贴板会阻塞（Windows 上剪贴板被别的程序占着时要等），放到阻塞线程里做，
/// 不卡住会话（否则画面和输入的反馈被拖住，码率控制误以为网络拥塞）。
async fn blocking<T: Send + 'static>(
    clipboard: &Arc<dyn SystemClipboard>,
    f: impl FnOnce(&dyn SystemClipboard) -> T + Send + 'static,
) -> Result<T, NetError> {
    let c = Arc::clone(clipboard);
    // 只有运行时关闭（会话正在结束）或剪贴板实现崩溃时才失败：结束剪贴板同步
    tokio::task::spawn_blocking(move || f(c.as_ref()))
        .await
        .map_err(|e| NetError::Io(format!("剪贴板线程失败：{e}")))
}

/// 写剪贴板，被占用时重试几次（每次间隔 50 ms）。
fn write_with_retry(clipboard: &dyn SystemClipboard, clip: &Clip) -> Result<u64, String> {
    let mut last = String::new();
    for attempt in 0..5 {
        match clipboard.write(clip) {
            Ok(version) => return Ok(version),
            Err(e) => last = e,
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Err(last)
}

fn len64(clip: &Clip) -> u64 {
    u64::try_from(clip.data.len()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 只实现必需方法的剪贴板：`note` 用默认实现。
    struct Plain;
    impl SystemClipboard for Plain {
        fn change_count(&self) -> u64 {
            0
        }
        fn read(&self) -> Option<Copied> {
            None
        }
        fn write(&self, _clip: &Clip) -> Result<u64, String> {
            Ok(0)
        }
    }

    #[test]
    fn handle_and_default_note() {
        let handle = ClipboardHandle(Arc::new(Plain));
        assert_eq!(format!("{handle:?}"), "ClipboardHandle");
        handle.0.note(ClipNote::Received {
            kind: ClipKind::Text,
            size: 1,
        });
        assert_eq!(handle.0.change_count(), 0);
        assert!(handle.0.read().is_none());
        assert!(handle.0.write(&Clip::text("x")).is_ok());
    }

    #[test]
    fn plain_clipboard_does_not_claim_support_for_virtual_files() {
        let (requests, mut pulls) = tokio::sync::mpsc::channel(1);
        let offer = FileOffer::new(2, 1, requests);
        assert_eq!(Plain.sample(), Sample::Read(None));
        assert!(Plain.publish(offer).is_err());
        assert!(pulls.try_recv().is_err());
        let copied = Clip::text("unchanged");
        let memory = MemClipboard::default();
        memory.copy(copied.clone());
        assert_eq!(memory.sample(), Sample::Read(Some(Copied::Clip(copied))));
    }

    #[derive(Default)]
    struct ChangingClipboard {
        clipboard: MemClipboard,
        samples: AtomicUsize,
        reads: AtomicUsize,
    }

    impl SystemClipboard for ChangingClipboard {
        fn change_count(&self) -> u64 {
            if self.clipboard.change_count() == 0 {
                return 0;
            }
            // 第一代由远端写入。第二代空白。第三代查询格式时剪贴板被占用，
            // 必须反复采样同一代，最后读到的文本与远端刚写入的内容一致。
            match self.samples.load(Ordering::Relaxed) {
                0 => 2,
                1..=3 => 3,
                _ => 4,
            }
        }
        fn read(&self) -> Option<Copied> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.clipboard.read()
        }
        fn write(&self, clip: &Clip) -> Result<u64, String> {
            self.clipboard.write(clip)
        }
        fn sample(&self) -> Sample {
            match self.samples.fetch_add(1, Ordering::Relaxed) {
                0 => Sample::Read(None),
                1 | 2 => Sample::Occupied,
                3 => Sample::Read(self.clipboard.read()),
                _ => Sample::Read(Some(Copied::Clip(Clip::text("after")))),
            }
        }
    }

    #[tokio::test]
    async fn deferred_paste_retries_format_races_without_echoing_text_or_sending_stale_files() {
        let (ctrl, host, _c, _h) = crate::files::tests::loopback().await;
        let clipboard = Arc::new(ChangingClipboard::default());
        let (mut tx, mut rx) = ctrl.open_stream().await.unwrap();
        let mut sender = Sender::new(Limits::DEFAULT);
        assert_eq!(sender.offer(&Clip::text("before")), Offered::Sending);
        while let Some(msg) = sender.next_msg() {
            tx.write_all(&msg.frame()).await.unwrap();
        }
        let (back, incoming) = host.accept_stream().await.unwrap();
        let gate = SideGate::new(Arc::new(host), None);
        let sync = negotiated(
            back,
            incoming,
            clipboard.clone(),
            Limits::DEFAULT,
            gate,
            Some(Side::Host { files: true }),
            0,
        );
        let peer = async {
            let mut wire = Deframer::default();
            let mut receiver = Receiver::new(Limits::DEFAULT);
            let mut buf = [0u8; 512];
            loop {
                let n = rx.read(&mut buf).await.unwrap().unwrap();
                for msg in wire.push(&buf[..n]).unwrap() {
                    assert!(!matches!(msg, ClipMsg::Files(_) | ClipMsg::TooLarge { .. }));
                    if let Some(delivered) = receiver.on_msg(msg).unwrap() {
                        assert_eq!(delivered, Received::Clip(Clip::text("after")));
                        tx.finish().unwrap();
                        return;
                    }
                }
            }
        };
        let (result, ()) =
            tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(sync, peer) })
                .await
                .unwrap();
        result.unwrap();
        assert_eq!(clipboard.samples.load(Ordering::Relaxed), 5);
        assert_eq!(clipboard.reads.load(Ordering::Relaxed), 0);
        assert_eq!(clipboard.clipboard.get(), Some(Clip::text("before")));
    }
}
