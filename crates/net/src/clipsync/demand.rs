//! 文件复制与粘贴是两个动作。只有系统提供器发来的 Pull 才能建立接收目录、消费内容。
use super::offer::{Destination, Pull};
use super::transfer::{Direction, Paths};
use super::{blocking, file_stage, ClipNote, FileOffer, FileTransfer, SystemClipboard};
use crate::{Link, NetError};
use peerdesk_core::clipboard::{ClipMsg, FileAction, Sender};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;

#[derive(Debug)]
pub(crate) enum Side {
    Controller(Arc<Link>),
    Host { files: bool },
}

struct Local {
    id: u32,
    version: u64,
    paths: Vec<PathBuf>,
}
struct Waiting {
    pull: Pull,
    _destination: Destination,
    dir: PathBuf,
}
struct Bulk {
    id: u32,
    upload: bool,
    task: FileTransfer,
    result: tokio::task::JoinHandle<Result<(), String>>,
}

pub(super) struct Demand {
    side: Option<Side>,
    clipboard: Arc<dyn SystemClipboard>,
    next: u32,
    source: Option<Local>,
    remote: Option<(u32, u16)>,
    published: Option<FileOffer>,
    pending: Option<Waiting>,
    requests: mpsc::Sender<Pull>,
    pub pulls: mpsc::Receiver<Pull>,
    queue: VecDeque<ClipMsg>,
    bulk: Option<Bulk>,
    receipt: Option<(u32, FileTransfer)>,
}

impl Demand {
    pub fn new(side: Option<Side>, clipboard: Arc<dyn SystemClipboard>) -> Self {
        let (requests, pulls) = mpsc::channel(1);
        Self {
            side,
            clipboard,
            next: 0,
            source: None,
            remote: None,
            published: None,
            pending: None,
            requests,
            pulls,
            queue: VecDeque::new(),
            bulk: None,
            receipt: None,
        }
    }
    pub const fn enabled(&self) -> bool {
        self.side.is_some()
    }
    pub fn next_msg(&mut self) -> Option<ClipMsg> {
        self.queue.pop_front()
    }
    fn send(&mut self, action: FileAction) -> Result<(), NetError> {
        self.queue.push_back(action.message()?);
        Ok(())
    }

    fn finish(&mut self, answer: Result<Vec<PathBuf>, String>) {
        if let Some(wait) = self.pending.take() {
            if answer.is_err() {
                let _ = std::fs::remove_dir_all(&wait.dir);
            }
            let _ = wait.pull.reply.send(answer);
        }
    }
    fn expire(&mut self) {
        // 下载期间 pending 和 bulk 属于同一请求，撤销时每端只记一次。
        let active = self
            .pending
            .as_ref()
            .map(|w| w.pull.id)
            .or_else(|| self.bulk.as_ref().map(|b| b.id))
            .or_else(|| self.receipt.as_ref().map(|(id, _)| *id));
        if let Some(id) = active {
            file_stage(id, "cancelled");
        }
        if let Some(offer) = self.published.take() {
            offer.revoke();
        }
        self.finish(Err("原复制内容已失效".into()));
        self.remote = None;
        if let Some(bulk) = self.bulk.take() {
            bulk.task.cancel();
            bulk.result.abort();
        }
        if let Some((_, task)) = self.receipt.take() {
            task.cancel();
        }
    }
    pub fn changed(
        &mut self,
        version: u64,
        paths: Vec<PathBuf>,
        sender: &mut Sender,
    ) -> Result<(), NetError> {
        self.expire();
        if let Some(old) = self.source.take() {
            self.send(FileAction::Withdraw { id: old.id })?;
            sender.discard();
        }
        if paths.is_empty() || matches!(self.side, Some(Side::Host { files: false })) {
            return Ok(());
        }
        sender.discard();
        self.next = self.next.wrapping_add(1);
        let id = self.next;
        let count = u16::try_from(paths.len()).unwrap_or(u16::MAX);
        if usize::from(count) > peerdesk_core::browse::MAX_ITEMS {
            return Ok(());
        }
        self.send(FileAction::List { id, count })?;
        file_stage(id, "announce");
        self.source = Some(Local { id, version, paths });
        Ok(())
    }

    pub fn request(&mut self, pull: Pull) -> Result<(), NetError> {
        self.request_using(pull, staging_dir)
    }

