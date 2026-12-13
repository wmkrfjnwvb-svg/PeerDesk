//! 以刚结束一组图像里的最快增量编码时间，估算可以同参考帧补发重叠的工作量。
//! 尚未真正发出的重传没有交网时刻，不批准提前编码。
use super::repair::Coverage;
use crate::time::Time;

#[derive(Default, Debug)]
pub(super) struct InterCost {
    fastest: Option<u64>,
    previous: u64,
}

impl InterCost {
    pub(super) fn observe(&mut self, key: bool, busy_us: u64) {
        if key {
            self.previous = self.fastest.take().unwrap_or(0);
        } else {
            self.fastest = Some(self.fastest.map_or(busy_us, |old| old.min(busy_us)));
        }
    }

    fn available(&self) -> u64 {
        self.previous
    }

    pub(super) fn repair_ready(
        &self,
        now: Time,
        resend_us: u64,
        recovery: Coverage,
        retries: impl IntoIterator<Item = Option<Time>>,
    ) -> bool {
        let wait = match recovery {
            Coverage::Unseen => return false,
            Coverage::LastSymbol => 0,
            Coverage::Incomplete => resend_us.saturating_sub(self.available()),
        };
        retries
            .into_iter()
            .all(|sent| sent.is_some_and(|at| now.since(at) >= wait))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::Fec;

    #[test]
    fn last_symbol_does_not_require_waiting_for_a_further_round_trip() {
        let cost = InterCost::default();
        let now = Time(900);
        let sent = Some(Time(880));
        let ready = |fec, arrived, retries| {
            let repair = Coverage::new(fec, 58, arrived);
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
        assert!(!cost.repair_ready(Time(9_499_000), wait, Coverage::Incomplete, [Some(sent)]));
        assert!(cost.repair_ready(Time(9_522_000), wait, Coverage::Incomplete, [Some(sent)]));
        assert!(!cost.repair_ready(
            Time(9_522_000),
            wait,
            Coverage::Incomplete,
            [Some(sent), None]
        ));
        assert!(!cost.repair_ready(
            Time(9_522_000),
            wait,
            Coverage::Incomplete,
            [Some(sent), Some(Time(9_480_000))]
        ));
        assert!(cost.repair_ready(
            Time(9_572_000),
            wait,
            Coverage::Incomplete,
            [Some(sent), Some(Time(9_480_000))]
        ));
    }

    #[test]
    fn no_retransmit_does_not_delay_and_cost_is_scoped_to_one_group() {
        let mut cost = InterCost::default();
        assert!(cost.repair_ready(Time(1), 60, Coverage::Incomplete, []));
        assert!(!cost.repair_ready(Time(1), 60, Coverage::Incomplete, [Some(Time(1))]));
        cost.observe(false, 20);
        cost.observe(true, 50);
        cost.observe(false, 40);
        cost.observe(true, 20);
        assert_eq!(cost.available(), 40);
        cost.observe(true, 100);
        assert_eq!(cost.available(), 0);
    }
}
