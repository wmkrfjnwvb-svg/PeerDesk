//! VideoToolbox 回调可能早于提交返回，也可能在后续帧提交后才到。
//! 提交前登记，回调用 sourceFrameRefcon 填对应的格子，按提交顺序交 H.264 参考链。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

type Wake = Arc<dyn Fn() + Send + Sync>;
const MAX_PENDING: usize = 32;
// 重建会话后仍唯一，0 保留给还没提交的编码器。
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct Pending<T> {
    id: u64,
    pts_us: i64,
    submitted: Instant,
    result: Option<(T, Instant, Instant)>,
}

pub(super) struct Output<T> {
    pub id: u64,
    pub pts_us: i64,
    pub result: T,
    pub callback: Duration,
    pub package: Duration,
    pub queued: Duration,
}

struct Queue<T> {
    frames: VecDeque<Pending<T>>,
    wake: Option<Wake>,
}

impl<T> Queue<T> {
    fn ready(&self) -> bool {
        self.frames.front().is_some_and(|f| f.result.is_some())
    }

    fn wake_if_ready(&self) -> Option<Wake> {
        self.wake.clone().filter(|_| self.ready())
    }
}

pub(super) struct Completions<T> {
    queue: Mutex<Queue<T>>,
    ready: Condvar,
}

impl<T> Default for Completions<T> {
    fn default() -> Self {
        Self {
            queue: Mutex::new(Queue {
                frames: VecDeque::new(),
                wake: None,
            }),
            ready: Condvar::new(),
        }
    }
}

// 只通知编码线程重新检查队首。绝不持队列锁调用，也不让 Rust panic 越过 C 回调边界。
fn notify(wake: Option<Wake>) {
    if let Some(wake) = wake {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wake()));
    }
}

impl<T> Completions<T> {
    pub(super) fn set_wake(&self, wake: Option<Wake>) {
        let Ok(mut q) = self.queue.lock() else { return };
        let old = std::mem::replace(&mut q.wake, wake);
        // 回调先到、稍后才注册，也要补一次信号。
        let signal = q.wake_if_ready();
        drop(q);
        drop(old);
        self.ready.notify_one();
        notify(signal);
    }

