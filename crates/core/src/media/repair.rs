//! 同一份反馈内先分离进度与缺口，再依真实交网时间和该轮额度选择补片。
//! 只安排补发，实际时间由节奏器出队后的发送回调填写。
use super::flight::Flight;
use super::network::attempts::{Attempts, Retry};
use super::{Kept, Outgoing, PacketKind, SenderStats, Time, PROGRESS, WHOLE_FRAME};
#[cfg(feature = "network-trace")]
use crate::trace::network::{self as diag, Key as TraceKey};
use std::collections::{BTreeSet, VecDeque};

#[cfg(feature = "h264-plan-repair")]
const REPORT_US: u64 = 20_000;
const RESEND_WINDOW_US: u64 = 40_000;
type Fragment = (u32, u16);

#[derive(Default)]
pub(super) struct Requests {
    pub progress: Vec<Fragment>,
    pub missing: Vec<Fragment>,
}

impl Requests {
    pub fn split(wire: &[Fragment], supports_progress: bool, kept: &VecDeque<Kept>) -> Self {
        let mut result = Self::default();
        for &(frame, frag) in wire {
            if frag == WHOLE_FRAME {
                // 整帧缺失只展开缓存里的数据分片，不展开校验片。
                if let Some(k) = kept.iter().find(|k| k.frame == frame) {
                    result
                        .missing
                        .extend(k.packets.iter().zip(0u16..).map(|(_, i)| (frame, i)));
                }
            } else if supports_progress && frag & PROGRESS != 0 {
                result.progress.push((frame, frag & (PROGRESS - 1)));
            } else {
                result.missing.push((frame, frag));
            }
        }
        result
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    UnknownFrame,
    /// 仍缓存着原片，但帧已结算。旧请求不能重新打开这笔在途。
    Settled,
    UnknownFragment,
    OriginalQueued,
    RetryQueued,
    /// 任一副本已由包级报告确认。帧级结算仍等待独立证据。
    Received,
    TooEarly,
    Schedule,
    /// 从当前请求开始（含）没有再检查的请求数。
    Capped(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub frame: u32,
    pub fragment: u16,
    pub sent: Option<Time>,
    pub wait_us: u64,
    pub allowance_bytes: u64,
    /// 本片之前已批准的包体字节，不含本片。
    pub used_bytes: u64,
    pub reason: Reason,
}

/// 空反馈的 queue_delay_us 也为零。只让两个有吞吐的连续低排队样本
/// 授权提前补片。普通 NACK 不受此条件和时限影响。
#[derive(Debug, Default)]
pub(super) struct TailRisk {
    low: Option<Time>,
    confirmed: bool,
    candidate: Option<(Time, u32)>,
}

impl TailRisk {
    pub(super) fn observe(&mut self, now: Time, received: u32, queue_us: u32, rtt: u64) {
        if received == 0 || queue_us > 16_666 {
            self.low = None;
            self.confirmed = false;
            self.candidate = None;
            return;
        }
        self.confirmed = self.low.is_some_and(|t| now > t && now.since(t) <= rtt);
        self.low = Some(now);
    }

    fn ready(&self, now: Time, rtt: u64) -> Option<u32> {
        let (at, frame) = self.candidate?;
        (self.confirmed && now.since(self.low?) <= rtt && now.since(at) <= rtt).then_some(frame)
    }
}

/// 缓存仅提供内容，能否再发送由在途状态决定。不得从缓存寿命推算帧寿命。
pub(super) struct Inventory<'a> {
    pub flight: &'a Flight,
    pub kept: &'a VecDeque<Kept>,
    pub attempts: &'a Attempts,
    return_limit_us: u64,
    #[cfg(feature = "h264-plan-repair")]
    waiting_input: Option<Time>,
    #[cfg(feature = "h264-plan-repair")]
    protect_before: Option<u32>,
    #[cfg(feature = "h264-plan-repair")]
    scroll: Option<(u32, &'a [u8])>,
}

impl<'a> Inventory<'a> {
    #[cfg(feature = "network-trace")]
    fn trace_evidence(&self, decision: Decision) {
        let Some(sent) = decision.sent else {
            return;
        };
        let id = (decision.frame, decision.fragment);
        let Some(e) = self.attempts.evidence(id).filter(|e| e.at == sent) else {
            return;
        };
        diag::event(
            "repair.evidence",
            TraceKey::Media(e.seq, Some(id.0)),
            || {
                format!(
                "fragment={} kind={:?} sent_us={} coverage={:?} high={:?} reported_us={:?} reason={:?}",
                id.1,e.kind,sent.micros(),e.coverage,e.high,e.reported_at.map(Time::micros),decision.reason
            )
            },
        );
    }

    /// 已有前台操作或下一帧面临在途压力，并且静态补清的缺片正好位于连续确认的尾部。
    /// 要求本次接收进度与本次到达报告相符，不能用上一轮的稳定估计推断。
    #[cfg(feature = "h264-plan-repair")]
    fn advancing_tail(&self, now: Time, k: &Kept, requests: &[Fragment]) -> bool {
        if !k.refinement
            || (self.waiting_input.is_none_or(|at| at <= k.published)
                && self
                    .protect_before
                    .is_none_or(|last| k.frame.checked_add(1) != Some(last)))
            || !self.flight.protected_progress(k.frame)
        {
            return false;
        }
        let Some(first) = self.attempts.advancing_suffix(k.frame, now) else {
            return false;
        };
        self.flight
            .frames()
            .any(|p| p.id == k.frame && p.progress == Some((now, first)))
            && requests.len() == k.packets.len().saturating_sub(usize::from(first))
            && requests
                .iter()
                .zip(first..)
                .all(|(&id, index)| id == (k.frame, index))
    }

    fn current(&self, frame: u32) -> Result<&'a Kept, Reason> {
        let saved = self
            .kept
            .iter()
            .find(|k| k.frame == frame)
            .ok_or(Reason::UnknownFrame)?;
        if self.flight.contains(frame) {
            Ok(saved)
        } else {
            Err(Reason::Settled)
        }
    }
}

/// 每份反馈独立结算。额度只在检查下一片前生效，末片可使本轮超出额度。
pub(super) struct Round {
    now: Time,
    wait_us: u64,
    allowance_bytes: u64,
    used_bytes: u64,
    tail: Option<TailWait>,
    #[cfg(feature = "h264-plan-repair")]
    advancing_tail: bool,
}

/// 按交网包龄计时，同时给参考帧剩余的服务期限留下一个往返。
struct TailWait {
    deadline_us: u64,
    round_trip_us: u64,
}

impl TailWait {
    fn bound(&self, sent: Time, published: Time, normal: u64) -> u64 {
        let available = self
            .deadline_us
            .saturating_sub(sent.since(published))
            .saturating_sub(normal);
        normal.saturating_add(self.round_trip_us).min(available)
    }
}

pub(super) struct Selection {
    pub packets: Vec<Outgoing>,
    pub capped: bool,
}

impl Round {
    pub fn new(now: Time, rate_bps: u64, rtt_us: u64, queue_delay_us: u64) -> Self {
        let allowance = rate_bps.saturating_mul(RESEND_WINDOW_US) / 8_000_000;
        #[cfg(feature = "network-trace")]
        diag::event("repair.budget", TraceKey::None, || {
            format!(
                "rate_bps={rate_bps} window_us={RESEND_WINDOW_US} allowance_bytes={} \
                    rtt_us={rtt_us} queue_us={queue_delay_us}",
                allowance.max(1),
            )
        });

        Self {
            now,
            wait_us: rtt_us.saturating_add(queue_delay_us).max(1),
            allowance_bytes: allowance.max(1),
            used_bytes: 0,
            tail: None,
            #[cfg(feature = "h264-plan-repair")]
            advancing_tail: false,
        }
    }

