//! 观看者的选择只限本次访问。主机权限来自每一条新连接自己的握手。
//! 当前状态和入队操作始终由同一把锁串行，避免按键跨过释放事件。
use peerdesk_core::input::InputEvent;
use tokio::sync::mpsc::Sender;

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

    pub(super) fn authenticated(&self) -> bool {
        self.ready && self.restricted.is_some()
    }

    pub(super) fn watching(&self) -> bool {
        self.local || self.restricted == Some(true)
    }

    pub(super) fn send(&self, tx: &Sender<InputEvent>, event: InputEvent) -> bool {
        self.ready && !self.local && self.restricted == Some(false) && tx.try_send(event).is_ok()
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
        assert_eq!(rx.try_recv().unwrap(), InputEvent::ReleaseAll);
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
        let (tx, mut rx) = channel(1);
        let down = InputEvent::Key {
            code: 4,
            down: true,
        };
        assert!(gate.send(&tx, down.clone()));
        assert!(!gate.set(&tx, true));
        assert!(!gate.watching());
        assert_eq!(rx.try_recv().unwrap(), down);
        assert!(gate.set(&tx, true));
        assert!(gate.set(&tx, true));
        assert_eq!(rx.try_recv().unwrap(), InputEvent::ReleaseAll);
        assert!(!gate.send(&tx, InputEvent::ReleaseAll));
        assert!(rx.try_recv().is_err());
    }
}
