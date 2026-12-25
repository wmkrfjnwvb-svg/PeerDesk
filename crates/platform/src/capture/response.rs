//! 被控端同一个单调时钟上的采集分段。只观察输入后会话实际取到的新画面。
//! 画面变化不一定由该输入引起，系统报告画面就绪也可能包含转换工作。
use std::fmt::Write;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use peerdesk_core::reaction::REACTION_LIMIT_US;

use super::Presentation;

const LIMIT: Duration = Duration::from_micros(REACTION_LIMIT_US);

#[derive(Debug, Clone, Copy)]
pub(super) struct Read {
    pub waiting: Instant,
    pub ready: Instant,
    pub published: Instant,
    pub presentation: Option<Presentation>,
}

#[derive(Default, Debug)]
pub(super) struct Response {
    // on_interaction 只有共享引用。这把锁不跨采集线程，不与画面槽位争用。
    input: Mutex<Option<Instant>>,
    window: Window<4>,
    system: Window<5>,
}

#[derive(Debug)]
struct Window<const N: usize> {
    n: u64,
    sums: [u64; N],
    slowest: [u64; N],
}

impl<const N: usize> Default for Window<N> {
    fn default() -> Self {
        Self {
            n: 0,
            sums: [0; N],
            slowest: [0; N],
        }
    }
}

impl<const N: usize> Window<N> {
    fn add(&mut self, parts: [u64; N], end: u64) {
        self.n = self.n.saturating_add(1);
        for (sum, part) in self.sums.iter_mut().zip(parts) {
            *sum = sum.saturating_add(part);
        }
        if self.n == 1 || end > self.slowest.iter().sum() {
            self.slowest = parts;
        }
    }
}

impl Response {
    pub fn input(&self, now: Instant) {
        let mut start = self.input.lock().unwrap_or_else(PoisonError::into_inner);
        if start.is_none_or(|at| now.saturating_duration_since(at) > LIMIT) {
            *start = Some(now);
        }
    }

    pub fn pickup(&mut self, read: Read, pickup: Instant, reopened: bool) {
        let input = self.input.get_mut().unwrap_or_else(PoisonError::into_inner);
        let Some(at) = *input else { return };
        if reopened || pickup.saturating_duration_since(at) > LIMIT {
            *input = None;
            return;
        }
        // 输入前已经就绪、只是较晚被会话取走的画面不能消费一次输入。
        // DXGI 转换期间收到输入时，这幅桌面实际上已经合成，留给下一幅。
        if read.ready < at
            || read
                .presentation
                .and_then(|p| p.composed)
                .is_some_and(|t| t < at)
        {
            return;
        }
        *input = None;
        // 先统一换算相对时间再作差，四段相加正好等于本次总时间。
        let us = |t: Instant| {
            u64::try_from(t.saturating_duration_since(at).as_micros()).unwrap_or(u64::MAX)
        };
        let begin = us(read.waiting);
        let ready = us(read.ready);
        let published = us(read.published);
        let end = us(pickup);
        self.window.add(
            [begin, ready - begin, published - ready, end - published],
            end,
        );
        if let Some(p) = read.presentation.filter(|p| p.acquired <= read.ready) {
            let Some(composed) = p.composed.map(us) else {
                return;
            };
            let acquired = us(p.acquired);
            self.system.add(
                [
                    composed,
                    acquired - composed,
                    ready - acquired,
                    published - ready,
                    end - published,
                ],
                end,
            );
        }
    }

