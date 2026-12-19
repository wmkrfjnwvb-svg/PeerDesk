//! 局部原片出队速率。一个包串必须来自同次真实派发、同一帧、同一份
//! 完整且有序的报告。交网时间逐包保留，不用时间戳相等来猜批次。
//! 不向容量估计器回灌样本，不把短时速率当成持续编码预算。
use crate::cc::report::{PacketKind, PacketResult, DELTA_UNIT_US};
use crate::pacer::MIN_BURST_PACKETS;
use crate::Time;

#[derive(Clone, Copy, Debug)]
pub(in crate::media) struct Sample {
    pub frame: u32,
    pub sent: Time,
    pub send_us: u64,
    pub arrival_us: u64,
    pub packets: u64,
    pub batches: u64,
    pub bps: u64,
}

#[derive(Default)]
struct Train {
    batch: u32,
    frame: u32,
    start: Time,
    first: Time,
    packets: u64,
    bytes: u64,
    send_us: u64,
    arrival_us: u64,
}

// 同一份反馈可能包含同一帧的多次短派发。只累计各批内部跨度，
// 不跨批计算时间差，也不把计时器空转算成链路服务时间。
#[derive(Default)]
struct Totals {
    frame: u32,
    start: Time,
    batches: u64,
    packets: u64,
    bytes: u64,
    send_us: u64,
    arrival_us: u64,
}

impl Totals {
    fn add(&mut self, train: &Train) -> Option<Sample> {
        if self.batches == 0 || self.frame != train.frame {
            *self = Self {
                frame: train.frame,
                start: train.start,
                ..Self::default()
            };
        }
        self.batches += 1;
        self.packets += train.packets;
        self.bytes = self.bytes.saturating_add(train.bytes);
        self.send_us = self.send_us.saturating_add(train.send_us);
        self.arrival_us = self.arrival_us.saturating_add(train.arrival_us);
        if self.arrival_us < 4 * DELTA_UNIT_US {
            return None;
        }
        // 每一批都排除首包的字节，再为该批独立预留一格量化误差。
        let span = self
            .arrival_us
            .saturating_add(self.batches.saturating_mul(DELTA_UNIT_US));
        Some(Sample {
            frame: self.frame,
            sent: self.start,
            send_us: self.send_us,
            arrival_us: self.arrival_us,
            packets: self.packets,
            batches: self.batches,
            bps: self.bytes.saturating_mul(8_000_000) / span,
        })
    }
}

#[derive(Default)]
pub(super) struct Report {
    train: Train,
    totals: Totals,
    latest: Option<Sample>,
    first_rx: Option<Time>,
    previous: Option<(Time, Time)>,
    missing: bool,
    reordered: bool,
    compressed: bool,
}

impl Report {
    fn finish(&mut self) {
        // 有序但到达跨度比发端更短时，不能沿用旧的快样本。
        let train = std::mem::take(&mut self.train);
        if train.packets < MIN_BURST_PACKETS {
            return;
        }
        if train.arrival_us < train.send_us {
            self.compressed = true;
        } else if train.arrival_us != 0 {
            if let Some(sample) = self.totals.add(&train) {
                self.latest = Some(sample);
            }
        }
    }

    pub(super) fn record(&mut self, batch: Option<u32>, packet: &PacketResult) {
        let Some(rx) = packet.recv_time else {
            self.missing = true;
            return;
        };
        self.first_rx.get_or_insert(rx);
        let tx = packet.sent.send_time;
        if self
            .previous
            .replace((tx, rx))
            .is_some_and(|(a, b)| tx < a || rx < b)
        {
            self.reordered = true;
        }
        let (Some(batch), Some(frame), PacketKind::Media) =
            (batch, packet.sent.frame, packet.sent.kind)
        else {
            self.finish();
            return;
        };
        if self.train.packets == 0 || self.train.batch != batch || self.train.frame != frame {
            self.finish();
            self.train = Train {
                batch,
                frame,
                start: tx,
                first: rx,
                packets: 1,
                ..Train::default()
            };
        } else {
            self.train.send_us = tx.since(self.train.start);
            self.train.arrival_us = rx.since(self.train.first);
            self.train.packets += 1;
            self.train.bytes += u64::from(packet.sent.size);
        }
    }
}

