//! 用发送端时钟给闭合窗口排序。回报能结清原来的帧，不能替新路径作证。
use super::{FrameCc, Rates, Span, Time, KEEP_US, MIN_SPAN_US};

#[derive(Clone, Copy, Debug)]
struct LossWindow {
    end: Time,
    offered: u64,
    delivered: u64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Path {
    pub(super) start_bps: u64,
    pub(super) changed_at: Option<Time>,
    // 原片和探测共用一个顺序。只推进已闭合的有效测量，不让零星小包抢先。
    latest_send: Option<Time>,
    loss: Option<LossWindow>,
    small: Option<super::small::Group>,
}

impl Path {
    pub(super) fn new(start_bps: u64, changed_at: Option<Time>) -> Self {
        Self {
            start_bps,
            changed_at,
            latest_send: None,
            loss: None,
            small: None,
        }
    }

    pub(super) fn newer(self, sent: Option<Time>) -> bool {
        sent > self.latest_send
    }

    pub(super) fn fresh(self, now: Time, sent: Option<Time>) -> bool {
        self.newer(sent) && sent.is_some_and(|at| at <= now && now.since(at) < KEEP_US)
    }

    /// 无明显排队时，须在两个不重叠的实发窗口里都确认丢失，供给未减而交付未增。
    /// 无损、自限或没有独立发送跨度的窗口不能接续上一次丢失。
    pub(super) fn loss_stall(&mut self, span: &Span, rates: Rates, estimate: u64) -> bool {
        let previous = self.loss.take();
        let Some(offered) = rates.offered else {
            return false;
        };
        if span.lost == 0
            || offered < estimate
            || rates.recv_us < MIN_SPAN_US
            || rates.matched_send.is_none()
            || rates.received >= estimate
        {
            return false;
        }
        let Some(end) = span.last_send else {
            return false;
        };
        self.loss = Some(LossWindow {
            end,
            offered,
            delivered: rates.received,
        });
        previous.is_some_and(|old| {
            span.first_send > Some(old.end)
                && offered >= old.offered
                && rates.received <= old.delivered
        })
    }

    fn accept(&mut self, now: Time, span: &Span) -> bool {
        if span.first_send <= self.changed_at || !self.fresh(now, span.last_send) {
            return false;
        }
        if self.loss.is_some_and(|old| now.since(old.end) >= KEEP_US) {
            self.loss = None;
        }
        if Rates::measure(span).is_some() {
            self.latest_send = span.last_send;
            self.small = None;
        }
        true
    }
}

impl FrameCc {
    pub(super) fn accept_window(&mut self, now: Time, span: &Span) -> bool {
        !span.excluded && self.path.as_mut().is_none_or(|p| p.accept(now, span))
    }

    // 聚合只在路径起步速率以下有意义。实测下界沿用单次提速上限。
    pub(super) fn small_delivery(&mut self, now: Time, frame: u32, span: &Span) {
        let Some(path) = self.path.as_mut() else {
            return;
        };
        if self.capacity_bps >= path.start_bps
            || span.first_send <= self.proof_after
            || !path.newer(span.first_send)
        {
            path.small = None;
            return;
        }
        let Some(group) = super::small::Group::push(&mut path.small, now, frame, span) else {
            return;
        };
        let Some(rate) = group.lower_bound() else {
            return;
        };
        let bound = rate
            .max(group.pair_rate().unwrap_or_default())
            .min(path.start_bps / 8);
        if bound > self.capacity_bps / 8 {
            path.latest_send = span.last_send;
            self.on_sample(super::Sample::AtLeast(bound));
            self.notes.push(group.note(rate, self.capacity_bps));
        }
    }

    pub(super) fn invalidate_proof(&mut self, now: Time) {
        if let Some(path) = &mut self.path {
            path.small = None;
        }
        self.paired = super::corroboration::Corroboration::Unknown;
        self.proof_after = Some(now);
        if self.path.is_some() {
            self.observed = None;
            self.preceding = None;
            self.frame_bound = None;
            self.probe_results.clear();
            self.allocation = super::Allocation::default();
            self.support = None;
            self.recent_lower = None;
        }
    }

