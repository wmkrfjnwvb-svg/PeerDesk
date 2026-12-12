//! 原尺寸 IDR 的探测实验。只管首帧发送节奏，不把未闭合帧当成容量样本。

use crate::cc::report::PacketResult;
use crate::Time;

#[derive(Debug, Default)]
pub(super) enum Start {
    #[default]
    Off,
    Armed,
    Sending(FirstFlight),
}

#[derive(Debug)]
pub(super) struct FirstFlight {
    pub pace: u64,
    ceiling: u64,
    since: Time,
    newest_ack: Option<Time>,
    samples: Vec<(Time, Time, u32)>,
}

impl FirstFlight {
    pub fn new(wire: u64, start: u64, limit: u64) -> Self {
        // 按实际分片量算出 200 ms 发完需要的速率。它只是探测上界。
        let ceiling = wire.saturating_mul(40).min(limit).max(1);
        Self {
            pace: (start.saturating_mul(5) / 4).min(ceiling).max(1),
            ceiling,
            since: Time::ZERO,
            newest_ack: None,
            samples: Vec::new(),
        }
    }

    // 接收端请求所有尚未收到的分片，可能包括仍在路上的尾部。等更晚发的原包
    // 确实到了再补洞。尾包没有更晚的证据，最多多等一个往返。
    pub fn resend_delay(&self, sent: Time, rtt: u64) -> u64 {
        if self.newest_ack.is_some_and(|at| at > sent) {
            0
        } else {
            rtt
        }
    }

    pub fn report(&mut self, now: Time, results: &[PacketResult]) {
        let ack = results
            .iter()
            .filter(|r| r.sent.frame == Some(1) && r.recv_time.is_some())
            .map(|r| r.sent.send_time)
            .max();
        self.newest_ack = self.newest_ack.max(ack);
        if self.pace >= self.ceiling {
            return;
        }
        for result in results {
            // 发送历史只结算一次。frame 已排除重传、纠错和填充。
            if result.sent.frame != Some(1) || result.sent.send_time < self.since {
                continue;
            }
            let Some(arrived) = result.recv_time else {
                self.pace = (self.pace / 2).max(1);
                self.ceiling = self.pace;
                return;
            };
            self.samples
                .push((result.sent.send_time, arrived, result.sent.size));
        }
        let Some((sent, received, bps)) = self.window() else {
            return;
        };
        // 单程时钟不对齐，只比跨度。若接收慢于发送，停止探测。
        if received > sent.saturating_mul(11) / 10 {
            self.pace = self.pace.min(bps.saturating_mul(95) / 100).max(1);
            self.ceiling = self.pace;
        } else {
            self.pace = self
                .ceiling
                .min(self.pace.max(bps.min(self.pace).saturating_mul(3)));
        }
        self.samples.clear();
        self.since = now;
    }

    fn window(&self) -> Option<(u64, u64, u64)> {
        if self.samples.len() < 6 {
            return None;
        }
        // 起点一批的字节没有占用该时钟的后续跨度。发包可能同刻，但收包逐个串行，
        // 收发必须各自扣除起点字节。
        let span = |time: fn(&(Time, Time, u32)) -> Time| {
            let first = self.samples.iter().map(time).min()?;
            let us = self.samples.iter().map(time).max()?.since(first);
            let bytes = self
                .samples
                .iter()
                .filter(|s| time(s) > first)
                .map(|s| u64::from(s.2))
                .sum::<u64>();
            Some((us, bytes.saturating_mul(8_000_000).checked_div(us)?))
        };
        let (sent, send_bps) = span(|s| s.0)?;
        let (received, recv_bps) = span(|s| s.1)?;
        (sent >= 30_000 && received >= 4_000).then_some((sent, received, send_bps.min(recv_bps)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::report::{PacketKind, SentPacket};

    fn report(spacing: u64) -> Vec<PacketResult> {
        (0..8)
            .map(|n| PacketResult {
                sent: SentPacket {
                    seq: n,
                    frame: Some(1),
                    kind: PacketKind::Media,
                    send_time: Time(u64::from(n) * 10_000),
                    size: 1200,
                },
                recv_time: Some(Time(2_000_000 + u64::from(n) * spacing)),
            })
            .collect()
    }

    #[test]
    fn only_new_delivery_can_raise_the_pace() {
        let mut f = FirstFlight::new(240_000, 700_000, 2_000_000);
        let initial = f.pace;
        let mut ignored = report(10_000);
        for p in &mut ignored {
            p.sent.frame = None;
        }
        f.report(Time(180_000), &ignored);
        assert_eq!(f.pace, initial);
        let delivered = report(10_000);
        f.report(Time(190_000), &delivered);
        assert!(f.pace > initial && f.pace <= 2_000_000);
        let raised = f.pace;
        f.report(Time(220_000), &delivered);
        assert_eq!(f.pace, raised);
    }

    #[test]
    fn a_burst_does_not_inflate_the_send_span_or_prove_tail_loss() {
        let mut f = FirstFlight::new(240_000, 700_000, 30_000_000);
        let initial = f.pace;
        let mut sample = report(10_000);
        for p in &mut sample {
            p.sent.send_time = Time(p.sent.send_time.micros().saturating_sub(30_000));
            p.recv_time = Some(p.sent.send_time.plus(800_000));
        }
        f.report(Time(200_000), &sample);
        assert_eq!(f.pace, 3 * 960_000.min(initial));
        assert_eq!(f.resend_delay(Time(30_000), 180_000), 0);
        assert_eq!(f.resend_delay(Time(40_000), 180_000), 180_000);
    }

    #[test]
    fn a_send_burst_can_arrive_as_separate_packets() {
        let mut f = FirstFlight::new(240_000, 700_000, 30_000_000);
        let mut sample = report(15_000);
        for p in &mut sample {
            p.sent.send_time = Time(p.sent.send_time.micros().saturating_sub(30_000));
        }
        f.report(Time(200_000), &sample);
        // 接收跨度 105 ms 含七个 1200 B 包，不是四个。
        assert_eq!(f.pace, 640_000 * 95 / 100);
    }

    #[test]
    fn bottleneck_or_loss_ends_acceleration() {
        for lost in [false, true] {
            let mut f = FirstFlight::new(240_000, 700_000, 30_000_000);
            let initial = f.pace;
            let mut sample = report(if lost { 10_000 } else { 15_000 });
            if lost {
                if let Some(p) = sample.last_mut() {
                    p.recv_time = None;
                }
            }
            f.report(Time(200_000), &sample);
            assert!(f.pace < initial);
        }
    }
}
