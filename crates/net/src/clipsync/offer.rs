//! 一个不可变的文件清单世代。系统可能为同一次粘贴反复索取格式，所有条目共用一次下载。
use super::file_stage;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

type Files = Result<Vec<PathBuf>, String>;

/// 允许慢链路长时间传输，只有连续两分钟没收到文件数据才停止等待。
const IDLE: Duration = Duration::from_secs(120);

#[derive(Debug)]
pub(crate) struct Activity {
    id: u32,
    first_data: Once,
    start: Instant,
    last_ms: AtomicU64,
    expired: AtomicBool,
}

impl Activity {
    fn new(id: u32, start: Instant) -> Self {
        Self {
            id,
            first_data: Once::new(),
            start,
            last_ms: AtomicU64::new(0),
            expired: AtomicBool::new(false),
        }
    }

    // 仅在接收端成功处理非空 Data 后调用。一次复制可有多个文件流。
    pub(crate) fn progress(&self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.start);
        self.last_ms.store(
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
        self.first_data
            .call_once(|| file_stage(self.id, "first_data"));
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

// 文件管理与剪贴板复用文件连接，分别使用不同的流。按本地随机暂存目录关联，不传额外的网络心跳。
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

#[derive(Debug, Default)]
enum Phase {
    #[default]
    New,
    Publishing(std::thread::ThreadId),
    Ready,
    Withdrawn,
}

#[derive(Debug, Default)]
struct Generation(Mutex<Phase>);

impl Generation {
    fn phase(&self) -> std::sync::MutexGuard<'_, Phase> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug)]
pub(super) struct Pull {
    pub id: u32,
    pub activity: Arc<Activity>,
    generation: Arc<Generation>,
    pub reply: std::sync::mpsc::SyncSender<Files>,
}

impl Pull {
    pub(super) fn active(&self) -> bool {
        matches!(*self.generation.phase(), Phase::Ready)
    }
}

#[cfg(test)]
impl Pull {
    pub(super) fn for_test(id: u32, expired: bool) -> (Self, std::sync::mpsc::Receiver<Files>) {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        let activity = Arc::new(Activity::new(id, Instant::now()));
        activity.expired.store(expired, Ordering::Relaxed);
        (
            Self {
                id,
                activity,
                generation: Arc::new(Generation(Mutex::new(Phase::Ready))),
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
    generation: Arc<Generation>,
    cache: Arc<OnceLock<Files>>,
    // 平台会缓存 FileOffer。反向只保留弱引用，避免延长系统句柄、会话及凭据的生存期。
    access: Option<(std::sync::Weak<dyn super::SystemClipboard>, Option<u64>)>,
}

impl FileOffer {
    pub(super) fn new(id: u32, count: u16, requests: mpsc::Sender<Pull>) -> Self {
        Self {
            id,
            count: usize::from(count),
            requests,
            generation: Arc::default(),
            cache: Arc::default(),
            access: None,
        }
    }

    pub(super) fn bind(mut self, board: &Arc<dyn super::SystemClipboard>) -> Self {
        self.access = Some((Arc::downgrade(board), board.access_epoch()));
        self
    }

    /// 顶层条目数，文件夹也算一项。
    #[must_use]
    pub const fn count(&self) -> usize {
        self.count
    }

    // 登记过程中，同线程同步索取会死锁。其他线程可能已经收到系统通知并立即粘贴，
    // 可以提交请求，但会话要在登记成功后才处理该请求。线程号不跨越会话或世代。
    pub(super) fn publish(
        &self,
        register: impl FnOnce(Self) -> Result<u64, String>,
    ) -> Result<u64, String> {
        *self.generation.phase() = Phase::Publishing(std::thread::current().id());
        let result = register(self.clone());
        // 必须在原生调用返回的线程上提交。等待异步任务恢复时，这个线程可能已被
        // 线程池复用来执行用户的第一次粘贴，不能继续把它视为重入的格式查询。
        *self.generation.phase() = if result.is_ok() {
            Phase::Ready
        } else {
            Phase::Withdrawn
        };
        result
    }

    pub(super) fn revoke(&self) {
        *self.generation.phase() = Phase::Withdrawn;
    }

    /// 系统提供器仍属于本会话、本代清单，并且不处于登记的同步回调内。
    #[must_use]
    pub fn current(&self) -> bool {
        if let Some((board, epoch)) = &self.access {
            if epoch.is_none() || board.upgrade().and_then(|c| c.access_epoch()) != *epoch {
                return false;
            }
        }
        if self.requests.is_closed() {
            return false;
        }
        match *self.generation.phase() {
            Phase::Ready => true,
            Phase::Publishing(thread) => thread != std::thread::current().id(),
            Phase::New | Phase::Withdrawn => false,
        }
    }

    /// 系统实际请求文件数据时调用。同一批各项并发请求只取一次，失败后重新复制才能重试。
    pub fn fetch(&self) -> Files {
        let valid = || {
            self.current()
                .then_some(())
                .ok_or_else(|| "文件复制已失效，请重新复制".to_owned())
        };
        valid()?;
        let files = self.cache.get_or_init(|| self.receive()).clone();
        valid()?;
        files
    }

    fn receive(&self) -> Files {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        // 未命中缓存时系统提供器首次取数。Windows 的格式预读也会走到这里。
        file_stage(self.id, "provider_read");
        let activity = Arc::new(Activity::new(self.id, Instant::now()));
        self.requests
            .try_send(Pull {
                id: self.id,
                generation: self.generation.clone(),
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
        assert!(offer.fetch().is_err());
        offer.publish(|_| Ok(1)).unwrap();
        assert!(rx.try_recv().is_err());
        let worker = std::thread::spawn(move || {
            let pull = rx.blocking_recv().unwrap();
            assert_eq!(pull.id, 7);
            pull.reply.send(Ok(vec!["a".into(), "b".into()])).unwrap();
            rx
        });
        let first = offer.fetch().unwrap();
        let mut rx = worker.join().unwrap();
        assert_eq!(offer.clone().fetch().unwrap(), first);
        offer.revoke();
        assert!(offer.fetch().is_err());
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn repeated_requests_never_restart_cancelled_or_incomplete_transfers() {
        for answer in [Err("取消".to_owned()), Ok(vec![PathBuf::from("a")])] {
            let (tx, mut rx) = mpsc::channel(2);
            let offer = FileOffer::new(1, 2, tx);
            offer.publish(|_| Ok(1)).unwrap();
            let mut readers = Vec::new();
            for _ in 0..4 {
                let reader = offer.clone();
                readers.push(std::thread::spawn(move || reader.fetch()));
            }
            let first = rx.blocking_recv().unwrap();
            first.reply.send(answer).unwrap();
            for t in readers {
                assert!(t.join().unwrap().is_err());
            }
            assert!(rx.try_recv().is_err());
            assert!(offer.fetch().is_err());
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn synchronous_probe_cannot_fetch_but_immediate_paste_waits_for_publish_commit() {
        let (tx, mut rx) = mpsc::channel(1);
        let offer = FileOffer::new(1, 1, tx);
        let mut queued = None;
        offer
            .publish(|native| {
                assert!(native.fetch().is_err());
                assert!(rx.try_recv().is_err());
                let worker = std::thread::spawn(move || native.fetch());
                let request = rx.blocking_recv().unwrap();
                assert!(!request.active());
                queued = Some((request, worker));
                Ok(1)
            })
            .unwrap();
        let (request, worker) = queued.unwrap();
        assert!(request.active());
        request.reply.send(Ok(vec!["one".into()])).unwrap();
        assert_eq!(worker.join().unwrap().unwrap(), [PathBuf::from("one")]);
        offer.revoke();
        assert!(!request.active());
    }

    #[test]
    fn publish_ends_before_the_same_worker_can_be_reused_for_paste() {
        for ok in [true, false] {
            let (tx, mut rx) = mpsc::channel(1);
            let offer = FileOffer::new(8, 1, tx);
            let result = offer.publish(|native| {
                assert!(!native.current());
                if ok {
                    Ok(1)
                } else {
                    Err("拒绝登记".into())
                }
            });
            assert_eq!(result.is_ok(), ok);
            assert_eq!(offer.current(), ok);
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn replacing_during_download_does_not_publish_the_old_result() {
        let (tx, mut rx) = mpsc::channel(1);
        let offer = FileOffer::new(1, 1, tx);
        offer.publish(|_| Ok(1)).unwrap();
        let consumer = offer.clone();
        let worker = std::thread::spawn(move || consumer.fetch());
        let pull = rx.blocking_recv().unwrap();
        offer.revoke();
        pull.reply.send(Ok(vec!["old".into()])).unwrap();
        assert!(worker.join().unwrap().is_err());
        let next = FileOffer::new(1, 1, offer.requests.clone());
        next.publish(|_| Ok(2)).unwrap();
        drop(rx);
        assert!(!next.current());
        assert!(next.fetch().is_err());
    }
}

#[cfg(test)]
mod slow_link {
    use super::*;

    #[test]
    fn continuous_progress_keeps_the_observed_232_second_paste_alive() {
        let start = Instant::now();
        let timer = Activity::new(1, start);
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
        let timer = Activity::new(1, start);
        let (_tx, rx) = std::sync::mpsc::sync_channel(1);
        assert!(timer.wait(&rx).is_err());
        assert!(timer.expired());
    }

    #[test]
    fn only_the_requested_destination_can_extend_a_paste() {
        let timer = Arc::new(Activity::new(1, Instant::now()));
        let dest = PathBuf::from("paste-watch-test");
        let watch = Destination::register(&dest, &timer);
        assert!(destination_activity(&dest.join("different")).is_none());
        assert!(Arc::ptr_eq(&destination_activity(&dest).unwrap(), &timer));
        drop(watch);
        assert!(destination_activity(&dest).is_none());
    }
}