    pub(super) fn change_path(&mut self, now: Time) {
        self.invalidate_proof(now);
        let Some(path) = self.path else { return };
        self.path = Some(Path::new(path.start_bps, Some(now)));
        // 旧路径只可约束起步风险。换路本身既不证明新路更宽，也不继承旧路的高估值。
        self.capacity_bps = self.capacity_bps.min(path.start_bps);
        self.samples = 0;
        self.descent = super::Descent::default();
        self.service = super::service::Service::default();
        self.last_departure = None;
        self.last_start = None;
        self.jitter_us = 0;
        self.jitter_samples = 0;
        self.pace_permille = super::PACE_PERMILLE.1;
        // 保留 frames/probes：跨路窗口仍需对账，按 first_send 拒绝整组测量。
    }
}

#[cfg(test)]
mod tests {
    use crate::framecc::*;

    fn meter() -> FrameCc {
        let mut cc =
            FrameCc::new(Profile::STABLE, 2_000_000, 100_000, 30_000_000).for_h264_stream(true);
        cc.set_path_control(true);
        cc
    }

    // 以本地实际发送时间驱动原片和探测。接收端时钟有自己的零点。
    fn send(
        cc: &mut FrameCc,
        id: u32,
        start: u64,
        tx_gap: u64,
        rx_gap: u64,
        probe: bool,
    ) -> Vec<PacketResult> {
        let packets = (0..4)
            .map(|i| {
                let offset = u64::from(i);
                let sent = SentPacket {
                    seq: id * 4 + i,
                    send_time: Time(start + tx_gap * offset),
                    frame: (!probe).then_some(id),
                    kind: if probe {
                        PacketKind::Probe(id)
                    } else {
                        PacketKind::Media
                    },
                    size: 1200,
                };
                cc.on_sent(sent.send_time, &sent);
                PacketResult {
                    sent,
                    recv_time: Some(Time(5_000_000 + start + rx_gap * offset)),
                }
            })
            .collect();
        if !probe {
            cc.on_frame_packet_count(id, std::num::NonZeroU32::new(4).unwrap());
        }
        packets
    }

    #[test]
    fn healthy_growth_is_once_per_window_and_idle_adds_no_samples() {
        let mut cc = meter();
        let packets = send(&mut cc, 1, 0, 2_000, 2_000, false);
        cc.on_report(Time(20_000), &packets, 10_000);
        assert_eq!(cc.capacity_bps(), 3_000_000);
        assert_eq!(cc.frame_observation().unwrap().bps, 4_800_000);
        cc.on_report(Time(30_000), &packets, 10_000);
        cc.on_tick(Time(KEEP_US + 30_000));
        assert_eq!(cc.samples, 1);
        assert_eq!(cc.capacity_bps(), 3_000_000);
        assert!(cc.closed_service(Time(KEEP_US + 30_000), KEEP_US).is_none());
        let probe = send(&mut cc, 2, KEEP_US + 40_000, 2_000, 1_000, true);
        cc.on_report(Time(KEEP_US + 80_000), &probe, 10_000);
        assert_eq!(cc.capacity_bps(), 4_800_000);
        assert_eq!(cc.take_probe_result(), Some((2, 4_800_000)));
    }

    #[test]
    fn app_limited_compression_is_a_lower_bound_and_cannot_restart_descent() {
        let mut cc = meter();
        cc.descent.lows = 2;
        let packets = send(&mut cc, 1, 0, 8_000, 1_000, false);
        cc.on_report(Time(50_000), &packets, 10_000);
        assert_eq!(cc.capacity_bps(), 2_000_000);
        assert_eq!(cc.samples, 0);
        assert_eq!(cc.descent.lows, 2);
        let observation = cc.frame_observation().unwrap();
        assert_eq!(observation.kind, FrameEvidence::LowerBound);
        assert_eq!(observation.bps, 1_200_000);
        let batch = send(&mut cc, 2, 60_000, 0, 250, false);
        cc.on_report(Time(80_000), &batch, 10_000);
        assert_eq!(cc.capacity_bps(), 2_000_000);
        assert_eq!(cc.frame_observation(), Some(observation));
    }

    #[test]
    fn a_drop_prevents_repricing_by_late_fast_media_or_an_in_flight_probe() {
        let mut cc = meter();
        let late = send(&mut cc, 1, 0, 1_000, 1_000, false);
        let slow = send(&mut cc, 2, 10_000, 1_000, 10_000, false);
        let probe = send(&mut cc, 3, 20_000, 1_000, 1_000, true);
        cc.on_report(Time(60_000), &slow, 10_000);
        assert_eq!(cc.capacity_bps(), 960_000);
        cc.on_report(Time(70_000), &late, 10_000);
        cc.on_report(Time(80_000), &probe, 10_000);
        assert_eq!(cc.capacity_bps(), 960_000);
        assert_eq!(cc.take_probe_result(), None);
        assert_eq!(cc.take_frame_bound(), None);
        assert_eq!(cc.samples, 1);
        let fresh = send(&mut cc, 4, 90_000, 2_000, 2_000, false);
        cc.on_report(Time(110_000), &fresh, 10_000);
        assert_eq!(cc.capacity_bps(), 1_440_000);
    }