    pub(super) fn from_path(now: Time, path: super::resources::Path) -> Self {
        let mut round = Self::new(now, path.rate_bps, path.rtt_us, path.queue_us());
        if path.confirmed {
            round.tail = Some(TailWait {
                deadline_us: path.deadline_us,
                round_trip_us: path.rtt_us,
            });
            round.allowance_bytes = round
                .allowance_bytes
                .min(path.bytes_in(path.recovery_us()).max(1));
        }
        #[cfg(feature = "network-trace")]
        diag::event("repair.window", TraceKey::None, || {
            format!(
                "tail={} queue_us={} deadline_us={} service_us={} allowance_bytes={}",
                round.tail.is_some(),
                path.queue_us(),
                path.deadline_us,
                path.recovery_us(),
                round.allowance_bytes
            )
        });
        round
    }

    fn decide(&self, id: Fragment, sent: Option<Time>, reason: Reason) -> Decision {
        Decision {
            frame: id.0,
            fragment: id.1,
            sent,
            reason,
            wait_us: self.wait_us,
            allowance_bytes: self.allowance_bytes,
            used_bytes: self.used_bytes,
        }
    }

    fn retry_after(&self, inventory: &Inventory<'_>, k: &Kept, id: Fragment, at: Time) -> u64 {
        let mut wait = self.wait_us;
        // 限发和重新报价的静止帧都可能跨越多个反馈周期。只对尚未被报告
        // 覆盖的尾片等实测回程，已知缺口仍按通用的修复时限处理。
        if matches!(
            k.resume,
            super::service::Resume::Serving | super::service::Resume::Repriced
        ) {
            let observed = inventory.attempts.tail_wait(id).unwrap_or_default();
            wait = wait.max(observed.min(inventory.return_limit_us));
        }
        // 同一回报里前缀刚刚抵达，尾片仍在跨过路径。仅在超时前的这份
        // 反馈让路，下一份如果进度停滞、出现内洞或真实丢失，直接沿用旧时限。
        #[cfg(feature = "h264-plan-repair")]
        if self.advancing_tail {
            if let Some(age) = inventory.attempts.tail_wait(id) {
                let deadline = inventory
                    .return_limit_us
                    .saturating_sub(at.since(k.published));
                wait = wait.max(age.saturating_add(REPORT_US).min(deadline));
            }
        }
        if let Some(tail) = &self.tail {
            if inventory.attempts.beyond_report(id) && inventory.flight.protected_progress(id.0) {
                wait = wait.max(tail.bound(at, k.published, self.wait_us));
            }
        }
        wait
    }

