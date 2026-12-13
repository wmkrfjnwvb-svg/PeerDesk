//! 同源细化有两种独立的约束。补片预留只决定本轮能否排队，
//! 下一步的发送间隔只认实际交网。收到回执不会退还已用的时间。
use super::{repair, Demand, FrameJob, Outgoing, Time};

#[derive(Default)]
pub(super) struct Refinement {
    pub repair: Option<repair::Step>,
    service: Option<Service>,
}

impl Refinement {
    pub fn publish(job: &FrameJob, original_count: usize, packets: &[Outgoing]) -> Self {
        Self {
            repair: cfg!(feature = "h264-refine-repair").then(|| {
                repair::Step::publish(job.frame_id, job.link_bps, original_count, packets)
            }),
            service: (cfg!(feature = "h264-refine-cadence") && job.link_bps != 0).then_some(
                Service {
                    frame: job.frame_id,
                    bps: job.link_bps,
                    first: None,
                    bytes: 0,
                },
            ),
        }
    }

    pub fn sent(&mut self, now: Time, fragment: Option<(u32, u16)>, bytes: u64) {
        let Some(s) = &mut self.service else { return };
        if fragment.is_some_and(|(frame, _)| frame == s.frame) {
            s.first.get_or_insert(now);
            s.bytes = s.bytes.saturating_add(bytes);
        }
    }

    pub fn wait_us(&self, now: Time, demand: Demand) -> u64 {
        if !demand.encoder
            || demand.changed
            || demand.loss_notice
            || demand.refresh.view
            || demand.refresh.restore
        {
            return 0;
        }
        self.service.as_ref().map_or(0, |s| s.remaining_us(now))
    }
}

struct Service {
    frame: u32,
    bps: u64,
    first: Option<Time>,
    bytes: u64,
}

impl Service {
    fn remaining_us(&self, now: Time) -> u64 {
        let Some(first) = self.first else { return 0 };
        let needed = self.bytes.saturating_mul(8_000_000).div_ceil(self.bps);
        needed.saturating_sub(now.since(first))
    }
}