    #[test]
    fn loss_without_delay_blocks_growth_but_not_congestion_response() {
        for probe in [false, true] {
            for (gap, capacity) in [(1_000, 2_000_000), (10_000, 640_000)] {
                let mut cc = meter();
                let mut packets = send(&mut cc, 1, 0, 1_000, gap, probe);
                packets[1].recv_time = None;
                cc.on_report(Time(50_000), &packets, 10_000);
                assert_eq!(cc.capacity_bps(), capacity);
                assert_eq!(cc.take_probe_result(), None);
                assert_eq!(cc.take_frame_bound(), None);
            }
        }
    }

    #[test]
    fn queue_signal_or_expiry_alone_is_not_a_forward_rate_measurement() {
        for probe in [false, true] {
            for old in [false, true] {
                let mut cc = meter();
                let packets = send(&mut cc, 1, 0, 1_000, 1_000, probe);
                let now = if old {
                    Time(KEEP_US + 3_000)
                } else {
                    cc.suspend_growth(Time(20_000));
                    Time(50_000)
                };
                cc.on_report(now, &packets, 10_000);
                assert_eq!(cc.samples, 0);
                assert_eq!(cc.capacity_bps(), 2_000_000);
                assert_eq!(cc.take_probe_result(), None);
                assert_eq!(cc.take_frame_bound(), None);
            }
        }
    }

    #[test]
    fn rejecting_the_tail_also_retracts_the_already_observed_prefix() {
        for probe in [false, true] {
            let mut cc = meter();
            cc.reset_delivery_proof(Time(1));
            let packets = send(&mut cc, 1, 10_000, 2_000, 2_000, probe);
            cc.on_report(Time(20_000), &packets[..3], 10_000);
            assert!(cc.closed_service(Time(20_000), KEEP_US).is_some());
            cc.reconcile_report(Time(300_000), &packets[3..], 10_000);
            assert_eq!(cc.closed_service(Time(300_000), KEEP_US), None);
            assert_eq!(cc.frame_observation(), None);
            assert_eq!(cc.capacity_bps(), 2_000_000);
        }
    }

    #[test]
    fn rejected_ranges_close_frames_without_reusing_their_rate_or_service() {
        for probe in [false, true] {
            let mut cc = meter();
            cc.reset_delivery_proof(Time(1));
            let packets = send(&mut cc, 1, 10_000, 1_000, 1_000, probe);
            cc.reconcile_report(Time(320_000), &packets[..2], 10_000);
            cc.on_report(Time(321_000), &packets[2..], 10_000);
            cc.on_tick(Time(500_000));
            assert_eq!(cc.capacity_bps(), 2_000_000);
            assert_eq!(cc.frame_observation(), None);
            assert_eq!(cc.take_probe_result(), None);
            assert_eq!(cc.closed_service(Time(500_000), KEEP_US), None);
            assert!(cc
                .take_measures()
                .iter()
                .any(|m| m.verdict == MeasureVerdict::Unused(UnusedWhy::Expired)));
        }
    }

    #[test]
    fn change_path_revokes_old_service_without_losing_packet_accounting() {
        let mut cc = meter();
        let packets = send(&mut cc, 1, 0, 1_000, 1_000, false);
        cc.on_report(Time(10_000), &packets, 10_000);
        assert!(cc.closed_service(Time(10_000), KEEP_US).is_some());
        let mut old = send(&mut cc, 2, 20_000, 1_000, 1_000, false);
        let probe = send(&mut cc, 3, 25_000, 1_000, 1_000, true);
        cc.reset_delivery_proof(Time(30_000));
        assert_eq!(cc.capacity_bps(), 2_000_000);
        assert_eq!(cc.take_frame_bound(), None);
        assert_eq!(cc.frame_observation(), None);
        assert_eq!(cc.closed_service(Time(30_000), KEEP_US), None);
        let fresh = send(&mut cc, 4, 40_000, 2_000, 2_000, false);
        cc.on_report(Time(55_000), &fresh, 10_000);
        old[1].recv_time = None;
        cc.on_report(Time(80_000), &old, 10_000);
        cc.on_report(Time(90_000), &probe, 10_000);
        assert_eq!(cc.capacity_bps(), 3_000_000);
        assert_eq!(cc.samples, 1);
        assert_eq!(cc.frame_observation().unwrap().frame, 4);
        // 只有 55ms 的新路报告可决定额度有效期。旧包回报不刷新周期。
        assert_eq!(
            cc.allocation
                .clone()
                .grant(Time(92_000), 40_000, Usage::Encoding(1)),
            Some(Time(169_000))
        );
        assert_eq!(cc.take_probe_result(), None);
        assert_eq!(
            cc.closed_service(Time(90_000), KEEP_US).unwrap().source,
            ServiceSource::Frame(4)
        );
        assert_eq!(
            cc.take_measures()
                .iter()
                .filter(|m| m.verdict == MeasureVerdict::Unused(UnusedWhy::Expired))
                .count(),
            2
        );
    }