    fn check<'a>(
        &self,
        id: Fragment,
        inventory: &Inventory<'a>,
        planned: &BTreeSet<Fragment>,
        current: Result<&'a Kept, Reason>,
    ) -> (Decision, Option<&'a Outgoing>) {
        let k = match current {
            Ok(k) => k,
            Err(reason) => return (self.decide(id, None, reason), None),
        };
        let i = usize::from(id.1);
        let Some(packet) = k.packets.get(i) else {
            return (self.decide(id, None, Reason::UnknownFragment), None);
        };
        let sent = inventory.attempts.latest(id);
        if inventory.attempts.received(id) {
            return (self.decide(id, sent, Reason::Received), None);
        }
        if planned.contains(&id) || inventory.attempts.retry(id) == Some(Retry::Queued) {
            return (self.decide(id, None, Reason::RetryQueued), None);
        }
        let Some(at) = sent else {
            return (self.decide(id, None, Reason::OriginalQueued), None);
        };
        let mut d = self.decide(id, sent, Reason::TooEarly);
        d.wait_us = self.retry_after(inventory, k, id, at);
        // 预补副本本身也可能丢失。原片的常规补发时刻已到就允许本次明确请求，
        // 后续请求再以真正的补发时间计算，不修改交网记录。
        #[cfg(feature = "h264-plan-repair")]
        if let Some(origin) = inventory.attempts.protection_origin(id) {
            d.wait_us = d.wait_us.saturating_sub(at.since(origin));
        }
        if self.now.since(at) < d.wait_us {
            return (d, None);
        }
        d.reason = Reason::Schedule;
        (d, Some(packet))
    }

