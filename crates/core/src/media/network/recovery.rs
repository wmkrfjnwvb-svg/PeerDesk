//! 极低速时，大帧发完才有整帧测量。只用本帧已确认的原片分段试发。
//! 试发上限不是容量证据，不写回编码预算或下一帧，不新增探测包。
use crate::cc::report::{PacketKind, PacketResult};
use crate::time::Time;

const FRESH_US: u64 = 200_000;
// 按最近回报耗时估算一轮可试发的字节，限制突然降速时的排队风险。
const MAX_TRIAL_BPS: u64 = 900_000;
const TRIAL_BYTES: u64 = 8_000;

#[derive(Default)]
struct Window {
    first: Option<(Time, Time, Time)>,
    last: Option<(Time, Time)>,
    bytes: u64,
    packets: u32,
}

pub(super) struct Recovery {
    pub(super) frame: u32,
    after: Time,
    confirmed: Option<Time>,
    min_transit: Option<i128>,
    limit: u64,
    trial_bps: u64,
    window: Window,
}

impl Recovery {
    pub(super) fn new(now: Time, frame: u32) -> Self {
        Self {
            frame,
            after: now,
            confirmed: None,
            min_transit: None,
            limit: MAX_TRIAL_BPS,
            trial_bps: 0,
            window: Window::default(),
        }
    }

    pub(super) fn cap(&mut self, rate: u64) {
        self.limit = MAX_TRIAL_BPS.min(rate);
    }

    pub(super) fn confirmed(&self) -> bool {
        self.confirmed.is_some()
    }

    fn fresh(&self, now: Time, at: Time) -> bool {
        let latest = self.window.last.map_or(at, |(t, _)| at.max(t));
        now.since(latest) <= FRESH_US
    }

    pub(super) fn trial(&self, now: Time) -> Option<(u32, u64)> {
        self.fresh(now, self.confirmed?)
            .then_some((self.frame, self.trial_bps))
    }

    // false 表示撤销整帧的试发资格。先审完整份报告，不能越过同批尾部的丢包。
    pub(super) fn report(&mut self, now: Time, packets: &[PacketResult]) -> bool {
        if self.confirmed.is_some_and(|t| !self.fresh(now, t))
            || packets.iter().any(|p| p.recv_time.is_none())
        {
            return false;
        }
        for p in packets {
            let s = p.sent.send_time;
            if p.sent.kind != PacketKind::Media || p.sent.frame != Some(self.frame) {
                continue;
            }
            let Some(r) = p.recv_time else { return false };
            // 窗口互不复用测速样本，但过渡期回报也可证明排队。两次时差相减抵消时钟偏移。
            let transit = i128::from(r.micros()) - i128::from(s.micros());
            let base = self.min_transit.get_or_insert(transit);
            if now.since(s) > FRESH_US || transit - *base > 10_000 {
                return false;
            }
            *base = transit.min(*base);
            if s < self.after {
                continue;
            }
            let w = &mut self.window;
            if w.last.is_some_and(|(a, b)| s < a || r < b) {
                return false;
            }
            // 同一批次的多个包不能充当多次独立测速，只取每个发送时刻的首包。
            if w.last.is_some_and(|(a, _)| a == s) {
                continue;
            }
            w.last = Some((s, r));
            let Some((start, arrival, report)) = w.first else {
                w.first = Some((s, r, now));
                continue;
            };
            // 两个时钟分别作差。首包不计入跨度内的字节。
            w.bytes = w.bytes.saturating_add(u64::from(p.sent.size));
            w.packets += 1;
            let sent = s.since(start);
            let received = r.since(arrival);
            if w.packets < 4 || sent < 60_000 || now == report {
                continue;
            }
            if sent.abs_diff(received) > sent / 8 {
                return false;
            }
            let lower = w.bytes.saturating_mul(8_000_000) / sent.max(received);
            if lower < self.trial_bps * 4 / 5 {
                return false;
            }
            let feedback_cap = TRIAL_BYTES * 8_000_000 / now.since(s).max(1);
            self.trial_bps = (lower.saturating_mul(3) / 2)
                .min(self.limit)
                .min(feedback_cap);
            self.confirmed = Some(now);
            self.after = now;
            self.window = Window::default();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::report::SentPacket;

    fn original(seq: u32) -> PacketResult {
        let t = Time::from_millis(u64::from(seq) * 50);
        PacketResult {
            sent: SentPacket {
                seq,
                send_time: t,
                size: 1_000,
                kind: PacketKind::Media,
                frame: Some(7),
            },
            recv_time: Some(t.plus(1_020_000)),
        }
    }

    fn measured() -> Recovery {
        let mut r = Recovery::new(Time::ZERO, 7);
        for seq in 0..=4 {
            let p = original(seq);
            assert!(r.report(p.sent.send_time.plus(50_000), &[p]));
        }
        r
    }

    #[test]
    fn approval_expires_and_any_new_gap_revokes_it() {
        let mut r = measured();
        let now = Time(250_000);
        assert_eq!(r.trial(now), Some((7, 240_000)));
        assert!(r.trial(now.plus(200_001)).is_none());
        assert!(!r.report(
            now.plus(10_000),
            &[PacketResult {
                recv_time: None,
                ..original(5)
            }]
        ));
    }

    #[test]
    fn reject_batching_delay_growth_and_stale_feedback() {
        let mut r = Recovery::new(Time::ZERO, 7);
        assert!(r.report(Time(200_000), &(0..=4).map(original).collect::<Vec<_>>()));
        assert_eq!(r.trial(Time(200_000)), None);
        assert!(!r.report(Time(500_000), &[original(5)]));
        let mut r = measured();
        assert!(r.report(Time(300_000), &[original(5)]));
        let slow = PacketResult {
            recv_time: Some(Time(1_335_000)),
            ..original(6)
        };
        assert!(!r.report(Time(360_000), &[slow]));
    }

    #[test]
    fn growth_between_measurement_windows_cancels_the_trial() {
        let mut r = measured();
        // 上个窗口末包在 200ms 发，250ms 确认。这个包在二者之间已经发出。
        let mut delayed = original(5);
        delayed.sent.send_time = Time(220_000);
        delayed.recv_time = Some(Time(1_251_000));
        assert!(!r.report(Time(300_000), &[delayed]));
    }

    #[test]
    fn co_sent_packets_do_not_count_as_distinct_intervals() {
        let mut r = Recovery::new(Time::ZERO, 7);
        assert!(r.report(Time(50_000), &[original(0)]));
        assert!(r.report(Time(150_000), &[original(2); 5]));
        assert!(r.trial(Time(150_000)).is_none());
    }

    #[test]
    fn use_only_originals_of_this_frame_and_disjoint_send_windows() {
        let mut r = measured();
        for seq in 5..=9 {
            let mut p = original(seq);
            p.sent.kind = PacketKind::Retransmit;
            let mut other = original(seq);
            other.sent.frame = Some(8);
            assert!(r.report(p.sent.send_time, &[p, other]));
        }
        assert_eq!(r.trial(Time(450_001)), None);
    }
}
