//! 手上的变化等着交给编码器时，每一段时间算在当时挡住它的原因上。只读，不影响会话。

use crate::stages::Blocked;
use peerdesk_core::media::admission::Decision;
use peerdesk_core::Time;

/// 从上一次问调度起，等待算在谁头上。
#[derive(Debug, Default)]
pub(super) struct Gate {
    total: Blocked,
    since: Option<(Time, Decision)>,
}

impl Gate {
    fn settle(&mut self, now: Time) {
        let Some((at, decision)) = self.since.take() else {
            return;
        };
        let us = now.since(at);
        match decision {
            Decision::Cadence => self.total.cadence += us,
            Decision::Encoding => self.total.encoder += us,
            Decision::Network(_) => self.total.network += us,
            Decision::Start | Decision::Unchanged => {}
        }
    }

    /// 问过一次调度。
    pub(super) fn asked(&mut self, now: Time, pending: bool, decision: Decision) {
        self.settle(now);
        self.since = pending.then_some((now, decision));
    }

    /// 变化交给编码器了，取走这一次的账。
    pub(super) fn start(&mut self, now: Time) -> Blocked {
        self.settle(now);
        std::mem::take(&mut self.total)
    }
}

/// 种子和序号打散成一个数。
pub(super) const fn mix(seed: u64, step: u64) -> u64 {
    let mut x = seed.wrapping_add(step).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::media::admission::Block;

    #[test]
    fn waiting_is_charged_to_whatever_blocked_it() {
        let mut g = Gate::default();
        g.asked(Time(0), true, Decision::Cadence);
        g.asked(Time(7), true, Decision::Encoding);
        g.asked(Time(10), true, Decision::Network(Block::Pacer));
        g.asked(Time(15), true, Decision::Start);
        let b = g.start(Time(15));
        assert_eq!((b.cadence, b.encoder, b.network), (7, 3, 5));
        // 手上没有变化时不记
        g.asked(Time(20), false, Decision::Cadence);
        g.asked(Time(30), true, Decision::Start);
        assert_eq!(g.start(Time(30)), Blocked::default());
    }
}