    fn request_using(
        &mut self,
        pull: Pull,
        create: impl FnOnce() -> std::io::Result<PathBuf>,
    ) -> Result<(), NetError> {
        let id = pull.id;
        if !pull.active() || self.remote.map(|p| p.0) != Some(id) || self.pending.is_some() {
            let _ = pull.reply.send(Err("这份复制已过期".into()));
            return Ok(());
        }
        let dir = match create() {
            Ok(dir) => dir,
            Err(e) => {
                let _ = pull.reply.send(Err(e.to_string()));
                return Ok(());
            }
        };
        let destination = if matches!(self.side, Some(Side::Host { .. })) {
            dir.display().to_string()
        } else {
            String::new()
        };
        self.pending = Some(Waiting {
            _destination: Destination::register(&dir, &pull.activity),
            pull,
            dir,
        });
        self.send(FileAction::Fetch { id, destination })?;
        file_stage(id, "fetch");
        Ok(())
    }

    pub async fn control(
        &mut self,
        bytes: &[u8],
        sender: &mut Sender,
        seen: &mut u64,
    ) -> Result<(), NetError> {
        if !self.enabled() {
            return Err(NetError::Protocol("没有协商文件按需粘贴"));
        }
        match FileAction::decode(bytes)? {
            FileAction::List { id, count } => {
                if matches!(self.side, Some(Side::Host { files: false })) {
                    return self.send(FileAction::Stop { id });
                }
                self.changed(*seen, Vec::new(), sender)?;
                let offer = FileOffer::new(id, count, self.requests.clone()).bind(&self.clipboard);
                let native = offer.clone();
                match blocking(&self.clipboard, move |c| {
                    native.publish(|item| c.publish(item))
                })
                .await?
                {
                    Ok(version) => {
                        *seen = version;
                        self.remote = Some((id, count));
                        self.published = Some(offer);
                        file_stage(id, "published");
                    }
                    Err(e) => {
                        crate::note!(warn, "文件剪贴板格式登记失败：{e}");
                        self.send(FileAction::Stop { id })?;
                    }
                }
            }
            FileAction::Fetch { id, destination } => self.serve(id, destination).await?,
            FileAction::Receipt { id, ok } => {
                if self.source.as_ref().is_some_and(|s| s.id == id) {
                    if let Some((_, t)) = self.receipt.take_if(|(expected, _)| *expected == id) {
                        t.finish(if ok {
                            Ok(())
                        } else {
                            Err("对方未能保存文件，请检查磁盘空间和写入权限".into())
                        });
                    }
                }
            }
            FileAction::Stop { id } => {
                if self.source.as_ref().is_some_and(|s| s.id == id) {
                    sender.discard();
                    self.expire();
                }
            }
            FileAction::Withdraw { id } => {
                if self.remote.is_some_and(|p| p.0 == id) {
                    self.expire();
                }
            }
            FileAction::Download { id, paths } => {
                if let Some(wait) = self.pending.as_ref().filter(|p| p.pull.id == id) {
                    if self.remote.map(|r| usize::from(r.1)) != Some(paths.len()) {
                        return Err(NetError::Protocol("粘贴文件清单不一致"));
                    }
                    self.start_bulk(id, Direction::Receive(paths, wait.dir.clone()))?;
                }
            }
            FileAction::Uploaded { id } => {
                if matches!(self.side, Some(Side::Host { .. }))
                    && self.pending.as_ref().is_some_and(|p| p.pull.id == id)
                {
                    let ok = self.done_dir();
                    self.send(FileAction::Receipt { id, ok })?;
                }
            }
        }
        Ok(())
    }
    fn done_dir(&mut self) -> bool {
        let Some(wait) = &self.pending else {
            return false;
        };
        let files = staged_files(&wait.dir)
            .map_err(|e| e.to_string())
            .and_then(|files| self.verify_count(files));
        let ok = files.is_ok();
        file_stage(wait.pull.id, if ok { "staged" } else { "staging_failed" });
        self.finish(files);
        ok
    }
    fn verify_count(&self, paths: Vec<PathBuf>) -> Result<Vec<PathBuf>, String> {
        if self.remote.map(|r| usize::from(r.1)) == Some(paths.len()) {
            Ok(paths)
        } else {
            Err("文件未全部送达".into())
        }
    }
    async fn serve(&mut self, id: u32, destination: String) -> Result<(), NetError> {
        let Some(local) = self.source.as_ref().filter(|s| s.id == id) else {
            return self.send(FileAction::Withdraw { id });
        };
        if self.bulk.is_some() || self.receipt.is_some() {
            return Ok(());
        }
        let version = local.version;
        let paths = local.paths.clone();
        // 发布时没有路径或内容。只有同一代的 Fetch 能触发本地扫描。
        let verified = blocking(&self.clipboard, move |c| {
            c.change_count() == version
                && c.file_paths() == paths
                && c.validate_files(&paths)
                && c.change_count() == version
        })
        .await?;
        let Some(paths) = split_paths(&local.paths).filter(|_| verified) else {
            return self.send(FileAction::Withdraw { id });
        };
        match self.side {
            Some(Side::Host { files: true }) if destination.is_empty() => {
                if self.send(FileAction::Download { id, paths }).is_err() {
                    self.send(FileAction::Withdraw { id })?;
                }
                Ok(())
            }
            Some(Side::Controller(_)) if !destination.is_empty() => {
                self.start_bulk(id, Direction::Send(paths, destination))
            }
            _ => self.send(FileAction::Withdraw { id }),
        }
    }
    fn start_bulk(&mut self, id: u32, direction: Direction) -> Result<(), NetError> {
        let Some(Side::Controller(peer)) = &self.side else {
            return Err(NetError::Protocol("只有控制端可以连接文件管理"));
        };
        if self.bulk.is_some() {
            return Ok(());
        }
        let upload = matches!(direction, Direction::Send(..));
        let (Direction::Receive(paths, _) | Direction::Send(paths, _)) = &direction;
        let task = FileTransfer::with_offer(Some(id), paths.iter().map(|p| p.1.clone()).collect());
        file_stage(id, "task");
        self.clipboard.note(ClipNote::Transfer(task.clone()));
        let worker = task.clone();
        let peer = Arc::clone(peer);
        let result = tokio::spawn(async move { worker.run(&peer, direction).await });
        self.bulk = Some(Bulk {
            id,
            upload,
            task,
            result,
        });
        Ok(())
    }

