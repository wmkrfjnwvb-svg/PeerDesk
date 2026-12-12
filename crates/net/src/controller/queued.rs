//! 操作的本地计时从前端交给输入队列开始。单调时钟只在本机使用，不写入协议。
use std::time::Instant;

use peerdesk_core::input::InputEvent;
use tokio::sync::mpsc;

/// 旧接口只有事件本身，最早可记录的时间是第一次出队时。界面路径使用带时间的队列。
#[derive(Debug)]
pub enum InputQueue {
    Plain(mpsc::Receiver<InputEvent>),
    Timed(mpsc::Receiver<QueuedInput>),
}

impl InputQueue {
    pub(crate) async fn recv(&mut self) -> Option<QueuedInput> {
        match self {
            Self::Plain(rx) => rx.recv().await.map(QueuedInput::from),
            Self::Timed(rx) => rx.recv().await,
        }
    }
}

/// 经过本机前端和会话队列转发的输入。时间由产生操作的一端记录，不能由对端指定。
pub struct QueuedInput {
    pub(super) event: InputEvent,
    pub(super) at: Option<Instant>,
}

impl std::fmt::Debug for QueuedInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueuedInput")
            .field("at", &self.at)
            .finish_non_exhaustive()
    }
}

impl From<InputEvent> for QueuedInput {
    fn from(event: InputEvent) -> Self {
        // 高频移动和滚轮无需读时钟。
        let at = peerdesk_core::reaction::counts(&event).then(Instant::now);
        Self { event, at }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_do_not_echo_text() {
        let input = QueuedInput::from(InputEvent::Text("secret".into()));
        assert!(!format!("{input:?}").contains("secret"));
    }

    #[tokio::test]
    async fn plain_input_is_stamped_on_first_receive() {
        let (tx, rx) = mpsc::channel(1);
        let mut input = InputQueue::Plain(rx);
        assert!(tx.try_send(InputEvent::Text("好".into())).is_ok());
        drop(tx);
        assert!(input.recv().await.is_some_and(|event| event.at.is_some()));
        assert!(input.recv().await.is_none());
    }

    #[tokio::test]
    async fn forwarding_does_not_restart_the_input_clock() {
        let (ui, forward) = mpsc::channel(1);
        let (session, controller) = mpsc::channel(1);
        let press = QueuedInput::from(InputEvent::Key {
            code: 4,
            down: true,
        });
        let at = press.at;
        assert!(at.is_some());
        assert!(ui.try_send(press).is_ok());
        assert!(InputQueue::Timed(forward)
            .recv()
            .await
            .is_some_and(|queued| session.try_send(queued).is_ok()));
        let mut controller = InputQueue::Timed(controller);
        assert_eq!(controller.recv().await.and_then(|input| input.at), at);
        for event in [
            InputEvent::Key {
                code: 4,
                down: false,
            },
            InputEvent::ReleaseAll,
        ] {
            assert!(QueuedInput::from(event).at.is_none());
        }
    }
}
