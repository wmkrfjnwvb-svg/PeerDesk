//! 只在首次呈现前评估压缩和尺寸。没有远端原图，片 QP 只作为近似。
use std::time::{Duration, Instant};

pub(super) const LIMIT: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct Quality {
    largest: u32,
}

impl Quality {
    pub(super) fn clear(&mut self, size: (u16, u16), qp: Option<u8>) -> bool {
        let pixels = u32::from(size.0) * u32::from(size.1);
        self.largest = self.largest.max(pixels);
        pixels > 0 && pixels == self.largest && qp.is_some_and(|q| q <= 30)
    }
}

pub(super) fn remaining(deadline: Instant, now: Instant) -> Option<Duration> {
    deadline
        .checked_duration_since(now)
        .filter(|d| !d.is_zero())
}

/// 窗口真正取走的帧。首幅立即记录，之后批量写，避免在每次重绘时写文件。
#[derive(Debug, Default)]
pub(super) struct Pulls {
    last: Option<Instant>,
    since: Option<Instant>,
    frames: Vec<(u32, u128, u128)>,
}

impl Pulls {
    pub(super) fn push(
        &mut self,
        id: u32,
        queued: Instant,
        now: Instant,
        timeout: bool,
    ) -> Option<String> {
        let last = self.last.replace(now);
        let gap = last.map_or(0, |at| now.saturating_duration_since(at).as_micros());
        let wait = now.saturating_duration_since(queued).as_micros();
        self.frames.push((id, gap, wait));
        let elapsed = now.saturating_duration_since(*self.since.get_or_insert(now));
        if last.is_none() {
            return self
                .take_line()
                .map(|line| format!("first_pull timeout={timeout} {line}"));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coarse_native_then_half_then_clear_native() {
        let mut check = Quality::default();
        let native = (2240, 1400);
        assert!(!check.clear(native, Some(51)));
        assert!(!check.clear((1120, 700), Some(25)));
        assert!(!check.clear(native, None));
        assert!(!check.clear(native, Some(31)));
        assert!(check.clear(native, Some(29)));
        assert!(Quality::default().clear(native, Some(30)));
    }

    #[test]
    fn deadline_does_not_need_a_new_picture() {
        let start = Instant::now();
        let end = start + LIMIT;
        assert_eq!(remaining(end, start), Some(Duration::from_secs(3)));
        assert_eq!(
            remaining(end, start + Duration::from_millis(2999)),
            Some(Duration::from_millis(1))
        );
        assert_eq!(remaining(end, end), None);
        assert_eq!(remaining(end, end + LIMIT), None);
    }
}