    #[test]
    fn a_newer_fast_probe_cannot_hide_a_slow_frame_in_the_same_report() {
        let mut cc = meter();
        let slow = send(&mut cc, 1, 0, 1_000, 10_000, false);
        let mut packets = send(&mut cc, 2, 10_000, 1_000, 1_000, true);
        packets.extend(slow);
        cc.on_report(Time(60_000), &packets, 10_000);
        assert_eq!(cc.capacity_bps(), 960_000);
        assert_eq!(cc.take_probe_result(), None);
        assert_eq!(cc.samples, 1);
    }

    #[test]
    fn a_frame_spanning_the_switch_is_settled_on_neither_path() {
        let mut cc = meter();
        let mut packets = send(&mut cc, 1, 0, 1_000, 1_000, false);
        cc.frames.get_mut(&1).unwrap().known_total = std::num::NonZeroU32::new(5);
        cc.on_report(Time(5_000), &packets[..2], 10_000);
        cc.reset_delivery_proof(Time(6_000));
        let mut tail = packets[3];
        tail.sent.seq += 1;
        tail.sent.send_time = Time(7_000);
        tail.recv_time = Some(Time(5_007_000));
        cc.on_sent(tail.sent.send_time, &tail.sent);
        packets.push(tail);
        cc.on_report(Time(20_000), &packets[2..], 10_000);
        let m = cc.take_measures()[0];
        assert_eq!((m.sent, m.arrived), (5, 5));
        assert_eq!(m.verdict, MeasureVerdict::Unused(UnusedWhy::Expired));
        assert_eq!(cc.samples, 0);
        assert_eq!(cc.closed_service(Time(20_000), KEEP_US), None);
        assert_eq!(cc.take_frame_bound(), None);
    }

    #[test]
    fn sending_at_the_estimate_can_still_expose_a_bottleneck() {
        let mut cc = meter();
        // 1200 字节每 4800 微秒，恰好以估计的 2 Mbps 交网。
        let packets = send(&mut cc, 1, 0, 4_800, 10_000, false);
        cc.on_report(Time(50_000), &packets, 10_000);
        assert_eq!(cc.capacity_bps(), 960_000);
        assert_eq!(
            cc.frame_observation().unwrap().kind,
            FrameEvidence::Capacity
        );
    }

    fn alternating_loss(
        cc: &mut FrameCc,
        id: u32,
        start: u64,
        gap: u64,
        loss: bool,
    ) -> Vec<PacketResult> {
        let mut packets = Vec::new();
        for i in 0..21u32 {
            let sent = SentPacket {
                seq: id * 21 + i,
                send_time: Time(start + gap * u64::from(i)),
                size: 1200,
                frame: Some(id),
                kind: PacketKind::Media,
            };
            cc.on_sent(sent.send_time, &sent);
            packets.push(PacketResult {
                sent,
                recv_time: (!loss || i % 2 == 0).then_some(sent.send_time.plus(5_000_000)),
            });
        }
        cc.on_frame_packet_count(id, std::num::NonZeroU32::new(21).unwrap());
        packets
    }

    #[test]
    fn protocol_rounding_does_not_prove_queue_growth_on_loss() {
        use crate::cc::report::ArrivalReport;
        use crate::wire::{Reader, Writer};
        let mut cc = meter();
        let mut packets = alternating_loss(&mut cc, 1, 100_125, 3_995, true);
        let report = ArrivalReport {
            base_seq: 21,
            arrivals: packets.iter().map(|p| p.recv_time).collect(),
        };
        let mut writer = Writer::new();
        report.encode(&mut writer);
        let report = ArrivalReport::decode(&mut Reader::new(&writer.into_vec())).unwrap();
        for (packet, at) in packets.iter_mut().zip(report.arrivals) {
            packet.recv_time = at;
        }
        cc.on_report(Time(190_000), &packets, 5_000);
        assert_eq!(cc.capacity_bps(), 2_000_000);
    }

