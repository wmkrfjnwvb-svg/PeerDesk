//! 开编准入是一次只读判断。应用、编码器和网络压力必须可以同时解释。
// 保留 v1 的两条不同时间窗。长窗只负责判断旧帧是否还应阻塞新输入。
const WINDOW_EXTRA_US: u64 = 50_000;
const RECENT_EXTRA_US: u64 = 100_000;

/// 两种尺寸请求可以重叠。只有开编才一起消费。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Refresh {
    pub view: bool,
    pub restore: bool,
}

/// 各生产者只陈述自己的需求。开编条件另由 Opportunity 决定。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Demand {
    /// 采集端积压了新的内容，不等同于已经收到输入序号。
    pub changed: bool,
    /// 编码器请求继续交画面。同步编码器内部也可能在等待修复。
    pub encoder: bool,
    /// 分离编码线程还有丢失通知未交给下一项任务。
    pub loss_notice: bool,
    pub refresh: Refresh,
}

impl Demand {
    #[must_use]
    pub const fn wanted(self) -> bool {
        self.changed
            || self.encoder
            || self.loss_notice
            || self.refresh.view
            || self.refresh.restore
    }
}

/// 发布帧体字节的在途约束，独立于网络估计器和编码线程。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admission {
    pub key_pending: bool,
    pub follow_repair: bool,
    pub input_slot_busy: bool,
    pub awaiting_input_receipt: bool,
    pub recent_bytes: u64,
    pub reference_reserve: u64,
    pub rate_window_bytes: u64,
    pub frame_floor_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    Reference,
    InFlight,
    Pacer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Start,
    Encoding,
    Unchanged,
    Cadence,
    Network(Block),
}

#[derive(Debug, Clone, Copy)]
pub struct Opportunity {
    pub wanted: bool,
    pub due: bool,
    pub encoding: bool,
    pub pacer_busy: bool,
    pub admission: Admission,
}

impl Admission {
    pub(super) fn recent_us(rtt_us: u64) -> u64 {
        rtt_us.saturating_add(RECENT_EXTRA_US)
    }

    pub(super) fn rate_window(rtt_us: u64, target_bps: u64) -> u64 {
        target_bps.saturating_mul(rtt_us.saturating_add(WINDOW_EXTRA_US)) / 8_000_000
    }

    pub(super) fn new(
        rtt_us: u64,
        target_bps: u64,
        previous_share: usize,
        recent_bytes: u64,
        key_pending: bool,
    ) -> Self {
        Self {
            key_pending,
            follow_repair: false,
            input_slot_busy: false,
            awaiting_input_receipt: false,
            recent_bytes,
            reference_reserve: 0,
            rate_window_bytes: Self::rate_window(rtt_us, target_bps),
            frame_floor_bytes: u64::try_from(previous_share)
                .unwrap_or(u64::MAX)
                .saturating_mul(2),
        }
    }

    #[must_use]
    pub fn over_window(self) -> bool {
        self.recent_bytes.saturating_add(self.reference_reserve)
            > self.rate_window_bytes.max(self.frame_floor_bytes)
    }

    #[must_use]
    pub fn reference_blocked(self) -> bool {
        self.key_pending && !self.follow_repair
    }

    #[must_use]
    pub fn blocked(self) -> bool {
        self.reference_blocked()
            || self.over_window()
            || self.input_slot_busy
            || self.awaiting_input_receipt
    }
}

impl Opportunity {
    #[must_use]
    pub fn transport(self) -> Option<Block> {
        if self.admission.reference_blocked() {
            Some(Block::Reference)
        } else if self.admission.blocked() {
            Some(Block::InFlight)
        } else if self.pacer_busy {
            Some(Block::Pacer)
        } else {
            None
        }
    }

    /// 编码忙、无输入、尚未到下一拍，都不能单凭网络同时受限就记为拥塞。
    #[must_use]
    pub fn decision(self) -> Decision {
        if self.encoding {
            Decision::Encoding
        } else if !self.wanted {
            Decision::Unchanged
        } else if !self.due {
            Decision::Cadence
        } else {
            self.transport().map_or(Decision::Start, Decision::Network)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> Opportunity {
        Opportunity {
            wanted: true,
            due: true,
            encoding: false,
            pacer_busy: false,
            admission: Admission {
                key_pending: false,
                follow_repair: false,
                input_slot_busy: false,
                awaiting_input_receipt: false,
                recent_bytes: 2000,
                reference_reserve: 0,
                rate_window_bytes: 1000,
                frame_floor_bytes: 2000,
            },
        }
    }

    #[test]
    fn activity_and_rate_windows_remain_distinct() {
        let admission = Admission::new(30_000, 800_000, 2500, 8000, false);
        assert_eq!(admission.rate_window_bytes, 8000);
        assert_eq!(admission.frame_floor_bytes, 5000);
        assert_eq!(Admission::recent_us(30_000), 130_000);
        assert!(!admission.blocked());
        assert_eq!(Admission::recent_us(u64::MAX), u64::MAX);
    }

    #[test]
    fn encoding_hides_no_reference_or_queue_pressure() {
        let mut input = ready();
        input.encoding = true;
        input.admission.key_pending = true;
        input.pacer_busy = true;
        assert_eq!(input.decision(), Decision::Encoding);
        assert_eq!(input.transport(), Some(Block::Reference));
        assert!(input.pacer_busy);
        input.encoding = false;
        assert_eq!(input.decision(), Decision::Network(Block::Reference));
        input.admission.key_pending = false;
        assert_eq!(input.decision(), Decision::Network(Block::Pacer));
    }

    #[test]
    fn both_limits_use_a_strict_comparison_and_keep_the_larger_window() {
        let mut input = ready();
        assert_eq!(input.decision(), Decision::Start);
        input.admission.recent_bytes += 1;
        assert_eq!(input.transport(), Some(Block::InFlight));
        input.admission.rate_window_bytes = 2001;
        assert_eq!(input.decision(), Decision::Start);
        input.admission.recent_bytes = 2002;
        input.pacer_busy = true;
        assert_eq!(input.decision(), Decision::Network(Block::InFlight));
    }

    #[test]
    fn a_blocked_transport_does_not_explain_an_absent_frame() {
        let mut input = ready();
        input.pacer_busy = true;
        input.wanted = false;
        input.due = false;
        assert_eq!(input.decision(), Decision::Unchanged);
        input.wanted = true;
        assert_eq!(input.decision(), Decision::Cadence);
        assert_eq!(input.transport(), Some(Block::Pacer));
    }
}
