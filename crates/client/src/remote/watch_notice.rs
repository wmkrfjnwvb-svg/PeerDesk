//! CLI 握手后立即显示被控端的限制。工具模式保留机器输出。
use std::io::Write;

use peerdesk_core::frame::Picture;
use peerdesk_net::controller::ScreenSink;
use peerdesk_net::demo::CountSink;
use tokio::sync::oneshot;

pub(super) struct Watching {
    frames: CountSink,
    mode: Option<oneshot::Sender<bool>>,
}

impl Watching {
    pub(super) fn new(frames: CountSink) -> (Self, oneshot::Receiver<bool>) {
        let (tx, rx) = oneshot::channel();
        (
            Self {
                frames,
                mode: Some(tx),
            },
            rx,
        )
    }
}

impl ScreenSink for Watching {
    fn host_view_only(&mut self, restricted: bool) {
        if let Some(tx) = self.mode.take() {
            let _ = tx.send(restricted);
        }
    }

    fn present(&mut self, picture: &Picture) {
        self.frames.present(picture);
    }
}

pub(super) async fn announce(mode: oneshot::Receiver<bool>, tool: bool, out: &mut dyn Write) {
    if !tool && mode.await == Ok(true) {
        let _ = writeln!(
            out,
            "仅观看：对方已限制本次会话，只能接收画面，不能发送输入或文件。"
        );
        let _ = out.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::screen::Screen;
    use std::sync::Arc;

    #[tokio::test]
    async fn only_restricted_interactive_sessions_announce_before_video() {
        for (restricted, tool, visible) in [
            (true, false, true),
            (false, false, false),
            (true, true, false),
        ] {
            let count = CountSink::new();
            let (mut sink, mode) = Watching::new(count.clone());
            let mut out = Vec::new();
            sink.host_view_only(restricted);
            announce(mode, tool, &mut out).await;
            assert_eq!(String::from_utf8(out).unwrap().contains("仅观看"), visible);
            sink.present(&Picture::Rgb(Arc::new(Screen::new(2, 2, 0))));
            assert_eq!(count.count(), 1);
        }
    }
}