    /// 规划只读本轮快照。用局部集合识别同一份回报内的重复请求。
    pub fn plan(
        mut self,
        requests: &[Fragment],
        inventory: &Inventory<'_>,
        mut observe: impl FnMut(Decision),
    ) -> Plan {
        let mut plan = Plan {
            approved: self.now,
            ..Plan::default()
        };
        // 整帧请求会展开为同一帧的连续缺片。计划期间缓存和在途快照只读，
        // 相邻片可复用查询结果，重传资格和计费仍逐片检查。
        #[cfg(feature = "h264-plan-repair")]
        if let Some((&id, k)) = requests
            .first()
            .and_then(|id| inventory.current(id.0).ok().map(|k| (id, k)))
        {
            if inventory.advancing_tail(self.now, k, requests) {
                // 只有原策略现在真会批准的第一片才能让位。其余片仍逐片检查，
                // 再次收到相同缺口时不再有前沿进展，正常补发立即恢复。
                if let Some((base, body)) = inventory.scroll {
                    if id.0.checked_add(1) == Some(base)
                        && self.used_bytes < self.allowance_bytes
                        && self
                            .check(id, inventory, &plan.reserved, Ok(k))
                            .1
                            .is_some_and(|p| body.len() <= p.body.len())
                    {
                        let packet = Outgoing {
                            kind: PacketKind::Media,
                            flags: super::planner::SCROLL_FLAG,
                            body: body.to_vec(),
                            fragment: None,
                        };
                        self.used_bytes = self.used_bytes.saturating_add(packet.body_bytes());
                        plan.packets.push(packet);
                    }
                }
                if inventory.protect_before.is_some()
                    && self.used_bytes < self.allowance_bytes
                    && self.check(id, inventory, &plan.reserved, Ok(k)).1.is_some()
                {
                    plan.yielded_to = inventory.protect_before;
                }
                self.advancing_tail = true;
            }
        }
        let mut cached = None;
        for (index, &id) in requests.iter().enumerate() {
            if self.used_bytes >= self.allowance_bytes {
                plan.capped = count(requests.len() - index);
                observe(self.decide(id, None, Reason::Capped(plan.capped)));
                break;
            }
            let current = match cached {
                Some((frame, found)) if frame == id.0 => found,
                _ => {
                    let found = inventory.current(id.0);
                    cached = Some((id.0, found));
                    found
                }
            };
            let (decision, packet) = self.check(id, inventory, &plan.reserved, current);
            #[cfg(feature = "network-trace")]
            inventory.trace_evidence(decision);
            observe(decision);
            if let Some(packet) = packet {
                self.used_bytes = self.used_bytes.saturating_add(packet.body_bytes());
                plan.packets.push(Outgoing {
                    kind: PacketKind::Retransmit,
                    ..packet.clone()
                });
                plan.reserved.insert(id);
            } else if decision.reason == Reason::TooEarly {
                plan.skipped = plan.skipped.saturating_add(1);
            } else {
                plan.unsent = plan.unsent.saturating_add(1);
            }
        }
        plan.bytes = self.used_bytes;
        plan
    }
}

/// 消费一次计划，登记排队及旧口径计数。实际发送时刻只能由 on_packet_sent 记录。
#[derive(Default)]
pub(super) struct Plan {
    #[cfg(feature = "h264-plan-repair")]
    pub(super) yielded_to: Option<u32>,
    approved: Time,
    packets: Vec<Outgoing>,
    reserved: BTreeSet<Fragment>,
    bytes: u64,
    capped: u32,
    skipped: u32,
    unsent: u32,
}

impl Plan {
    #[cfg(feature = "h264-plan-repair")]
    pub(super) fn includes_scroll(&self) -> bool {
        self.packets
            .first()
            .is_some_and(|p| p.flags == super::planner::SCROLL_FLAG)
    }

    // 只转用原本确实获批的一笔等长补发。不能把预览记成旧片或新片的重传。
    #[cfg(feature = "h264-recovery-preview")]
    pub(super) fn key_preview(
        mut self,
        tx: &mut super::MediaSender,
        feedback: Option<super::Feedback>,
    ) -> Self {
        if !tx.plan_policy.key_preview || self.capped != 0 || self.reserved.len() != 1 {
            return self;
        }
        if let ([old], Some(feedback)) = (self.packets.as_mut_slice(), feedback) {
            if let Some(row) = tx.reassign_for_key(old, feedback) {
                *old = row;
                self.reserved.clear();
            }
        }
        self
    }

