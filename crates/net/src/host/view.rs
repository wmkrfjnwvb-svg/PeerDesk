//! 同一条有序 View 流上的尺寸与帧率互不覆盖。发送循环只读各自最新的值。

use peerdesk_core::proto::Caps;
use peerdesk_core::view_fps::ViewFps;
use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};

#[derive(Debug, Default)]
pub(super) struct Requests {
    size: AtomicU32,
    rate: AtomicU16,
}

impl Requests {
    pub(super) fn receive(&self, caps: Caps, record: (u16, u16)) {
        if ViewFps::reserved(record) {
            if caps.supports_view_fps() && ViewFps::from_code(record.1).is_some() {
                self.rate.store(record.1, Ordering::Relaxed);
            }
            return;
        }
        let (w, h) = caps.view_request(record);
        self.size
            .store((u32::from(w) << 16) | u32::from(h), Ordering::Relaxed);
    }

    pub(super) fn size(&self) -> (u16, u16) {
        let [a, b, c, d] = self.size.load(Ordering::Relaxed).to_be_bytes();
        (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d]))
    }

    pub(super) fn rate(&self) -> ViewFps {
        ViewFps::from_code(self.rate.load(Ordering::Relaxed)).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_fps_never_clears_resolution_or_accepts_an_unknown_rate() {
        let requests = Requests::default();
        let size = (0, 0xf002);
        requests.receive(Caps::ALL, size);
        let old = Caps(Caps::ALL.0 & !Caps::VIEW_FPS.0);
        requests.receive(old, (0, ViewFps::Fps30.code()));
        assert_eq!(requests.rate(), ViewFps::Adaptive);
        for request in [ViewFps::Fps144, ViewFps::Fps60, ViewFps::Fps30] {
            requests.receive(Caps::ALL, (0, request.code()));
        }
        requests.receive(Caps::ALL, (0, 0xf106));
        assert_eq!(requests.rate(), ViewFps::Fps30);
        assert_eq!(requests.size(), size);
        requests.receive(Caps::ALL, (1280, 720));
        assert_eq!(requests.rate(), ViewFps::Fps30);
        requests.receive(Caps::ALL, (0, ViewFps::Adaptive.code()));
        assert_eq!(requests.rate(), ViewFps::Adaptive);
        assert_eq!(requests.size(), (1280, 720));
    }
}
