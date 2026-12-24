//! 前台变化遇到未结算的补清时，最多提前一次开编。仅放宽本次开编下限。
//! 不改原在途表、参考、网络估计、重发、节奏器令牌或给编码器的画质预算。
use super::resources::Path;
use super::{budget, Admission, Codec, Fec, FrameInput, MediaSender, Refresh, SendBudget, Time};

/// 同一个补清只选一种进度依据，禁止把交付证据和预计服务量相加。
#[derive(Clone, Copy)]
struct Refinement {
    payload: u64,
    delivered: u64,
    elapsed_us: u64,
}

impl Refinement {
    fn credit(self, path: Path, forecast: bool) -> u64 {
        // 原片可能提前排空，但到接收端还要经过瓶颈。没有经过一个 RTT、
        // 没有新到达证据或已有积压时，不能按经过时间推测服务。
        let estimate = if forecast && path.rtt_us > 0 && self.elapsed_us >= path.rtt_us {
            path.bytes_in(self.elapsed_us.saturating_sub(path.queue_us()))
        } else {
            0
        };
        // 最多借用最老静态帧的净负载。它的保护、后续帧和保留额度仍然全额计费。
        self.delivered.max(estimate).min(self.payload)
    }
}

impl MediaSender {
    pub(super) fn foreground_admission(
        &self,
        now: Time,
        path: Path,
        grant: SendBudget,
        mut state: Admission,
    ) -> Admission {
        if !state.over_window()
            || self.input_since.is_none()
            || state.key_pending
            || state.input_slot_busy
            || state.awaiting_input_receipt
            || state.reference_reserve != 0
            || !self.notes.0.is_empty()
            || self.refresh != Refresh::default()
            || self.codec != Codec::H264
            || !self.reports
            || self.fec != Fec::Rs
            || path.feedback.is_none_or(|f| f.loss_permille != 0)
            || path.queue_us() >= budget::QUEUE_TARGET_US
            || self.network.observation_age(now) > budget::QUEUE_TARGET_US
            || grant.reserved.original != 0
            || grant.reserved.repair != 0
            || grant.reserved.probe != 0
        {
            return state;
        }
        let Some(refinement) = self.refinement_work(now, state.recent_bytes) else {
            return state;
        };
        // 收到实际原片后才允许预测抵扣，避免把节奏器排空当成交付。
        if self.plan_policy.reserve == super::planner::Reserve::Progress
            && (refinement.delivered == 0 || self.recent.back().is_none_or(|k| !k.refinement))
        {
            return state;
        }
        // 已占用的静态额度和本地校验尾部有交集，不再扣第二次。后续前台至少
        // 要留下一片原件和一片校验的空间。实际发布仍按全部真实字节入账。
        let pair = u64::try_from(self.cfg.max_payload)
            .unwrap_or(u64::MAX)
            .saturating_mul(2);
        // 直接确认的分片不要求有探测互证。推算尚未确认的服务另需近期速率证据。
        let recent = self
            .network
            .rate_age_us(now)
            .is_some_and(|age| age <= budget::QUEUE_TARGET_US);
        let credit = refinement.credit(
            path,
            self.plan_forecast_enabled() && (path.confirmed || recent),
        );
        let available = grant.limit.min(state.rate_window_bytes);
        if state
            .recent_bytes
            .saturating_sub(credit)
            .saturating_add(pair)
            <= available
        {
            state.frame_floor_bytes = state.recent_bytes;
        }
        state
    }