#[derive(Default)]
pub(super) struct Window {
    serial: u32,
    remaining: usize,
    latest: Option<(Time, Sample)>,
    last_gap: Option<Time>,
    invalidated: Option<Time>,
    last_rx: Option<Time>,
}

impl Window {
    pub(super) fn begin(&mut self, count: usize) {
        self.serial = self.serial.wrapping_add(1);
        self.remaining = if u64::try_from(count).is_ok_and(|n| n >= MIN_BURST_PACKETS) {
            count
        } else {
            0
        };
    }

    pub(super) fn dispatched(&mut self, rate: Option<u64>) -> Option<u32> {
        if rate.is_none() {
            self.remaining = 0;
        }
        self.remaining = self.remaining.checked_sub(1)?;
        Some(self.serial)
    }

    // 排队或反馈变慢时撤回加速资格。恢复后需要新的交付证据。
    pub(super) fn suspend(&mut self, now: Time) {
        self.latest = None;
        self.invalidated = Some(now);
    }

    pub(super) fn loss(&mut self, now: Time) {
        self.latest = None;
        self.last_gap = Some(now);
    }

    pub(super) fn change_path(&mut self, now: Time) {
        self.loss(now);
        self.remaining = 0;
        self.invalidated = Some(now);
        self.last_rx = None;
    }

    pub(super) fn reported(&mut self, now: Time, mut report: Report, complete: bool) {
        if report.missing {
            self.loss(now);
        } else if !complete || report.reordered || report.previous.is_some_and(|(tx, _)| tx > now) {
            self.latest = None;
        } else {
            // 完整且递增的序号范围也可能在接收端跨报告乱序。
            // 两个时刻都来自接收时钟，不与本地时钟比较。
            let reversed = self
                .last_rx
                .zip(report.first_rx)
                .is_some_and(|(last, first)| first < last);
            if let Some((_, rx)) = report.previous {
                self.last_rx = Some(rx);
            }
            report.finish();
            if reversed || report.compressed {
                self.latest = None;
            } else if let Some(s) = report.latest {
                if s.sent.plus(s.send_us) <= now
                    && self
                        .latest
                        .is_none_or(|(at, old)| at <= now && old.sent <= s.sent)
                {
                    self.latest = Some((now, s));
                }
            }
        }
    }