    pub fn commit(self, attempts: &mut Attempts, stats: &mut SenderStats) -> Selection {
        let retries = count(self.reserved.len());
        for id in self.reserved {
            attempts.queue(id, self.approved);
        }
        stats.resend_capped = stats.resend_capped.saturating_add(self.capped);
        stats.resend_skipped = stats.resend_skipped.saturating_add(self.skipped);
        stats.resend_unsent = stats.resend_unsent.saturating_add(self.unsent);
        stats.retransmitted = stats.retransmitted.saturating_add(retries);
        stats.wire_bytes = stats.wire_bytes.saturating_add(self.bytes);
        Selection {
            packets: self.packets,
            capped: self.capped != 0,
        }
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// 每个发送端各自持有。对当前末帧最多问两次，实际交网时刻由补片账本给出。
#[derive(Debug, Default)]
pub struct QuietWindow {
    tail: Option<u32>,
    rounds: u8,
}

impl QuietWindow {
    /// 只在没有采集、编码或排队任务时调用，反馈间隔取自双方使用的回报时钟。
    pub fn poll(
        &mut self,
        tx: &mut super::MediaSender,
        now: Time,
        feedback_us: u64,
    ) -> Option<Outgoing> {
        let id = tx.quiet_fragment(now, feedback_us)?;
        if self.tail != Some(id.0) {
            self.tail = Some(id.0);
            self.rounds = 0;
        }
        if self.rounds >= 2 {
            return None;
        }
        if let Some(retry) = tx.network.attempts.retry(id) {
            let Retry::Sent(sent) = retry else {
                return None;
            };
            if now.since(sent) < tx.resend_after_us().saturating_add(feedback_us) {
                return None;
            }
        }
        let packet = tx.enqueue_quiet(now, id)?;
        self.rounds += 1;
        Some(packet)
    }
}

impl super::MediaSender {
    #[cfg(feature = "h264-plan-repair")]
    fn prefer_refinement(&self) -> Option<u32> {
        if !(self.plan_policy.anticipate || self.plan_policy.next_refinement)
            || !self.plan_policy.scroll
            || !self.refine
            // 只有连续两次都能在一个反馈周期内完成补清，才可能与下一批尾片争用带宽。
            // 慢编码和缺失计时一律照常补发。只读已完成任务的真实占用。
            || !self.timing.can_overlap_refinement(REPORT_US)
            || self.input_since.is_some()
            || self.codec != super::Codec::H264
            || !self.reports
            || self.fec != super::Fec::Rs
            || self.rtt_us <= self.cfg.deadline_us / 2
            || self.key_pending()
            || self.refresh != super::Refresh::default()
            || !self.notes.0.is_empty()
            || self.last_observation()?.feedback.loss_permille != 0
        {
            return None;
        }
        let last = self.recent.back()?;
        if !last.refinement || !self.flight.contains(last.frame) {
            return None;
        }
        let gate = self.admission(self.clock);
        let previous = self.recent.iter().rev().nth(1)?;
        if !previous.refinement {
            return None;
        }
        // 已有两幅：即使扣除保护，两幅原始载荷仍超窗，且更大的后一幅还在发送。
        if self.plan_policy.anticipate
            && gate.over_window()
            && last.bytes > previous.bytes
            && previous.bytes.saturating_add(last.bytes) > gate.rate_window_bytes
            && self
                .network
                .attempts
                .retries(previous.frame)
                .next()
                .is_none()
            && self.network.attempts.last_complete(last.frame).is_none()
        {
            return Some(last.frame);
        }
        // 仅剩一幅：原片本身未过半窗，冗余使之过半。按真实交网时刻检查再等
        // 一个采集周期是否已达操作目标。不推断之后一定有输入或一定丢包。
        if self.plan_policy.next_refinement
            && last.bytes > previous.bytes
            && self.flight.frames().count() == 1
            && self.clock.since(last.published) > self.rtt_us
            && self.network.attempts.retries(last.frame).next().is_none()
            && self
                .network
                .attempts
                .last_complete(last.frame)?
                .since(last.published)
                .saturating_add(1_000_000 / u64::from(self.cfg.fps.max(1)))
                >= super::planner::Deadline::RECOVERY_WINDOW_US
            && last.bytes <= gate.rate_window_bytes / 2
            && gate.recent_bytes > gate.rate_window_bytes / 2
        {
            return last.frame.checked_add(1);
        }
        None
    }

    pub(super) fn repair_inventory(&self) -> Inventory<'_> {
        Inventory {
            flight: &self.flight,
            kept: &self.recent,
            attempts: &self.network.attempts,
            // 交网到处理回报包含往返路径，收端的组帧时限从到达后才开始。
            return_limit_us: self.cfg.deadline_us.saturating_add(self.rtt_us),
            #[cfg(feature = "h264-plan-repair")]
            scroll: self.ready_scroll(),
            #[cfg(feature = "h264-plan-repair")]
            protect_before: self.prefer_refinement(),
            #[cfg(feature = "h264-plan-repair")]
            waiting_input: if self.plan_tail_enabled()
                && self.codec == super::Codec::H264
                && self.reports
                && self.fec == super::Fec::Rs
                && self.rtt_us > self.cfg.deadline_us / 2
                && self
                    .last_observation()
                    .is_some_and(|o| o.feedback.loss_permille == 0)
            {
                self.input_since.or_else(|| {
                    self.recent
                        .iter()
                        .rev()
                        .find(|k| {
                            k.input != super::FrameInput::Other && self.flight.contains(k.frame)
                        })
                        .map(|k| k.published)
                })
            } else {
                None
            },
        }
    }

    // 同一份反馈中两帧都只差末片。只标记此刻已经交网且布局一致的
    // 最新帧，后续新帧不能继承风险。乱序也会触发缺口，不能直接判丢。
    pub(super) fn note_tail_requests(&mut self, now: Time, requests: &Requests) {
        let [a, b] = requests.missing.as_slice() else {
            return;
        };
        if a.0 == b.0 || a.1 != b.1 || a.1 == 0 || self.timing.tails.low != Some(now) {
            return;
        }
        let count = usize::from(a.1) + 1;
        for &id in [a, b] {
            if !self.flight.contains(id.0)
                || !requests.progress.contains(&id)
                || self.network.attempts.received(id)
                || self
                    .recent
                    .iter()
                    .find(|k| k.frame == id.0)
                    .is_none_or(|k| k.packets.len() != count)
            {
                return;
            }
        }
        let Some(tail) = self.recent.back() else {
            return;
        };
        if tail.packets.len() == count
            && tail.frame != a.0
            && tail.frame != b.0
            && self.network.attempts.last_complete(tail.frame).is_some()
        {
            self.timing.tails.candidate = Some((now, tail.frame));
        }
    }

    /// 调用者保证没有新的画面或在编帧。只为最后一帧尝试一次，
    /// 不绕过真实交网的重传间隔、节奏器余额或单轮修复上限。
    pub fn take_burst_tail(&mut self, now: Time, pacer: &crate::pacer::Pacer) -> Option<Outgoing> {
        let frame = self.timing.tails.ready(now, self.rtt_us)?;
        if !self.plan_policy.burst_tail
            || self.timing.output_pending
            || self.wants_frame()
            || self.key_pending()
            || self.start_probing()
            || self.pending_probe.is_some()
            || !pacer.is_empty()
            || self.input_since.is_some()
            || self.flight.protection(frame) != 0
        {
            return None;
        }
        let tail = self.recent.back()?;
        let pending = self.flight.frames().next()?;
        let last = tail.packets.last()?;
        let id = last.fragment?;
        let elapsed = now.since(self.network.attempts.last_complete(frame)?);
        if pending.id != frame
            || tail.frame != frame
            || pending.progress.is_some()
            || pending.requested.is_some()
            || elapsed < self.resend_after_us()
            || elapsed >= self.cfg.deadline_us
            || self.network.attempts.retry(id).is_some()
            || !self.network.attempts.beyond_report(id)
            || self.send_budget(pacer).available() < last.body_bytes()
        {
            return None;
        }
        let packet = self.enqueue_quiet(now, id)?;
        self.timing.tails.candidate = None;
        Some(packet)
    }

    fn quiet_tail(&self, now: Time, feedback_us: u64) -> Option<&Kept> {
        let first = self.flight.frames().next()?;
        let tail = self.recent.back()?;
        let round_trip = self.resend_after_us();
        let needed = round_trip.saturating_add(feedback_us);
        let expires = self.receipt_wait().duration_us(first.body_bytes);
        if now.since(first.active_at()).saturating_add(needed) >= expires
            || self.flight.frames().next_back()?.id != tail.frame
            || self
                .flight
                .frames()
                .any(|f| now.since(f.active_at()) < self.cfg.deadline_us)
            || now.since(self.network.attempts.last_complete(tail.frame)?) < round_trip
        {
            return None;
        }
        Some(tail)
    }

    /// 最晚一次活动决定何时静默，最早待结算帧决定还有多少时间。
    pub(super) fn quiet_fragment(&self, now: Time, feedback_us: u64) -> Option<Fragment> {
        if self.codec != super::Codec::H264 || !self.reports || self.wants_frame() {
            return None;
        }
        let tail = self.quiet_tail(now, feedback_us)?;
        tail.packets
            .iter()
            .rev()
            .min_by_key(|p| p.body.len())?
            .fragment
    }

    pub(super) fn enqueue_quiet(&mut self, now: Time, id: Fragment) -> Option<Outgoing> {
        let round = Round::new(now, self.rate_bps(), self.resend_after_us(), 0);
        round
            .plan(&[id], &self.repair_inventory(), |_| {})
            .commit(&mut self.network.attempts, &mut self.stats)
            .packets
            .pop()
    }
}

/// 仅限序号连续分配给常规反馈的 H.264 会话。跳号只是风险信号，不能结算帧。
#[derive(Default, Debug)]
pub struct HeadGap {
    by_growth: bool,
    bounded: bool,
    last: Option<(u32, u32)>,
    gap: bool,
    used: bool,
    reserved: Option<(Fragment, Time)>,
}

impl HeadGap {
    /// 以新增依赖帧替代往返时间阈值，仍只对明确请求作决定。
    #[must_use]
    pub fn on_growth() -> Self {
        Self {
            by_growth: true,
            ..Self::default()
        }
    }

