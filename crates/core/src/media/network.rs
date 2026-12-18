//! 每条连接独占的网络观测。只处理真实交网、反馈、时钟和可选的原片对照。
//! 桌面内容、参考修复、是否启动探测均由调用方决定。
#[cfg(feature = "network-trace")]
use crate::trace::network::{self as diag, Key as TraceKey};
use std::num::NonZeroU32;

pub(super) mod attempts;
#[cfg(feature = "network-trace")]
mod receipts;

use crate::adaptive::Profile;
use crate::cc::delivery;
use crate::cc::report::{ArrivalReport, SendHistory, SentPacket};
use crate::estimator::{FrameInput, FrameMeasure, FrameObservation, Observation, RateEstimator};
use crate::time::Time;

/// 沿用 v1 对包串的直接认可和区间实收至少达到目标一半的判据。
/// 上限只用于和请求比较，不代表测得了该容量。
fn support_bps(delivered: u64, train: bool) -> u64 {
    if train {
        u64::MAX
    } else {
        delivered.saturating_mul(2)
    }
}

/// 当前目标与发包节奏可重复读取。两者都不是实测容量。
#[derive(Clone, Copy)]
pub(super) struct Rates {
    pub target_bps: u64,
    pub pacing_bps: Option<u64>,
}

/// 一次性结果随事件转移给发送端，避免读取状态时重复触发。
#[derive(Default)]
pub(super) struct Effects {
    pub notes: Vec<String>,
    pub probes: Vec<(u32, u64)>,
}

/// 只有反馈事件能带来按帧探测的机会，须等同份反馈的参考确认处理完再使用。
pub(super) struct FeedbackUpdate {
    pub effects: Effects,
    /// 仅用于起探，可来自发送跨度不足的帧。
    pub probe_candidate_bps: Option<u64>,
    /// 本次新采纳的最新原始样本，和报告里供起探使用的最大候选值可以来自不同帧。
    pub observation: Option<FrameObservation>,
    /// 最新实测之后交网的原片，已有至少一片在逐包报告中明确未到。
    pub newer_gap: bool,
}

/// 原有的单向画像转换。只消费区间损耗，不从某帧缺片或超时推断拥塞。
#[derive(Default)]
struct LinkState {
    lossy_feedbacks: u32,
}

impl LinkState {
    fn profile_change(&mut self, current: &Profile, loss_permille: u16) -> Option<Profile> {
        if current.name != Profile::STABLE.name {
            return None;
        }
        self.lossy_feedbacks = if loss_permille >= super::FEC_FROM_LOSS_PERMILLE {
            self.lossy_feedbacks.saturating_add(1)
        } else {
            0
        };
        (self.lossy_feedbacks >= 2).then_some(Profile::WIRELESS)
    }
}

/// 只描述本次能匹配的到达，负回报和未携带到达记录的缺片请求不产生排队样本。
#[derive(Clone, Copy)]
enum Arrivals {
    Empty,
    Parity(Time),
    Retry(Time),
    Original(u32),
    Other,
}

impl Arrivals {
    fn from_results(packets: &[crate::cc::report::PacketResult]) -> Self {
        let Some(first) = packets.iter().find(|p| p.recv_time.is_some()) else {
            return Self::Empty;
        };
        if packets.iter().all(|p| {
            p.recv_time.is_some() && p.sent.kind == crate::cc::report::PacketKind::Retransmit
        }) {
            return Self::Retry(
                packets
                    .iter()
                    .fold(first.sent.send_time, |at, p| at.max(p.sent.send_time)),
            );
        }
        // 只有全部原片都已匹配且属于同一帧，才可把本次排队单独归给这帧。
        let frame = first.sent.frame;
        if !packets.iter().all(|p| {
            p.recv_time.is_some()
                && p.sent.kind == crate::cc::report::PacketKind::Media
                && p.sent.frame == frame
        }) {
            return Self::Other;
        }
        if let Some(id) = frame {
            return Self::Original(id);
        }
        Self::Parity(
            packets
                .iter()
                .fold(first.sent.send_time, |last, p| last.max(p.sent.send_time)),
        )
    }
}