    pub fn take_line(&mut self) -> String {
        let w = std::mem::take(&mut self.window);
        if w.n == 0 {
            return String::new();
        }
        let [a, b, c, d] = w.sums;
        let [e, f, g, h] = w.slowest;
        let mut line = format!(
            "；输入后采集 次数/等读取/等就绪/处理发布/会话取走 合计us={}/{a}/{b}/{c}/{d} 最慢同次us={e}/{f}/{g}/{h}",
            w.n
        );
        // 仅统计拿到可靠系统时间戳的样本。次数字段单列，不从两组总量做差。
        let stages = std::mem::take(&mut self.system);
        if stages.n != 0 {
            let [a, b, c, d, e] = stages.sums;
            let [f, g, h, i, j] = stages.slowest;
            let labels = if cfg!(target_os = "macos") {
                "SCK响应分段 次数/等合成/合成到回调/回调到就绪/处理发布/会话取走"
            } else {
                "DXGI响应分段 次数/等合成/合成到获取/暂存/处理发布/会话取走"
            };
            let _ = write!(
                line,
                "；{labels} 合计us={}/{a}/{b}/{c}/{d}/{e} 最慢同次us={f}/{g}/{h}/{i}/{j}",
                stages.n
            );
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_picture_and_a_second_input_do_not_replace_the_first_input() {
        let t = Instant::now();
        let at = |us| t + Duration::from_micros(us);
        let mut r = Response::default();
        r.input(at(4));
        r.pickup(
            Read {
                presentation: None,
                waiting: t,
                ready: at(3),
                published: at(6),
            },
            at(7),
            false,
        );
        assert!(r.take_line().is_empty());
        r.input(at(8));
        r.pickup(
            Read {
                presentation: None,
                waiting: at(9),
                ready: at(13),
                published: at(16),
            },
            at(17),
            false,
        );
        r.input(at(20));
        r.pickup(
            Read {
                presentation: None,
                waiting: at(18),
                ready: at(25),
                published: at(26),
            },
            at(32),
            false,
        );
        // 第二次等就绪更慢，但最慢同次的每一段都必须来自第一次。
        assert!(r
            .take_line()
            .contains("合计us=2/5/9/4/7 最慢同次us=5/4/3/1"));
        assert!(r.take_line().is_empty());
    }

    #[test]
    fn reopening_and_expired_input_cannot_charge_the_next_picture() {
        let t = Instant::now();
        let mut r = Response::default();
        let when = t + LIMIT + Duration::from_micros(1);
        let read = Read {
            presentation: None,
            waiting: t,
            ready: when,
            published: when,
        };
        r.input(t);
        r.pickup(read, when, false);
        r.input(when);
        r.pickup(read, when, true);
        r.pickup(read, when, false);
        assert!(r.take_line().is_empty());
        r.input(t);
        r.input(when);
        r.pickup(read, when, false);
        assert!(r.take_line().contains("合计us=1/0/0/0/0"));
    }

    #[test]
    fn dxgi_samples_follow_the_actual_frame_and_exclude_pre_input_desktops() {
        let t = Instant::now();
        let at = |us| t + Duration::from_micros(us);
        let mut r = Response::default();
        let sample = |end, age| Read {
            waiting: t,
            ready: at(end + 4),
            published: at(end + 6),
            presentation: Presentation::sample(at(end), at(end + 1), Duration::from_micros(age)),
        };
        r.input(at(10));
        r.pickup(sample(12, 5), at(18), false);
        assert!(r.take_line().is_empty());
        r.input(at(19));
        r.pickup(sample(25, 3), at(34), false);
        r.input(at(40));
        r.pickup(sample(47, 5), at(53), false);
        let line = r.take_line();
        assert!(line.contains("合计us=2/0/30/4/3 最慢同次us=0/19/2/3"));
        assert!(line.contains("合计us=2/14/8/8/4/3 最慢同次us=12/3/4/2/3"));
        assert!(r.take_line().is_empty());
    }

    #[test]
    fn dxgi_skips_clock_ambiguity_without_losing_legacy_metrics() {
        let t = Instant::now();
        let late = t + Duration::from_micros(101);
        assert!(Presentation::sample(late, t, Duration::ZERO).is_none());
        let p = Presentation::sample(t, late, Duration::ZERO);
        assert!(p.is_none());
        let mut r = Response::default();
        r.input(t);
        r.pickup(
            Read {
                waiting: t,
                ready: late,
                published: late,
                presentation: p,
            },
            late,
            false,
        );
        let line = r.take_line();
        assert!(line.contains("合计us=1/0/101/0/0"));
        assert!(!line.contains("DXGI"));
    }
}
