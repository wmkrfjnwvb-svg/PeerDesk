//! 在新画面的队尾保护一个直接参考。只使用此刻可见的发送历史，
//! 不假定已发生丢包，不改变原来的纠错布局或接收端协议。
use super::{MediaSender, Outgoing, Pacer, PacketKind};
use crate::media::resources::Path;
use crate::media::{Codec, Fec, FrameInput, Time, HEADER_LEN};

impl MediaSender {
    pub(super) fn protect_reference(&mut self, now: Time, pacer: &mut Pacer, frame: u32) {
        if self.codec != Codec::H264 || !self.reports || self.fec != Fec::Rs || self.key_pending() {
            return;
        }
        let Some(packet) = self.reference_tail(now, pacer, frame, self.path_budget(now)) else {
            return;
        };
        let Some(id) = packet.fragment else { return };
        self.network.attempts.queue_protection(id, now);
        self.stats.retransmitted = self.stats.retransmitted.saturating_add(1);
        self.stats.wire_bytes = self.stats.wire_bytes.saturating_add(packet.body_bytes());
        // 不能抢占前台或显式请求。沿用节奏器的撤销、过期、计费和真实交网回调。
        pacer.push(vec![packet]);
    }

    fn reference_tail(&self, now: Time, pacer: &Pacer, frame: u32, path: Path) -> Option<Outgoing> {
        let mut recent = self.recent.iter().rev();
        let current = recent.next()?;
        let parent = recent.next()?;
        if current.frame != frame
            || parent.frame.checked_add(1) != Some(frame)
            // 只有静止补清后首幅的短尾片才能提前保护，不能在持续运动中重复预支。
            || (self.plan_policy.small_tail
                && self.timing.last_refinement.and_then(|id|id.checked_add(1)) != Some(parent.frame))
            || current.input != FrameInput::Changed
            || parent.input != FrameInput::Changed
            // 小增量帧依赖大参考。持续滚动中增长的同类帧不能反复预支带宽。
            || current.bytes >= parent.bytes
            || self.flight.protection(parent.frame) < 2
            || self.network.observed_before(Some(parent.published))
        {
            return None;
        }

        let tail = parent.packets.last()?;
        let id = tail.fragment?;
        let history = &self.network.attempts;
        let sent = history.last_complete(parent.frame)?;
        let age = now.since(sent);
        // 前一帧已全部交网，仍在等本轮报告。明确的丢包或修复请求归正常修复流程。
        if age >= path.rtt_us
            || !history.beyond_report(id)
            || history.received(id)
            || history.retries(parent.frame).next().is_some()
            || !self
                .flight
                .frames()
                .any(|f| f.id == parent.frame && f.requested.is_none())
        {
            return None;
        }
        let grant = path.grant(pacer);
        let cost = tail
            .body_bytes()
            .saturating_add(u64::try_from(HEADER_LEN).ok()?);
        let total = grant.reserved.wire_bytes().saturating_add(cost);
        // 只做低成本的尾片保护。队尾和本片必须都能在剩余服务时间内发出。
        if grant.reserved.repair != 0
            || grant.reserved.probe != 0
            || cost > grant.reserved.parity
            || (self.plan_policy.small_tail && cost > u64::try_from(self.cfg.max_payload).ok()? / 4)
            || total > grant.repair_limit
            || !at_risk(path, age, cost, total)
        {
            return None;
        }
        let window = self.admission_for(now, path);
        if window
            .recent_bytes
            .saturating_add(window.reference_reserve)
            .saturating_add(cost)
            > window.rate_window_bytes.max(window.frame_floor_bytes)
        {
            return None;
        }
        Some(Outgoing {
            kind: PacketKind::Retransmit,
            ..tail.clone()
        })
    }
}

