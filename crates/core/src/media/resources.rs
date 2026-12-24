//! 一次决策只读同一份交付证据。编码按净时间报价，恢复须留出反馈返程。
//! 原始报告永远留在 Network，候发实物只由 Pacer 记账。
use super::{budget, Admission, Codec, Fec, Feedback, MediaSender, SendBudget, Time};
use crate::stage_feedback::receipt::DecodeWork;

#[derive(Debug, Clone, Copy)]
pub(super) struct Path {
    /// 准入沿用估计器的目标。可持续服务和编码报价不能互作对方的上限。
    pub target_bps: u64,
    pub rate_bps: u64,
    pub quote_bps: u64,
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

    pub(super) fn inputs(self, sender: &MediaSender) -> budget::Inputs {
        budget::Inputs {
            link_bps: self.quote_bps,
            fps: u64::from(sender.fps()),
            profile: *sender.network.profile(),
            feedback: self.feedback,
            prior_age_us: self.prior_age_us,
        }
    }
}

impl MediaSender {
    pub(super) fn path_budget(&self, now: Time) -> Path {
        let feedback = self.last_observation().map(|o| o.feedback);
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
        let target_bps = self.network.encoding_bps_at(now);
        let follow = self.follow_bps(now);
        Path {
            target_bps,
            rate_bps: target_bps.min(follow.unwrap_or(u64::MAX)),
            // 编码可使用跟发上沿的 1.7 倍，保留原本的细节预算，不给探测和补片加额度。
            quote_bps: follow.map_or(target_bps, |rate| target_bps.min(rate * 17 / 10)),
            rtt_us: self.rtt_us,
            deadline_us: self.cfg.deadline_us,
            feedback,
            confirmed,
            prior_age_us,
        }
    }

    fn follow_bps(&self, now: Time) -> Option<u64> {
        if self.reports {
            self.network.follow_bps(now)
        } else {
            None
        }
    }

    pub(super) fn budget_inputs(&self, now: Time) -> budget::Inputs {
        self.path_budget(now).inputs(self)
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
