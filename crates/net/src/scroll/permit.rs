//! 只接受与本机授权逐字节一致的动作。没有由网络参数构造本机输入事件的路径。
use std::time::{Duration, Instant};

use peerdesk_core::changes::Rect;

pub(super) const REQUEST_SIZE: usize = 46;
/// 本地批准后最多等待一分钟。
pub const LIFETIME: Duration = Duration::from_secs(60);

/// 只允许垂直滚动一格。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// 向上。
    Up,
    /// 向下。
    Down,
}

/// 由两端各自指定的屏幕、像素区域和方向。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    size: (u16, u16),
    area: Rect,
    direction: Direction,
}

impl Step {
    /// 只允许一块小区域，不能覆盖整屏。坐标也要能由有符号 16 位窗口消息表达。
    #[must_use]
    pub fn new(size: (u16, u16), area: Rect, direction: Direction) -> Option<Self> {
        let all = Rect::whole(size);
        (!area.is_empty()
            && area.w <= 512
            && area.h <= 512
            && all.contains(area)
            && area.area() * 4 <= all.area()
            && size.0 <= 32767
            && size.1 <= 32767
            && all.area() <= 3840 * 2160)
            .then_some(Self {
                size,
                area,
                direction,
            })
    }

    /// 本地光标须已停在授权区内。不移动光标。
    #[must_use]
    pub fn contains(self, (x, y): (u16, u16)) -> bool {
        self.area.contains(Rect::new(x, y, 1, 1))
    }
    /// 屏幕物理像素尺寸。
    #[must_use]
    pub const fn size(self) -> (u16, u16) {
        self.size
    }
    /// 本次滚动方向。
    #[must_use]
    pub const fn direction(self) -> Direction {
        self.direction
    }

    pub(super) fn request(
        self,
        digest: [u8; 32],
        expected: Option<[u8; 32]>,
    ) -> Option<[u8; REQUEST_SIZE]> {
        if expected.is_some_and(|want| want != digest) {
            return None;
        }
        let mut data = Vec::with_capacity(REQUEST_SIZE);
        data.push(0xd1);
        data.push(match self.direction {
            Direction::Up => 1,
            Direction::Down => 2,
        });
        for n in [
            self.size.0,
            self.size.1,
            self.area.x,
            self.area.y,
            self.area.w,
            self.area.h,
        ] {
            data.extend_from_slice(&n.to_be_bytes());
        }
        data.extend_from_slice(&digest);
        data.try_into().ok()
    }
}

/// 被控本机持有的一次性授权，窗口句柄只存在于本机操作中。
pub struct Approval<F> {
    step: Step,
    pub(super) digest: [u8; 32],
    created: Instant,
    recheck_and_scroll: F,
}

impl<F> std::fmt::Debug for Approval<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Approval").finish_non_exhaustive()
    }
}

impl<F: FnOnce() -> bool> Approval<F> {
    /// 平台端确认真实窗口和画面后创建。执行时必须重新确认，无法确认时返回 false。
    pub fn new(step: Step, digest: [u8; 32], recheck_and_scroll: F) -> Self {
        Self {
            step,
            digest,
            created: Instant::now(),
            recheck_and_scroll,
        }
    }
    /// 供本地用户核对的图像摘要。
    #[must_use]
    pub const fn digest(&self) -> &[u8; 32] {
        &self.digest
    }
    pub(super) fn execute(self, request: &[u8; REQUEST_SIZE], now: Instant) -> bool {
        now.checked_duration_since(self.created)
            .is_some_and(|age| age < LIFETIME)
            && self.step.request(self.digest, None).as_ref() == Some(request)
            && (self.recheck_and_scroll)()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn scroll_one_strict_area_and_size() {
        let valid = |size, area| Step::new(size, area, Direction::Down);
        let size = (1920, 1080);
        let area = Rect::new(1900, 1020, 20, 60);
        let step = valid(size, area).unwrap();
        assert!(step.contains((1919, 1079)));
        assert!(!step.contains((1920, 1079)));
        assert!(!step.contains((1899, 1020)));
        assert!(!step.contains((1900, 1080)));
        for bad in [
            Rect::whole(size),
            Rect::new(0, 0, 0, 1),
            Rect::new(0, 0, 513, 1),
            Rect::new(1919, 1079, 2, 2),
            Rect::new(u16::MAX, 0, 1, 1),
        ] {
            assert!(valid(size, bad).is_none());
        }
        assert!(valid((0, 1), area).is_none());
        assert!(valid((u16::MAX, u16::MAX), area).is_none());
    }

    #[test]
    fn scroll_one_mismatches_never_call_the_platform() {
        let size = (1280, 720);
        let rect = Rect::new(10, 20, 80, 30);
        let step = Step::new(size, rect, Direction::Down).unwrap();
        let other = Step::new(size, rect, Direction::Up).unwrap();
        let changed = Step::new((1281, 720), rect, Direction::Down).unwrap();
        let digest = [2; 32];
        assert!(step.request(digest, Some([1; 32])).is_none());
        let exact = step.request(digest, None).unwrap();
        assert_eq!(exact, step.request(digest, Some(digest)).unwrap());
        let calls = Cell::new(0);
        for (request, elapsed, ok) in [
            (other.request(digest, None).unwrap(), 0, false),
            (changed.request(digest, None).unwrap(), 0, false),
            (step.request([3; 32], None).unwrap(), 0, false),
            (exact, 60, false),
            (exact, 1, true),
        ] {
            let grant = Approval::new(step, digest, || {
                calls.set(calls.get() + 1);
                true
            });
            let now = grant.created + Duration::from_secs(elapsed);
            assert_eq!(grant.execute(&request, now), ok);
        }
        assert_eq!(calls.get(), 1);
        assert!(!Approval::new(step, digest, || false).execute(&exact, Instant::now()));
    }
}
