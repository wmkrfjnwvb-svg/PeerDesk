//! 被控端同一个单调时钟上的采集分段。只观察输入后会话实际取到的新画面。
//! 画面变化不一定由该输入引起，系统报告画面就绪也可能包含转换工作。
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use peerdesk_core::reaction::REACTION_LIMIT_US;

const LIMIT: Duration = Duration::from_micros(REACTION_LIMIT_US);

#[derive(Debug, Clone, Copy)]
pub(super) struct Read {
    pub waiting: Instant,
    pub ready: Instant,
    pub published: Instant,
}

#[derive(Default, Debug)]
pub(super) struct Response {
    // on_interaction 只有共享引用。这把锁不跨采集线程，不与画面槽位争用。
    input: Mutex<Option<Instant>>,
    window: Window,
}

#[derive(Default, Debug)]
struct Window {
    n: u64,
    sums: [u64; 4],
    slowest: [u64; 4],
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
        if read.ready < at {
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
        let parts = [begin, ready - begin, published - ready, end - published];
        let w = &mut self.window;
        w.n = w.n.saturating_add(1);
        for (sum, part) in w.sums.iter_mut().zip(parts) {
            *sum = sum.saturating_add(part);
        }
        if w.n == 1 || end > w.slowest.iter().sum() {
            w.slowest = parts;
        }
    }

    pub fn take_line(&mut self) -> String {
        let w = std::mem::take(&mut self.window);
        if w.n == 0 {
            return String::new();
        }
        let [a, b, c, d] = w.sums;
        let [e, f, g, h] = w.slowest;
        format!(
            "；输入后采集 次数/等读取/等就绪/处理发布/会话取走 合计us={}/{a}/{b}/{c}/{d} 最慢同次us={e}/{f}/{g}/{h}",
            w.n
        )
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
}
