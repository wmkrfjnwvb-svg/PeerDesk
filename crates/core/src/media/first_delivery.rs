//! 只给首幅原尺寸 IDR 已经编码好的原片定节奏，不更改后续码率预算。
use super::{START_PROBE_MAX_US, START_PROBE_SPAN_US, START_PROBE_STEP};
use crate::cc::delivery::{State, Window};
use crate::cc::report::{PacketKind, PacketResult};
use crate::framecc::MIN_SPAN_US;
use crate::Time;

#[derive(Debug)]
pub(super) struct Prefix {
    pub pace: u64,
    limit: u64,
    window: Window,
    since: Option<Time>,
    newest_ack: Option<Time>,
    loss: bool,
    constrained: bool,
}

impl Prefix {
    /// 复用 6a763df 的尾片判断。收到更晚交网的原包才有缺洞证据，末尾最多再等一次往返。
    pub fn tail_wait(&self, sent: Time, rtt: u64) -> u64 {
        if self.newest_ack.is_some_and(|at| at > sent) {
            0
        } else {
            rtt
        }
    }

    pub fn new(rate: u64, max: u64, wire: u64) -> Self {
        // 不超过会话上限，也不超过一次既有启动探测时长送完整图的速率。
        let limit = max
            .min(wire.saturating_mul(8_000_000) / START_PROBE_SPAN_US)
            .max(1);
        Self {
            pace: rate.min(limit).max(1),
            limit,
            window: Window::default(),
            since: None,
            newest_ack: None,
            loss: false,
            constrained: false,
        }
    }

    pub fn observe(&mut self, now: Time, packets: &[PacketResult]) {
        for p in packets {
            if p.sent.kind != PacketKind::Media || p.sent.frame != Some(1) || p.sent.send_time > now
            {
                continue;
            }
            if p.recv_time.is_some() {
                self.newest_ack = self.newest_ack.max(Some(p.sent.send_time));
            }
            if self.since.is_some_and(|t| p.sent.send_time <= t) {
                continue;
            }
            self.loss |= p.recv_time.is_none();
            self.window.reported(now, std::slice::from_ref(p));
        }
        let sample = self
            .window
            .snapshot(now, START_PROBE_MAX_US, START_PROBE_MAX_US);
        let State::Measured { bps } = sample.state else {
            return;
        };
        if sample.send_us < START_PROBE_SPAN_US {
            return;
        }
        // 下行比实发多占一个最小测量窗，或有原片失踪时，只采信证据内可交付的速率。
        if self.loss || sample.receive_us > sample.send_us.saturating_add(MIN_SPAN_US) {
            self.constrained = true;
            self.pace = self.pace.min(bps).max(1);
        } else if !self.constrained {
            // 只探下一档。刚起步时同批发出的若干原包不能抬高探测基数。
            self.pace = self
                .pace
                .max(bps.min(self.pace).saturating_mul(START_PROBE_STEP))
                .min(self.limit);
        }
        self.window = Window::default();
        self.since = Some(now);
        self.loss = false;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use super::*;
    use crate::cc::report::SentPacket;

    fn report(send_start: u64, receive_step: u64) -> Vec<PacketResult> {
        (0..5u32)
            .map(|i| PacketResult {
                sent: SentPacket {
                    seq: i,
                    size: 1200,
                    kind: PacketKind::Media,
                    frame: Some(1),
                    send_time: Time(send_start + 10_000 * u64::from(i)),
                },
                recv_time: Some(Time(200_000 + receive_step * u64::from(i))),
            })
            .collect()
    }

    #[test]
    fn startup_requires_new_originals_after_each_decision() {
        let mut f = Prefix::new(960_000, 1_500_000, 250_000);
        let good = report(0, 10_000);
        for kind in [
            PacketKind::Probe(3),
            PacketKind::Retransmit,
            PacketKind::Media,
        ] {
            let mut ignored = good.clone();
            for p in &mut ignored {
                p.sent.kind = kind;
                p.sent.frame = None;
            }
            f.observe(Time(240_000), &ignored);
            assert_eq!(f.pace, 960_000);
        }
        f.observe(Time(245_000), &good);
        assert_eq!(f.pace, 1_500_000);
        f.observe(Time(450_000), &report(0, 25_000));
        assert_eq!(f.pace, 1_500_000);
    }

    #[test]
    fn missing_tail_waits_at_most_one_more_rtt_without_a_later_receipt() {
        let mut f = Prefix::new(1_000_000, 30_000_000, 250_000);
        let mut packets = report(0, 10_000);
        packets[4].recv_time = None;
        f.observe(Time(245_000), &packets);
        assert_eq!(f.tail_wait(Time(0), 180_000), 0);
        assert_eq!(f.tail_wait(Time(30_000), 180_000), 180_000);
        assert_eq!(f.tail_wait(Time(40_000), 180_000), 180_000);
    }

    #[test]
    fn compressed_and_lossy_windows_do_not_authorize_ramp() {
        for mut packets in [report(0, 0), report(0, 10_000), report(0, 20_000)] {
            if packets[1].recv_time == Some(Time(210_000)) {
                packets[2].recv_time = None;
            }
            let mut f = Prefix::new(960_000, 30_000_000, 250_000);
            f.observe(Time(340_000), &packets);
            assert!(f.pace <= 960_000);
            if packets[1].recv_time == Some(Time(220_000)) {
                assert!(f.pace <= 480_000);
            }
        }
    }
}
