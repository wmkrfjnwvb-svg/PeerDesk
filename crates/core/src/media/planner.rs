//! 每个发送会话的开编调度入口。业务端只提供触发原因，队列、在途和编解码限制
//! 都留在核心。一次检查不发包、不借用下一帧预算，只有放行后才能领取队列快照。
//! 计时使用发送端单调时钟。远端报告的排队、RTT、本地队列占用不可相加当作操作延迟。

use super::admission::{Decision, Demand, Opportunity};
use super::{FrameStart, MediaSender, SendBudget, Time};
use crate::pacer::Pacer;

/// 只在实际输入引起的连续采集上允许额外的提前唤醒。仿真沿用自己的采样时钟。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capture {
    Idle,
    Changed,
    Interactive,
}

/// 重查仍要重新采集、重新准入；不代表已经获得发送或编码额度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recheck {
    /// 正常采集节拍或编码完成通知。
    Normal,
    /// 在反馈和出队后检查，同一段等待只触发一次。
    Transport,
    Cadence(Time),
    Decoder(Time),
}

impl Recheck {
    fn later(input: Option<Time>, decoder: Option<Time>) -> Self {
        match (input, decoder) {
            (Some(i), Some(d)) if i > d => Self::Cadence(i),
            (_, Some(d)) => Self::Decoder(d),
            (Some(i), None) => Self::Cadence(i),
            _ => Self::Normal,
        }
    }
}

/// 开编边界的实测与报价。队列按包体和探测组节奏估时，在途按最近未结算帧。
/// 两者可包含同一帧，不能相加；重传临时加速也不能算进新帧的可用带宽。
#[derive(Debug, Clone, Copy)]
pub struct Resources {
    pub service_bps: u64,
    pub quote_bps: u64,
    pub pacing_bps: u64,
    pub rate_age_us: Option<u64>,
    pub observed_queue_us: Option<u32>,
    pub rtt_us: u64,
    pub local_queue_us: u64,
    pub local_limit_us: u64,
    /// 从首次采集到尚未开编的新内容算起，包括动画，不等同于输入时间。
    pub change_age_us: Option<u64>,
}

/// 计划只在当前同步决策内消费。保留完整需求和同时成立的限制，避免用首个阻塞原因推断其他资源。
#[derive(Debug)]
#[must_use]
pub struct FramePlan {
    at: Time,
    demand: Demand,
    slot: Opportunity,
    recheck: Recheck,
    grant: SendBudget,
    resources: Resources,
}

impl FramePlan {
    #[must_use]
    pub const fn demand(&self) -> Demand {
        self.demand
    }

    #[must_use]
    pub const fn opportunity(&self) -> Opportunity {
        self.slot
    }

    #[must_use]
    pub const fn recheck(&self) -> Recheck {
        self.recheck
    }

    #[must_use]
    pub const fn resources(&self) -> Resources {
        self.resources
    }

    #[must_use]
    pub const fn queue(&self) -> super::Traffic {
        self.grant.reserved
    }

    /// 只给放行的任务交付一次原始预留。拒绝时不能消费丢失通知、输入归属和尺寸请求。
    #[must_use]
    pub fn into_start(self) -> Option<FrameStart> {
        (self.slot.decision() == Decision::Start).then(|| self.grant.at(self.at))
    }
}

impl MediaSender {
    /// 用同一次路径快照决定开编、等待和重查。调用前完成本轮反馈与超时结算。
    pub fn plan_frame(
        &mut self,
        now: Time,
        pacer: &Pacer,
        pacing: bool,
        capture: Capture,
        encoding: bool,
    ) -> FramePlan {
        if !encoding {
            self.touch(now);
        }
        let demand = self.frame_demand(capture != Capture::Idle);
        let path = self.path_budget(self.clock);
        let grant = path.grant(pacer);
        let pacing_bps = self.pacing_bps(pacing);
        let local_queue_us = grant.occupancy_us(pacing_bps);
        let local_limit_us = self.queue_limit_us(grant);
        let slot = self.record_opportunity(
            now,
            Opportunity {
                wanted: demand.wanted(),
                due: self.due(now),
                encoding,
                pacer_busy: local_queue_us > local_limit_us,
                admission: self.admission_for(now, path),
            },
        );
        let interactive = capture == Capture::Interactive;
        let recheck = match slot.decision() {
            Decision::Network(_) if interactive => Recheck::Transport,
            Decision::Cadence if demand.changed => {
                let input = if interactive {
                    self.input_retry_at(now)
                } else {
                    None
                };
                Recheck::later(input, self.decode_retry_at(now))
            }
            Decision::Start
            | Decision::Encoding
            | Decision::Unchanged
            | Decision::Cadence
            | Decision::Network(_) => Recheck::Normal,
        };
        FramePlan {
            at: now,
            demand,
            slot,
            recheck,
            grant,
            resources: Resources {
                service_bps: path.rate_bps,
                quote_bps: path.quote_bps,
                pacing_bps,
                rate_age_us: self.network.rate_age_us(now),
                observed_queue_us: path.feedback.map(|f| f.queue_delay_us),
                rtt_us: path.rtt_us,
                local_queue_us,
                local_limit_us,
                change_age_us: self.input_since.map(|t| now.since(t)),
            },
        }
    }

