use crate::time::Time;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_overlap_measured_inter_work_with_the_repair_round_trip() {
        let mut cost = InterCost::default();
        cost.observe(false, 160_000);
        cost.observe(false, 90_000);
        cost.observe(true, 180_000);
        assert_eq!(cost.available(), 90_000);
        let sent = Time(9_432_000);
        let wait = 180_000;
        assert!(!cost.ready(Time(9_499_000), wait, [Some(sent)]));
        assert!(cost.ready(Time(9_522_000), wait, [Some(sent)]));
        assert!(!cost.ready(Time(9_522_000), wait, [Some(sent), None]));
        assert!(!cost.ready(Time(9_522_000), wait, [Some(sent), Some(Time(9_480_000))]));
        assert!(cost.ready(Time(9_572_000), wait, [Some(sent), Some(Time(9_480_000))]));
    }

    #[test]
    fn no_retransmit_does_not_delay_and_cost_is_scoped_to_one_group() {
        let mut cost = InterCost::default();
        assert!(cost.ready(Time(1), 60, []));
        assert!(!cost.ready(Time(1), 60, [Some(Time(1))]));
        cost.observe(false, 20);
        cost.observe(true, 50);
        cost.observe(false, 40);
        cost.observe(true, 20);
        assert_eq!(cost.available(), 40);
        cost.observe(true, 100);
        assert_eq!(cost.available(), 0);
    }
}