    /// 只限制额外提前机会，往返到期后的正常请求不受影响。
    #[must_use]
    pub fn bounded_growth() -> Self {
        Self {
            bounded: true,
            ..Self::on_growth()
        }
    }

    fn can_duplicate(&self, fragment: usize, frame: usize) -> bool {
        !self.bounded || fragment.saturating_mul(2) < frame
    }

    pub fn reset(&mut self) {
        *self = Self {
            by_growth: self.by_growth,
            bounded: self.bounded,
            ..Self::default()
        };
    }

    fn observe(&mut self, seq: u32, floor: u32) -> bool {
        if let Some((last, previous)) = self.last {
            let step = seq.wrapping_sub(last);
            if step == 0 || step > u32::MAX / 2 || floor < previous {
                return false;
            }
            if previous != floor {
                self.gap = false;
                self.used = false;
                self.reserved = None;
            } else {
                self.gap |= step > 1;
            }
        }
        self.last = Some((seq, floor));
        self.gap && !self.used
    }

    fn protect(&mut self, id: Fragment, last: Time) {
        self.used = true;
        self.reserved = Some((id, last));
    }

    fn honor(&mut self, id: Fragment, sent: Time, round: &mut Round) {
        let Some((key, origin)) = self.reserved else {
            return;
        };
        if key == id && round.now.since(origin) >= round.wait_us && sent < round.now {
            round.wait_us = round.wait_us.min(round.now.since(sent));
            self.reserved = None;
        }
    }