    /// 仅决定是否值得唤醒采集，不能推进媒体时钟或重复登记网络受限。
    #[must_use]
    pub fn transport_ready(&self, now: Time, pacer: &Pacer, pacing: bool) -> bool {
        let path = self.path_budget(self.clock);
        !self.admission_for(now, path).blocked() && !self.pacer_busy(path.grant(pacer), pacing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::probe::ProbeCluster;
    use crate::media::{admission::Block, SenderConfig};
    use crate::video::Codec;

    fn sender() -> MediaSender {
        MediaSender::detached(SenderConfig::default(), Codec::H264)
    }

    #[test]
    fn admission_and_start_share_the_probe_snapshot() {
        let mut tx = sender();
        let now = Time(100);
        let mut pacer = Pacer::new(now);
        pacer.push_probe(ProbeCluster {
            id: 1,
            packets: 2,
            target_bps: 20_000_000,
        });
        tx.set_view(Some((800, 600)));
        let plan = tx.plan_frame(now, &pacer, true, Capture::Idle, false);
        assert!(plan.demand().refresh.view);
        assert_eq!(plan.resources().observed_queue_us, None);
        assert_eq!(plan.resources().rate_age_us, None);
        assert_eq!(plan.resources().change_age_us, None);
        assert_eq!(plan.queue(), pacer.reserved());
        assert!(plan.queue().probe > 0);
        assert_eq!(plan.queue().media_bytes(), 0);
        assert_eq!(plan.resources().local_queue_us, pacer.probe_occupancy_us());
        assert_eq!(plan.recheck(), Recheck::Normal);
        assert_eq!(plan.into_start().map(|s| s.at), Some(now));
        assert!(tx.frame_demand(false).refresh.view);
    }

    #[test]
    fn blocked_frames_preserve_demand_and_wake_only_real_input() {
        let mut tx = sender();
        let now = Time(42_000);
        let mut pacer = Pacer::new(now);
        pacer.push_probe(ProbeCluster {
            id: 1,
            packets: 20,
            target_bps: 200_000,
        });
        tx.screen_changed(Time(30_000));
        tx.screen_changed(Time(39_000));
        let initial_clock = tx.clock;
        let initial_limit = tx.net_limited;
        let busy = tx.plan_frame(now, &pacer, true, Capture::Interactive, true);
        assert_eq!(busy.opportunity().decision(), Decision::Encoding);
        assert!(busy.opportunity().pacer_busy);
        assert!(busy.into_start().is_none());
        assert_eq!(tx.clock, initial_clock);
        assert_eq!(tx.net_limited, initial_limit);
        for (kind, wake) in [
            (Capture::Changed, Recheck::Normal),
            (Capture::Interactive, Recheck::Transport),
        ] {
            let plan = tx.plan_frame(now, &pacer, true, kind, false);
            assert_eq!(
                plan.opportunity().decision(),
                Decision::Network(Block::Pacer)
            );
            assert_eq!(plan.recheck(), wake);
            assert_eq!(plan.resources().change_age_us, Some(12_000));
            assert!(plan.into_start().is_none());
        }
        assert!(!tx.transport_ready(now, &pacer, true));
        assert!(tx.transport_ready(now, &Pacer::new(now), true));
        assert!(tx
            .plan_frame(now, &Pacer::new(now), true, Capture::Interactive, false)
            .into_start()
            .is_some());
        assert_eq!(tx.input_since, Some(Time(30_000)));
    }

    #[test]
    fn interactive_20fps_recheck_does_not_round_up_to_two_30hz_ticks() {
        let mut tx = sender();
        tx.governor = crate::governor::FpsGovernor::new(20);
        tx.governor.on_frame(Time::ZERO, 0, true, 100, 100, None);
        let mut pacer = Pacer::new(Time::ZERO);
        tx.screen_changed(Time(33_333));
        let attempt = tx.plan_frame(Time(33_333), &pacer, true, Capture::Interactive, false);
        assert_eq!(attempt.recheck(), Recheck::Cadence(Time(50_000)));
        assert!(attempt.into_start().is_none());

        // 在两次检查之间可能增加探测、重传或新的内容。定时器不是开编许可。
        pacer.push_probe(ProbeCluster {
            id: 1,
            packets: 20,
            target_bps: 200_000,
        });
        let retry = tx.plan_frame(Time(50_000), &pacer, true, Capture::Interactive, false);
        assert_eq!(retry.recheck(), Recheck::Transport);
        assert!(retry.into_start().is_none());
        assert_eq!(tx.input_since, Some(Time(33_333)));
        let clear = Pacer::new(Time(50_001));
        let next = tx.plan_frame(Time(50_001), &clear, true, Capture::Interactive, false);
        assert_eq!(next.resources().change_age_us, Some(16_668));
        assert_eq!(next.into_start().map(|s| s.at), Some(Time(50_001)));
    }

    #[test]
    fn cadence_recheck_honours_the_later_decoder_limit() {
        let mut tx = sender();
        let now = Time(8_000);
        let pacer = Pacer::new(now);
        tx.governor.on_frame(Time::ZERO, 0, true, 100, 100, None);
        let plan = tx.plan_frame(now, &pacer, true, Capture::Interactive, false);
        assert_eq!(plan.opportunity().decision(), Decision::Cadence);
        assert_eq!(plan.recheck(), Recheck::Cadence(Time(33_333)));
        let animation = tx.plan_frame(now, &pacer, true, Capture::Changed, false);
        assert_eq!(animation.recheck(), Recheck::Normal);
        let idle = tx.plan_frame(now, &pacer, true, Capture::Idle, false);
        assert_eq!(idle.opportunity().decision(), Decision::Unchanged);
        assert!(idle.into_start().is_none());
        for (i, d, expected) in [
            (None, Some(1), Recheck::Decoder(Time(1))),
            (Some(1), Some(2), Recheck::Decoder(Time(2))),
            (Some(2), Some(2), Recheck::Decoder(Time(2))),
            (Some(3), Some(2), Recheck::Cadence(Time(3))),
        ] {
            assert_eq!(Recheck::later(i.map(Time), d.map(Time)), expected);
        }
    }
}
