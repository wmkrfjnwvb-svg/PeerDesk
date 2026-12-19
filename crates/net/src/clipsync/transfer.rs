//! 所有大小的文件直接复用文件管理的连接和传输引擎。这里只在控制端执行，方向由复制来源决定。
use super::{Arc, Mutex, PoisonError};
use crate::{browse, files::Progress, Link};
use peerdesk_core::file::Outcome;
use std::path::PathBuf;
#[derive(Debug)]
struct Active {
    offer: Option<u32>,
    names: Vec<String>,
    progress: Progress,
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
    /// 新建一份文件管理任务对应的进度。
    #[must_use]
    pub fn new(names: Vec<String>) -> Self {
        Self::with_offer(None, names)
    }

    pub(super) fn with_offer(offer: Option<u32>, names: Vec<String>) -> Self {
        Self(Arc::new(Active {
            offer,
            names,
            progress: Progress::default(),
            result: Mutex::new(None),
        }))
    }

    /// 首次绘制进度浮层和释放浮层时各记录一次，不带文件名。
    pub fn note_progress_window(&self, drawn: bool) {
        if let Some(id) = self.0.offer {
            super::file_stage(
                id,
                if drawn {
                    "progress_draw"
                } else {
                    "progress_drop"
                },
            );
        }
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
    pub(super) async fn run(&self, link: &Link, direction: Direction) -> Result<(), String> {
        for group in direction.groups() {
            if self.cancelled() {
                return Err("已取消".into());
            }
            let files = match &direction {
                Direction::Send(_, remote) => {
                    browse::upload(
                        link,
                        &PathBuf::from(group.0),
                        &group.1,
                        remote,
                        &self.0.progress,
                    )
                    .await
                }
                Direction::Receive(_, local) => {
                    browse::download(link, &group.0, &group.1, local, &self.0.progress).await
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
        let a = FileTransfer::new(vec!["x".into()]);
        let b = FileTransfer::new(vec!["x".into()]);
        let same = a.clone();
        assert_eq!(a, same);
        assert_ne!(a, b);
        same.0
            .progress
            .done
            .store(4, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(a.names(), ["x"]);
        assert_eq!(a.bytes(), (4, 0));
        assert_eq!(b.bytes(), (0, 0));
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
        let task = FileTransfer::new(vec!["a".into(), "b".into()]);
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
}