    pub async fn tick(&mut self) -> Result<(), NetError> {
        if let Some(wait) = self.pending.as_ref().filter(|w| w.pull.activity.expired()) {
            self.send(FileAction::Stop { id: wait.pull.id })?;
            self.expire();
        }
        if let Some((id, _)) = self.receipt.take_if(|(_, t)| t.cancelled()) {
            file_stage(id, "cancelled");
            self.send(FileAction::Withdraw { id })?;
        }
        if let Some(b) = self.bulk.take_if(|b| b.task.cancelled()) {
            file_stage(b.id, "cancelled");
            b.result.abort();
            if b.upload {
                self.send(FileAction::Withdraw { id: b.id })?;
            } else {
                self.send(FileAction::Stop { id: b.id })?;
                self.finish(Err("已取消".into()));
            }
        }
        if let Some(mut b) = self.bulk.take_if(|b| b.result.is_finished()) {
            let result = (&mut b.result).await.unwrap_or_else(|e| Err(e.to_string()));
            if b.upload && result.is_ok() {
                self.receipt = Some((b.id, b.task.clone()));
            } else if b.upload || result.is_err() {
                b.task.finish(result.clone());
            }
            if b.upload {
                self.send(if result.is_ok() {
                    FileAction::Uploaded { id: b.id }
                } else {
                    FileAction::Withdraw { id: b.id }
                })?;
            } else if let Err(e) = result {
                self.finish(Err(e));
            } else {
                b.task.finish(if self.done_dir() {
                    Ok(())
                } else {
                    Err("文件未全部送达".into())
                });
            }
        }
        Ok(())
    }
}

impl Drop for Demand {
    fn drop(&mut self) {
        self.expire();
    }
}

fn split_paths(paths: &[PathBuf]) -> Option<Paths> {
    paths
        .iter()
        .map(|p| {
            Some((
                p.parent()?.to_str()?.to_owned(),
                p.file_name()?.to_str()?.to_owned(),
            ))
        })
        .collect()
}

fn staging_dir() -> std::io::Result<PathBuf> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut key = [0u8; 16];
    SystemRandom::new()
        .fill(&mut key)
        .map_err(|_| std::io::Error::other("无法创建粘贴目录"))?;
    let path =
        std::env::temp_dir().join(format!("PeerDesk-paste-{:032x}", u128::from_be_bytes(key)));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&path)?;
    Ok(path)
}
fn staged_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let ty = e.file_type()?;
        if !ty.is_file() && !ty.is_dir() {
            return Err(std::io::Error::other("暂存项类型无效"));
        }
        paths.push(e.path());
    }
    paths.sort();
    Ok(paths)
}

#[cfg(test)]
mod tests;
