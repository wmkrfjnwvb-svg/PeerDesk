//! 只统计提交给 egui 绘制的新画面。显卡回调、交换缓冲和显示器刷新发生在这之后。

use crate::gui::stats::FpsMeter;
use std::time::Instant;

#[derive(Default)]
pub(super) struct Submissions {
    meter: FpsMeter,
    pending: bool,
    pub(super) startup: Option<crate::gui::session::Selection>,
    attempt: Option<(u64, Instant)>,
}

impl Submissions {
    /// 替换尚未提交的画面时，只保留最新一幅。显卡回退 CPU 用的还是原画面。
    pub(super) fn replace(&mut self, startup: Option<crate::gui::session::Selection>) {
        self.startup = startup;
        self.pending = true;
    }

    /// 两条渲染路径共用。没有新画面时，重画纹理不计数。
    pub(super) fn paint(&mut self, frame: u64) {
        if self.pending {
            self.attempt = Some((frame, Instant::now()));
        }
    }

    /// egui 同一次 run 内可能多次排版，只有最后一遍的绘制指令会保留。
    /// 下一次进入窗口时确认，保留原时刻，既不等显卡也不要求额外重绘。
    pub(super) fn advance(&mut self, frame: u64) -> Option<Instant> {
        let (last, at) = self.attempt.take()?;
        if last == frame {
            return None;
        }
        self.pending = false;
        self.meter.mark(at);
        Some(at)
    }

    pub(super) fn sample(&mut self, now: Instant) -> usize {
        self.meter.sample(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    #[test]
    fn discarded_pass_and_repaints_do_not_add_frames() {
        let ctx = egui::Context::default();
        let mut draws = Submissions::default();
        draws.replace(None);
        let mut passes = 0;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            passes += 1;
            let frame = ctx.cumulative_frame_nr();
            assert_eq!(draws.advance(frame), None);
            draws.paint(frame);
            if passes == 1 {
                ctx.request_discard("重排");
            }
        });
        assert_eq!(passes, 2);
        let now = draws.advance(ctx.cumulative_frame_nr()).unwrap();
        assert_eq!(draws.sample(now), 1);
        for frame in 1..=144 {
            draws.paint(frame);
            assert_eq!(draws.advance(frame + 1), None);
        }
        assert_eq!(draws.sample(now), 1);
        assert_eq!(draws.sample(now + std::time::Duration::from_secs(1)), 0);
    }

    #[test]
    fn replaced_and_discarded_pictures_never_reach_the_counter() {
        let mut draws = Submissions::default();
        draws.replace(None);
        draws.paint(1);
        assert_eq!(draws.advance(1), None);
        assert_eq!(draws.advance(2), None);
        draws.replace(None);
        draws.paint(2);
        let now = draws.advance(3).unwrap();
        assert_eq!(draws.sample(now), 1);
        draws.replace(None);
        draws.paint(3);
        let next = draws.advance(4).unwrap();
        assert_eq!(draws.sample(next), 2);
    }
}
