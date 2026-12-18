//! 编码前的字节分配。只用开编时已知的观测，纯计算，不读时钟、不改变发送状态。

use super::{ContentPolicy, Feedback, Profile, FEC_FROM_LOSS_PERMILLE, FEC_MAX_PERMILLE};

/// 帧率低于 15 fps 时不再给单帧加量，除非配置上限本来就更低。
/// 2240×1400 软件编码实测 14 fps，见 docs/research/H-hw-encoder-quality.md 第 10 节。
pub(super) const BUDGET_MAX_INTERVAL_US: u64 = 66_667;
/// 旧策略按 50 ms 的目标时间扣排队，至少保留四分之一。
pub(super) const QUEUE_TARGET_US: u64 = 50_000;

/// 画像内置冗余与最近丢包率要求的冗余取大。实际分片时按当时的观测重算。
pub(super) fn fec_permille(base: u16, feedback: Option<Feedback>) -> u16 {
    let loss = feedback.map_or(0, |f| f.loss_permille);
    if loss < FEC_FROM_LOSS_PERMILLE {
        base
    } else {
        base.max(loss.saturating_mul(3).clamp(100, FEC_MAX_PERMILLE))
    }
}

/// 分配前的目标码率（不是链路容量）、帧率上限、网络画像和最近反馈。
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct Inputs {
    pub link_bps: u64,
    pub fps: u64,
    pub profile: Profile,
    pub feedback: Option<Feedback>,
    /// 先前校验或同源细化已证实的尾部排队，只扣实际经过的本地时间。
    pub(super) prior_age_us: u64,
}

/// 每步保留整数截断。画像包含基础纠错，分母只扣额外部分。
#[derive(Debug, Clone, Copy)]
pub struct Share {
    pub raw_bytes: u64,
    pub after_fec_bytes: u64,
    pub after_profile_bytes: u64,
    pub bytes: usize,
}

/// 帧按平滑间隔摊；编码器按帧率上限摊，避免慢采集使码率虚增。
#[derive(Debug, Clone, Copy)]
pub struct FrameBudget {
    pub inputs: Inputs,
    pub interval_us: u64,
    pub frame: Share,
    pub refinement: Option<Refinement>,
    /// 提前消费时连同大帧额度一起约束。不能靠谎报码率过期改变大帧策略。
    pub burst_limit: Option<usize>,
    pub encoder_interval_us: u64,
    pub encoder: Share,
    pub encoder_bps: u64,
    /// 自发送端最后一次收到包串速率或足量送达反馈起算。不是包龄。
    pub rate_age_us: Option<u64>,
    pub rate_stale_after_us: u64,
    pub big_frame_us: u64,
}

impl Inputs {
    #[must_use]
    pub fn extra_fec_permille(&self) -> u16 {
        let base = self.profile.fec_permille;
        fec_permille(base, self.feedback) - base
    }

    /// 编码分配实际扣除的时间。原始回报留在 feedback 供复核。
    #[must_use]
    pub fn queue_delay_us(&self) -> u64 {
        self.feedback
            .map_or(0, |f| u64::from(f.queue_delay_us))
            .saturating_sub(self.prior_age_us)
    }

    fn encoder_interval_us(&self) -> u64 {
        1_000_000 / self.fps
    }

    /// 只对实际发布帧的开编间隔平滑，每次靠近四分之一，向目标取整。
    fn interval(&self, previous: u64, gap: Option<u64>) -> u64 {
        let floor = self.encoder_interval_us();
        let cap = BUDGET_MAX_INTERVAL_US.max(floor);
        let gap = gap.unwrap_or(floor).clamp(floor, cap);
        let next = if gap >= previous {
            previous.saturating_add((gap - previous).div_ceil(4))
        } else {
            previous - (previous - gap).div_ceil(4)
        };
        next.clamp(floor, cap)
    }

    fn reserve(&self, raw: u64) -> (u64, u64) {
        let fec = raw.saturating_mul(1000) / (1000 + u64::from(self.extra_fec_permille()));
        let profile = fec.saturating_mul(u64::from(self.profile.safety_permille)) / 1000;
        (fec, profile)
    }

