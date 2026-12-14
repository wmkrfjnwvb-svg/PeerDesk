//! 探测组：一小串填充包，由节奏器按指定速率发出，接收端只记到达时间、丢弃内容；
//! 发送端按到达报告算出链路能不能撑住这个速率（起步探测、静止探测，见 [`crate::media::MediaSender`]；
//! 测量见 [`crate::framecc`]）。

/// 探测包的大小（字节）。
pub const PROBE_PACKET_BYTES: u32 = 1200;

/// 一组探测：按 `target_bps` 发 `packets` 个包。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeCluster {
    /// 组号。
    pub id: u32,
    /// 目标速率。
    pub target_bps: u64,
    /// 包数。
    pub packets: u32,
}

impl ProbeCluster {
    /// 时间跨度从第一个包交网算到最后一个包。保留估计器最小样本，包头下限由节奏器保证。
    #[must_use]
    pub fn packet_bytes(self, span_us: u64) -> u32 {
        if self.packets < 2 {
            return PROBE_PACKET_BYTES;
        }
        let count = u64::from(self.packets);
        let available = self.target_bps.saturating_mul(span_us) / 8_000_000;
        let minimum = crate::framecc::MIN_LENGTH.div_ceil(count);
        let wire = (available / (count - 1)).max(minimum);
        u32::try_from(wire)
            .unwrap_or(u32::MAX)
            .min(PROBE_PACKET_BYTES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_probe_keeps_a_measurable_sample_and_a_fast_one_obeys_the_wire_cap() {
        let mut g = ProbeCluster {
            id: 1,
            target_bps: 100_000,
            packets: 16,
        };
        assert_eq!(g.packet_bytes(30_000), 125);
        g.target_bps = 30_000_000;
        assert_eq!(g.packet_bytes(30_000), PROBE_PACKET_BYTES);
        g.packets = 1;
        assert_eq!(g.packet_bytes(30_000), PROBE_PACKET_BYTES);
    }
}
