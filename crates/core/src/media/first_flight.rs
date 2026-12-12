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
    samples: Vec<(Time, Time, u32)>,
}

impl FirstFlight {
    pub fn new(wire: u64, start: u64, limit: u64) -> Self {
        // 按实际分片量算出 200 ms 发完需要的速率。它只是探测上界。
        let ceiling = wire.saturating_mul(40).min(limit).max(1);
        Self {
            pace: (start.saturating_mul(3) / 2).min(ceiling).max(1),
            ceiling,
            since: Time::ZERO,
            samples: Vec::new(),
        }
    }

    pub fn report(&mut self, now: Time, results: &[PacketResult]) {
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
            self.pace = self.pace.min(bps).max(1);
            self.ceiling = self.pace;
        } else {
            self.pace = self.ceiling.min(self.pace.max(bps.saturating_mul(3)));
        }
        self.samples.clear();
        self.since = now;
    }

    fn window(&self) -> Option<(u64, u64, u64)> {
        if self.samples.len() < 6 {
            return None;
        }
        let first = self.samples.iter().min_by_key(|s| s.0)?;
        let sent = self.samples.iter().map(|s| s.0).max()?.since(first.0);
        let received = self
            .samples
            .iter()
            .map(|s| s.1)
            .max()?
            .since(self.samples.iter().map(|s| s.1).min()?);
        // 忽略批读和节奏器的一次突发。
        if sent < 30_000 || received < 4_000 {
            return None;
        }
        let bytes = self.samples.iter().map(|s| u64::from(s.2)).sum::<u64>() - u64::from(first.2);
        Some((
            sent,
            received,
            bytes.saturating_mul(8_000_000) / sent.max(received),
        ))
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