    pub(super) fn recent(&self, now: Time, frame: u32, deadline_us: u64) -> Option<Sample> {
        let (at, s) = self.latest?;
        let age = deadline_us.min(3 * super::super::office::PERIOD_US);
        (s.sent <= at
            && at <= now
            && now.since(at) <= super::super::office::PERIOD_US
            && now.since(s.sent) <= age
            && frame >= s.frame
            && frame - s.frame <= 1
            && self.invalidated.is_none_or(|t| s.sent > t)
            && self
                .last_gap
                .is_none_or(|t| now.since(t) >= deadline_us && s.sent > t))
        .then_some(s)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::cc::report::SentPacket;

    fn packet(i: u32) -> PacketResult {
        PacketResult {
            sent: SentPacket {
                seq: 100 + i,
                send_time: Time(1000 + 20 * u64::from(i)),
                size: 1200,
                kind: PacketKind::Media,
                frame: Some(18),
            },
            // 首尾相差 1500 µs，接收端和本地的时钟原点无关。
            recv_time: Some(Time(777_000 + 500 * u64::from(i))),
        }
    }

    fn report(change: impl Fn(u32, &mut Option<u32>, &mut PacketResult)) -> Report {
        let mut r = Report::default();
        for i in 0..4 {
            let mut p = packet(i);
            let mut batch = Some(73);
            change(i, &mut batch, &mut p);
            r.record(batch, &p);
        }
        r
    }

    #[test]
    fn only_successful_sends_in_one_real_dispatch_are_grouped() {
        let mut window = Window::default();
        window.begin(4);
        let first = window.dispatched(Some(123)).unwrap();
        for _ in 1..4 {
            assert_eq!(window.dispatched(Some(123)), Some(first));
        }
        assert_eq!(window.dispatched(Some(123)), None);
        window.begin(5);
        assert_ne!(window.dispatched(Some(123)).unwrap(), first);
        assert_eq!(window.dispatched(None), None);
        assert_eq!(window.dispatched(Some(123)), None);
        window.begin(3);
        assert_eq!(window.dispatched(Some(123)), None);
    }

    #[test]
    fn the_sample_uses_two_clocks_and_expires_from_the_first_send() {
        let mut w = Window::default();
        w.reported(Time(8000), report(|_, _, _| {}), true);
        let sample = w.recent(Time(8000), 18, 200_000).unwrap();
        assert_eq!(
            (sample.send_us, sample.arrival_us, sample.packets),
            (60, 1500, 4)
        );
        assert_eq!(sample.bps, 3600 * 8_000_000 / 1750);
        assert!(w.recent(Time(9000), 19, 200_000).is_some());
        assert!(w.recent(Time(9000), 20, 200_000).is_none());
        assert!(w.recent(Time(9000), 17, 200_000).is_none());
        assert!(w.recent(Time(7000), 19, 200_000).is_none());
        assert!(w.recent(Time(9000), 19, 7999).is_none());
        assert!(w.recent(Time(101_000), 19, 200_000).is_none());
        w.change_path(Time(10_000));
        w.reported(Time(11_000), report(|_, _, _| {}), true);
        assert!(w.recent(Time(12_000), 19, 1000).is_none());
    }

    fn short_trains(first: u32, end: u32, change_frame: bool) -> Report {
        let mut r = Report::default();
        for i in first..end {
            let mut p = packet(i);
            let batch = i / 4;
            p.sent.send_time = p.sent.send_time.plus(2000 * u64::from(batch));
            p.recv_time = Some(Time(
                777_000 + 2000 * u64::from(batch) + 250 * u64::from(i % 4 / 2),
            ));
            if change_frame && batch >= 2 {
                p.sent.frame = Some(19);
            }
            r.record(Some(batch), &p);
        }
        r
    }

    #[test]
    fn short_trains_pay_for_each_quantized_span_and_skip_each_first_packet() {
        let mut w = Window::default();
        w.reported(Time(8000), short_trains(0, 16, false), true);
        let s = w.recent(Time(8000), 18, 200_000).unwrap();
        assert_eq!((s.sent, s.send_us, s.arrival_us), (Time(1000), 240, 1000));
        assert_eq!((s.batches, s.packets), (4, 16));
        assert_eq!(s.bps, 4 * 3600 * 8_000_000 / 2000);
    }

    #[test]
    fn no_accumulation_across_frames_reports_partial_batches_or_future_sends() {
        let mut w = Window::default();
        w.reported(Time(8000), short_trains(0, 8, false), true);
        w.reported(Time(8000), short_trains(8, 16, false), true);
        w.reported(Time(8000), short_trains(0, 16, true), true);
        w.reported(Time(8000), short_trains(0, 15, false), true);
        assert!(w.recent(Time(8000), 19, 200_000).is_none());
        w.reported(Time(7000), short_trains(0, 16, false), true);
        assert!(w.recent(Time(8000), 18, 200_000).is_none());
    }

    #[test]
    fn mixed_batches_media_or_timeline_cannot_certify_a_train() {
        for case in 0..11 {
            let mut w = Window::default();
            let r = report(|i, batch, p| {
                if i == 2 {
                    match case {
                        0 => *batch = None,
                        1 => *batch = Some(74),
                        2 => p.sent.frame = Some(19),
                        3 => p.sent.kind = PacketKind::Retransmit,
                        4 => p.sent.kind = PacketKind::Probe(10),
                        5 => p.sent.frame = None,
                        6 => p.recv_time = None,
                        7 => p.recv_time = Some(Time(777_100)),
                        _ => {}
                    }
                }
                if case == 8 {
                    p.sent.send_time = Time(1000 + 600 * u64::from(i));
                }
                if case == 9 {
                    p.recv_time = Some(Time(777_000 + 250 * u64::from(i)));
                }
            });
            w.reported(Time(8000), r, case != 10);
            assert!(w.recent(Time(8000), 18, 200_000).is_none(), "case {case}");
        }
    }

    #[test]
    fn compressed_delivery_revokes_prior_headroom_even_if_in_order() {
        let mut w = Window::default();
        w.reported(Time(8000), report(|_, _, _| {}), true);
        let compressed = report(|i, _, p| p.sent.send_time = Time(4000 + 600 * u64::from(i)));
        w.reported(Time(9000), compressed, true);
        assert!(w.recent(Time(9000), 18, 200_000).is_none());
    }

    #[test]
    fn an_older_train_does_not_displace_a_newer_one() {
        let mut w = Window::default();
        let newer = report(|_, _, p| {
            p.sent.send_time = p.sent.send_time.plus(2000);
            p.sent.frame = Some(19);
        });
        w.reported(Time(8000), newer, true);
        w.reported(
            Time(9000),
            report(|_, _, p| {
                p.recv_time = p.recv_time.map(|t| t.plus(3000));
            }),
            true,
        );
        assert_eq!(w.recent(Time(9000), 19, 200_000).unwrap().frame, 19);
    }

    #[test]
    fn advancing_sends_with_receiver_time_reversal_revoke_headroom() {
        let mut w = Window::default();
        w.reported(Time(8000), report(|_, _, _| {}), true);
        let later = report(|_, _, p| {
            p.sent.send_time = p.sent.send_time.plus(3000);
            p.recv_time = p.recv_time.map(|t| t.plus(1000));
        });
        w.reported(Time(9000), later, true);
        assert!(w.recent(Time(9000), 18, 200_000).is_none());
    }

    #[test]
    fn feedback_from_before_a_queue_spike_cannot_reactivate_the_grant() {
        let mut w = Window::default();
        w.suspend(Time(3000));
        w.reported(Time(8000), report(|_, _, _| {}), true);
        assert!(w.recent(Time(8000), 18, 200_000).is_none());
        let newer = report(|_, _, p| {
            p.sent.send_time = p.sent.send_time.plus(4000);
            p.recv_time = p.recv_time.map(|t| t.plus(5000));
        });
        w.reported(Time(9000), newer, true);
        assert!(w.recent(Time(9000), 18, 200_000).is_some());
    }

    #[test]
    fn a_silent_feedback_path_expires_even_a_recent_train() {
        let mut w = Window::default();
        w.reported(Time(8000), report(|_, _, _| {}), true);
        let at = Time(8000).plus(super::super::super::office::PERIOD_US);
        assert!(w.recent(at, 18, 200_000).is_some());
        assert!(w.recent(at.plus(1), 18, 200_000).is_none());
    }

    #[test]
    fn a_late_gap_invalidates_the_entire_report_and_prior_headroom() {
        let mut w = Window::default();
        w.reported(Time(8000), report(|_, _, _| {}), true);
        let mut r = report(|_, _, _| {});
        let mut gap = packet(4);
        gap.recv_time = None;
        r.record(None, &gap);
        w.reported(Time(9000), r, true);
        assert!(w.recent(Time(9000), 18, 200_000).is_none());
        w.reported(Time(10_000), report(|_, _, _| {}), true);
        assert!(w.recent(Time(10_000), 19, 200_000).is_none());
    }
}
