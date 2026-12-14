//! 起步组的交网进度。这里只约束未测得结果时的等待，整轮上限仍由发送端管理。
use crate::Time;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Clock {
    left: u32,
    tail: Option<Time>,
}

impl Clock {
    pub fn plan(&mut self, packets: u32) {
        self.left = packets;
        self.tail = None;
    }

    pub fn departed(&mut self, now: Time) -> bool {
        if self.left == 0 {
            return false;
        }
        self.left -= 1;
        if self.left == 0 {
            self.tail = Some(now);
            return true;
        }
        false
    }

    pub fn ready(self, now: Time, feedback_us: u64) -> bool {
        self.tail.is_some_and(|at| now.since(at) >= feedback_us)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_send_cannot_extend_the_tail_or_finish_another_plan() {
        let mut c = Clock::default();
        c.plan(1);
        assert!(c.departed(Time(5)));
        assert!(!c.departed(Time(15)));
        assert!(c.ready(Time(25), 20));
        c.plan(2);
        assert!(!c.departed(Time(30)));
        assert!(!c.ready(Time(100), 20));
    }
}
