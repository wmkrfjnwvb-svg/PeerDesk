//! 一次访问的三条显示请求。观看窗口和会话线程共用，同一个对端换路重新订阅。
use peerdesk_core::{view_fps::ViewFps, view_picture::ViewPicture};
use tokio::sync::watch;

#[derive(Debug)]
pub(super) struct Requests {
    pub(super) rate: watch::Sender<ViewFps>,
    pub(super) picture: watch::Sender<ViewPicture>,
    pub(super) size: watch::Sender<(u16, u16)>,
}

impl Default for Requests {
    fn default() -> Self {
        Self {
            rate: watch::channel(ViewFps::Adaptive).0,
            picture: watch::channel(ViewPicture::default()).0,
            size: watch::channel((0, 0)).0,
        }
    }
}

impl Requests {
    pub(super) fn reset(&self) {
        update(&self.rate, ViewFps::Adaptive);
        update(&self.picture, ViewPicture::default());
        update(&self.size, (0, 0));
    }
}

pub(super) fn update<T: Copy + Eq>(sender: &watch::Sender<T>, choice: T) {
    sender.send_if_modified(|current| {
        let changed = *current != choice;
        *current = choice;
        changed
    });
}
