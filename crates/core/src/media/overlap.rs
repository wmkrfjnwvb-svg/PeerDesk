//! 以刚结束一组图像里的最快增量编码时间，估算可以同参考帧补发重叠的工作量。
//! 尚未真正发出的重传没有交网时刻，不批准提前编码。
use super::Fec;
use crate::time::Time;

/// 只用于调度 CPU。未收到肯定回执之前，不能改变参考关系和超时计时。
#[derive(Clone, Copy)]
pub(super) enum Recovery {
    Unseen,
    LastSymbol,
    RoundTrip,
}

impl Recovery {
    pub(super) fn new(fec: Fec, data: usize, arrived: Option<u16>) -> Self {
        match arrived {
            None | Some(0) => Self::Unseen,
            Some(n) if fec == Fec::Rs && usize::from(n) >= data => Self::Unseen,
            Some(n) if fec == Fec::Rs && usize::from(n) + 1 == data => Self::LastSymbol,
            Some(_) => Self::RoundTrip,
        }
    }
}

#[derive(Default, Debug)]
pub(super) struct InterCost {
    fastest: Option<u64>,
    previous: u64,
    last_input: Option<Time>,
    interval_us: u64,
}

impl InterCost {
    pub(super) fn observe(&mut self, key: bool, busy_us: u64) {
        if key {
            self.last_input = None;
            self.interval_us = 0;
            self.previous = self.fastest.take().unwrap_or(0);
        } else {
            self.fastest = Some(self.fastest.map_or(busy_us, |old| old.min(busy_us)));
        }
    }

    pub(super) fn input(&mut self, now: Time, fps: u32) {
        let interval = 1_000_000 / u64::from(fps.max(1));
        self.interval_us = self.last_input.map_or(0, |at| now.since(at).min(interval));
        self.last_input = Some(now);
    }

    fn available(&self) -> u64 {
        // 按最近的采集机会舍入，恰好半拍时选早的一拍。只允许一次输入，
        // 不认识编码成本时，不能仅凭输入频繁就把缺片恢复当作已完成。
        if self.previous == 0 {
            return 0;
        }
        self.previous.saturating_add(self.interval_us / 2)
    }

    pub(super) fn repair_ready(
        &self,
        now: Time,
        resend_us: u64,
        recovery: Recovery,
        retries: impl IntoIterator<Item = Option<Time>>,
    ) -> bool {
        let wait = match recovery {
            Recovery::Unseen => return false,
            Recovery::LastSymbol => 0,
            Recovery::RoundTrip => resend_us.saturating_sub(self.available()),
        };
        retries
            .into_iter()
            .all(|sent| sent.is_some_and(|at| now.since(at) >= wait))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_symbol_does_not_require_waiting_for_a_further_round_trip() {
        let cost = InterCost::default();
        let now = Time(900);
        let sent = Some(Time(880));
        let ready = |fec, arrived, retries| {
            let repair = Recovery::new(fec, 58, arrived);
            cost.repair_ready(now, 100, repair, retries)
        };
        assert!(ready(Fec::Rs, Some(57), [sent, sent]));
        assert!(!ready(Fec::Rs, Some(57), [sent, None]));
        assert!(!ready(Fec::Rs, Some(51), [sent, sent]));
        assert!(!ready(Fec::Rs, None, [sent, sent]));
        assert!(!ready(Fec::Rs, Some(59), [sent, sent]));
        assert!(!ready(Fec::Xor, Some(57), [sent, sent]));
    }

    #[test]
    fn only_overlap_measured_inter_work_with_the_repair_round_trip() {
        let mut cost = InterCost::default();
        cost.observe(false, 160_000);
        cost.observe(false, 90_000);
        cost.observe(true, 180_000);
        assert_eq!(cost.available(), 90_000);
        let sent = Time(9_432_000);
        let wait = 180_000;
        assert!(!cost.repair_ready(Time(9_499_000), wait, Recovery::RoundTrip, [Some(sent)]));
        assert!(cost.repair_ready(Time(9_522_000), wait, Recovery::RoundTrip, [Some(sent)]));
        assert!(!cost.repair_ready(
            Time(9_522_000),
            wait,
            Recovery::RoundTrip,
            [Some(sent), None]
        ));
        assert!(!cost.repair_ready(
            Time(9_522_000),
            wait,
            Recovery::RoundTrip,
            [Some(sent), Some(Time(9_480_000))]
        ));
        assert!(cost.repair_ready(
            Time(9_572_000),
            wait,
            Recovery::RoundTrip,
            [Some(sent), Some(Time(9_480_000))]
        ));
    }

    #[test]
    fn choose_the_nearer_live_capture_for_a_pending_repair() {
        let mut cost = InterCost::default();
        cost.observe(false, 76_200);
        cost.observe(true, 177_600);
        let sent = Time(9_432_463);
        let first = Time(9_499_905);
        let next = Time(9_533_238);
        let ready =
            |c: &InterCost, t, wait| c.repair_ready(t, wait, Recovery::RoundTrip, [Some(sent)]);
        cost.input(first, 30);
        assert!(!ready(&cost, first, 180_000));
        assert!(!ready(&cost, next, 180_000), "没有观测到第二次变化");
        cost.input(next, 30);
        assert!(ready(&cost, next, 180_000), "离这一拍更近，避免白等整拍");
        let boundary = next.since(sent) + 76_200 + 33_333 / 2;
        assert!(ready(&cost, next, boundary));
        assert!(!ready(&cost, next, boundary + 1));
        assert!(!cost.repair_ready(next, 180_000, Recovery::RoundTrip, [None]));
        assert!(!cost.repair_ready(next, 180_000, Recovery::Unseen, [Some(sent)]));
        cost.observe(true, 1);
        cost.input(Time(10_000_000), 30);
        assert!(!cost.repair_ready(
            Time(10_000_000),
            1,
            Recovery::RoundTrip,
            [Some(Time(10_000_000))]
        ));
    }

    #[test]
    fn no_retransmit_does_not_delay_and_cost_is_scoped_to_one_group() {
        let mut cost = InterCost::default();
        assert!(cost.repair_ready(Time(1), 60, Recovery::RoundTrip, []));
        assert!(!cost.repair_ready(Time(1), 60, Recovery::RoundTrip, [Some(Time(1))]));
        cost.observe(false, 20);
        cost.observe(true, 50);
        cost.observe(false, 40);
        cost.observe(true, 20);
        assert_eq!(cost.available(), 40);
        cost.observe(true, 100);
        assert_eq!(cost.available(), 0);
    }
}
