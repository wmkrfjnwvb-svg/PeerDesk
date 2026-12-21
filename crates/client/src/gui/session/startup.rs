//! 实时会话在 GUI 线程读取画面的时序。实际扫屏时间不在此处推断。
use std::time::{Duration, Instant};

/// 窗口真正取走的帧。首幅立即记录，之后批量写，避免在每次重绘时写文件。
#[derive(Debug, Default)]
pub(super) struct Pulls {
    last: Option<Instant>,
    since: Option<Instant>,
    frames: Vec<(u32, u128, u128)>,
}

impl Pulls {
    pub(super) fn push(&mut self, id: u32, queued: Instant, now: Instant) -> Option<String> {
        let last = self.last.replace(now);
        let gap = last.map_or(0, |at| now.saturating_duration_since(at).as_micros());
        let wait = now.saturating_duration_since(queued).as_micros();
        self.frames.push((id, gap, wait));
        let elapsed = now.saturating_duration_since(*self.since.get_or_insert(now));
        if last.is_none() {
            return self
                .take_line()
                .map(|line| format!("first_pull timeout=false {line}"));
        }
        if elapsed >= Duration::from_secs(1) || self.frames.len() >= 120 {
            return self.take_line();
        }
        None
    }

    pub(super) fn take_line(&mut self) -> Option<String> {
        self.since = self.last;
        if self.frames.is_empty() {
            return None;
        }
        let mut line = String::from("pull_frame_gap_wait_us=");
        for (i, (id, gap, wait)) in self.frames.drain(..).enumerate() {
            use std::fmt::Write;
            if i > 0 {
                line.push(',');
            }
            let _ = write!(line, "{id}/{gap}/{wait}");
        }
        Some(line)
    }
}
