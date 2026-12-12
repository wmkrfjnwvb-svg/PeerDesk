//! 大文件直接复用文件管理的连接和传输引擎。这里只在控制端执行，方向由复制来源决定。
use super::{Arc, Mutex, PoisonError};
use crate::{browse, files::Progress, Link};
use peerdesk_core::file::Outcome;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::watch;

#[derive(Debug)]
struct Active {
    names: Vec<String>,
    channel: bool,
    progress: Progress,
    link: watch::Sender<Option<Arc<Link>>>,
    result: Mutex<Option<Result<(), String>>>,
}

/// 本次粘贴进度。发送、取消和文件管理使用同一个 Progress。
#[derive(Debug, Clone)]
pub struct FileTransfer(Arc<Active>);

impl PartialEq for FileTransfer {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for FileTransfer {}

impl FileTransfer {
    pub(super) fn new(names: Vec<String>, channel: bool, size: u64) -> Self {
        let progress = Progress::default();
        progress.total.store(size, Ordering::Relaxed);
        Self(Arc::new(Active {
            names,
            channel,
            progress,
            link: watch::channel(None).0,
            result: Mutex::new(None),
        }))
    }

    /// 只有超过剪贴板限制才会发起文件管理会话。
    #[must_use]
    pub fn needs_link(&self) -> bool {
        self.0.channel
            && self.0.link.borrow().is_none()
            && self.result().is_none()
            && !self.cancelled()
    }
    /// 由同一设备的文件会话提供已认证的连接。
    pub fn attach(&self, link: Arc<Link>) {
        self.0.link.send_replace(Some(link));
    }
    /// 顶层文件和目录名。
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.0.names
    }
    /// 已完成字节和总字节。
    #[must_use]
    pub fn bytes(&self) -> (u64, u64) {
        self.0.progress.get()
    }
    /// 取消当前传输，保留连接。
    pub fn cancel(&self) {
        self.0.progress.cancel();
    }
    /// 用户是否已取消。
    #[must_use]
    pub fn cancelled(&self) -> bool {
        self.0.progress.is_cancelled()
    }
    /// 完成结果，尚未结束为 None。
    #[must_use]
    pub fn result(&self) -> Option<Result<(), String>> {
        self.0
            .result
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
    pub(super) fn finish(&self, result: Result<(), String>) {
        let _ = self
            .0
            .result
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(result);
    }
    pub(super) fn advance(&self, n: u64) {
        self.0.progress.done.fetch_add(n, Ordering::Relaxed);
    }
    async fn wait_link(&self) -> Result<Arc<Link>, String> {
        let mut rx = self.0.link.subscribe();
        let mut interval = tokio::time::interval(Duration::from_millis(80));
        for _ in 0..375 {
            if self.cancelled() {
                return Err("已取消".into());
            }
            if let Some(link) = rx.borrow_and_update().clone() {
                return Ok(link);
            }
            interval.tick().await;
        }
        Err("连接文件通道超时".into())
    }

    pub(super) async fn run(&self, peer: &Link, direction: Direction) -> Result<(), String> {
        let link = self.wait_link().await?;
        if link.peer_fingerprint() != peer.peer_fingerprint() {
            return Err("文件连接和画面来自不同的设备".into());
        }
        let mut offset = 0;
        for group in direction.groups() {
            if self.cancelled() {
                return Err("已取消".into());
            }
            let files = match &direction {
                Direction::Send(_, remote) => {
                    browse::upload(
                        &link,
                        &PathBuf::from(group.0),
                        &group.1,
                        remote,
                        &self.0.progress,
                    )
                    .await
                }
                Direction::Receive(_, local) => {
                    browse::download(&link, &group.0, &group.1, local, &self.0.progress).await
                }
            }
            .map_err(|e| e.to_string())?;
            if self.cancelled() {
                return Err("已取消".into());
            }
            if let Some(bad) = files
                .iter()
                .find(|f| !matches!(f.outcome, Some(Outcome::Done)))
            {
                return Err(bad.note.clone().unwrap_or_else(|| "文件传输未完成".into()));
            }
            offset += self.bytes().0;
        }
        self.0.progress.done.store(offset, Ordering::Relaxed);
        self.0.progress.total.store(offset, Ordering::Relaxed);
        Ok(())
    }
}

pub(super) type Paths = Vec<(String, String)>;
pub(super) enum Direction {
    Send(Paths, String),
    Receive(Paths, PathBuf),
}
impl Direction {
    fn groups(&self) -> Vec<(String, Vec<String>)> {
        let mut groups: Vec<(String, Vec<String>)> = Vec::new();
        let (Self::Send(paths, _) | Self::Receive(paths, _)) = self;
        for (dir, name) in paths {
            if let Some((_, names)) = groups.iter_mut().find(|(d, _)| d == dir) {
                names.push(name.clone());
            } else {
                groups.push((dir.clone(), vec![name.clone()]));
            }
        }
        groups
    }
}