    pub(super) fn share(&self, interval_us: u64) -> Share {
        // 上限处直接除帧率，乘截断后的微秒数会少算字节。
        let raw_bytes = if interval_us <= self.encoder_interval_us() {
            self.link_bps / 8 / self.fps
        } else {
            self.link_bps.saturating_mul(interval_us) / 8_000_000
        };
        let (after_fec_bytes, after_profile_bytes) = self.reserve(raw_bytes);
        let left = QUEUE_TARGET_US
            .saturating_sub(self.queue_delay_us())
            .max(QUEUE_TARGET_US / 4);
        let bytes = after_profile_bytes.saturating_mul(left) / QUEUE_TARGET_US;
        Share {
            raw_bytes,
            after_fec_bytes,
            after_profile_bytes,
            bytes: usize::try_from(bytes).unwrap_or(usize::MAX),
        }
    }

    fn encoder_rate(&self, encoder: Share) -> u64 {
        u64::try_from(encoder.bytes)
            .unwrap_or(u64::MAX)
            .saturating_mul(8)
            .saturating_mul(self.fps)
    }

    pub(super) fn allocate(
        self,
        previous_us: u64,
        gap_us: Option<u64>,
        rate_age_us: Option<u64>,
        policy: ContentPolicy,
    ) -> FrameBudget {
        let interval_us = self.interval(previous_us, gap_us);
        let encoder_interval_us = self.encoder_interval_us();
        let encoder = self.share(encoder_interval_us);
        let encoder_bps = self.encoder_rate(encoder);
        FrameBudget {
            inputs: self,
            interval_us,
            frame: self.share(interval_us),
            refinement: None,
            burst_limit: None,
            encoder_interval_us,
            encoder,
            encoder_bps,
            rate_age_us,
            rate_stale_after_us: policy.rate_stale_after_us,
            big_frame_us: policy.big_frame_us,
        }
    }
}

/// 从未确认输入的首次交网到本次开编。只记帧体，画像和纠错已在份额中预留。
pub(super) struct RefinementWindow {
    pub first_frame: u32,
    pub elapsed_us: u64,
    pub payload_bytes: u64,
}

/// 开编时锁定的份额明细。发布时不按后到反馈倒推。
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct Refinement {
    pub first_frame: u32,
    pub elapsed_us: u64,
    pub payload_bytes: u64,
    pub share_bytes: usize,
    pub limit_bytes: usize,
}

impl FrameBudget {
    /// 满队列本身会扣减本帧的预算。首次退档时，如果按平滑开编间隔还付得起，
    /// 至少要达到原有的严重超支条件。退档已确认后，旧帧阻塞会拉长开编间隔，
    /// 这时只用目标节奏的份额。两种情况都不能把排队折扣当作新内容的开销。
    pub(super) fn motion_pressure_floor(&self, draining: bool) -> u64 {
        if self.inputs.queue_delay_us() < QUEUE_TARGET_US {
            return self.frame.after_profile_bytes;
        }
        let target = self.encoder.after_profile_bytes;
        if draining {
            return target;
        }
        let severe = self
            .frame
            .bytes
            .saturating_mul(crate::governor::OVER_BUDGET_TIMES);
        target.max(
            self.frame
                .after_profile_bytes
                .min(u64::try_from(severe).unwrap_or(u64::MAX)),
        )
    }

    /// 排队和解码都占满一拍时，只停止追加大帧额度，保留本拍的正常份额。
    pub(super) fn account_decoder(
        &mut self,
        work: Option<crate::stage_feedback::receipt::DecodeWork>,
    ) {
        if work.is_some_and(|w| w.backlogged(self.encoder_interval_us)) {
            self.borrow_one_frame();
        }
    }

    pub(super) fn borrow_one_frame(&mut self) {
        self.frame = self.encoder;
        self.burst_limit = Some(self.frame.bytes);
    }

    // 只限制静止细化的额外份额。保留常规编码器的一拍和正常的帧上限。
    pub(super) fn refine_within(&mut self, window: RefinementWindow) {
        let charge = usize::try_from(window.payload_bytes).unwrap_or(usize::MAX);
        let share_bytes = self.inputs.share(window.elapsed_us).bytes;
        self.refinement = Some(Refinement {
            first_frame: window.first_frame,
            elapsed_us: window.elapsed_us,
            payload_bytes: window.payload_bytes,
            share_bytes,
            limit_bytes: self.frame.bytes,
        });
        let left = share_bytes.saturating_sub(charge);
        self.frame.bytes = self.frame.bytes.min(left.max(self.encoder.bytes));
    }

