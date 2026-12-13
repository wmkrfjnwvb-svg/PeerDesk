//! 连续小变化按已确认的短窗口分摊单片校验的向上取整。
use super::{Feedback, Time};

#[derive(Default)]
pub(super) struct SingleParity {
    clean_until: Option<Time>,
    blocked_until: Option<Time>,
    last_floor: Option<u32>,
    credit: u16,
}

impl SingleParity {
    pub fn observe(&mut self, now: Time, rtt: u64, feedback: &Feedback) {
        if feedback.loss_permille > 0 {
            self.gap(now, rtt);
        } else if feedback.recv_bytes_per_s > 0
            && feedback.delivered & 1 != 0
            && feedback.floor != 0
            && self
                .last_floor
                .is_none_or(|last| (1..(1 << 31)).contains(&feedback.floor.wrapping_sub(last)))
            && self.blocked_until.is_none_or(|until| now >= until)
        {
            if self.clean_until.is_none_or(|until| now > until) {
                self.restart();
            }
            self.last_floor = Some(feedback.floor);
            self.clean_until = Some(now.plus(rtt));
        }
    }

    pub fn gap(&mut self, now: Time, rtt: u64) {
        self.blocked_until = Some(now.plus(rtt));
        self.clean_until = None;
        self.restart();
    }

    pub const fn restart(&mut self) {
        self.credit = 0;
    }

    /// 比例的单位是千分之一片。首片向上取整，结余只能给同一小变化序列。
    pub fn ratio(&mut self, now: Time, base: u16) -> u16 {
        if !(1..1000).contains(&base) || self.clean_until.is_none_or(|until| now > until) {
            self.restart();
            return base;
        }
        if self.credit >= base {
            self.credit -= base;
            return 0;
        }
        self.credit = self.credit + 1000 - base;
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const RTT: u64 = 50_000;

    #[test]
    fn a_delayed_watermark_cannot_renew_the_clean_interval() {
        let mut p = SingleParity::default();
        p.observe(Time(1), RTT, &clean());
        p.ratio(Time(2), 150);
        p.observe(
            Time(45_000),
            RTT,
            &Feedback {
                floor: 2,
                ..clean()
            },
        );
        assert_eq!(p.ratio(Time(51_000), 150), 150);
    }
    fn clean() -> Feedback {
        Feedback {
            floor: 3,
            delivered: 1,
            recv_bytes_per_s: 25_000,
            ..Feedback::default()
        }
    }

    #[test]
    fn ratio_is_rounded_across_confirmed_originals_not_per_frame() {
        let mut p = SingleParity::default();
        let mut sent = 0;
        for i in 1..=20_u64 {
            let t = Time(i * 30_000);
            let mut f = clean();
            f.floor += u32::try_from(i).unwrap();
            p.observe(t, RTT, &f);
            sent += u64::from(p.ratio(t, 150) > 0);
            assert_eq!(sent, (i * 150).div_ceil(1000));
        }
    }

    #[test]
    fn first_and_expired_frames_keep_their_own_protection() {
        let mut p = SingleParity::default();
        assert_eq!(p.ratio(Time(1), 150), 150);
        p.observe(Time(2), RTT, &clean());
        assert_eq!(p.ratio(Time(3), 150), 150);
        assert_eq!(p.ratio(Time(30_000), 150), 0);
        p.observe(Time(45_000), RTT, &Feedback::default());
        assert_eq!(p.ratio(Time(51_000), 150), 150);
    }

    #[test]
    fn missing_or_loss_overrides_a_clean_report_for_the_round() {
        for nack in [true, false] {
            let mut p = SingleParity::default();
            p.observe(Time(1), RTT, &clean());
            p.ratio(Time(2), 150);
            if nack {
                p.gap(Time(3), RTT);
            } else {
                p.observe(
                    Time(3),
                    RTT,
                    &Feedback {
                        loss_permille: 1,
                        ..clean()
                    },
                );
            }
            p.observe(Time(4), RTT, &clean());
            assert_eq!(p.ratio(Time(5), 150), 150);
            assert_eq!(p.ratio(Time(30_000), 150), 150);
        }
    }
}
