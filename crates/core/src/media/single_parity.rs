//! 连续小变化按已确认的短窗口分摊单片校验的向上取整。
use super::{Feedback, Time};

#[derive(Default)]
pub(super) struct SingleParity;

impl SingleParity {
    pub fn observe(&mut self, _now: Time, _rtt: u64, _feedback: &Feedback) {}
    pub fn gap(&mut self, _now: Time, _rtt: u64) {}
    pub fn ratio(&mut self, _now: Time, base: u16) -> u16 {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const RTT: u64 = 50_000;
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