    /// 只读对照。沿用原画像、额外纠错和排队折扣，收包只给变化帧的预支部分定价。
    /// 不影响普通帧、细化、准入或调速。显式借用的上限仍由编码器最后执行。
    #[cfg(any(test, feature = "network-trace"))]
    pub(super) fn change_bytes(&self, support_bps: u64) -> u64 {
        if self.big_frame_us == 0 {
            return u64::MAX;
        }
        let inputs = Inputs {
            link_bps: self.inputs.link_bps.min(support_bps),
            ..self.inputs
        };
        let supported = inputs.share(self.encoder_interval_us);
        let bytes = inputs
            .encoder_rate(supported)
            .saturating_mul(self.big_frame_us)
            / 8_000_000;
        let frame = u64::try_from(self.frame.bytes).unwrap_or(u64::MAX);
        let full = self.encoder_bps.saturating_mul(self.big_frame_us) / 8_000_000;
        bytes.max(frame).min(full)
    }

    fn remaining_us(&self) -> Option<u64> {
        self.rate_stale_after_us.checked_sub(self.rate_age_us?)
    }

    /// 现行策略启动期未证实不算过期，在边界上也仍有效。
    #[must_use]
    pub fn rate_stale(&self) -> bool {
        self.rate_age_us.is_some() && self.remaining_us().is_none()
    }

