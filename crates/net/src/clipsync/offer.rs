//! 一个不可变的文件清单世代。系统可能为同一次粘贴反复索取格式，所有条目共用一次下载。
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::mpsc;

type Files = Result<Vec<PathBuf>, String>;

#[derive(Debug)]
pub(super) struct Pull {
    pub id: u32,
    pub reply: std::sync::mpsc::SyncSender<Files>,
}

/// 交给本机系统的虚拟文件。注册格式和查询条目数量都不读源文件。
#[derive(Debug, Clone)]
pub struct FileOffer {
    id: u32,
    count: usize,
    requests: mpsc::Sender<Pull>,
    cache: Arc<Mutex<Option<Vec<PathBuf>>>>,
}

impl FileOffer {
    pub(super) fn new(id: u32, count: u16, requests: mpsc::Sender<Pull>) -> Self {
        Self {
            id,
            count: usize::from(count),
            requests,
            cache: Arc::default(),
        }
    }

    /// 顶层条目数，文件夹也算一项。
    #[must_use]
    pub const fn count(&self) -> usize {
        self.count
    }

    /// 在系统提供器线程处理真实的文件读取。拒绝在 UI 线程和 QUIC 运行时中轮询。
    pub fn fetch(&self) -> Files {
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(paths) = cache.as_ref() {
            return Ok(paths.clone());
        }
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.requests
            .try_send(Pull { id: self.id, reply })
            .map_err(|_| "文件复制已失效，请重新复制".to_owned())?;
        let files = answer
            .recv_timeout(Duration::from_secs(120))
            .map_err(|_| "文件粘贴中断，请重新复制".to_owned())??;
        if files.len() != self.count {
            return Err("粘贴文件数量与清单不符".into());
        }
        *cache = Some(files.clone());
        Ok(files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registering_and_enumerating_files_never_fetches_content() {
        let (tx, mut rx) = mpsc::channel(1);
        let offer = FileOffer::new(7, 2, tx);
        assert_eq!(offer.count(), 2);
        assert!(rx.try_recv().is_err());
        let worker = std::thread::spawn(move || {
            let pull = rx.blocking_recv().unwrap();
            assert_eq!(pull.id, 7);
            pull.reply.send(Ok(vec!["a".into(), "b".into()])).unwrap();
        });
        let first = offer.fetch().unwrap();
        worker.join().unwrap();
        assert_eq!(offer.clone().fetch().unwrap(), first);
    }
    #[test]
    fn cancelled_incomplete_and_disconnected_offers_are_not_cached() {
        let (tx, mut rx) = mpsc::channel(1);
        let offer = FileOffer::new(1, 2, tx);
        let worker = std::thread::spawn(move || {
            for response in [Err("取消".into()), Ok(vec!["a".into()])] {
                rx.blocking_recv().unwrap().reply.send(response).unwrap();
            }
        });
        assert!(offer.fetch().is_err());
        assert!(offer.fetch().is_err());
        worker.join().unwrap();
        assert!(offer.fetch().is_err());
    }
}
