//! 以刚结束一组图像里的最快增量编码时间，估算可以同参考帧补发重叠的工作量。
//! 尚未真正发出的重传没有交网时刻，不批准提前编码。
use super::Fec;
use crate::time::Time;

/// 只用于调度 CPU。未收到肯定回执之前，不能改变参考关系和超时计时。
#[derive(Clone, Copy)]
pub(super) enum Recovery {
    LastSymbol,
    RoundTrip,
}

impl Recovery {
    pub(super) fn new(fec: Fec, data: usize, arrived: Option<u16>) -> Self {
        if fec == Fec::Rs && arrived.is_some_and(|n| n > 0 && usize::from(n) + 1 == data) {
            Self::LastSymbol
        } else {
            Self::RoundTrip
        }
    }
}

#[derive(Clone, Default, Debug)]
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
        recovery: Recovery,
        retries: impl IntoIterator<Item = Option<Time>>,
    ) -> bool {
        let wait = match recovery {
            Recovery::LastSymbol => 0,
            Recovery::RoundTrip => resend_us.saturating_sub(self.available()),
        };
        retries
            .into_iter()
            .all(|sent| sent.is_some_and(|at| now.since(at) >= wait))
    }
}

type RetryMap = std::collections::BTreeMap<(u32, u16), Option<Time>>;

/// 只在一次回报内对齐到达数和当前仍缺的原片。校验也占到达数，
/// 但重复的 NACK 或已经不缺的片不能再次计入可用补片。
#[derive(Clone, Default, Debug)]
pub(super) struct Holes {
    deficit: Option<usize>,
    missing: std::collections::BTreeSet<u16>,
}

impl Holes {
    pub(super) fn report(
        &mut self,
        frame: u32,
        data: usize,
        arrived: u16,
        requests: &[(u32, u16)],
    ) {
        let Some(left) = data.checked_sub(usize::from(arrived)) else {
            return;
        };
        if arrived == 0 || left == 0 || self.deficit.is_some_and(|old| left > old) {
            return;
        }
        self.deficit = Some(left);
        self.missing.clear();
        self.missing.extend(
            requests.iter().filter_map(|&(id, frag)| {
                (frame == id && usize::from(frag) < data).then_some(frag)
            }),
        );
    }

    pub(super) fn ready(
        &self,
        cost: &InterCost,
        now: Time,
        resend_us: u64,
        frame: u32,
        retries: &RetryMap,
    ) -> bool {
        let round = resend_us.saturating_sub(cost.available());
        let mut mature = 0;
        let mut all_mature = true;
        for (&(_, frag), &at) in retries.range((frame, 0)..=(frame, u16::MAX)) {
            let Some(sent) = at else {
                return false;
            };
            if now.since(sent) < round {
                all_mature = false;
            } else if self.missing.contains(&frag) {
                mature += 1;
            }
        }
        all_mature || self.deficit.is_some_and(|need| mature >= need)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_only_retries_for_current_holes_and_preserve_the_last_departure_barrier() {
        let mut cost = InterCost::default();
        cost.observe(false, 70);
        cost.observe(true, 120);
        let mut holes = Holes::default();
        let mut retries = std::collections::BTreeMap::new();
        let sent = Some(Time(900));
        retries.extend([((8, 1), sent), ((8, 2), sent), ((8, 3), Some(Time(949)))]);
        let ready = |h: &Holes, packets: &_| h.ready(&cost, Time(950), 100, 8, packets);
        assert!(!ready(&holes, &retries));
        // 6 个原片，已到 4 个互异符号。1 和 2 仍缺，3 已由其他片覆盖。
        holes.report(8, 6, 4, &[(8, 1), (8, 2), (9, 3)]);
        assert!(ready(&holes, &retries));
        retries.insert((8, 3), None);
        assert!(!ready(&holes, &retries));
        retries.insert((8, 3), Some(Time(949)));
        holes.report(8, 6, 4, &[(8, 2), (8, 2), (8, 3)]);
        assert!(!ready(&holes, &retries), "不能把已填上的洞或重复请求算两次");
        holes.report(8, 6, 3, &[(8, 1), (8, 2)]);
        assert!(!ready(&holes, &retries), "过时进度不能交叉配对");
    }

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
