//! 一次决策只读同一份交付证据。编码按净时间报价，恢复须留出反馈返程。
//! 原始报告永远留在 Network，候发实物只由 Pacer 记账。
use super::{budget, Admission, Codec, Fec, Feedback, MediaSender, SendBudget, Time};
use crate::stage_feedback::receipt::DecodeWork;

#[derive(Debug, Clone, Copy)]
pub(super) struct Path {
    pub rate_bps: u64,
    pub rtt_us: u64,
    pub deadline_us: u64,
    pub feedback: Option<Feedback>,
    pub confirmed: bool,
    prior_age_us: u64,
}

impl Path {
    pub fn window(self) -> u64 {
        Admission::rate_window(self.rtt_us, self.rate_bps)
    }

    pub fn queue_us(self) -> u64 {
        self.feedback.map_or(0, |f| u64::from(f.queue_delay_us))
    }

    pub fn bytes_in(self, us: u64) -> u64 {
        self.rate_bps.saturating_mul(us) / 8_000_000
    }

    pub fn recovery_us(self) -> u64 {
        if self.confirmed {
            self.deadline_us
                .saturating_sub(self.rtt_us)
                .saturating_sub(self.queue_us())
        } else {
            self.deadline_us
        }
    }

    pub fn grant(self, pacer: &crate::pacer::Pacer) -> SendBudget {
        SendBudget {
            reserved: pacer.reserved(),
            probe_us: pacer.probe_occupancy_us(),
            limit: self.window(),
            repair_limit: self.bytes_in(self.recovery_us()),
        }
    }

    fn inputs(self, sender: &MediaSender) -> budget::Inputs {
        budget::Inputs {
            link_bps: self.rate_bps,
            fps: u64::from(sender.fps()),
            profile: *sender.network.profile(),
            feedback: self.feedback,
            prior_age_us: self.prior_age_us,
        }
    }
}

/// 最多借用一次正常的反馈间隔，下一份没有新增原片就恢复普通补发。
pub(super) const REPORT_INTERVAL_US: u64 = 20_000;

/// 下一轮反馈必须能在一个运动帧周期内回来，拥塞控制才能及时纠偏。
pub(super) fn timely_feedback(rtt_us: u64, queue_us: u64) -> bool {
    rtt_us != 0
        && rtt_us
            .saturating_add(queue_us)
            .saturating_add(REPORT_INTERVAL_US)
            <= super::office::PERIOD_US
}

pub(super) struct Prefix {
    pub frame: u32,
    pub count: usize,
    pub at: Time,
}

impl MediaSender {
    /// 单个大增量帧在短往返路径上顺序到达。不能把未收到的尾包当作已交付。
    pub(super) fn advancing_delta(&self, now: Time) -> Option<Prefix> {
        // 仅对已验证的 60 帧办公档重叠两帧。用户额外限速或往返加排队超过一拍时保持原有调度。
        let wait = self.resend_after_us();
        if self.codec != Codec::H264
            || !self.reports
            || self.fec != Fec::Rs
            || self.cfg.fps != 60
            || self.cfg.max_bps < self.cfg.policy.max_bps
            || self.rtt_us == 0
            || wait > 1_000_000 / 60
        {
            return None;
        }
        let mut frames = self.flight.frames();
        let frame = frames.next()?;
        let (at, count) = frame.progress?;
        let path = self.path_budget(now);
        if frames.next().is_some()
            || frame.id != self.last_frame
            || frame.id <= self.reference.anchor()
            || frame.body_bytes <= path.window()
            || now.since(at) >= REPORT_INTERVAL_US
            || path.feedback?.loss_permille != 0
            || path.deadline_us.saturating_sub(now.since(frame.published))
                <= REPORT_INTERVAL_US + wait
            || !self.network.measured_original(frame.id)
        {
            return None;
        }
        let count = usize::from(count);
        self.network
            .attempts
            .confirmed_prefix(frame.id, count, at)
            .then_some(Prefix {
                frame: frame.id,
                count,
                at,
            })
    }

    /// 仅释放已逐片签收的原片包体。校验、未发、尾包和参考额度继续计入窗口。
    pub(super) fn received_credit(&self, now: Time) -> Option<u64> {
        self.input_since?;
        let prefix = self.advancing_delta(now)?;
        let kept = self.recent.back().filter(|k| k.frame == prefix.frame)?;
        Some(
            kept.packets
                .get(..prefix.count)?
                .iter()
                .map(super::Outgoing::body_bytes)
                .sum(),
        )
    }

    /// 逐包切路后，空的 ACK/NACK 不代表新的排队观测。一个往返加两个回报
    /// 周期后不再把旧排队计入本轮重传与开编。原始观测仍保留给诊断。
    pub(super) fn path_feedback(&self, now: Time) -> Option<Feedback> {
        let feedback = self.last_observation()?.feedback;
        if self.office_motion
            && self.reports
            && self.network.boundary().is_some()
            && self.network.observation_age(now)
                > self
                    .rtt_us
                    .saturating_add(2 * REPORT_INTERVAL_US)
                    .min(self.cfg.deadline_us)
        {
            return None;
        }
        Some(feedback)
    }

    pub(super) fn path_budget(&self, now: Time) -> Path {
        let feedback = self.path_feedback(now);
        let confirmed = self.codec == Codec::H264
            && self.reports
            && self.fec == Fec::Rs
            && feedback.is_some_and(|f| f.loss_permille == 0)
            && self.network.advancing_at(now);
        let prior_age_us = if confirmed && self.network.prior_parity(self.sent_start) {
            self.network.observation_age(now)
        } else {
            0
        };
        Path {
            rate_bps: self.network.encoding_bps_at(now),
            rtt_us: self.rtt_us,
            deadline_us: self.cfg.deadline_us,
            feedback,
            confirmed,
            prior_age_us,
        }
    }

    pub(super) fn budget_inputs(&self, now: Time) -> budget::Inputs {
        let mut inputs = self.path_budget(now).inputs(self);
        if self.service_period(now) != 0 {
            inputs.fps = inputs.fps.min(30);
        }
        inputs
    }

    /// 只有本次会话最后提交的同一幅画面能报告解码压力。没有显示时钟时不能外推实显。
    pub(super) fn decoder_work(&self, now: Time) -> Option<DecodeWork> {
        if self.codec != Codec::H264 {
            return None;
        }
        self.stage_identities
            .as_ref()?
            .decode_work(self.last_frame, now, self.cfg.deadline_us)
    }
}
