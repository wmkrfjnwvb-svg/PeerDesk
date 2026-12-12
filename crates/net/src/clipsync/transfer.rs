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
    /// 记录走已有剪贴板流的文件进度，无须另开文件管理连接。
    #[must_use]
    pub fn inline(names: Vec<String>, size: u64) -> Self {
        Self::new(names, false, size)
    }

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
    /// 取消当前传输，保留连接。已经交给系统的结果不能再撤回。
    pub fn cancel(&self) {
        let mut result = self.0.result.lock().unwrap_or_else(PoisonError::into_inner);
        if result.is_none() {
            self.0.progress.cancel();
            *result = Some(Err("已取消".into()));
        }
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
    // 磁盘写入和取消来自不同线程。先登记的结果同时决定界面显示和系统能否拿到路径。
    pub(super) fn finish<T>(&self, result: Result<T, String>) -> Result<T, String> {
        let mut status = self.0.result.lock().unwrap_or_else(PoisonError::into_inner);
        status
            .get_or_insert_with(|| result.as_ref().map(|_| ()).map_err(Clone::clone))
            .clone()
            .and(result)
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
            self.check_batch(&files)?;
        }
        Ok(())
    }

    fn check_batch(&self, files: &[crate::files::FileResult]) -> Result<(), String> {
        if self.cancelled() {
            return Err("已取消".into());
        }
        if let Some(bad) = files
            .iter()
            .find(|f| !matches!(f.outcome, Some(Outcome::Done)))
        {
            return Err(bad.note.clone().unwrap_or_else(|| "文件传输未完成".into()));
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::FileResult;

    #[test]
    fn one_progress_handle_per_paste_even_with_identical_names() {
        let a = FileTransfer::inline(vec!["x".into()], 10);
        let b = FileTransfer::inline(vec!["x".into()], 10);
        let same = a.clone();
        assert_eq!(a, same);
        assert_ne!(a, b);
        same.advance(4);
        assert_eq!(a.names(), ["x"]);
        assert_eq!(a.bytes(), (4, 10));
        assert_eq!(b.bytes(), (0, 10));
        assert!(!a.needs_link());
    }

    #[tokio::test(start_paused = true)]
    async fn unconnected_transfer_observes_timeout_and_early_cancel() {
        let task = FileTransfer::new(vec!["a".into()], true, 0);
        assert!(task.needs_link());
        assert_eq!(task.wait_link().await.unwrap_err(), "连接文件通道超时");
        task.cancel();
        assert_eq!(task.wait_link().await.unwrap_err(), "已取消");
        assert!(!task.needs_link());
    }

    #[test]
    fn preserves_batch_order_within_each_source_directory() {
        let paths = vec![
            ("docs".into(), "b".into()),
            ("src".into(), "a".into()),
            ("docs".into(), "c".into()),
        ];
        let send = Direction::Send(paths.clone(), "dest".into());
        let receive = Direction::Receive(paths, PathBuf::from("dir"));
        assert_eq!(send.groups(), receive.groups());
        assert_eq!(
            send.groups(),
            [
                ("docs".into(), vec!["b".into(), "c".into()]),
                ("src".into(), vec!["a".into()])
            ]
        );
    }

    #[test]
    fn cancellation_and_failed_files_override_apparent_batch_completion() {
        let task = FileTransfer::new(vec!["a".into(), "b".into()], true, 0);
        let mut batch = vec![FileResult::new("a", Some(Outcome::Done))];
        assert_eq!(task.check_batch(&batch), Ok(()));
        let mut bad = FileResult::new("b", None);
        batch.push(bad.clone());
        assert_eq!(task.check_batch(&batch), Err("文件传输未完成".into()));
        bad.note = Some("disk full".into());
        assert_eq!(task.check_batch(&[bad]), Err("disk full".into()));
        task.cancel();
        assert_eq!(task.check_batch(&batch), Err("已取消".into()));
    }

    #[tokio::test]
    async fn file_link_from_another_peer_is_rejected_before_transfer() {
        let (picture, other, _c, _h) = crate::files::tests::loopback().await;
        let task = FileTransfer::new(vec!["one".into()], true, 0);
        // 同一回环的两端分别认证了不同身份。文件连接与画面必须认证同一端。
        task.attach(Arc::new(other));
        let direction = Direction::Receive(Vec::new(), PathBuf::new());
        assert_eq!(
            task.run(&picture, direction).await,
            Err("文件连接和画面来自不同的设备".into())
        );
        assert_eq!(task.bytes(), (0, 0));
    }
}