pub(super) struct Network {
    link: LinkState,
    estimator: Box<dyn RateEstimator>,
    history: SendHistory,
    pub(super) attempts: attempts::Attempts,
    delivery: Option<delivery::Window>,
    last: Option<(Time, Observation)>,
    arrivals: Arrivals,
    /// 暂缓过尾片的最后一帧。只有确认恰好推进到这一帧时才可折算旧补片排队。
    pub(super) deferred_tail: Option<u32>,
    /// 本份反馈中确认收到的最新原片实际交网时刻。补发、校验和探测不证明新档位已送达。
    pub(super) original_sent: Option<Time>,
    /// 当前报告中明确跳过的原片。不能证明送达，也不能用于恢复。
    pub(super) original_gap: Option<Time>,
    advancing: bool,
    rate_seen: Option<Time>,
    #[cfg(feature = "network-trace")]
    receipts: Option<receipts::Window>,
}

#[cfg(feature = "network-trace")]
impl Network {
    pub fn track_receipts(&mut self, ttl_us: u64) {
        self.receipts
            .get_or_insert_with(|| receipts::Window::new(ttl_us));
    }

    pub fn receipt(&self, now: Time) -> Option<receipts::Receipt> {
        self.receipts.as_ref()?.best(now)
    }

    #[cfg(test)]
    pub fn evidence(&self, id: (u32, u16)) -> Option<attempts::Evidence> {
        self.attempts.evidence(id)
    }
}

impl Network {
    pub fn new(estimator: Box<dyn RateEstimator>) -> Self {
        Self {
            estimator,
            link: LinkState::default(),
            history: SendHistory::new(),
            attempts: attempts::Attempts::default(),
            delivery: None,
            last: None,
            arrivals: Arrivals::Empty,
            deferred_tail: None,
            original_sent: None,
            original_gap: None,
            advancing: false,
            rate_seen: None,
            #[cfg(feature = "network-trace")]
            receipts: None,
        }
    }

    pub fn sent(
        &mut self,
        packet: SentPacket,
        fragment: Option<(u32, u16)>,
        total: Option<NonZeroU32>,
        dispatch_bps: Option<u64>,
    ) {
        self.history.on_sent_for(packet, fragment);
        self.estimator
            .on_dispatch(packet.send_time, &packet, dispatch_bps);
        if let Some((frame, count)) = packet.frame.zip(total) {
            self.estimator.on_frame_packet_count(frame, count);
        }
    }

    pub fn frame_input(&mut self, frame: u32, input: FrameInput) {
        self.estimator.on_frame_input(frame, input);
    }

    pub fn tick(&mut self, now: Time) -> Effects {
        self.estimator.on_tick(now);
        self.effects()
    }

    pub fn unreported_retry(&self, frame: u32, start: Option<Time>) -> bool {
        start.is_some_and(|at| self.history.unreported_retries(at).any(|id| id == frame))
    }

    /// 只有同一份观测确认之前的帧已结算、排队达到目标并且近期没有原片缺口时，
    /// 才考虑等候末帧后续的进度。丢包、乱序路径仍按原补发时限恢复。
    pub(super) fn queued_without_gap(&self, frame: u32) -> bool {
        self.last.is_some_and(|(at, o)| {
            o.feedback.loss_permille == 0
                && u64::from(o.feedback.queue_delay_us) >= super::budget::QUEUE_TARGET_US
                && o.feedback.floor.checked_add(1) == Some(frame)
                && !self.history.recent_original_gap(at)
        })
    }

    /// 本次只确认旧重传，且没有更晚尚未对账的补片。
    pub fn prior_retry(&self, boundary: Time) -> bool {
        self.advancing
            && matches!(self.arrivals, Arrivals::Retry(sent) if sent < boundary
                && self.history.unreported_retries(sent).next().is_none())
    }

    /// 旧校验不能说明新输入引起拥塞。但开编后另有未对账的补发时，
    /// 也不能靠旧校验推断这批实际只花了输入的费用。
    pub fn prior_parity(&self, start: Option<Time>) -> bool {
        matches!((self.arrivals, start), (Arrivals::Parity(sent), Some(boundary))
            if sent < boundary && self.history.unreported_retries(boundary).next().is_none())
    }

    pub fn measured_original(&self, frame: u32) -> bool {
        matches!(self.arrivals, Arrivals::Original(id) if id == frame)
    }