    pub(super) fn register(&self, pts_us: i64) -> Result<u64, &'static str> {
        let mut q = self.queue.lock().map_err(|_| "硬编队列不可用")?;
        if q.frames.len() >= MAX_PENDING {
            return Err("硬编回调积压过多");
        }
        let id = NEXT_ID
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| "硬编提交号耗尽")?;
        q.frames.push_back(Pending {
            id,
            pts_us,
            submitted: Instant::now(),
            result: None,
        });
        Ok(id)
    }

    /// 仅提交本身失败时撤销本次登记，不能出队别的帧。
    pub(super) fn cancel(&self, id: u64) {
        if let Ok(mut q) = self.queue.lock() {
            q.frames.retain(|f| f.id != id);
        }
    }

    pub(super) fn finish(&self, id: u64, callback: Instant, result: T) {
        let Ok(mut q) = self.queue.lock() else { return };
        let Some(frame) = q.frames.iter_mut().find(|f| f.id == id) else {
            return;
        };
        if frame.result.is_some() {
            return;
        }
        frame.result = Some((result, callback, Instant::now()));
        let signal = q.wake.clone();
        drop(q);
        self.ready.notify_one();
        notify(signal);
    }

    /// 已注册异步通知时永不等硬件。未注册时保留原来的有界等待，poll 传零。
    pub(super) fn take(&self, wait: Duration) -> Result<Option<Output<T>>, &'static str> {
        let mut q = self.queue.lock().map_err(|_| "硬编队列不可用")?;
        if !wait.is_zero() && q.wake.is_none() && !q.ready() {
            (q, _) = self
                .ready
                .wait_timeout_while(q, wait, |q| q.wake.is_none() && !q.ready())
                .map_err(|_| "硬编等候失败")?;
        }
        if !q.ready() {
            return Ok(None);
        }
        let frame = q.frames.pop_front().ok_or("硬编队首缺失")?;
        let (result, callback, ready) = frame.result.ok_or("硬编结果缺失")?;
        let output = Output {
            id: frame.id,
            pts_us: frame.pts_us,
            result,
            callback: callback.saturating_duration_since(frame.submitted),
            package: ready.saturating_duration_since(callback),
            queued: ready.elapsed(),
        };
        // 容量为一的通知可能合并多次回调。若下一帧已经就绪，重新通知一次。
        let signal = q.wake_if_ready();
        drop(q);
        notify(signal);
        Ok(Some(output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;

    #[test]
    fn early_callback_preserves_id_pts_and_times() -> Result<(), &'static str> {
        let c = Completions::default();
        let start = Instant::now();
        let first = c.register(10_000)?;
        let callback = Instant::now();
        c.finish(first, callback, 7);
        let packaged = Instant::now();
        let (tx, rx) = sync_channel(1);
        c.set_wake(Some(Arc::new(move || {
            let _ = tx.try_send(());
        })));
        assert_eq!(rx.try_recv(), Ok(()));
        let frame = c.take(Duration::ZERO)?.ok_or("应立即取到")?;
        assert_eq!((frame.id, frame.pts_us, frame.result), (first, 10_000, 7));
        assert!(frame.callback <= callback.duration_since(start));
        assert!(frame.package <= packaged.duration_since(callback));
        assert!(frame.callback + frame.package + frame.queued <= start.elapsed());
        assert!(c.take(Duration::ZERO)?.is_none());
        Ok(())
    }

    #[test]
    fn coalesced_wakes_preserve_order_and_empty_frames() -> Result<(), &'static str> {
        let c = Completions::default();
        let (tx, rx) = sync_channel(1);
        c.set_wake(Some(Arc::new(move || {
            let _ = tx.try_send(());
        })));
        let a = c.register(10)?;
        let b = c.register(20)?;
        let d = c.register(30)?;
        c.finish(b, Instant::now(), Some(2));
        assert_eq!(rx.try_recv(), Ok(()));
        assert!(c.take(Duration::ZERO)?.is_none());
        c.finish(d, Instant::now(), Some(3));
        c.finish(a, Instant::now(), None);
        c.finish(a, Instant::now(), Some(99)); // 既收到同步丢帧，又收到回调
        for expected in [(a, None), (b, Some(2)), (d, Some(3))] {
            assert_eq!(rx.try_recv(), Ok(()));
            let frame = c.take(Duration::ZERO)?.ok_or("遗漏了回调")?;
            assert_eq!((frame.id, frame.result), expected);
        }
        c.finish(b, Instant::now(), Some(22));
        assert!(rx.try_recv().is_err());
        assert!(c.take(Duration::ZERO)?.is_none());
        Ok(())
    }

    #[test]
    fn wake_skips_wait_and_switching_back_keeps_late_output() -> Result<(), &'static str> {
        let c = Arc::new(Completions::default());
        let weak = Arc::downgrade(&c);
        let (tx, rx) = sync_channel(1);
        c.set_wake(Some(Arc::new(move || {
            let unlocked = weak.upgrade().is_some_and(|c| c.queue.try_lock().is_ok());
            let _ = tx.try_send(unlocked);
        })));
        let id = c.register(1)?;
        let before = Instant::now();
        assert!(c.take(Duration::from_secs(2))?.is_none());
        assert!(before.elapsed() < Duration::from_secs(1));
        let callback = Arc::clone(&c);
        std::thread::spawn(move || callback.finish(id, Instant::now(), 10))
            .join()
            .map_err(|_| "回调线程异常")?;
        assert_eq!(rx.try_recv(), Ok(true));
        c.set_wake(None);
        assert_eq!(c.take(Duration::ZERO)?.map(|f| f.id), Some(id));
        let id = c.register(2)?;
        let timeout = Duration::from_millis(20);
        let before = Instant::now();
        assert!(c.take(timeout)?.is_none());
        assert!(before.elapsed() >= timeout);
        c.finish(id, Instant::now(), 20);
        assert!(rx.try_recv().is_err());
        assert_eq!(c.take(Duration::ZERO)?.map(|f| f.id), Some(id));
        Ok(())
    }

    #[test]
    fn stale_or_rejected_submits_cannot_evict_frames() -> Result<(), &'static str> {
        let old = Completions::<u8>::default();
        let stale = old.register(1)?;
        let c = Completions::default();
        let a = c.register(1)?;
        assert_ne!(a, stale);
        let failed = c.register(2)?;
        c.cancel(failed);
        c.finish(stale, Instant::now(), 100);
        c.finish(failed, Instant::now(), 99);
        assert!(c.take(Duration::ZERO)?.is_none());
        for _ in 1..MAX_PENDING {
            c.register(3)?;
        }
        assert!(c.register(4).is_err());
        c.finish(a, Instant::now(), 1);
        assert_eq!(
            c.take(Duration::ZERO)?.map(|f| (f.id, f.result)),
            Some((a, 1))
        );
        assert!(c.register(4).is_ok());
        Ok(())
    }

    #[test]
    fn concurrent_callbacks_cannot_lose_a_wake_or_swap_frames() -> Result<(), &'static str> {
        let c = Completions::default();
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    let (tx, rx) = sync_channel::<Vec<(u64, i64)>>(1);
                    let queue = &c;
                    scope.spawn(move || {
                        for batch in rx {
                            for (id, pts) in batch.into_iter().rev() {
                                queue.finish(id, Instant::now(), pts);
                                queue.finish(id, Instant::now(), -1);
                            }
                        }
                    });
                    tx
                })
                .collect();

            for batch in 0..32 {
                c.set_wake(None);
                let mut expected = Vec::new();
                for index in 0..MAX_PENDING {
                    let pts = i64::try_from(batch * MAX_PENDING + index).map_err(|_| "PTS")?;
                    expected.push((c.register(pts)?, pts));
                }
                let chunk = expected.len().div_ceil(workers.len());
                for (worker, jobs) in workers.iter().zip(expected.chunks(chunk)) {
                    worker.send(jobs.to_vec()).map_err(|_| "回调线程退出")?;
                }
                // 刻意让通知注册与四个乱序回调线程竞争，每次只消费一个完成项。
                let (tx, rx) = sync_channel(1);
                c.set_wake(Some(Arc::new(move || {
                    let _ = tx.try_send(());
                })));
                for (id, pts) in expected {
                    loop {
                        rx.recv_timeout(Duration::from_secs(2))
                            .map_err(|_| "丢失唤醒")?;
                        if let Some(out) = c.take(Duration::ZERO)? {
                            assert_eq!((out.id, out.pts_us, out.result), (id, pts, pts));
                            break;
                        }
                    }
                }
                assert!(c.take(Duration::ZERO)?.is_none());
            }
            Ok(())
        })
    }
}
