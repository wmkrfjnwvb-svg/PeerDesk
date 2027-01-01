//! 清晰起步时控制端留着的首帧：判断在 [`MediaReceiver`]，这里只拿着那幅画面，到点交回会话循环显示。
//!
//! 直接画到窗口的解码器分两种：
//! - Windows 直显交出的是独立的显卡快照（[`Picture::Gpu`]），呈现由窗口做，可以留。快照池有 3 张，留着占 1 张，
//!   最多占 `HOLD_LIMIT_US`；
//! - 手机解码器出图时已经画到屏幕上了（[`Picture::Presented`]），留不住：首帧照常显示，结论照样带回，
//!   清晰帧一样提前到。
use std::time::Duration;

use peerdesk_core::frame::Picture;
use peerdesk_core::media::{MediaReceiver, StartDisplay};
use peerdesk_core::time::Time;
use tokio::sync::mpsc;

use super::Decoded;

#[derive(Default)]
pub(super) struct StartFrame {
    held: Option<Decoded>,
    release: Option<Decoded>,
}

impl StartFrame {
    /// 每轮循环问一次：留着的帧该显示了就准备交回。返回最多再睡多久要回来问。
    pub fn poll(&mut self, media: &mut MediaReceiver, now: Time) -> Option<Duration> {
        if media.release_start(now).is_some() {
            self.release = self.held.take().or(self.release.take());
        }
        for note in media.take_start_notes() {
            crate::note!(info, target: "peerdesk::stats", "{note}");
        }
        let at = media.start_release_at().filter(|_| self.held.is_some())?;
        Some(Duration::from_micros(at.since(now)))
    }

    /// 下一个要处理的帧。`true` 表示它是留过的，解码的账已经记过。
    pub async fn next(
        &mut self,
        decoded: &mut mpsc::UnboundedReceiver<Decoded>,
    ) -> (bool, Option<Decoded>) {
        match self.release.take() {
            Some(frame) => (true, Some(frame)),
            None => (false, decoded.recv().await),
        }
    }

    /// 刚解出来的画面要不要先留着。
    pub fn holds(
        &mut self,
        media: &mut MediaReceiver,
        now: Time,
        frame: u32,
        picture: &Picture,
    ) -> bool {
        let hold = media.start_display(now, frame) == StartDisplay::Hold;
        if !hold {
            self.held = None;
        }
        hold && !matches!(picture, Picture::Presented { .. })
    }

    pub fn keep(&mut self, frame: Decoded) {
        self.held = Some(frame);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;

    use peerdesk_core::media::{MediaSender, SenderConfig, HOLD_LIMIT_US};
    use peerdesk_core::screen::Screen;
    use peerdesk_core::stage_feedback::{DecodeResult, Identity, Record};
    use peerdesk_core::transport::Fec;
    use peerdesk_core::video::{Codec, EncodedFrame, FrameHeader};

    use super::*;

    /// 首帧一包包到齐，快得值得等。返回接收端和此刻。
    fn first_frame_arrived() -> (MediaReceiver, Time) {
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.set_reports(true);
        tx.set_fec(Fec::Rs);
        tx.set_sharp_start(true);
        tx.screen_changed(Time(0));
        let job = tx.start_frame(Time(0), 10_000);
        let header = FrameHeader {
            codec: Codec::H264,
            key: true,
            width: 720,
            height: 450,
        };
        let frame = EncodedFrame {
            payload: header.frame(&[0; 5_400]),
            key: true,
            qp: Some(49),
        };
        let out = tx.finish_frame(Time(0), &job, Some(frame), true).unwrap();
        let mut rx = MediaReceiver::detached(Time(0), 2_000_000);
        rx.set_reports(true);
        rx.set_fec(Fec::Rs);
        rx.set_sharp_start(true);
        let mut now = Time(0);
        for (seq, packet) in (0..).zip(&out) {
            now = now.plus(400);
            rx.on_datagram_deferred(now, Time(0), seq, packet.flags, &packet.body)
                .unwrap();
        }
        (rx, now)
    }

    fn decoded(frame: u32, picture: &Picture) -> Decoded {
        let id = Identity {
            frame,
            reference: 0,
            header: FrameHeader {
                codec: Codec::H264,
                key: true,
                width: 8,
                height: 8,
            },
        };
        let record = Record::receive_done(id, DecodeResult::Picture, None, None, None);
        let done = Ok(Some(picture.clone()));
        (frame, false, true, done, 0, Time(0), record, Time(0))
    }

    #[tokio::test]
    async fn the_first_picture_waits_for_the_limit_or_the_user() {
        let picture = Picture::Rgb(Arc::new(Screen::new(8, 8, 0)));
        for operated in [false, true] {
            let (mut media, now) = first_frame_arrived();
            let mut start = StartFrame::default();
            assert_eq!(start.poll(&mut media, now), None, "还没有画面可留");
            assert!(start.holds(&mut media, now, 1, &picture));
            start.keep(decoded(1, &picture));
            let wait = start.poll(&mut media, now).unwrap();
            assert!(wait <= Duration::from_micros(HOLD_LIMIT_US));
            let (_tx, mut frames) = mpsc::unbounded_channel();
            let later = if operated {
                media.note_start_operation(now);
                now
            } else {
                now.plus(u64::try_from(wait.as_micros()).unwrap())
            };
            assert_eq!(start.poll(&mut media, later), None);
            let (kept, frame) = start.next(&mut frames).await;
            assert!(kept && frame.unwrap().0 == 1);
        }
    }

    #[test]
    fn the_sharp_picture_replaces_what_was_held() {
        let picture = Picture::Rgb(Arc::new(Screen::new(8, 8, 0)));
        let (mut media, now) = first_frame_arrived();
        let mut start = StartFrame::default();
        assert!(start.holds(&mut media, now, 1, &picture));
        start.keep(decoded(1, &picture));
        assert!(!start.holds(&mut media, now.plus(1_000), 2, &picture));
        start.poll(&mut media, now.plus(HOLD_LIMIT_US * 2));
        assert!(start.held.is_none() && start.release.is_none(), "不再回头");
    }

    #[test]
    fn a_picture_already_on_the_glass_is_not_held() {
        let (mut media, now) = first_frame_arrived();
        let drawn = Picture::Presented {
            width: 720,
            height: 450,
        };
        assert!(!StartFrame::default().holds(&mut media, now, 1, &drawn));
    }
}
