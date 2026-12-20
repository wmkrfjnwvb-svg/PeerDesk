//! 每条连接独占的网络观测。只处理真实交网、反馈、时钟和可选的原片对照。
//! 桌面内容、参考修复、是否启动探测均由调用方决定。
#[cfg(feature = "network-trace")]
use crate::trace::network::{self as diag, Key as TraceKey};
use std::num::NonZeroU32;

pub(super) mod attempts;
mod train;
pub(super) use train::Sample;
#[cfg(feature = "network-trace")]
mod receipts;

use crate::adaptive::{DelayTracker, Profile};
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
    /// 逐包对账、参考确认与汇总测量有各自的证据要求。
    pub use_summary: bool,
    pub effects: Effects,
    /// 仅用于起探，可来自发送跨度不足的帧。
    pub probe_candidate_bps: Option<u64>,
    /// 本次新采纳的最新原始样本，和报告里供起探使用的最大候选值可以来自不同帧。
    pub observation: Option<FrameObservation>,
    /// 采纳汇总时核对实测之后的原片缺口。否则只报告本次新核实的当路缺口。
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
    Original(u32),
    Other,
}

impl Arrivals {
    fn from_results(packets: &[crate::cc::report::PacketResult]) -> Self {
        let Some(first) = packets.iter().find(|p| p.recv_time.is_some()) else {
            return Self::Empty;
        };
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

/// 迁移后，收端区间统计仍含旧包及旧路径的时延基线。仅按本机能核对的
/// 逐包记录重建。两端时钟各算自己的跨度，不直接以跨时钟差估计单程时延。
struct RouteSample {
    queue: DelayTracker,
    last_arrival: Time,
    last_report: Time,
}

impl RouteSample {
    fn measure(
        state: &mut Option<Self>,
        changed: Time,
        deadline_us: u64,
        now: Time,
        packets: &[crate::cc::report::PacketResult],
        summary: &mut super::Feedback,
    ) -> bool {
        let Some(end) = packets.iter().filter_map(|p| p.recv_time).max() else {
            return false;
        };
        if state
            .as_ref()
            .is_some_and(|s| end < s.last_arrival || now < s.last_report)
            || packets.iter().any(|p| {
                p.sent.send_time <= changed
                    || p.sent.send_time > now
                    || now.since(p.sent.send_time) > deadline_us
            })
        {
            return false;
        }
        let s = state.get_or_insert_with(|| Self {
            queue: DelayTracker::new(end),
            last_report: changed,
            last_arrival: end,
        });
        let mut bytes = 0u64;
        let mut missing = 0u64;
        let mut first = s.last_arrival;
        for p in packets {
            let Some(at) = p.recv_time else {
                missing += 1;
                continue;
            };
            let payload = usize::try_from(p.sent.size)
                .unwrap_or(0)
                .saturating_sub(crate::proto::HEADER_LEN);
            first = first.min(at);
            s.queue.on_packet(at, p.sent.send_time, p.sent.seq, payload);
            bytes = bytes.saturating_add(payload as u64);
        }
        // 反馈聚合或回程压缩不能缩短实收窗口。第一份保守地从切路算起。
        let arrival_span = end.since(first);
        let span = now.since(s.last_report).max(arrival_span);
        // 同刻到达或观测过短不能证明吞吐量。仍结算真实的缺包和排队。
        summary.recv_bytes_per_s =
            if now > s.last_report && arrival_span >= crate::framecc::MIN_SPAN_US {
                u32::try_from(bytes.saturating_mul(1_000_000) / span).unwrap_or(u32::MAX)
            } else {
                0
            };
        summary.queue_delay_us = s.queue.report(end).queue_delay_us;
        // 不把漏掉整份回报的序号跳跃当作下行丢包。
        summary.loss_permille =
            u16::try_from(1000 * missing / packets.len() as u64).unwrap_or(1000);
        s.last_report = now;
        s.last_arrival = end;
        true
    }
}

pub(super) struct Network {
    route: Option<RouteSample>,
    link: LinkState,
    estimator: Box<dyn RateEstimator>,
    history: SendHistory,
    trains: train::Window,
    pub(super) attempts: attempts::Attempts,
    delivery: Option<delivery::Window>,
    last: Option<(Time, Observation)>,
    arrivals: Arrivals,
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
            route: None,
            link: LinkState::default(),
            history: SendHistory::new(),
            trains: train::Window::default(),
            attempts: attempts::Attempts::default(),
            delivery: None,
            last: None,
            arrivals: Arrivals::Empty,
            advancing: false,
            rate_seen: None,
            #[cfg(feature = "network-trace")]
            receipts: None,
        }
    }