    /// 仅供对照：大帧时限与证据剩余时间取小，扣反馈排队和节奏器尚未发出的
    /// 包体（含校验、重传，不含独立探测队列）。不重复扣排队折扣，不预支过期后的码率。
    /// 无时限或缺有效证据为 None，时限已用完为 Some(0)。不是到达或呈现保证。
    #[must_use]
    pub fn shadow_big_bytes(&self, queued_bytes: usize) -> Option<u64> {
        if self.big_frame_us == 0 {
            return None;
        }
        let valid_us = self.remaining_us()?;
        let left = valid_us
            .min(self.big_frame_us)
            .saturating_sub(self.inputs.queue_delay_us());
        let available = self.inputs.link_bps.saturating_mul(left) / 8_000_000;
        let unsent = u64::try_from(queued_bytes).unwrap_or(u64::MAX);
        let (_, payload) = self.inputs.reserve(available.saturating_sub(unsent));
        Some(payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 审计手算样例。50 ms 网络排队后，100 ms 大帧窗口剩下 4375 B，
    // 再扣掉节奏器里尚未发出的 55 B，额外纠错和画像依次扣成 4000、3000 B。
    fn long_haul() -> Inputs {
        Inputs {
            prior_age_us: 0,
            link_bps: 700_000,
            fps: 30,
            feedback: Some(Feedback {
                loss_permille: 250,
                queue_delay_us: 50_000,
                ..Feedback::default()
            }),
            profile: Profile::LONG_HAUL,
        }
    }

    #[test]
    fn blocked_capture_is_not_a_quote_for_the_first_drop() {
        // 720p144，突降后第 104–106 帧的平滑间隔与净份额。
        let mut inputs = Inputs {
            prior_age_us: 0,
            link_bps: 1_457_987,
            fps: 144,
            feedback: Some(Feedback {
                queue_delay_us: 106_164,
                ..Feedback::default()
            }),
            profile: Profile::WIRELESS,
        };
        for (interval, bytes, threshold) in [
            (27_646, 1835, 2014),
            (24_206, 1630, 1764),
            (19_890, 1111, 1448),
        ] {
            let plan = inputs.allocate(interval, Some(interval), Some(0), ContentPolicy::GAME);
            assert_eq!(plan.motion_pressure_floor(false), threshold);
            assert!(bytes <= threshold);
            assert_eq!(plan.motion_pressure_floor(true), 1012);
            assert!(bytes > plan.motion_pressure_floor(true));
        }
        let unblocked = inputs.allocate(6944, None, Some(0), ContentPolicy::GAME);
        assert_eq!(unblocked.motion_pressure_floor(false), 1012);
        inputs.feedback = None;
        let clear = inputs.allocate(19890, Some(19890), Some(0), ContentPolicy::GAME);
        assert_eq!(clear.motion_pressure_floor(true), 2899);
    }

    #[test]
    fn backlog_is_charged_once_and_only_in_the_shadow() {
        let plan = long_haul().allocate(33_333, None, Some(10), ContentPolicy::OFFICE);
        assert_eq!(plan.frame.raw_bytes, 2916);
        assert_eq!(plan.frame.after_fec_bytes, 2700);
        assert_eq!(plan.frame.after_profile_bytes, 2025);
        assert_eq!(plan.shadow_big_bytes(55), Some(3000));
        assert_eq!(plan.shadow_big_bytes(4375), Some(0));
        assert_eq!(plan.shadow_big_bytes(usize::MAX), Some(0));
        assert_eq!((plan.frame.bytes, plan.encoder_bps), (506, 121_440));
    }

    #[test]
    fn sparse_frames_get_more_bytes_without_inflating_the_encoder_rate() {
        let inputs = Inputs {
            prior_age_us: 0,
            link_bps: 30_000_000,
            fps: 30,
            profile: Profile::STABLE,
            feedback: None,
        };
        let plan = inputs.allocate(66_667, Some(100_000), None, ContentPolicy::OFFICE);
        assert_eq!(
            (plan.interval_us, plan.encoder_interval_us),
            (66_667, 33_333)
        );
        // 上限处按帧率除得 125000，乘 33333 µs 会少 2 字节。
        assert_eq!(
            (plan.frame.raw_bytes, plan.encoder.raw_bytes),
            (250_001, 125_000)
        );
        assert_eq!((plan.frame.bytes, plan.encoder_bps), (225_000, 27_000_000));
    }

    #[test]
    fn lack_of_evidence_and_exhausted_windows_are_distinct() {
        let policy = ContentPolicy::OFFICE;
        let at = |age| long_haul().allocate(33_333, None, age, policy);
        let ttl = policy.rate_stale_after_us;
        assert_eq!(at(None).shadow_big_bytes(0), None);
        assert!(!at(None).rate_stale());
        // 证据剩 60 ms，扣 50 ms 排队后剩 875 B，再减 11 B 积压，864 → 800 → 600。
        assert_eq!(at(Some(ttl - 60_000)).shadow_big_bytes(11), Some(600));
        assert_eq!(at(Some(ttl)).shadow_big_bytes(0), Some(0));
        assert!(!at(Some(ttl)).rate_stale());
        assert_eq!(at(Some(ttl + 1)).shadow_big_bytes(0), None);
        assert!(at(Some(ttl + 1)).rate_stale());
        let unlimited = ContentPolicy {
            big_frame_us: 0,
            ..policy
        };
        assert_eq!(
            long_haul()
                .allocate(33_333, None, Some(1), unlimited)
                .shadow_big_bytes(0),
            None
        );
    }
    #[test]
    fn same_receipt_cannot_give_a_smaller_burst_to_a_higher_target() {
        let allowance = |link_bps| {
            let support_bps = 3_536_000;
            let inputs = Inputs {
                prior_age_us: 0,
                link_bps,
                fps: 30,
                profile: Profile::WIRELESS,
                feedback: Some(Feedback {
                    queue_delay_us: 156,
                    ..Feedback::default()
                }),
            };
            let age = if support_bps >= link_bps {
                6_696
            } else {
                6_746_649
            };
            let plan = inputs.allocate(33_337, Some(33_333), Some(age), ContentPolicy::OFFICE);
            plan.change_bytes(support_bps)
        };
        assert_eq!(allowance(2_774_962), 27_660);
        assert_eq!(allowance(4_184_608), 35_247);
        assert!(allowance(3_536_001) >= allowance(3_536_000));
    }

    #[test]
    fn delivery_buys_only_the_extra_bytes_at_the_same_net_rate() {
        let plan = long_haul().allocate(33_333, None, None, ContentPolicy::OFFICE);
        assert_eq!(plan.change_bytes(0), 506);
        assert_eq!(plan.change_bytes(1), 506);
        assert_eq!(plan.change_bytes(350_000), 759);
        assert_eq!(plan.change_bytes(u64::MAX), 1518);
        let mut unlimited = plan;
        unlimited.big_frame_us = 0;
        assert_eq!(unlimited.change_bytes(0), u64::MAX);
    }
}