    fn queue_sampled(&self) -> bool {
        !matches!(self.arrivals, Arrivals::Empty)
    }

    pub fn feedback(
        &mut self,
        now: Time,
        report: Option<&ArrivalReport>,
        rtt_us: u64,
    ) -> FeedbackUpdate {
        self.arrivals = Arrivals::Empty;
        self.original_sent = None;
        self.original_gap = None;
        self.advancing = false;
        let previous = self.frame_observation();
        let effects = report.map_or_else(Effects::default, |report| {
            let new_range = self.attempts.after_frontier(report.base_seq);
            let packets = self
                .history
                .resolve_with(report, |id, result| self.attempts.reported(now, id, result));
            #[cfg(feature = "network-trace")]
            for p in &packets {
                diag::event(
                    "history.resolve",
                    TraceKey::Media(p.sent.seq, p.sent.frame),
                    || {
                        format!(
                            "kind={:?} bytes={} sent_us={} recv_us={:?} rtt_us={rtt_us}",
                            p.sent.kind,
                            p.sent.size,
                            p.sent.send_time.micros(),
                            p.recv_time.map(Time::micros)
                        )
                    },
                );
            }

            self.advancing = new_range
                && packets.len() == report.arrivals.len()
                && u64::try_from(packets.len()).is_ok_and(|n| n >= crate::pacer::MIN_BURST_PACKETS)
                && packets.iter().all(|p| p.recv_time.is_some());
            self.arrivals = Arrivals::from_results(&packets);
            for result in &packets {
                let sent = &result.sent;
                if sent.frame.is_none() || sent.kind != crate::cc::report::PacketKind::Media {
                    continue;
                }
                let latest = if result.recv_time.is_some() {
                    &mut self.original_sent
                } else {
                    &mut self.original_gap
                };
                *latest = (*latest).max(Some(sent.send_time));
            }
            if let Some(window) = &mut self.delivery {
                window.reported(now, &packets);
            }
            self.estimator.on_report(now, &packets, rtt_us);
            self.effects()
        });
        let current = self.frame_observation();
        FeedbackUpdate {
            effects,
            probe_candidate_bps: self.estimator.take_frame_bound(),
            observation: current.filter(|s| Some(*s) != previous),
            newer_gap: current
                .zip(self.history.latest_original_gap())
                .is_some_and(|(s, gap)| gap > (s.sent_at, s.frame)),
        }
    }

    fn effects(&mut self) -> Effects {
        Effects {
            notes: self.take_notes(),
            probes: std::iter::from_fn(|| self.estimator.take_probe_result()).collect(),
        }
    }

    /// 沿用 v1 的预算有效期判据。原片窗口另按最后确认原包的交网时间计龄。
    pub fn observe(&mut self, now: Time, observation: Observation) {
        let delivered = u64::from(observation.feedback.recv_bytes_per_s).saturating_mul(8);
        self.note_rate(now, delivered, observation.ext.train_bytes_per_s > 0);
        self.last = Some((now, observation));
    }

    fn note_rate(&mut self, at: Time, delivered: u64, train: bool) {
        #[cfg(feature = "network-trace")]
        if let Some(window) = &mut self.receipts {
            window.record(receipts::Receipt {
                at,
                delivered_bps: delivered,
                train,
            });
        }
        let supported = support_bps(delivered, train);
        let target = self.estimator.evidence_bps();
        let qualified = supported >= target;
        #[cfg(feature = "network-trace")]
        diag::event("rate.receipt", TraceKey::None, || {
            format!(
                "at_us={} delivered_bps={delivered} train={train} target_bps={target} qualified={qualified}",
                at.micros()
            )
        });
        if qualified {
            self.rate_seen = Some(at);
        }
    }

    pub const fn last_observation(&self) -> Option<Observation> {
        match self.last {
            Some((_, observation)) => Some(observation),
            None => None,
        }
    }

    /// 同一份反馈即使跨多个采集时点也只算一次证据。
    pub(super) fn queue_observed_at(&self) -> Option<Time> {
        self.last.filter(|_| self.queue_sampled()).map(|(at, _)| at)
    }

    pub fn advancing_at(&self, now: Time) -> bool {
        self.advancing && self.estimator.confirmed_delivery(now)
    }

