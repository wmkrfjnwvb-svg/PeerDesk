//! 软件 H.264 的小帧测量实验。预算和原片送达只决定是否探测，不能直接升速。
use super::*;
use crate::cc::probe::PROBE_PACKET_BYTES;
use crate::framecc::{MIN_ARRIVED_TO_RAISE, PROBE_SETTLE_US};

#[derive(Default)]
pub(super) struct Pressure {
    // 连续有预算压力的首末时刻。上次压力已过应用受限时限时重新累计。
    near: Option<(Time, Time)>,
    pending: Option<(ProbeCluster, Time)>,
}

impl MediaSender {
    pub(super) fn record_small_frame(
        &mut self,
        now: Time,
        originals: usize,
        key: bool,
        near: bool,
    ) {
        if self.codec != Codec::H264
            || self.encode_hw
            || key
            || originals >= MIN_ARRIVED_TO_RAISE as usize
            || !self.reports
            || !self.idle_probe
        {
            self.pressure.near = None;
        } else if near {
            let first = self
                .pressure
                .near
                .filter(|(_, last)| now.since(*last) < APP_LIMITED_AFTER_US)
                .map_or(now, |(first, _)| first);
            self.pressure.near = Some((first, now));
        }
    }

    pub(super) fn check_small_frames(&mut self, now: Time) {
        if let Some((probe, at)) = self.pressure.pending {
            if now.since(at) < IDLE_PROBE_TIMEOUT_US {
                return;
            }
            self.finish_small_probe(probe.id, None);
        }
        let Some((first, last)) = self.pressure.near else {
            return;
        };
        if now.since(first) < IDLE_PROBE_FIRST_US
            || now.since(last) >= APP_LIMITED_AFTER_US
            || !self.idle_probe
            || !self.reports
            || self.encode_hw
            || self.start_probe.is_some()
            || self.pending_probe.is_some()
            || self.probing.is_some()
            || self.oldest_unacked().is_some()
        {
            return;
        }
        let Some(window) = self.original_delivery(now, self.frame_interval_us) else {
            return;
        };
        if window.frames < MIN_ARRIVED_TO_RAISE as usize
            || window.age_us.is_none_or(|age| age >= APP_LIMITED_AFTER_US)
            || !matches!(window.state, delivery::State::Measured { .. })
        {
            return;
        }

        // 最少覆盖已有探测跨度，不超过静止组的开销或一帧的间隔。
        let target_bps = self
            .rate_bps()
            .saturating_mul(IDLE_PROBE_SCALE)
            .min(self.cfg.max_bps);
        let gap = u64::from(PROBE_PACKET_BYTES) * 8_000_000 / target_bps.max(1);
        if gap == 0 || gap >= PROBE_SETTLE_US {
            return;
        }
        let gaps = START_PROBE_SPAN_US
            .div_ceil(gap)
            .max(u64::from(MIN_ARRIVED_TO_RAISE - 1));
        if gaps >= u64::from(IDLE_PROBE_PACKETS) || gaps * gap > self.frame_interval_us {
            return;
        }
        let stats = &mut self.stats.probes;
        stats.run_sent = stats.run_sent.saturating_add(1);
        stats.verify_rounds = stats.verify_rounds.saturating_add(1);
        let probe = ProbeCluster {
            id: RUN_PROBE_ID_BASE | (stats.run_sent & (RUN_PROBE_ID_BASE - 1)),
            packets: u32::try_from(gaps + 1).unwrap_or(IDLE_PROBE_PACKETS),
            target_bps,
        };
        self.pressure.near = None;
        self.pressure.pending = Some((probe, now));
        self.pending_probe = Some(probe);
        self.event(format!(
            "小帧探测 {}：预算压力 {} µs，原片 {} 帧，{} bps 发 {} 包",
            probe.id,
            now.since(first),
            window.frames,
            target_bps,
            probe.packets
        ));
    }

    pub(super) fn finish_small_probe(&mut self, id: u32, result: Option<u64>) {
        let Some((probe, _)) = self.pressure.pending.take_if(|(p, _)| p.id == id) else {
            return;
        };
        let verdict = match result {
            None => ProbeVerdict::TimedOut,
            Some(rate)
                if rate.saturating_mul(1000)
                    >= probe
                        .target_bps
                        .saturating_mul(START_PROBE_FURTHER_PERMILLE) =>
            {
                ProbeVerdict::Confirmed
            }
            Some(_) => ProbeVerdict::Denied,
        };
        if let Some(count) = self.stats.probes.run_verdicts.get_mut(verdict.index()) {
            *count = count.saturating_add(1);
        }
        self.event(format!(
            "小帧探测 {id} {}，实测下界 {result:?} bps",
            verdict.name()
        ));
    }
}
