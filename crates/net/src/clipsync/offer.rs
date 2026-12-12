//! 一个不可变的文件清单世代。系统可能为同一次粘贴反复索取格式，所有条目共用一次下载。
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

type Files = Result<Vec<PathBuf>, String>;
type Attempt = Arc<OnceLock<Files>>;

/// 允许慢链路长时间传输，只有连续两分钟没收到文件数据才停止等待。
const IDLE: Duration = Duration::from_secs(120);

#[derive(Debug)]
pub(crate) struct Activity {
    start: Instant,
    last_ms: AtomicU64,
    expired: AtomicBool,
}

impl Activity {
    fn new(start: Instant) -> Self {
        Self {
            start,
            last_ms: AtomicU64::new(0),
            expired: AtomicBool::new(false),
        }
    }

    pub(crate) fn progress(&self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.start);
        self.last_ms.store(
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    fn remaining(&self, now: Instant) -> Duration {
        let last = Duration::from_millis(self.last_ms.load(Ordering::Relaxed));
        IDLE.saturating_sub(
            now.saturating_duration_since(self.start)
                .saturating_sub(last),
        )
    }

    pub(super) fn expired(&self) -> bool {
        self.expired.load(Ordering::Relaxed)
    }

    fn wait(&self, answer: &std::sync::mpsc::Receiver<Files>) -> Files {
        use std::sync::mpsc::RecvTimeoutError;
        loop {
            match answer.recv_timeout(self.remaining(Instant::now())) {
                Ok(files) => return files,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("文件粘贴中断，请重新复制".into())
                }
                Err(RecvTimeoutError::Timeout) if self.remaining(Instant::now()).is_zero() => {
                    self.expired.store(true, Ordering::Relaxed);
                    return Err("文件粘贴长时间没有进度，请重新复制".into());
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

// 文件管理与剪贴板是独立会话。按本地随机暂存目录关联，不传额外的网络心跳。
// 仅注册和打开文件流时查表。写盘时使用自己的计时器，不拿全局锁。
static ACTIVE: Mutex<BTreeMap<PathBuf, Arc<Activity>>> = Mutex::new(BTreeMap::new());

pub(crate) fn destination_activity(dir: &Path) -> Option<Arc<Activity>> {
    ACTIVE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(dir)
        .cloned()
}

pub(super) struct Destination(PathBuf);

impl Destination {
    pub(super) fn register(dir: &Path, activity: &Arc<Activity>) -> Self {
        ACTIVE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(dir.to_owned(), Arc::clone(activity));
        Self(dir.to_owned())
    }
}

impl Drop for Destination {
    fn drop(&mut self) {
        ACTIVE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

#[derive(Debug)]
pub(super) struct Pull {
    pub id: u32,
    pub activity: Arc<Activity>,
    pub reply: std::sync::mpsc::SyncSender<Files>,
}

#[cfg(test)]
impl Pull {
    pub(super) fn for_test(id: u32, expired: bool) -> (Self, std::sync::mpsc::Receiver<Files>) {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        let activity = Arc::new(Activity::new(Instant::now()));
        activity.expired.store(expired, Ordering::Relaxed);
        (
            Self {
                id,
                activity,
                reply,
            },
            answer,
        )
    }
}

/// 交给本机系统的虚拟文件。注册格式和查询条目数量都不读源文件。
#[derive(Debug, Clone)]
pub struct FileOffer {
    id: u32,
    count: usize,
    requests: mpsc::Sender<Pull>,
    attempt: Arc<Mutex<Attempt>>,
}

impl FileOffer {
    pub(super) fn new(id: u32, count: u16, requests: mpsc::Sender<Pull>) -> Self {
        Self {
            id,
            count: usize::from(count),
            requests,
            attempt: Arc::default(),
        }
    }

    /// 顶层条目数，文件夹也算一项。
    #[must_use]
    pub const fn count(&self) -> usize {
        self.count
    }

    /// 在系统提供器线程处理真实的文件读取。拒绝在 UI 线程和 QUIC 运行时中轮询。
    pub fn fetch(&self) -> Files {
        // 只在加入或切换轮次时锁本清单。等待结果期间不持锁，同轮的格式请求
        // 共享成功或失败。失败之后新来的系统读取才可重试，旧等待者不会重新拉取。
        let attempt = {
            let mut current = self.attempt.lock().unwrap_or_else(PoisonError::into_inner);
            if matches!(current.get(), Some(Err(_))) {
                *current = Attempt::default();
            }
            Arc::clone(&current)
        };
        attempt.get_or_init(|| self.pull()).clone()
    }

    fn pull(&self) -> Files {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        let activity = Arc::new(Activity::new(Instant::now()));
        self.requests
            .try_send(Pull {
                id: self.id,
                reply,
                activity: Arc::clone(&activity),
            })
            .map_err(|_| "文件复制已失效，请重新复制".to_owned())?;
        let files = activity.wait(&answer)?;
        if files.len() != self.count {
            return Err("粘贴文件数量与清单不符".into());
        }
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
    fn concurrent_format_readers_share_one_failure_and_only_a_new_read_retries() {
        for failure in [Some("已取消"), Some("写入失败"), Some("等待超时"), None] {
            let (tx, mut rx) = mpsc::channel(1);
            let offer = FileOffer::new(7, 2, tx);
            let read = || {
                let o = offer.clone();
                std::thread::spawn(move || o.fetch())
            };
            let first = read();
            let pull = rx.blocking_recv().unwrap();
            let second = read();
            // 同一轮有清单和两个读取者三个持有者，确认两人都已加入才结束本次读取。
            let start = Instant::now();
            while Arc::strong_count(&*offer.attempt.lock().unwrap()) < 3 {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "第二个读取者未加入"
                );
                std::thread::yield_now();
            }
            match failure {
                Some(error) => pull.reply.send(Err(error.into())).unwrap(),
                None => drop(pull),
            }
            let expected = Err(failure.unwrap_or("文件粘贴中断，请重新复制").to_owned());
            assert_eq!(first.join().unwrap(), expected);
            assert_eq!(second.join().unwrap(), expected);
            assert!(rx.try_recv().is_err(), "排队中的读取者不应偷偷重传");

            // 后续明确读取可以发起一轮新请求。已成功的整批文件继续复用。
            let retry = read();
            let files = vec![PathBuf::from("a"), PathBuf::from("b")];
            rx.blocking_recv()
                .unwrap()
                .reply
                .send(Ok(files.clone()))
                .unwrap();
            assert_eq!(retry.join().unwrap().unwrap(), files);
            assert_eq!(offer.fetch().unwrap(), files);
            assert!(rx.try_recv().is_err());
        }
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

#[cfg(test)]
mod slow_link {
    use super::*;

    #[test]
    fn continuous_progress_keeps_the_observed_232_second_paste_alive() {
        let start = Instant::now();
        let timer = Activity::new(start);
        let at = |secs| start + Duration::from_secs(secs);
        for second in 1..=232 {
            assert!(
                !timer.remaining(at(second)).is_zero(),
                "stopped at {second}s"
            );
            timer.progress(at(second));
        }
        assert_eq!(timer.remaining(at(351)), Duration::from_secs(1));
        assert!(timer.remaining(at(352)).is_zero());
    }

    #[test]
    fn stalled_provider_notifies_the_transfer_to_cancel() {
        let start = Instant::now() - IDLE;
        let timer = Activity::new(start);
        let (_tx, rx) = std::sync::mpsc::sync_channel(1);
        assert!(timer.wait(&rx).is_err());
        assert!(timer.expired());
    }

    #[test]
    fn only_the_requested_destination_can_extend_a_paste() {
        let timer = Arc::new(Activity::new(Instant::now()));
        let dest = PathBuf::from("paste-watch-test");
        let watch = Destination::register(&dest, &timer);
        assert!(destination_activity(&dest.join("different")).is_none());
        assert!(Arc::ptr_eq(&destination_activity(&dest).unwrap(), &timer));
        drop(watch);
        assert!(destination_activity(&dest).is_none());
    }
}