    /// 末段回报不足以确认目标时，只用整帧独立的收发跨度核对已消化的那部分排队。
    pub fn split_queue_age(&self, now: Time, rtt_us: u64, frame: u32) -> u64 {
        let Some((at, observation)) = self.last else {
            return 0;
        };
        let elapsed = now.since(at);
        if !self.advancing
            || elapsed >= rtt_us
            || observation.feedback.loss_permille != 0
            || self.rate_age_us(now).is_none_or(|age| age < rtt_us)
        {
            return 0;
        }
        self.estimator
            .split_tail_us(at, frame, self.encoding_bps_at(now))
            .min(elapsed)
    }

    pub fn observation_age(&self, now: Time) -> u64 {
        self.last.map_or(0, |(at, _)| now.since(at))
    }

    pub fn rate_age_us(&self, now: Time) -> Option<u64> {
        self.rate_seen.map(|seen| now.since(seen))
    }

    pub fn target_bps(&self) -> u64 {
        self.estimator.rate_bps()
    }

    pub fn encoding_bps_at(&self, now: Time) -> u64 {
        self.estimator.encoding_bps_at(now)
    }

    pub fn repair_pacing_bps(&self, now: Time) -> Option<u64> {
        self.estimator.repair_pacing_bps(now)
    }

    pub fn rates(&self) -> Rates {
        Rates {
            target_bps: self.target_bps(),
            pacing_bps: self.estimator.pacing_bps(),
        }
    }

    pub fn observe_loss(&mut self, loss_permille: u16) -> bool {
        let Some(profile) = self
            .link
            .profile_change(self.estimator.profile(), loss_permille)
        else {
            return false;
        };
        self.set_profile(profile);
        true
    }

    pub fn profile(&self) -> &Profile {
        self.estimator.profile()
    }

    pub fn set_profile(&mut self, profile: Profile) {
        self.estimator.set_profile(profile);
    }

    pub fn wants_idle_probe(&self) -> bool {
        self.estimator.wants_idle_probe()
    }

    pub fn legacy_probe(&mut self, now: Time, bps: u64) {
        self.estimator.on_start_probe(now, bps);
    }

    pub fn observe_delivery(&mut self) {
        self.delivery.get_or_insert_with(delivery::Window::default);
    }

    /// 不借用别的帧的肯定回报。发布以来发现的新原片缺口也会否决这份证据。
    pub(super) fn complete_delivery(&self, id: u32, published: Time) -> bool {
        self.history
            .latest_original_gap()
            .is_none_or(|(sent, _)| sent < published)
            && self.attempts.originals_delivered(id)
    }

    pub fn path_changed(&mut self, now: Time) {
        self.attempts.change_path(now);
        self.deferred_tail = None;
        self.original_sent = None;
        self.original_gap = None;
        self.advancing = false;
        self.estimator.reset_delivery_proof(now);
        #[cfg(feature = "network-trace")]
        if let Some(window) = &mut self.receipts {
            window.reset(now);
        }
        if let Some(window) = &mut self.delivery {
            window.change_path(now);
        }
    }

    pub fn delivery(
        &self,
        now: Time,
        interval_us: u64,
        fresh_us: u64,
    ) -> Option<delivery::Evidence> {
        Some(self.delivery.as_ref()?.snapshot(now, interval_us, fresh_us))
    }

    pub fn take_notes(&mut self) -> Vec<String> {
        self.estimator.take_notes()
    }

    pub fn take_measures(&mut self) -> Vec<FrameMeasure> {
        self.estimator.take_measures()
    }

