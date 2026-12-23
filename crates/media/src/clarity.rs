//! 逐帧 QP 硬编的清晰度保护。应用在选 QP 之前，不改变发送份额、节拍或在途上限。
use super::{
    qp::{Kind, WIDE_MAX_QP},
    WIDE_BPS, WIDE_OFF_BPS,
};
use peerdesk_core::Time;

/// 同一轮短时排队的保护期限。不能靠连续收到低额度将它续期。
const HOLD_US: u64 = 200_000;

/// 记录当前硬编实例的实际输出及发送端是否已有充足链路额度。
#[derive(Default, Debug)]
pub struct HardwareClarity {
    clear: bool,
    wide: bool,
    discounted_at: Option<Time>,
}

impl HardwareClarity {
    /// 在取到码流后按实际输出顺序调用，异步硬编不能在提交时预记清晰。
    pub fn observe(&mut self, kind: Kind, slice_qp: Option<u8>) {
        if kind == Kind::Key {
            self.clear = false;
        }
        self.clear |= slice_qp.is_some_and(|q| q <= WIDE_MAX_QP);
    }

    /// 在每次计划前调用。仅原尺寸、无额外限制、反馈未过期的路径允许额外保护。
    /// rate 是发送端扣除安全余量和排队后的编码额度，link 是扣除之前的估计。
    #[must_use]
    pub fn protect(
        &mut self,
        kind: Kind,
        now: Option<Time>,
        rate: u64,
        link: u64,
        eligible: bool,
    ) -> bool {
        let Some(at) = now.filter(|_| eligible && link >= WIDE_BPS && rate > 0) else {
            *self = Self::default();
            return false;
        };
        if kind == Kind::Key {
            *self = Self::default();
        }
        if rate >= WIDE_BPS {
            self.wide = true;
            self.discounted_at = None;
        } else if self.wide && rate < WIDE_OFF_BPS {
            self.discounted_at.get_or_insert(at);
        }
        if self
            .discounted_at
            .is_some_and(|start| at < start || at.since(start) >= HOLD_US)
        {
            *self = Self::default();
            return false;
        }
        self.wide && self.clear && kind == Kind::Change
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(c: &mut HardwareClarity, kind: Kind, us: u64, rate: u64) -> bool {
        c.protect(kind, Some(Time(us)), rate, 18_000_000, true)
    }

    fn clear_wide() -> HardwareClarity {
        let mut c = HardwareClarity::default();
        assert!(!plan(&mut c, Kind::Refine, 0, 10_000_000));
        c.observe(Kind::Refine, Some(19));
        c
    }

    #[test]
    fn no_startup_exemption_after_a_clear_refine() {
        let mut c = HardwareClarity::default();
        assert!(!plan(&mut c, Kind::Change, 0, 10_472_000));
        c.observe(Kind::Change, Some(47));
        assert!(!plan(&mut c, Kind::Refine, 1, 10_472_000));
        c.observe(Kind::Refine, None);
        assert!(!plan(&mut c, Kind::Change, 2, 10_472_000));
        c.observe(Kind::Refine, Some(19));
        assert!(plan(&mut c, Kind::Change, 3, 6_594_000));
        assert!(!plan(&mut c, Kind::Refine, 4, 6_594_000));
        assert!(!plan(&mut c, Kind::Key, 5, 10_472_000));
        assert!(!plan(&mut c, Kind::Change, 6, 10_472_000));
    }

    #[test]
    fn the_first_discount_starts_one_bounded_window() {
        let mut c = clear_wide();
        let low = 3_499_000;
        assert!(plan(&mut c, Kind::Change, 1_000, low));
        assert!(plan(&mut c, Kind::Change, 170_000, low));
        assert!(plan(&mut c, Kind::Change, 200_999, 6_000_000));
        assert!(!plan(&mut c, Kind::Change, 201_000, low));
        assert!(!plan(&mut c, Kind::Change, 201_001, low));
        assert!(!plan(&mut c, Kind::Change, 201_002, 9_000_000));
        c.observe(Kind::Change, Some(30));
        assert!(plan(&mut c, Kind::Change, 201_003, 9_000_000));
    }

    #[test]
    fn a_drop_or_explicit_limit_cancels_protection_immediately() {
        for (now, rate, link, eligible) in [
            (Some(Time(1)), 3_000_000, 4_000_000, true),
            (Some(Time(1)), 3_000_000, 18_000_000, false),
            (Some(Time(1)), 0, 18_000_000, true),
            (None, 10_000_000, 18_000_000, true),
        ] {
            let mut c = clear_wide();
            assert!(!c.protect(Kind::Change, now, rate, link, eligible));
            assert!(!plan(&mut c, Kind::Change, 2, 4_000_000));
        }
    }
}