/// 复用补发冷却的 RTT 和排队口径。若等一次常规补发仍有余地，或者当前队列
/// 已无法负担一个副本，均不抢跑。队列信号须至少相当于发送这份尾片的时间。
fn at_risk(path: Path, age: u64, cost: u64, total: u64) -> bool {
    let remaining = path
        .deadline_us
        .saturating_sub(path.rtt_us)
        .saturating_sub(path.queue_us());
    path.rtt_us > path.deadline_us / 2
        && age > remaining
        && path.bytes_in(path.queue_us()) >= cost
        && path.bytes_in(remaining) >= total
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::cc::report::{PacketResult, SentPacket};
    use crate::estimator::Observation;
    use crate::media::{planner::Policy, repair::Round, Feedback, Profile, SenderConfig};
    use crate::video::EncodedFrame;

    fn result(seq: u32, received: bool) -> PacketResult {
        PacketResult {
            sent: SentPacket {
                seq,
                send_time: Time(1),
                size: 1200,
                kind: PacketKind::Media,
                frame: Some(1),
            },
            recv_time: received.then_some(Time(91_000)),
        }
    }

    fn publish(tx: &mut MediaSender, at: Time, size: usize) -> Vec<Outgoing> {
        let mut job = tx.start_frame(at, 180_000);
        job.protection = (150, 0);
        let encoded = EncodedFrame {
            payload: vec![1; size],
            key: false,
            qp: None,
        };
        let out = tx.finish_frame(at, &job, Some(encoded), false).unwrap();
        tx.recent.back_mut().unwrap().input = FrameInput::Changed;
        out
    }

    fn pair(parent_size: usize, child_size: usize) -> (MediaSender, Pacer) {
        let mut tx = MediaSender::detached(
            SenderConfig {
                profile: Profile::WIRELESS,
                start_bps: 2_000_000,
                ..SenderConfig::default()
            },
            Codec::H264,
        );
        tx.set_reports(true);
        tx.set_fec(Fec::Rs);
        tx.set_planner_policy(Policy {
            repair: true,
            tail: true,
            ..Policy::default()
        });
        for (seq, packet) in (1..).zip(publish(&mut tx, Time(1), parent_size)) {
            tx.on_packet_sent(Time(1), seq, &packet);
        }
        tx.network
            .attempts
            .reported(Time(80_000), None, &result(0, true));
        tx.network.observe(
            Time(80_000),
            Observation {
                feedback: Feedback {
                    queue_delay_us: 20_000,
                    ..Feedback::default()
                },
                rtt_us: 180_000,
                in_flight: tx.in_flight(),
                ext: Default::default(),
                limit: Default::default(),
            },
        );
        let mut pacer = Pacer::new(Time(100_000));
        pacer.push(publish(&mut tx, Time(100_000), child_size));
        (tx, pacer)
    }

    #[test]
    fn one_copy_follows_the_child_and_does_not_postpone_normal_repair() {
        let (mut tx, mut pacer) = pair(10_549, 1_273);
        let now = Time(100_000);
        let before = pacer.reserved();
        tx.protect_reference(now, &mut pacer, 2);
        tx.protect_reference(now, &mut pacer, 2);
        assert_eq!(tx.stats().retransmitted, 1);
        assert_eq!(pacer.reserved().original, before.original);
        let out = tx.dispatch_ready(now, &mut pacer, true);
        let tail = out.packets.last().unwrap();
        assert_eq!(tail.kind, PacketKind::Retransmit);
        let id = tail.fragment.unwrap();
        assert_eq!(id.0, 1);
        tx.on_packet_sent(now, 90, tail);
        let request = |sender: &mut MediaSender, at| {
            Round::new(Time(at), 2_000_000, 180_000, 20_000)
                .plan(&[id], &sender.repair_inventory(), |_| {})
                .commit(&mut sender.network.attempts, &mut sender.stats)
                .packets
        };
        assert!(request(&mut tx, 200_000).is_empty());
        let normal = request(&mut tx, 200_001);
        tx.on_packet_sent(Time(200_001), 91, normal.first().unwrap());
        assert!(request(&mut tx, 300_000).is_empty());
    }

    #[test]
    fn short_tail_protection_requires_a_recent_refinement() {
        let (mut tx, mut pacer) = pair(10_549, 1_273);
        tx.plan_policy.small_tail = true;
        tx.protect_reference(Time(100_000), &mut pacer, 2);
        assert_eq!(pacer.reserved().repair, 0);
        tx.timing.last_refinement = Some(0);
        tx.protect_reference(Time(100_000), &mut pacer, 2);
        assert!(pacer.reserved().repair > 0);
        let (mut tx, mut pacer) = pair(10_950, 1_273);
        tx.plan_policy.small_tail = true;
        tx.timing.last_refinement = Some(0);
        tx.protect_reference(Time(100_000), &mut pacer, 2);
        assert_eq!(pacer.reserved().repair, 0);
    }

    #[test]
    fn yield_cannot_cross_references_or_paths() {
        let (mut tx, _) = pair(10_549, 1_273);
        let now = Time(105_000);
        tx.timing.yielded_to = Some((1, now));
        assert!(!tx.reserved_for_current(now));
        tx.timing.yielded_to = Some((2, now));
        assert!(tx.reserved_for_current(now));
        assert!(!tx.reserved_for_current(now.plus(tx.rtt_us + 1)));
        tx.delivery_path_changed(now.plus(100));
        assert!(!tx.reserved_for_current(now.plus(100)));
    }

    #[test]
    fn insufficient_room_growth_and_real_request_prevent_extra_traffic() {
        for (parent, child) in [(1_836, 2_617), (10_549, 12_000), (10_549, 10_000)] {
            let (mut tx, mut pacer) = pair(parent, child);
            tx.protect_reference(Time(100_000), &mut pacer, 2);
            assert_eq!(pacer.reserved().repair, 0);
        }
        let (mut tx, mut pacer) = pair(10_549, 1_273);
        tx.flight.report(Time(90_000), &[], &[(1, 0)]);
        tx.protect_reference(Time(100_000), &mut pacer, 2);
        assert_eq!(pacer.reserved().repair, 0);
    }

    #[test]
    fn preview_uses_one_eligible_tail_slot_without_reserving_a_retry() {
        use crate::media::planner::{Scroll, SCROLL_FLAG};
        let (mut tx, _) = pair(10_549, 1_273);
        let parent = tx.recent.front_mut().unwrap();
        parent.input = FrameInput::Other;
        parent.refinement = true;
        let missing: Vec<_> = parent
            .packets
            .iter()
            .skip(1)
            .filter_map(|p| p.fragment)
            .collect();
        let now = Time(205_000);
        tx.touch(now);
        tx.plan_policy.scroll = true;
        tx.input_since = Some(Time(155_000));
        tx.timing.coexisting = tx.input_since;
        tx.flight.report(now, &[(1, 1)], &missing);
        tx.network
            .attempts
            .reported(now, Some((1, 0)), &result(1, true));
        let select = |tx: &MediaSender, requests: &[(u32, u16)]| {
            Round::new(now, 2_000_000, 180_000, 20_000).plan(
                requests,
                &tx.repair_inventory(),
                |_| {},
            )
        };
        let prepared = |base, ready, len| Scroll::Prepared {
            base,
            ready,
            body: vec![1; len],
        };
        tx.timing.scroll = prepared(2, now.plus(1), 100);
        assert!(!select(&tx, &missing).includes_scroll());
        tx.timing.scroll = prepared(1, now, 100);
        assert!(!select(&tx, &missing).includes_scroll());
        tx.timing.scroll = prepared(2, now, 1_500);
        assert!(!select(&tx, &missing).includes_scroll());
        tx.timing.scroll = prepared(2, now, 100);
        assert!(!select(&tx, missing.get(1..).unwrap()).includes_scroll());
        let plan = select(&tx, &missing);
        assert!(plan.includes_scroll());
        let mut stats = crate::media::SenderStats::default();
        let sent = plan.commit(&mut tx.network.attempts, &mut stats);
        assert_eq!(sent.packets.len(), 1);
        let preview = sent.packets.first().unwrap();
        assert_eq!(preview.flags, SCROLL_FLAG);
        assert_eq!(preview.fragment, None);
        assert_eq!(stats.wire_bytes, 100);
        assert_eq!(stats.retransmitted, 0);
        assert!(tx.network.attempts.retries(1).next().is_none());
        tx.touch(now.plus(26_000));
        assert!(tx.ready_scroll().is_none());
        let repair = Round::new(tx.clock, 2_000_000, 180_000, 20_000)
            .plan(&missing, &tx.repair_inventory(), |_| {})
            .commit(&mut tx.network.attempts, &mut stats);
        assert!(repair
            .packets
            .first()
            .is_some_and(|p| p.kind == PacketKind::Retransmit));
        tx.delivery_path_changed(now.plus(27_000));
        assert!(matches!(tx.timing.scroll, Scroll::Idle));
    }

    #[test]
    fn only_a_contiguous_new_prefix_can_defer_the_complete_static_suffix() {
        let (mut tx, _) = pair(10_549, 1_273);
        let parent = tx.recent.front_mut().unwrap();
        parent.input = FrameInput::Other;
        parent.refinement = true;
        let missing: Vec<_> = parent
            .packets
            .iter()
            .skip(1)
            .filter_map(|p| p.fragment)
            .collect();
        let now = Time(205_000);
        tx.flight.report(now, &[(1, 1)], &missing);
        tx.network
            .attempts
            .reported(now, Some((1, 0)), &result(1, true));
        let approved = |sender: &MediaSender, at: Time, requests: &[(u32, u16)]| {
            Round::new(at, 2_000_000, 180_000, 20_000)
                .plan(requests, &sender.repair_inventory(), |_| {})
                .commit(&mut Default::default(), &mut Default::default())
                .packets
                .len()
        };
        assert_eq!(approved(&tx, now, &missing), 0);
        assert!(approved(&tx, now.plus(20_000), &missing) > 0);
        assert!(approved(&tx, now, missing.get(1..).unwrap()) > 0);
        tx.network
            .attempts
            .reported(now, Some((1, 1)), &result(2, false));
        assert!(approved(&tx, now, &missing) > 0);
    }
}
