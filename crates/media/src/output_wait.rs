//! 只有独立的编码线程可以在此等待。采集和编码回调都只置位并通知。
//! 正常的 20 ms 窗口结束后，若下一幅画面已经到了就让出线程；
//! 否则仍可直接交付迟到的编码回调，省掉等待会话下一次取帧的时间。
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const NORMAL: Duration = Duration::from_millis(20);
const LIMIT: Duration = Duration::from_micros(33_333);

#[derive(Default, Debug)]
struct State {
    ready: bool,
    newer: bool,
    late: bool,
}

/// 编码专用线程和会话之间只共享唤醒状态，不持有像素或者网络对象。
#[derive(Default, Clone)]
pub struct CapturePressure(
    Arc<(Mutex<State>, Condvar)>,
    Option<Arc<dyn Fn() + Send + Sync>>,
);

impl std::fmt::Debug for CapturePressure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CapturePressure").field(&self.0).finish()
    }
}

impl CapturePressure {
    pub(crate) fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Arc::default(), Some(Arc::new(wake)))
    }

    /// 会话已收到编码任务结束，硬件仍有在途结果。若回调赶在登记前到达，
    /// 在这里补发一次重查通知；否则由下次回调发送。两条路径都不持锁唤醒会话。
    pub fn watch_late_output(&self) {
        let (lock, _) = self.0.as_ref();
        let Ok(mut state) = lock.lock() else {
            return;
        };
        if !state.ready {
            state.late = true;
            return;
        }
        state.late = false;
        drop(state);
        if let Some(wake) = &self.1 {
            wake();
        }
    }

    /// 唤醒可能早于网络或帧率准入。重查只读提示，直到派发才由 set_newer(false)
    /// 清除；真正取帧仍由编码线程按提交号核对。
    #[must_use]
    pub fn output_ready(&self) -> bool {
        let (lock, _) = self.0.as_ref();
        lock.lock().is_ok_and(|state| state.ready)
    }

    /// 会话线程在派发新任务前清零。若该任务尚未结束时又收到新画面，则置位。
    pub fn set_newer(&self, newer: bool) {
        let (lock, wake) = self.0.as_ref();
        if let Ok(mut state) = lock.lock() {
            state.newer = newer;
            if newer {
                wake.notify_one();
            } else {
                // 新任务会主动取一次队首，不能把上轮的信号留给它。
                state.late = false;
                state.ready = false;
            }
        }
    }

    pub(crate) fn notifier(&self) -> Arc<dyn Fn() + Send + Sync> {
        let shared = Arc::clone(&self.0);
        let on_late = self.1.clone();
        Arc::new(move || {
            let (lock, wake) = shared.as_ref();
            if let Ok(mut state) = lock.lock() {
                state.ready = true;
                let late = std::mem::take(&mut state.late);
                drop(state);
                wake.notify_one();
                if late {
                    if let Some(notify) = &on_late {
                        notify();
                    }
                }
            }
        })
    }

    pub(crate) fn wait<T>(
        &self,
        backlog: bool,
        poll: impl FnMut() -> Result<Option<T>, String>,
    ) -> Result<Option<T>, String> {
        self.until(Instant::now(), backlog, poll)
    }

    fn until<T>(
        &self,
        start: Instant,
        backlog: bool,
        mut poll: impl FnMut() -> Result<Option<T>, String>,
    ) -> Result<Option<T>, String> {
        let (lock, wake) = self.0.as_ref();
        loop {
            // 不持有锁调用 poll。poll 可能联动通知下一笔已经完成的提交。
            let mut state = lock.lock().map_err(|_| "编码等待锁不可用")?;
            let expired = loop {
                let window = if backlog || state.newer {
                    NORMAL
                } else {
                    LIMIT
                };
                let left = window.saturating_sub(start.elapsed());
                if state.ready || left.is_zero() {
                    state.ready = false;
                    break left.is_zero();
                }
                (state, _) = wake.wait_timeout(state, left).map_err(|_| "编码等待失败")?;
            };
            drop(state);
            // 即使发生超时也检查一次队首，覆盖先入队、稍后才唤醒的竞态。
            let frame = poll()?;
            if frame.is_some() || expired {
                return Ok(frame);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_on_either_side_of_worker_return_wakes_the_session_once() {
        let (tx, rx) = std::sync::mpsc::channel();
        let gate = CapturePressure::new(move || {
            let _ = tx.send(());
        });
        let callback = gate.notifier();
        for early in [true, false] {
            gate.set_newer(false);
            assert!(!gate.output_ready());
            if early {
                callback();
            }
            gate.watch_late_output();
            callback();
            callback();
            assert_eq!(rx.try_recv(), Ok(()));
            assert!(rx.try_recv().is_err());
            assert!(gate.output_ready());
            assert!(gate.output_ready(), "重查不消费提示");
        }
        gate.set_newer(false);
        gate.watch_late_output();
        gate.set_newer(false);
        callback();
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn early_and_coalesced_signals_recheck_the_actual_output() {
        let gate = CapturePressure::default();
        let signal = gate.notifier();
        signal();
        signal();
        let mut calls = 0;
        let result = gate.wait(false, || {
            calls += 1;
            if calls == 1 {
                signal();
                return Ok(None);
            }
            Ok(Some(42))
        });
        assert_eq!(result, Ok(Some(42)));
        assert_eq!(calls, 2);
    }

    #[test]
    fn idle_may_take_late_callback_but_never_blocks_the_next_capture() {
        let gate = CapturePressure::default();
        let signal = gate.notifier();
        let after_normal = Instant::now() - NORMAL;
        let mut calls = 0;
        signal();
        assert_eq!(
            gate.until(after_normal, false, || {
                calls += 1;
                if calls == 1 {
                    gate.set_newer(true);
                    return Ok(None);
                }
                Ok(Some(7))
            }),
            Ok(Some(7))
        );
        for backlog in [false, true] {
            gate.set_newer(!backlog);
            signal();
            let mut polls = 0;
            assert_eq!(
                gate.until(after_normal, backlog, || {
                    polls += 1;
                    Ok(None::<u8>)
                }),
                Ok(None)
            );
            assert_eq!(polls, 1);
        }
    }

    #[test]
    fn timeout_does_not_consume_late_frame_and_errors_propagate() {
        let gate = CapturePressure::default();
        let deadline = Instant::now() - LIMIT;
        assert_eq!(gate.until(deadline, false, || Ok(None::<u8>)), Ok(None));
        gate.notifier()();
        assert_eq!(gate.wait(true, || Ok(Some(8))), Ok(Some(8)));
        gate.notifier()();
        assert_eq!(
            gate.wait(false, || Err::<Option<u8>, _>("failed".into())),
            Err("failed".into())
        );
    }
}