    fn head_retry(
        floor: u32,
        requests: &Requests,
        inventory: &Inventory<'_>,
    ) -> Option<(Fragment, Time, Time)> {
        let [id] = requests.missing.as_slice() else {
            return None;
        };
        let first = inventory.flight.frames().next()?;
        if first.id != id.0
            || floor.checked_add(1) != Some(first.id)
            || inventory.flight.frames().nth(2).is_none()
        {
            return None;
        }
        if inventory.attempts.received(*id) {
            return None;
        }
        let Some(Retry::Sent(last)) = inventory.attempts.retry(*id) else {
            return None;
        };
        Some((*id, first.published, last))
    }

    fn affordable(&self, id: Fragment, requests: &Requests, inventory: &Inventory<'_>) -> bool {
        let Some(frame) = inventory.kept.iter().find(|k| k.frame == id.0) else {
            return false;
        };
        if !requests
            .progress
            .iter()
            .any(|&(f, count)| f == id.0 && usize::from(count) + 1 == frame.packets.len())
        {
            return false;
        }
        if let Some(packet) = frame.packets.get(usize::from(id.1)) {
            // 按同一层的包体字节核算。Kept 只含原片，校验片不能扩大额外补发额度。
            if self.bounded {
                let mut original = 0usize;
                return frame.packets.iter().any(|p| {
                    original = original.saturating_add(p.body.len());
                    self.can_duplicate(packet.body.len(), original)
                });
            }
            return true;
        }
        false
    }

    pub(super) fn consider(
        &mut self,
        seq: u32,
        floor: u32,
        requests: &Requests,
        inventory: &Inventory<'_>,
        round: &mut Round,
    ) {
        let previous = self.last;
        let early = self.observe(seq, floor);
        if previous == self.last {
            return;
        }
        let Some((id, published, last)) = Self::head_retry(floor, requests, inventory) else {
            return;
        };
        if !early {
            self.honor(id, last, round);
            return;
        }
        let urgent = if self.by_growth {
            inventory
                .flight
                .frames()
                .next_back()
                .is_some_and(|newest| round.new_work(newest.published, last))
        } else {
            round.in_early_window(published, last)
        };
        if !urgent || !self.affordable(id, requests, inventory) {
            return;
        }
        // 唯一明确缺口仍走正常预算和出队，不在此处声明补发成功。
        round.wait_us = if self.by_growth {
            round.now.since(last)
        } else {
            round.wait_us.div_ceil(2)
        };
        self.protect(id, last);
    }
}

impl Round {
    fn new_work(&self, latest: Time, last: Time) -> bool {
        latest > last && latest <= self.now && self.now.since(last) < self.wait_us
    }

