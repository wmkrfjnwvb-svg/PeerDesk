//! 观看者的选择只限本次访问。主机权限来自每一条新连接自己的握手。
//! 当前状态和入队操作始终由同一把锁串行，避免按键跨过释放事件。
use super::timing::PhoneTimer;
use super::{Event, ScreenSink};
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Caps;
use peerdesk_net::controller::FrameTiming;
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::mpsc::Sender;

#[derive(Clone, Debug, Default)]
pub(super) struct Permission(Arc<Mutex<Input>>);

impl Permission {
    pub(super) fn lock(&self) -> MutexGuard<'_, Input> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn sink(
        &self,
        inner: Box<dyn ScreenSink>,
        events: mpsc::Sender<Event>,
        timer: PhoneTimer,
    ) -> Box<dyn ScreenSink> {
        Box::new(RestrictedSink {
            permission: self.clone(),
            inner,
            events,
            timer,
        })
    }
}

struct RestrictedSink {
    permission: Permission,
    inner: Box<dyn ScreenSink>,
    events: mpsc::Sender<Event>,
    timer: PhoneTimer,
}

impl ScreenSink for RestrictedSink {
    fn host_view_only(&mut self, restricted: bool) {
        self.permission.lock().host(restricted);
        self.inner.host_view_only(restricted);
        let _ = self.events.send(Event::ViewOnly { restricted });
    }

    fn negotiated(&mut self, caps: Caps) {
        self.timer.negotiated();
        self.inner.negotiated(caps);
    }

    /// `phone_frames`、`phone_react`、`phone_net` 已经汇总了。
    fn keeps_own_totals(&self) -> bool {
        true
    }

    fn frame_timing(&mut self, timing: &FrameTiming) {
        self.timer.frame(timing);
        self.inner.frame_timing(timing);
    }

    fn frame_ready(&mut self, job: &peerdesk_core::media::DecodeJob) {
        self.timer.frame_ready(job);
        self.inner.frame_ready(job);
    }

    fn reaction(&mut self, reaction: &peerdesk_core::reaction::Reaction) {
        self.timer.reaction(reaction);
        self.inner.reaction(reaction);
    }

    fn input_sent(&mut self, event: &InputEvent) {
        self.timer.input_sent(event);
        self.inner.input_sent(event);
    }

    fn present(&mut self, picture: &peerdesk_core::frame::Picture) {
        self.inner.present(picture);
    }
}

#[derive(Debug, Default)]
pub(super) struct Input {
    local: bool,
    restricted: Option<bool>,
    ready: bool,
}

impl Input {
    pub(super) fn disconnect(&mut self) {
        self.restricted = None;
        self.ready = false;
    }

    pub(super) fn host(&mut self, restricted: bool) {
        self.restricted = Some(restricted);
    }

    pub(super) fn established(&mut self) {
        self.ready = true;
    }

    pub(super) fn watching(&self) -> bool {
        self.local || self.restricted == Some(true)
    }

    pub(super) fn send(&self, tx: &Sender<InputEvent>, event: InputEvent) -> bool {
        self.ready
            && !self.local
            && self.restricted == Some(false)
            && tx.capacity() > 1
            && tx.try_send(event).is_ok()
    }

    pub(super) fn set(&mut self, tx: &Sender<InputEvent>, enabled: bool) -> bool {
        if !self.ready || self.restricted != Some(false) {
            return false;
        }
        if self.local == enabled {
            return true;
        }
        // 队列满时不能报告成功，否则对端可能继续拖动或保留修饰键。
        if enabled && tx.try_send(InputEvent::ReleaseAll).is_err() {
            return false;
        }
        self.local = enabled;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::channel;

    #[test]
    fn reconnect_requires_both_decisions_and_preserves_local_pause() {
        let mut gate = Input::default();
        let (tx, mut rx) = channel(2);
        assert!(!gate.set(&tx, true));
        gate.host(false);
        assert!(!gate.send(&tx, InputEvent::ReleaseAll));
        gate.established();
        assert!(gate.set(&tx, true));
        assert_eq!(rx.try_recv(), Ok(InputEvent::ReleaseAll));
        gate.disconnect();
        gate.established();
        assert!(!gate.set(&tx, false));
        gate.host(true);
        assert!(!gate.set(&tx, false));
        gate.disconnect();
        gate.host(false);
        gate.established();
        assert!(gate.watching());
        assert!(gate.set(&tx, false));
        assert!(!gate.watching());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_full_queue_cannot_silently_skip_the_release() {
        let mut gate = Input::default();
        gate.host(false);
        gate.established();
        let (tx, mut rx) = channel(2);
        let down = InputEvent::Key {
            code: 4,
            down: true,
        };
        assert!(gate.send(&tx, down.clone()));
        assert!(!gate.send(&tx, down.clone()));
        assert!(tx.try_send(InputEvent::ReleaseAll).is_ok());
        assert!(!gate.set(&tx, true));
        assert!(!gate.watching());
        assert_eq!(rx.try_recv(), Ok(down));
        assert_eq!(rx.try_recv(), Ok(InputEvent::ReleaseAll));
        assert!(gate.set(&tx, true));
        assert!(gate.set(&tx, true));
        assert_eq!(rx.try_recv(), Ok(InputEvent::ReleaseAll));
        assert!(!gate.send(&tx, InputEvent::ReleaseAll));
        assert!(rx.try_recv().is_err());
    }
}