    #[test]
    fn lost_packets_are_offered_load_and_stalled_delivery_needs_two_windows() {
        for reverse in [false, true] {
            let mut cc = meter();
            for id in 1..=2 {
                let start = u64::from(id) * 100_000;
                let mut packets = alternating_loss(&mut cc, id, start, 4_000, true);
                if reverse {
                    packets.reverse();
                }
                // 先收一部分，余下分片只在确认为丢失后才构成第二个窗口。
                cc.on_report(Time(start + 85_000), &packets[..20], 5_000);
                assert_eq!(cc.capacity_bps(), 2_000_000);
                let rates = Rates::measure(&cc.frames[&id]).unwrap();
                assert_eq!(rates.offered, Some(300_000));
                assert_eq!(rates.received, 150_000);
                cc.on_report(Time(start + 90_000), &packets[20..], 5_000);
                let m = cc.take_measures()[0];
                assert_eq!((m.sent, m.arrived, m.lost), (21, 11, 10));
                assert_eq!(m.sample_bps, 1_200_000);
                if id == 1 {
                    assert_eq!(cc.samples, 0);
                    assert_eq!(cc.capacity_bps(), 2_000_000);
                } else {
                    assert_eq!(m.verdict, MeasureVerdict::Capacity);
                    assert_eq!(cc.capacity_bps(), 1_200_000);
                }
            }
        }
    }

    #[test]
    fn improving_delivery_or_reducing_load_does_not_confirm_a_loss_plateau() {
        for gap in [3_600, 4_500] {
            let mut cc = meter();
            let a = alternating_loss(&mut cc, 1, 0, 4_000, true);
            cc.on_report(Time(90_000), &a, 5_000);
            let b = alternating_loss(&mut cc, 2, 100_000, gap, true);
            cc.on_report(Time(200_000), &b, 5_000);
            assert_eq!(cc.samples, 0);
            assert_eq!(cc.capacity_bps(), 2_000_000);
        }
    }

    #[test]
    fn loss_windows_cannot_bridge_a_clean_self_limited_frame_idle_or_a_path_change() {
        for event in ["clean", "idle", "path"] {
            let mut cc = meter();
            let a = alternating_loss(&mut cc, 1, 0, 4_000, true);
            cc.on_report(Time(90_000), &a, 5_000);
            let start = match event {
                "clean" => {
                    let b = alternating_loss(&mut cc, 2, 100_000, 8_000, false);
                    cc.on_report(Time(270_000), &b, 5_000);
                    assert_eq!(cc.frame_observation().unwrap().bps, 1_200_000);
                    300_000
                }
                "idle" => KEEP_US + 100_000,
                _ => {
                    cc.reset_delivery_proof(Time(100_000));
                    110_000
                }
            };
            let c = alternating_loss(&mut cc, 3, start, 4_000, true);
            cc.on_report(Time(start + 90_000), &c, 5_000);
            assert_eq!(cc.samples, 0, "{event}");
            assert_eq!(cc.capacity_bps(), 2_000_000);
        }
    }

    #[test]
    fn reordered_windows_do_not_count_twice_and_losing_the_lead_keeps_the_send_denominator() {
        let mut cc = meter();
        let a = alternating_loss(&mut cc, 1, 0, 4_000, true);
        let b = alternating_loss(&mut cc, 2, 100_000, 4_000, true);
        cc.on_report(Time(190_000), &b, 5_000);
        cc.on_report(Time(200_000), &a, 5_000);
        assert_eq!(cc.samples, 0);

        let mut span = Span::default();
        for (i, size) in [(0, 300), (1, 900), (2, 1200), (3, 1200)] {
            span.sent_at(Time(i * 4_000), u64::MAX, size);
        }
        span.record(Time(12_000), Some(Time(30_000)), 1200);
        span.record(Time(8_000), Some(Time(26_000)), 1200);
        span.record(Time(4_000), Some(Time(22_000)), 900);
        span.record(Time(0), None, 300);
        let rates = Rates::measure(&span).unwrap();
        assert_eq!(rates.offered, Some(275_000));
        assert_eq!(rates.received, 300_000);
    }
}