    pub fn name(&self) -> &'static str {
        self.estimator.name()
    }

    pub fn state_line(&self) -> Option<String> {
        self.estimator.state_line()
    }

    pub fn frame_observation(&self) -> Option<FrameObservation> {
        self.estimator.frame_observation()
    }

    /// 事实独立于估计器是否需要调速。只认估计器选出的当前帧原包，不另挑次优历史。
    pub fn delivered_on_frame(&self, frame: u32, now: Time, age: u64) -> Option<u64> {
        let service = self.closed_service(now, age)?;
        (service.source == crate::estimator::ServiceSource::Frame(frame))
            .then(|| u64::try_from(service.delivered_bps()).unwrap_or(u64::MAX))
    }

    pub fn closed_service(&self, now: Time, age: u64) -> Option<crate::estimator::ClosedService> {
        self.estimator.closed_service(now, age)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adaptive::Feedback;
    use crate::cc::report::{PacketKind, PacketResult};
    use crate::estimator::Extension;

    // 允许测试定时结算和反馈结算交错。两种信号的消费时机不同。
    #[derive(Debug, Default)]
    struct Meter {
        extra: u64,
        bound: Option<u64>,
        result: Option<(u32, u64)>,
    }

    impl RateEstimator for Meter {
        fn name(&self) -> &'static str {
            "meter"
        }

        fn rate_bps(&self) -> u64 {
            self.evidence_bps() + self.extra
        }

        fn evidence_bps(&self) -> u64 {
            800_000
        }

        fn split_tail_us(&self, at: Time, frame: u32, rate: u64) -> u64 {
            if (at, frame, rate) == (Time(100), 9, 800_000) {
                14
            } else {
                0
            }
        }

        fn pacing_bps(&self) -> Option<u64> {
            Some(880_000)
        }

        fn profile(&self) -> &Profile {
            &Profile::STABLE
        }

        fn set_profile(&mut self, _: Profile) {}

        fn on_tick(&mut self, now: Time) {
            self.result = Some((7, now.micros()));
        }

        fn on_report(&mut self, _: Time, results: &[PacketResult], _: u64) {
            if let [packet] = results {
                self.bound = Some(u64::from(packet.sent.size));
            }
        }

        fn take_probe_result(&mut self) -> Option<(u32, u64)> {
            self.result.take()
        }

        fn take_frame_bound(&mut self) -> Option<u64> {
            self.bound.take()
        }
    }

    #[test]
    fn tick_releases_probe_once_but_reserves_frame_bound_for_feedback() {
        let mut link = Network::new(Box::new(Meter {
            extra: 0,
            bound: Some(450_000),
            result: None,
        }));
        let effects = link.tick(Time(20));
        assert_eq!(effects.probes, [(7, 20)]);
        assert_eq!(link.rates().target_bps, 800_000);
        assert_eq!(link.rates().pacing_bps, Some(880_000));
        let first = link.feedback(Time(21), None, 10);
        assert!(first.effects.probes.is_empty());
        assert_eq!(first.probe_candidate_bps, Some(450_000));
        assert_eq!(link.feedback(Time(22), None, 10).probe_candidate_bps, None);
    }

    #[test]
    fn only_delivered_originals_advance_motion_pressure() {
        let mut link = Network::new(Box::<Meter>::default());
        let mut arrivals = Vec::new();
        for (seq, frame, kind, received) in [
            (1, Some(1), PacketKind::Media, true),
            (2, Some(1), PacketKind::Media, true),
            (3, None, PacketKind::Media, true),
            (4, None, PacketKind::Retransmit, true),
            (5, None, PacketKind::Probe(1), true),
            (6, Some(2), PacketKind::Media, false),
        ] {
            let packet = SentPacket {
                seq,
                frame,
                kind,
                size: 1200,
                send_time: Time(u64::from(seq) * 10),
            };
            link.sent(packet, None, NonZeroU32::new(2), None);
            arrivals.push(received.then_some(packet.send_time.plus(400)));
        }
        let report = ArrivalReport {
            base_seq: 1,
            arrivals,
        };
        link.feedback(Time(600), Some(&report), 500);
        assert_eq!(link.original_sent, Some(Time(20)));
        assert_eq!(link.original_gap, Some(Time(60)));
        link.feedback(Time(700), Some(&report), 500);
        assert_eq!(link.original_sent, None);
        assert_eq!(link.original_gap, None);
    }

    #[test]
    fn replayed_report_does_not_create_another_bound_or_refresh_original_delivery() {
        let mut link = Network::new(Box::<Meter>::default());
        link.observe_delivery();
        let report = ArrivalReport {
            base_seq: 5,
            arrivals: vec![Some(Time(400))],
        };
        let p = SentPacket {
            frame: Some(2),
            seq: 5,
            size: 1200,
            kind: PacketKind::Media,
            send_time: Time(10),
        };
        link.sent(p, None, NonZeroU32::new(1), None);
        let first = link.feedback(Time(80), Some(&report), 50);
        assert_eq!(first.probe_candidate_bps, Some(1200));
        let replay = link.feedback(Time(100), Some(&report), 50);
        assert_eq!(replay.probe_candidate_bps, None);
        let evidence = link.delivery(Time(120), 1000, 2000).unwrap();
        assert_eq!((evidence.packets, evidence.age_us), (1, Some(110)));
        link.path_changed(Time(130));
        assert_eq!(link.delivery(Time(131), 1000, 2000).unwrap().packets, 0);
    }

    #[test]
    fn temporary_budget_does_not_raise_the_receipt_threshold() {
        let mut link = Network::new(Box::new(Meter {
            extra: 300_000,
            ..Meter::default()
        }));
        let obs = Observation {
            feedback: Feedback {
                recv_bytes_per_s: 50_000,
                ..Feedback::default()
            },
            ext: Extension::default(),
            rtt_us: 50,
            in_flight: 0,
            limit: Default::default(),
        };
        assert_eq!(link.target_bps(), 1_100_000);
        link.observe(Time(15), obs);
        assert_eq!(link.rate_age_us(Time(18)), Some(3));
    }

    #[test]
    fn a_partial_receipt_can_release_only_elapsed_delay_within_one_round_trip() {
        let mut link = Network::new(Box::<Meter>::default());
        let mut sample = Observation {
            feedback: Feedback::default(),
            ext: Extension::default(),
            rtt_us: 50,
            in_flight: 0,
            limit: Default::default(),
        };
        assert_eq!(link.split_queue_age(Time(100), 50, 9), 0);
        link.observe(Time(100), sample);
        link.advancing = true;
        assert_eq!(link.split_queue_age(Time(107), 50, 9), 0);
        link.rate_seen = Some(Time(58));
        assert_eq!(link.split_queue_age(Time(107), 50, 9), 0);
        assert_eq!(link.split_queue_age(Time(108), 50, 9), 8);
        assert_eq!(link.split_queue_age(Time(149), 50, 9), 14);
        assert_eq!(link.split_queue_age(Time(150), 50, 9), 0);
        assert_eq!(link.split_queue_age(Time(149), 50, 8), 0);
        link.advancing = false;
        assert_eq!(link.split_queue_age(Time(149), 50, 9), 0);
        link.advancing = true;
        sample.feedback.loss_permille = 1;
        link.observe(Time(100), sample);
        assert_eq!(link.split_queue_age(Time(149), 50, 9), 0);
    }

    #[test]
    fn freshness_is_the_last_sufficient_receipt_even_when_feedback_keeps_arriving() {
        let mut link = Network::new(Box::<Meter>::default());
        let mut obs = Observation {
            feedback: Feedback {
                recv_bytes_per_s: 49_999,
                ..Feedback::default()
            },
            ext: Extension::default(),
            rtt_us: 50,
            in_flight: 0,
            limit: Default::default(),
        };
        link.observe(Time(10), obs);
        assert_eq!(link.rate_age_us(Time(12)), None);
        obs.feedback.recv_bytes_per_s += 1;
        link.observe(Time(15), obs);
        obs.feedback.recv_bytes_per_s = 1;
        link.observe(Time(17), obs);
        assert_eq!(link.last_observation(), Some(obs));
        assert_eq!(link.rate_age_us(Time(20)), Some(5));
        obs.ext.train_bytes_per_s = 1;
        link.observe(Time(30), obs);
        assert_eq!(link.rate_age_us(Time(34)), Some(4));
    }
    #[cfg(feature = "network-trace")]
    #[test]
    fn a_partial_report_keeps_its_original_time_without_certifying_the_target() {
        let mut link = Network::new(Box::<Meter>::default());
        link.track_receipts(20);
        let obs = Observation {
            feedback: Feedback {
                recv_bytes_per_s: 49_999,
                ..Feedback::default()
            },
            ext: Extension::default(),
            rtt_us: 50,
            in_flight: 0,
            limit: Default::default(),
        };
        link.observe(Time(10), obs);
        assert_eq!(link.rate_age_us(Time(18)), None);
        let proof = link.receipt(Time(18)).unwrap();
        assert_eq!(Time(18).since(proof.at), 8);
        assert_eq!(proof.support(), 799_984);
        link.path_changed(Time(20));
        assert_eq!(link.receipt(Time(20)), None);
    }
}
