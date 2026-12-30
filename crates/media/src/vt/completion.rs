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
    /// 封装完且已到队首之后，直到编码线程取走。仍可能含提交调用或网络准入。
    pub head_wait: Duration,
}

impl<T> Output<T> {
    pub(super) fn order_wait(&self) -> Duration {
        self.queued.saturating_sub(self.head_wait)
    }
}

struct Queue<T> {
    frames: VecDeque<Pending<T>>,
    wake: Option<Wake>,
    /// 上一次队首出队或撤销的时刻。空队列重新登记时，封装一定更晚。
    released_at: Instant,
}

impl<T> Queue<T> {
    fn ready(&self) -> bool {
        self.frames.front().is_some_and(|f| f.result.is_some())
    }

    fn wake_if_ready(&self) -> Option<Wake> {
        self.wake.clone().filter(|_| self.ready())
    }

    // 只有撤销队首且下一个已经封装好时才需补通知。
    fn cancel(&mut self, id: u64, now: Instant) -> bool {
        let head = self.frames.front().is_some_and(|frame| frame.id == id);
        if head {
            self.released_at = now;
        }
        self.frames.retain(|f| f.id != id);
        head && self.ready()
    }

    fn pop(&mut self, now: Instant) -> Result<Output<T>, &'static str> {
        let frame = self.frames.pop_front().ok_or("硬编队首缺失")?;
        let (result, callback, ready) = frame.result.ok_or("硬编结果缺失")?;
        // 两帧共享一个交接时刻，乱序回调不能把等前序的时间记到队首。
        let head_ready = ready.max(self.released_at);
        self.released_at = now;
        Ok(Output {
            id: frame.id,
            pts_us: frame.pts_us,
            result,
            callback: callback.saturating_duration_since(frame.submitted),
            package: ready.saturating_duration_since(callback),
            queued: now.saturating_duration_since(ready),
            head_wait: now.saturating_duration_since(head_ready),
        })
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
                released_at: Instant::now(),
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
            if !q.cancel(id, Instant::now()) {
                return;
            }
            let signal = q.wake.clone();
            drop(q);
            self.ready.notify_one();
            notify(signal);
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
        // 迟到回调的会话通知只能消费一次。后序先到时队首仍不可取，
        // 留到真正可以按序取走时再通知，避免错用这一张票。
        if q.frames.front().is_none_or(|f| f.id != id) {
            return;
        }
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
        let output = q.pop(Instant::now())?;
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
        assert_eq!(frame.head_wait, frame.queued);
        assert_eq!(frame.order_wait(), Duration::ZERO);
        assert!(c.take(Duration::ZERO)?.is_none());
        Ok(())
    }

    #[test]
    fn ready_output_waits_for_its_turn_then_for_pickup() -> Result<(), &'static str> {
        let c = Completions::default();
        let a = c.register(10)?;
        let b = c.register(20)?;
        let rejected = c.register(30)?;
        c.finish(b, Instant::now(), 2);
        c.finish(a, Instant::now(), 1);
        // 用同一单调时钟推进出队时刻，不依赖线程调度或真实睡眠。
        let mut q = c.queue.lock().map_err(|_| "队列")?;
        let first = Instant::now() + Duration::from_millis(7);
        assert_eq!(q.pop(first)?.id, a);
        assert!(!q.cancel(rejected, first + Duration::from_millis(1)));
        let frame = q.pop(first + Duration::from_millis(3))?;
        assert_eq!((frame.id, frame.result), (b, 2));
        assert!(frame.order_wait() >= Duration::from_millis(7));
        assert_eq!(frame.head_wait, Duration::from_millis(3));
        assert_eq!(frame.queued, frame.order_wait() + frame.head_wait);
        Ok(())
    }

    #[test]
    fn cancelling_the_head_releases_an_already_packaged_output() -> Result<(), &'static str> {
        let c = Completions::default();
        let rejected = c.register(10)?;
        let b = c.register(20)?;
        c.finish(b, Instant::now(), 2);
        let mut q = c.queue.lock().map_err(|_| "队列")?;
        let released = Instant::now() + Duration::from_millis(5);
        assert!(q.cancel(rejected, released));
        let frame = q.pop(released + Duration::from_millis(2))?;
        assert_eq!(frame.id, b);
        assert!(frame.order_wait() >= Duration::from_millis(5));
        assert_eq!(frame.head_wait, Duration::from_millis(2));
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
        assert!(rx.try_recv().is_err(), "后序不能消费队首的唤醒");
        assert!(c.take(Duration::ZERO)?.is_none());
        c.finish(d, Instant::now(), Some(3));
        assert!(rx.try_recv().is_err());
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
    fn cancelling_the_head_wakes_a_finished_successor() -> Result<(), &'static str> {
        let c = Completions::default();
        let (tx, rx) = sync_channel(1);
        c.set_wake(Some(Arc::new(move || {
            let _ = tx.try_send(());
        })));
        let first = c.register(10)?;
        let second = c.register(20)?;
        c.finish(second, Instant::now(), 2);
        assert!(rx.try_recv().is_err());
        c.cancel(first);
        assert_eq!(rx.try_recv(), Ok(()));
        assert_eq!(c.take(Duration::ZERO)?.map(|f| f.result), Some(2));
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn late_wake_rearms_for_the_next_ready_head() -> Result<(), &'static str> {
        let c = Completions::default();
        let (tx, rx) = sync_channel(1);
        let pressure = crate::CapturePressure::new(move || {
            let _ = tx.try_send(());
        });
        c.set_wake(Some(pressure.notifier()));
        let first = c.register(10)?;
        let next = c.register(20)?;
        pressure.watch_late_output();
        c.finish(next, Instant::now(), 2);
        assert!(!pressure.output_ready());
        assert!(rx.try_recv().is_err());
        c.finish(first, Instant::now(), 1);
        for expected in [first, next] {
            assert_eq!(rx.try_recv(), Ok(()));
            assert!(pressure.output_ready());
            // 准入通过后才能消费提示。take 在已有下一幅成品时补发一次。
            pressure.set_newer(false);
            assert_eq!(
                c.take(Duration::ZERO)?.map(|frame| frame.id),
                Some(expected)
            );
            pressure.watch_late_output();
        }
        assert!(!pressure.output_ready());
        assert!(rx.try_recv().is_err());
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