    pub fn begin_dispatch(&mut self, count: usize) {
        self.trains.begin(count);
    }

    pub(super) fn at_capacity_ceiling(&self) -> bool {
        self.estimator.at_capacity_ceiling()
    }

    pub fn headroom(&self, now: Time, frame: u32, deadline_us: u64) -> Option<Sample> {
        if !self.at_capacity_ceiling() {
            return None;
        }
        self.trains.recent(now, frame, deadline_us)
    }

    pub fn sent(
        &mut self,
        packet: SentPacket,
        fragment: Option<(u32, u16)>,
        total: Option<NonZeroU32>,
        dispatch_bps: Option<u64>,
    ) {
        let batch = self.trains.dispatched(dispatch_bps);
        self.history.on_sent_for(packet, fragment, batch);
        self.estimator
            .on_dispatch(packet.send_time, &packet, dispatch_bps);
        if let Some((frame, count)) = packet.frame.zip(total) {
            self.estimator.on_frame_packet_count(frame, count);
        }
    }

    pub(super) fn measured_parity(&mut self, frame: u32) {
        self.estimator.on_measured_parity(frame);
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

    /// 旧校验不能说明新输入引起拥塞。但开编后另有未对账的补发时，
    /// 也不能靠旧校验推断这批实际只花了输入的费用。
    pub fn prior_parity(&self, start: Option<Time>) -> bool {
        matches!((self.arrivals, start), (Arrivals::Parity(sent), Some(boundary))
            if sent < boundary && self.history.unreported_retries(boundary).next().is_none())
    }

    pub fn measured_original(&self, frame: u32) -> bool {
        matches!(self.arrivals, Arrivals::Original(id) if id == frame)
    }

    pub fn queue_sampled(&self) -> bool {
        !matches!(self.arrivals, Arrivals::Empty)
    }

    pub fn feedback(
        &mut self,
        now: Time,
        report: Option<&ArrivalReport>,
        rtt_us: u64,
        mut office: Option<(&mut super::Feedback, u64)>,
    ) -> FeedbackUpdate {
        let boundary = office.as_ref().and(self.attempts.path_since());
        let mut use_summary = boundary.is_none();
        let mut current_gap = false;
        if use_summary {
            self.arrivals = Arrivals::Empty;
            self.advancing = false;
        }
        let previous = self.frame_observation();
        let effects = report.map_or_else(Effects::default, |report| {
            let new_range = self.attempts.after_frontier(report.base_seq);
            let mut sample = train::Report::default();
            let packets = self.history.resolve_with(report, |id, batch, result| {
                self.attempts.reported(now, id, result);
                sample.record(batch, result);
            });
            // 切路后的汇总数字不能拆到单个包。逐包仍交给 FrameCc 按其自身
            // 的首包边界关闭跨路窗口。只用发送端时钟，切路同刻不归新路。
            let complete = packets.len() == report.arrivals.len();
            use_summary = boundary.is_none_or(|at| {
                new_range
                    && complete
                    && office.as_mut().is_some_and(|(f, deadline)| {
                        RouteSample::measure(&mut self.route, at, *deadline, now, &packets, f)
                    })
            });
            if use_summary {
                if new_range
                    && !report.arrivals.is_empty()
                    && office.is_some_and(|(f, _)| {
                        f.loss_permille > 0
                            || u64::from(f.queue_delay_us) >= super::office::PERIOD_US
                    })
                {
                    self.estimator.suspend_growth(now);
                }
                self.trains.reported(now, sample, new_range && complete);
                self.advancing = new_range
                    && complete
                    && u64::try_from(packets.len())
                        .is_ok_and(|n| n >= crate::pacer::MIN_BURST_PACKETS)
                    && packets.iter().all(|p| p.recv_time.is_some());
                self.arrivals = Arrivals::from_results(&packets);
            } else if let (Some(at), Some((_, deadline))) = (boundary, office) {
                // 跨路报告不可测速，但逐包缺口在新路已核实且仍有效时必须停用加速。
                current_gap = packets.iter().any(|p| {
                    p.recv_time.is_none()
                        && p.sent.send_time > at
                        && p.sent.send_time <= now
                        && now.since(p.sent.send_time) <= deadline
                });
                if current_gap {
                    self.trains.loss(now);
                    self.estimator.suspend_growth(now);
                    self.advancing = false;
                    self.arrivals = Arrivals::Empty;
                    // 不改变上次测速时刻。清成 None 会把过期证据误作尚未起步。
                }
            }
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

            if let Some(window) = &mut self.delivery {
                window.reported(now, &packets);
            }
            if use_summary {
                self.estimator.on_report(now, &packets, rtt_us);
            } else {
                self.estimator.reconcile_report(now, &packets, rtt_us);
            }
            self.effects()
        });
        let current = self.frame_observation();
        FeedbackUpdate {
            use_summary,
            effects,
            probe_candidate_bps: self.estimator.take_frame_bound(),
            observation: current.filter(|s| Some(*s) != previous),
            newer_gap: current_gap
                || (use_summary
                    && current
                        .zip(self.history.latest_original_gap())
                        .is_some_and(|(s, gap)| gap > (s.sent_at, s.frame))),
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
        if observation.feedback.loss_permille > 0 {
            self.trains.loss(now);
        } else if !super::resources::timely_feedback(
            observation.rtt_us,
            u64::from(observation.feedback.queue_delay_us),
        ) {
            self.trains.suspend(now);
        }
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

    // 最近一次反馈的本地年龄，与最后一次有资格更新码率的样本分开。
    pub(super) fn feedback_age_us(&self, now: Time) -> Option<u64> {
        self.last.map(|(at, _)| now.since(at))
    }

    pub const fn last_observation(&self) -> Option<Observation> {
        match self.last {
            Some((_, observation)) => Some(observation),
            None => None,
        }
    }

    pub fn observed_before(&self, start: Option<Time>) -> bool {
        matches!((self.last, start), (Some((received, _)), Some(at)) if received < at)
    }

    pub fn advancing_at(&self, now: Time) -> bool {
        self.advancing && self.estimator.confirmed_delivery(now)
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

    pub fn set_path_control(&mut self, enabled: bool) {
        self.estimator.set_path_control(enabled);
    }

    pub(super) fn boundary(&self) -> Option<Time> {
        self.attempts.path_since()
    }

    pub fn path_changed(&mut self, now: Time, office_reports: bool) {
        self.route = None;
        if office_reports {
            self.link = LinkState::default();
        }
        self.attempts.change_path(now);
        self.trains.change_path(now);
        self.last = None;
        self.rate_seen = None;
        self.arrivals = Arrivals::Empty;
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

    /// 新回报必须只覆盖该帧原片。仅有控制确认、重复回报和重传都不能重用旧窗口。
    pub fn partial_probe_bound(&self, frame: u32, min_span_us: u64) -> Option<u64> {
        if !self.measured_original(frame) || self.attempts.retries(frame).next().is_some() {
            return None;
        }
        self.estimator.partial_probe_bound(frame, min_span_us)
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
        let first = link.feedback(Time(21), None, 10, None);
        assert!(first.effects.probes.is_empty());
        assert_eq!(first.probe_candidate_bps, Some(450_000));
        assert_eq!(
            link.feedback(Time(22), None, 10, None).probe_candidate_bps,
            None
        );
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
        let first = link.feedback(Time(80), Some(&report), 50, None);
        assert_eq!(first.probe_candidate_bps, Some(1200));
        let replay = link.feedback(Time(100), Some(&report), 50, None);
        assert_eq!(replay.probe_candidate_bps, None);
        let evidence = link.delivery(Time(120), 1000, 2000).unwrap();
        assert_eq!((evidence.packets, evidence.age_us), (1, Some(110)));
        link.path_changed(Time(130), true);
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
        assert_eq!(link.feedback_age_us(Time(20)), Some(3));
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
        link.path_changed(Time(20), true);
        assert_eq!(link.receipt(Time(20)), None);
    }
}
