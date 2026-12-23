//! ScreenCaptureKit 已限帧的回调只存最新的一份。尺寸变化和退出也能打断静止等待。
//! 用同一把锁记录事件和检查等待条件，通知先于等待也不会丢失。

use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

struct State<T> {
    latest: Option<T>,
    stopped: Option<String>,
    interrupted: bool,
}

pub(crate) struct Inbox<T> {
    state: Mutex<State<T>>,
    wake: Condvar,
}

impl<T> Inbox<T> {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(State {
                latest: None,
                stopped: None,
                interrupted: false,
            }),
            wake: Condvar::new(),
        }
    }

    pub(crate) fn post(&self, sample: T) {
        let previous = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .latest
            .replace(sample);
        self.wake.notify_one();
        // CMSampleBuffer 的最后一次 release 可能归还显存，不让采集线程等它。
        drop(previous);
    }

    pub(crate) fn stop(&self, reason: String) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stopped = Some(reason);
        self.wake.notify_one();
    }

    pub(crate) fn interrupt(&self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .interrupted = true;
        self.wake.notify_one();
    }

    pub(crate) fn wait(&self, timeout: Duration) -> Result<Option<T>, String> {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut st, _) = self
            .wake
            .wait_timeout_while(guard, timeout, |s| {
                s.latest.is_none() && s.stopped.is_none() && !s.interrupted
            })
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(why) = st.stopped.take() {
            return Err(why);
        }
        // 控制消息不伪造帧，也不丢掉同一时刻送来的最后一帧。
        st.interrupted = false;
        Ok(st.latest.take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn callback_coalesces_and_control_never_fabricates_a_frame() {
        let inbox = Inbox::new();
        inbox.post(1);
        inbox.post(2);
        inbox.interrupt();
        assert_eq!(inbox.wait(Duration::ZERO), Ok(Some(2)));
        assert_eq!(inbox.wait(Duration::ZERO), Ok(None));
        inbox.interrupt();
        assert!(inbox.state.try_lock().is_ok_and(|s| s.interrupted));
        assert_eq!(inbox.wait(Duration::ZERO), Ok(None));
        assert!(inbox.state.try_lock().is_ok_and(|s| !s.interrupted));
        inbox.post(3);
        inbox.stop("lost".to_owned());
        assert_eq!(inbox.wait(Duration::ZERO), Err("lost".to_owned()));
    }

    #[test]
    fn callback_releases_previous_sample_outside_lock() {
        struct Sample(std::sync::Weak<Inbox<Sample>>);
        impl Drop for Sample {
            fn drop(&mut self) {
                if let Some(inbox) = self.0.upgrade() {
                    assert!(inbox.state.try_lock().is_ok_and(|s| s.latest.is_some()));
                }
            }
        }
        let inbox = Arc::new(Inbox::new());
        inbox.post(Sample(Arc::downgrade(&inbox)));
        inbox.post(Sample(Arc::downgrade(&inbox)));
    }
}