    fn in_early_window(&self, published: Time, last: Time) -> bool {
        let elapsed = self.now.since(last);
        self.now.since(published) >= self.wait_us.saturating_mul(2)
            && elapsed >= self.wait_us.div_ceil(2)
            && elapsed < self.wait_us
    }
}

#[cfg(test)]
mod gap_tests {
    use super::*;

    #[test]
    fn speculative_second_copy_costs_less_than_repeating_the_whole_frame() {
        // ms-05719/6 帧 83。首补片已经交网，计划提前再发同一片时必须计入首补。
        let mut r = HeadGap::bounded_growth();
        assert!(!r.can_duplicate(1194, 1194 + 787));
        assert!(!r.can_duplicate(1194, 1194 * 2));
        assert!(r.can_duplicate(787, 1194 + 787));
        // 种子 1 帧 397 和种子 9 帧 381 的明确缺片仍有提前机会。
        assert!(r.can_duplicate(1194, 1194 * 3 + 50));
        assert!(r.can_duplicate(1194, 1194 * 4 + 44));
        assert!(!r.can_duplicate(usize::MAX, usize::MAX));
        r.reset();
        assert!(!r.can_duplicate(1194, 1194 + 787));
        assert!(HeadGap::on_growth().can_duplicate(1194, 1194 + 787));
    }

    #[test]
    fn new_work_behind_the_same_hole_is_a_signal_only_after_actual_departure() {
        let r = Round::new(Time(110), 1_000_000, 50, 0);
        for (latest, last) in [(92, 92), (90, 92), (109, 60), (112, 102)] {
            assert!(!r.new_work(Time(latest), Time(last)));
        }
        assert!(r.new_work(Time(100), Time(92)));
    }

    #[test]
    fn an_early_attempt_keeps_only_the_original_fragments_next_opportunity() {
        let mut h = HeadGap::default();
        h.protect((8, 2), Time(200));
        let mut r = Round::new(Time(250), 2_000_000, 50, 0);
        h.honor((8, 1), Time(235), &mut r);
        assert_eq!(r.wait_us, 50);
        h.honor((8, 2), Time(235), &mut r);
        assert_eq!(r.wait_us, 15);
        let mut next = Round::new(Time(275), 2_000_000, 50, 0);
        h.honor((8, 2), Time(250), &mut next);
        assert_eq!(next.wait_us, 50);
    }

    #[test]
    fn only_a_gap_at_an_unchanged_boundary_counts_once() {
        let mut gap = HeadGap::default();
        assert!(!gap.observe(10, 3));
        assert!(!gap.observe(12, 4));
        assert!(gap.observe(14, 4));
        assert!(!gap.observe(13, 4));
        assert!(!gap.observe(14, 4));
        assert!(gap.observe(15, 4));
        gap.used = true;
        assert!(!gap.observe(17, 4));
        assert!(!gap.observe(18, 8));
        assert!(gap.observe(20, 8));
        assert!(!gap.observe(21, 7));
    }

    #[test]
    fn normal_wrap_and_clean_in_order_feedback_never_accelerate_repairs() {
        let mut gap = HeadGap::default();
        for seq in [u32::MAX - 1, u32::MAX, 0, 1] {
            assert!(!gap.observe(seq, 127));
        }
        assert!(gap.observe(3, 127));
    }

    #[test]
    fn retry_only_in_second_half_of_round_after_two_round_trips_of_head_blocking() {
        let r = Round::new(Time(100_000), 1_000_000, 48_000, 2_000);
        assert!(!r.in_early_window(Time(1), Time(70_000)));
        assert!(!r.in_early_window(Time(0), Time(75_001)));
        assert!(!r.in_early_window(Time(0), Time(50_000)));
        assert!(r.in_early_window(Time(0), Time(75_000)));
    }
}