    fn refinement_work(&self, now: Time, charged: u64) -> Option<Refinement> {
        // 只有相邻两帧都还在在途表中且首先是静态补清，才存在可供前台共用的
        // 额度。第三帧一发布就关闭机会，直到前面的工作得到结算。
        let mut flight = self.flight.frames();
        let a = flight.next()?;
        let b = flight.next()?;
        let mut kept = self.recent.iter().rev();
        let last = kept.next()?;
        let first = kept.next()?;
        if flight.next().is_some()
            || a.id.checked_add(1) != Some(b.id)
            || a.id != first.frame
            || b.id != last.frame
            || !first.refinement
            || (!last.refinement && last.input == FrameInput::Other)
            || a.body_bytes.checked_add(b.body_bytes) != Some(charged)
            || self.network.attempts.last_complete(last.frame).is_none()
            || self.awaiting_borrowed_input()
        {
            return None;
        }
        let sent = self.network.attempts.first(first.frame)?;
        let delivered = first.packets.iter().fold(0u64, |count, packet| {
            if packet
                .fragment
                .is_some_and(|id| self.network.attempts.received(id))
            {
                count.saturating_add(packet.body_bytes())
            } else {
                count
            }
        });
        Some(Refinement {
            payload: first.bytes,
            delivered,
            elapsed_us: now.since(sent),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::adaptive::Feedback;
    use crate::media::planner::Reserve;
    use crate::media::SenderConfig;
    use crate::pacer::Pacer;
    use crate::video::{EncodedFrame, FrameHeader};

    fn send(tx: &mut MediaSender, at: Time, len: usize) {
        let job = tx.start_frame(at, 181_000);
        let frame = EncodedFrame {
            payload: FrameHeader {
                codec: Codec::H264,
                key: false,
                width: 1440,
                height: 900,
            }
            .frame(&vec![0; len]),
            key: false,
            qp: Some(23),
        };
        let packets = tx
            .finish_frame(at.plus(1), &job, Some(frame), true)
            .unwrap();
        tx.recent.back_mut().unwrap().refinement = true;
        for (i, packet) in packets.iter().enumerate() {
            let seq = job.frame_id * 100 + u32::try_from(i).unwrap();
            tx.on_packet_sent(at.plus(2), seq, packet);
        }
    }

    fn pair() -> (MediaSender, Path, Time) {
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.set_reports(true);
        tx.set_fec(Fec::Rs);
        tx.plan_policy.reserve = Reserve::Forecast;
        send(&mut tx, Time(1), 23_774);
        send(&mut tx, Time(134_000), 28_195);
        let now = Time(192_000);
        let mut path = tx.path_budget(now);
        path.target_bps = 1_462_378;
        path.rate_bps = path.target_bps;
        path.quote_bps = path.rate_bps;
        path.feedback = Some(Feedback {
            queue_delay_us: 18_213,
            ..Feedback::default()
        });
        path.confirmed = true;
        (tx, path, now)
    }

    #[test]
    fn projection_is_bounded_and_does_not_double_count() {
        let (_, path, _) = pair();
        let mut work = Refinement {
            delivered: 8_000,
            payload: 23_774,
            elapsed_us: path.rtt_us - 1,
        };
        assert_eq!(work.credit(path, true), 8_000);
        work.elapsed_us += 1;
        assert_eq!(work.credit(path, true), 23_774);
        assert_eq!(work.credit(path, false), 8_000);
        work.payload = 64_000;
        assert_eq!(
            work.credit(path, true),
            path.bytes_in(path.rtt_us - path.queue_us())
        );
    }

    #[test]
    fn a_single_foreground_opportunity_preserves_the_actual_ledger() {
        let (mut tx, path, now) = pair();
        let grant = path.grant(&Pacer::new(now));
        let state = tx.admission_for(now, path);
        assert!(state.over_window());
        assert_eq!(tx.foreground_admission(now, path, grant, state), state);
        tx.screen_changed(now);
        let lent = tx.foreground_admission(now, path, grant, state);
        assert!(!lent.blocked());
        assert_eq!(lent.rate_window_bytes, state.rate_window_bytes);
        assert_eq!(lent.recent_bytes, state.recent_bytes);
        assert_eq!(tx.admission_for(now, path), state);
        send(&mut tx, now, 440);
        let next = now.plus(50_000);
        tx.screen_changed(next);
        let full = tx.admission_for(next, path);
        assert!(full.over_window());
        assert_eq!(tx.foreground_admission(next, path, grant, full), full);
    }

    #[test]
    fn queue_and_reference_safety_take_precedence_over_a_prediction() {
        let (mut tx, path, now) = pair();
        let grant = path.grant(&Pacer::new(now));
        tx.screen_changed(now);
        let state = tx.admission_for(now, path);
        for denied in [
            Admission {
                key_pending: true,
                ..state
            },
            Admission {
                awaiting_input_receipt: true,
                ..state
            },
            Admission {
                reference_reserve: 1,
                ..state
            },
        ] {
            assert_eq!(tx.foreground_admission(now, path, grant, denied), denied);
        }
        let mut busy = grant;
        busy.reserved.repair = 1;
        assert_eq!(tx.foreground_admission(now, path, busy, state), state);
        tx.plan_policy.reserve = Reserve::Confirmed;
        assert_eq!(tx.foreground_admission(now, path, grant, state), state);
        tx.plan_policy.reserve = Reserve::Forecast;
        tx.recent.front_mut().unwrap().refinement = false;
        assert_eq!(tx.foreground_admission(now, path, grant, state), state);
    }
}
