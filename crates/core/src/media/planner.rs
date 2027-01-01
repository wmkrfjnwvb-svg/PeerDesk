//! 每个发送会话的开编调度入口。业务端只提供触发原因，队列、在途和编解码限制
//! 都留在核心。一次检查不发包、不借用下一帧预算，只有放行后才能领取队列快照。
//! 计时使用发送端单调时钟。远端报告的排队、RTT、本地队列占用不可相加当作操作延迟。

use super::admission::{Decision, Demand, Opportunity};
use super::{FrameStart, MediaSender, SendBudget, Time};
use crate::pacer::Pacer;

/// 输入后的短等待不超过 60 Hz 的一个常规帧间隔。
const INPUT_WINDOW_US: u64 = 16_000;
const INPUT_CHECK_US: u64 = INPUT_WINDOW_US / 4;
const RECOVERY_US: u64 = 2_000_000;

/// 会话级策略。开关相互独立，旧版默认不启用新动作。
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// 实验性单包滚动预览，要求双方协商相同的表示。
    pub scroll: bool,
    /// 协商滚动表示后，允许在单片增量里指明补清前的等价源。
    pub bridge: bool,
    /// 推进中的受保护尾片可让位于正在发送的静态补清。
    pub anticipate: bool,
    /// 已交完的静态帧仅因冗余超过半个窗口，且传输时间已挤占操作时限时，预留下一拍。
    pub next_refinement: bool,
    /// 低频小帧发生排队突增时，错开已经预算的单包校验。
    pub spacing: bool,
    /// 多帧缺尾并停更时在原有重传额度内试发一片。
    pub burst_tail: bool,
    /// 远距离链路允许已等过操作时限的变化先于下一组起步探测。
    pub defer_probe: bool,
    /// 已获批的后续起步探测只借用空白载荷，携带首屏同源文字。
    pub probe_detail: bool,
    pub probe_copy: bool,
    /// 双方均启用时，允许将已断链补片的同额预算用于关键帧预览。
    pub key_preview: bool,
    pub clock: bool,
    pub reserve: Reserve,
    pub repair: bool,
    /// 在下一幅发送时保护静止后首个前台帧，小尾片最多占四分之一包。
    pub small_tail: bool,
    pub tail: bool,
    pub tiles: Tiles,
    pub paired_only: bool,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reserve {
    #[default]
    Off,
    Confirmed,
    Forecast,
    Progress,
}

/// 仅适用于已协商的办公增量表示。费用以整个编码载荷计。
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tiles {
    pub predict: bool,
    /// 提前让位的预览先按低占用补清，稳定后再用满本帧服务额度。
    pub tapered: bool,
    pub exposed: bool,
    pub detail: bool,
    pub refine_budget: usize,
}

/// 最近一次有效增量编码的占用。关键帧清除旧内容估计；静止补清不代表交互负载。
#[derive(Debug, Default)]
pub(super) struct Timing {
    #[cfg(feature = "h264-plan-repair")]
    pub(super) scroll: Scroll,
    #[cfg(feature = "h264-plan-repair")]
    pub(super) last_refinement: Option<u32>,
    #[cfg(feature = "h264-plan-repair")]
    refinement_us: [u64; 2],
    #[cfg(feature = "h264-plan-repair")]
    bridge: Option<(Time, u32)>,
    #[cfg(feature = "h264-plan-repair")]
    pub(super) yielded_to: Option<(u32, Time)>,
    pub(super) coexisting: Option<Time>,
    spacing: bool,
    pub(super) tails: super::repair::TailRisk,
    pub(super) deferred_probe: Option<u32>,
    inter: Option<(Time, u64)>,
    interaction: Option<Interaction>,
    last_content: bool,
    pub(super) output_pending: bool,
    /// 最早一笔已提交、成品尚未取回的任务的开编时刻。取回时沿用它记节拍。
    pub(super) awaited: Option<Time>,
    pub(super) last_change: Option<Time>,
    following: Option<Following>,
    // 以实际开编时间记账，普通帧只计入，不因前台曾提前开编而被额外推迟。
    occupied_until: Time,
}

// 只允许保留图的直接后继使用一次。切路清 Timing，新内容和下一次派发均作废。
#[derive(Debug)]
struct Following {
    started: Time,
    following: Time,
    fps: u32,
}

#[derive(Debug, Clone, Copy)]
struct Interaction {
    at: Time,
    discrete: bool,
    /// 一次让位的绝对截止点。重查和连击都不能延后它。
    resume: Option<Time>,
}

impl Timing {
    #[cfg(feature = "h264-plan-repair")]
    pub(super) fn record_refinement(&mut self, frame: u32, elapsed: Option<u64>) {
        if let Some(us) = elapsed {
            self.last_refinement = Some(frame);
            let [_, last] = self.refinement_us;
            self.refinement_us = [last, us];
        } else {
            // 仍保留最后的补清帧号，后续两个增量有可能形成需要保护的参考链。
            self.refinement_us = [0; 2];
        }
    }

    #[cfg(feature = "h264-plan-repair")]
    pub(super) fn can_overlap_refinement(&self, report_us: u64) -> bool {
        self.refinement_us
            .iter()
            .all(|&us| (1..=report_us).contains(&us))
    }

    pub(super) fn observe(
        &mut self,
        start: Time,
        now: Time,
        key: bool,
        changed: bool,
        busy_us: u64,
    ) {
        self.last_content = changed && !key;
        if key {
            self.inter = None;
        } else if changed {
            let cost = now.since(start).max(busy_us);
            if cost > 0 {
                self.inter = Some((now, cost));
            }
        }
    }

    fn estimate(&self, now: Time) -> Option<u64> {
        self.inter
            .filter(|(at, _)| now.since(*at) <= 500_000)
            .map(|(_, cost)| cost)
    }
}

/// 已知路径的时长估算。操作的两段路用一份 RTT 作代理；不重复叠加接收端报告排队。
/// 并行的本地排空和等候开编取较晚者。不包括未知的应用响应、显示扫描或丢包恢复。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deadline {
    pub rtt_us: u64,
    pub encode_us: Option<u64>,
    pub decode_us: Option<u64>,
    pub queued_us: u64,
    pub age_us: u64,
}

impl Deadline {
    pub const TARGET_US: u64 = 60_000;
    /// 已有动画、重传和参考恢复的有效窗口独立于交互时限。
    pub(super) const RECOVERY_WINDOW_US: u64 = 75_000;

    /// 同一个决策点，改从被控端注入算起。RTT 仍只计一次，已发生的
    /// 调度等待包含在操作年龄内。
    #[must_use]
    pub fn operation_estimate_us(self, age_us: u64) -> u64 {
        Self { age_us, ..self }.estimate_us(0)
    }

    /// 加入这次等待后会超过共同目标。未知成本保留 None，只能据此判定已知风险。
    #[must_use]
    pub fn at_risk(self, wait_us: u64) -> bool {
        self.estimate_us(wait_us) > Self::TARGET_US
    }

    /// 实际输出已进入发送队列。重新测量整个本地队列，不能再叠加开编时的
    /// 旧队列和预估编码成本。已有消费只取同一份操作戳。
    #[must_use]
    pub fn queued(self, stamp: &crate::reaction::FrameStamp, queue_us: u64) -> Self {
        Self {
            age_us: u64::from(stamp.inject_to_change_us)
                + u64::from(stamp.wait_us)
                + u64::from(stamp.encode_us),
            queued_us: queue_us,
            encode_us: Some(0),
            ..self
        }
    }

    #[must_use]
    pub fn estimate_us(self, wait_us: u64) -> u64 {
        let service = wait_us.saturating_add(self.encode_us.unwrap_or_default());
        self.age_us
            .saturating_add(self.rtt_us)
            .saturating_add(service.max(self.queued_us))
            .saturating_add(self.decode_us.unwrap_or_default())
    }
}

impl MediaSender {
    /// 入队刚完成的画面。只有原片和等长冗余能在一个包的预算内时才考虑错开。
    /// 单向传播用 RTT 的一半估算，剩余时间不足一个帧周期时，短暂的排队也会超时。
    pub fn enqueue_frame(&mut self, now: Time, pacer: &mut Pacer, out: Vec<super::Outgoing>) {
        if self.plan_policy.spacing && !out.is_empty() {
            const GAP_US: u64 = INPUT_WINDOW_US / 2;
            let slack = 200_000u64.saturating_sub(self.rtt_us / 2);
            let period = 1_000_000 / u64::from(self.fps().max(1));
            // 约 10 Hz 的稀疏更新可能反复触发省电唤醒。看到一整拍延迟后，
            // 仅在同一串小帧内维持间隔，一旦断流或开始连续运动即复位。
            let sparse = self
                .recent
                .iter()
                .nth_back(1)
                .is_some_and(|p| (80_000..=125_000).contains(&now.since(p.published)));
            let pair = matches!(out.as_slice(), [data, check] if data.flags == 0 && check.flags == super::FLAG_PARITY
                && data.body.len() + check.body.len() <= crate::proto::MAX_DATAGRAM);
            self.timing.spacing = sparse
                && pair
                && (GAP_US..=period).contains(&slack)
                && self.codec == super::Codec::H264
                && self.fec == super::Fec::Rs
                && self.reports
                && pacer.is_empty()
                && !self.key_pending()
                && (self.timing.spacing
                    || self
                        .last_observation()
                        .is_some_and(|o| u64::from(o.feedback.queue_delay_us) >= period));
            if self.timing.spacing {
                pacer.space_pair(self.last_frame, now.plus(GAP_US));
            }
        }
        pacer.push(out);
    }

    /// 可附带无损文字的额外探测槽数。只消费本组本来就要发送的空白，
    /// 不向节奏器申请新包，也不把试探上限当作持续带宽。
    #[must_use]
    pub fn probe_detail_slots(&self, now: Time, group: u32) -> u64 {
        if !self.plan_policy.probe_detail
            || self.codec != super::Codec::H264
            || !self.reports
            || !self.probe_ids
            || self.input_since.is_some()
            || self.decode_retry_at(now).is_some()
        {
            return 0;
        }
        let Some(p) = self.start_probe.filter(|p| p.id == group) else {
            return 0;
        };
        // 只复用上一轮测量通过后实际批准的后续组。
        if now.since(p.sent_at) >= Deadline::TARGET_US || p.prev_target_bps == 0 {
            return 0;
        }
        let path = self.path_budget(now);
        let usable = Deadline::TARGET_US.saturating_sub(path.queue_us());
        let slots = path.bytes_in(usable) / u64::from(crate::cc::probe::PROBE_PACKET_BYTES);
        // 给接收端的 32 份队列留出首轮、静止补清与乱序余量。
        slots.min(4 * crate::pacer::MIN_BURST_PACKETS)
    }

    /// 创建会话时设置。调度器只读本会话已经收到的信号。
    pub fn set_planner_policy(&mut self, policy: Policy) {
        if self.plan_policy != policy {
            self.timing = Timing::default();
        }
        if policy.defer_probe && self.codec == super::Codec::H264 {
            // 与是否输出跟踪无关。只读已经确认的原片，不改变带宽估计。
            self.network.observe_delivery();
        }
        self.plan_policy = policy;
    }

    #[must_use]
    pub const fn plan_clock_enabled(&self) -> bool {
        cfg!(feature = "h264-plan-clock") && self.plan_policy.clock
    }

    #[cfg(feature = "h264-plan-repair")]
    pub(super) const fn plan_repair_enabled(&self) -> bool {
        self.plan_policy.repair
    }

    #[cfg(feature = "h264-plan-repair")]
    pub(super) fn reserved_for_current(&self, now: Time) -> bool {
        self.timing
            .yielded_to
            .is_some_and(|(id, at)| id == self.last_frame && now.since(at) <= self.rtt_us)
    }

    #[cfg(feature = "h264-plan-repair")]
    pub(super) fn plan_tail_enabled(&self) -> bool {
        (self.plan_policy.tail && (!self.plan_policy.paired_only || self.in_recovery(self.clock)))
            || match self.timing.scroll {
                Scroll::Idle => false,
                Scroll::Watching | Scroll::Prepared { .. } => self.input_since.is_some_and(|t| {
                    self.clock.since(t) <= Deadline::RECOVERY_WINDOW_US
                        && !self.key_pending()
                        && self.notes.0.is_empty()
                        && self.refresh == super::Refresh::default()
                }),
                Scroll::Recovering { at, early } => {
                    self.clock.since(at) < RECOVERY_US && (!early || self.input_since.is_some())
                }
            }
    }

    pub(super) fn in_recovery(&self, now: Time) -> bool {
        self.timing
            .coexisting
            .is_some_and(|t| now.since(t) < RECOVERY_US)
    }

    pub(super) fn note_overlap(&mut self, now: Time) {
        #[cfg(any(feature = "h264-plan-reserve", feature = "h264-plan-repair"))]
        if (self.plan_policy.tail
            || self.plan_policy.scroll
            || self.plan_policy.reserve != Reserve::Off)
            && self.input_since.is_none()
            && self.rtt_us > self.cfg.deadline_us / 2
            && self.recent.len() >= 2
            && self
                .recent
                .iter()
                .rev()
                .take(2)
                .all(|k| k.refinement && self.flight.contains(k.frame))
            && self.admission(now).over_window()
        {
            self.timing.coexisting = Some(now);
        }
        #[cfg(not(any(feature = "h264-plan-reserve", feature = "h264-plan-repair")))]
        let _ = now;
    }

    pub(super) fn tiles(
        &self,
        now: Time,
        service: Option<super::ServiceBudget>,
        quota: usize,
    ) -> Tiles {
        if !self.in_recovery(now) {
            return Tiles::default();
        }
        let mut tiles = self.plan_policy.tiles;
        #[cfg(feature = "h264-plan-repair")]
        if let Scroll::Recovering { at, early } = self.timing.scroll {
            if now.since(at) >= RECOVERY_US {
                return Tiles::default();
            }
            tiles.tapered = early;
            // 预览后的补清也要服从本次静态服务报价。最多给半个数据包。
            tiles.predict = true;
            tiles.detail = true;
            tiles.refine_budget = 576;
        }
        let limit = tiles.refine_budget.min(quota);
        tiles.refine_budget = service
            .filter(|s| !s.has_input && !s.queue_full())
            .filter(|s| s.can_repeat(u64::try_from(limit).unwrap_or(u64::MAX)))
            .map_or(0, |_| limit);
        tiles
    }

    #[cfg(feature = "h264-plan-reserve")]
    pub(super) fn plan_forecast_enabled(&self) -> bool {
        matches!(
            self.plan_policy.reserve,
            Reserve::Forecast | Reserve::Progress
        )
    }

    fn planned_admission(
        &self,
        now: Time,
        path: super::resources::Path,
        _grant: SendBudget,
        _changed: bool,
    ) -> super::admission::Admission {
        let admission = self.admission_for(now, path);
        #[cfg(feature = "h264-plan-reserve")]
        if _changed && self.plan_policy.reserve != Reserve::Off && admission.over_window() {
            return self.foreground_admission(now, path, _grant, admission);
        }
        admission
    }
}

/// 仅用于双方选择滚动试验的会话。独立于视频帧号和参考链。
#[cfg(feature = "h264-plan-repair")]
pub const SCROLL_FLAG: u8 = 0x20;
#[cfg(feature = "h264-plan-repair")]
#[derive(Debug, Default)]
pub(super) enum Scroll {
    #[default]
    Idle,
    Watching,
    Prepared {
        base: u32,
        ready: Time,
        body: Vec<u8>,
    },
    Recovering {
        at: Time,
        early: bool,
    },
}

#[cfg(feature = "h264-plan-repair")]
impl MediaSender {
    /// 首次只验证当前 RGB 变化是否能由一包表示。第二次仍被在途拦住，
    /// 才为这个参考准备一份可独立显示的增量。遇到已批准的修复绝不撤回。
    #[must_use]
    pub fn wants_scroll(&self, now: Time) -> bool {
        self.plan_policy.scroll
            && self.timing.coexisting == self.input_since
            && self.input_since.is_some_and(|t| match self.timing.scroll {
                Scroll::Idle => now == t,
                Scroll::Watching => {
                    now > t
                        && now.since(t) <= Deadline::RECOVERY_WINDOW_US
                        && self.admission(now).over_window()
                        && self
                            .network
                            .attempts
                            .last_complete(self.last_frame)
                            .is_some()
                }
                Scroll::Prepared { .. } | Scroll::Recovering { .. } => false,
            })
            && self.codec == super::Codec::H264
            && self.reports
            && self.fec == super::Fec::Rs
            && !self.key_pending()
            && self.notes.0.is_empty()
            && self.refresh == super::Refresh::default()
            && self
                .last_observation()
                .is_some_and(|o| o.feedback.loss_permille == 0)
            && self.flight.frames().count() == 2
            && self
                .flight
                .frames()
                .next()
                .is_some_and(|f| self.network.attempts.retries(f.id).next().is_none())
    }

    /// 新输入被正常采集间隔或在途窗口阻挡，且静态补清仍在发送。
    /// 只记住尚未交完的补清帧号，普通编码负责验证实际位移。
    pub fn note_scroll_wait(&mut self, now: Time) {
        if self.plan_policy.bridge
            && self.plan_policy.scroll
            && self.input_since == Some(now)
            && matches!(self.timing.scroll, Scroll::Idle)
            && self.rtt_us > self.cfg.deadline_us / 2
            && self.codec == super::Codec::H264
            && self.reports
            && self.fec == super::Fec::Rs
            && self.last_frame > 1
            && !self.key_pending()
            && self.notes.0.is_empty()
            && self.refresh == super::Refresh::default()
            && self.flight.frames().count() == 1
            && self.recent.back().is_some_and(|f| {
                f.refinement
                    && self.flight.contains(f.frame)
                    && now.since(f.published) < self.rtt_us
                    && self.network.attempts.last_complete(f.frame).is_none()
                    && self.network.attempts.retries(f.frame).next().is_none()
            })
            && self
                .last_observation()
                .is_some_and(|o| o.feedback.loss_permille == 0)
        {
            self.timing.bridge = Some((now, self.last_frame));
        }
    }

    /// 只有紧接该补清的第一帧能用前一画面作临时底图。取走即失效。
    #[must_use]
    pub fn take_bridge(&mut self, now: Time, frame: u32) -> Option<u32> {
        let (made, id) = self.timing.bridge.take()?;
        if id.checked_add(1)? != frame
            || now.since(made) > Deadline::RECOVERY_WINDOW_US
            || !self.flight.contains(id)
            || self.key_pending()
        {
            return None;
        }
        id.checked_sub(1)
    }

    /// 返回是否需要为预览保留本次采集的量尺记录。
    pub fn prepare_scroll(&mut self, now: Time, ready: Time, data: &[u8]) -> bool {
        if !self.wants_scroll(now) || ready < now || data.is_empty() || data.len() > 1100 {
            return false;
        }
        if matches!(self.timing.scroll, Scroll::Idle) {
            self.timing.scroll = Scroll::Watching;
            return false;
        }
        let base = self.last_frame;
        let mut body = base.to_le_bytes().to_vec();
        body.extend_from_slice(data);
        self.timing.scroll = Scroll::Prepared { base, ready, body };
        true
    }

    pub(super) fn ready_scroll(&self) -> Option<(u32, &[u8])> {
        let Scroll::Prepared { base, ready, body } = &self.timing.scroll else {
            return None;
        };
        let since = self.input_since?;
        (self.last_frame == *base
            && self.clock >= *ready
            && self.clock.since(since) <= Deadline::RECOVERY_WINDOW_US
            && !self.key_pending()
            && self.notes.0.is_empty()
            && self.refresh == super::Refresh::default())
        .then_some((*base, body))
    }
}

/// 真实交互允许补唤醒。一般内容变化由会话策略决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capture {
    Idle,
    /// 画面未变化，异步编码器已通知队首可取。不是一次新的采集或输入。
    OutputReady,
    Changed,
    Interactive,
    /// 最早一笔覆盖的离散操作，从注入到本次检查。只取本机时间差。
    Operation {
        age_us: u64,
    },
    /// 编码忙时，采集端已持有两次不同离散操作的重绘。年龄取较早一笔。
    RetainedPair {
        age_us: u64,
    },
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
    pub deadline: Deadline,
    /// 与 deadline 读同一快照，仅替换起点。
    pub operation: Option<Deadline>,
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
    prefer_independent: bool,
    pickup: bool,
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
    /// 离散操作按当前路径估计已容不下再等一个采集周期，或刚发过独立图。
    /// 只给已放行的任务建议先试无损表示。协商、原尺寸、实际包长仍由编码端核实。
    pub const fn prefer_independent(&self) -> bool {
        self.prefer_independent
    }

    /// 编码忙期间只允许多留一幅离散操作的源图。普通动画、鼠标移动、
    /// 静态补清和单纯的网络积压仍然按最新内容合并。此处不分配帧号或预算。
    #[must_use]
    pub fn retain_operation(&self) -> bool {
        self.slot.encoding
            && self.demand.changed
            && self
                .resources
                .operation
                .is_some_and(|op| op.age_us <= crate::reaction::REACTION_LIMIT_US)
    }

    #[must_use]
    pub const fn queue(&self) -> super::Traffic {
        self.grant.reserved
    }

    /// 只给放行的任务交付一次原始预留。拒绝时不能消费丢失通知、输入归属和尺寸请求。
    #[must_use]
    pub fn into_start(self) -> Option<FrameStart> {
        (self.slot.decision() == Decision::Start).then(|| {
            let mut start = self.grant.at(self.at);
            start.pickup = self.pickup;
            start
        })
    }
}

impl MediaSender {
    // 单编码器最多积下两笔离散变化。统一计入实际开编的每一幅，
    // 包括非操作、补清和提前的两幅。只有前次积压已还清才允许再提前。
    // 既不积存空闲额度，也不让正常节拍的 10% 抖动余量累积成无界的债。
    fn pair_available(&self, now: Time, period: u64) -> bool {
        self.sent_start.is_some()
            && self.fps() == self.cfg.fps
            && period <= Deadline::TARGET_US
            && self.timing.occupied_until <= now.plus(period)
    }

    pub(super) fn note_pair_start(&mut self, start: FrameStart) {
        let fps = self.fps().max(1);
        let period = 1_000_000_u64.div_ceil(u64::from(fps));
        self.timing.following = start.following.and_then(|following| {
            // 已经等满一拍且前序至今跨过两拍时，直接使用错过的机会。
            let missed = start.at.since(self.sent_start?) >= 2 * period
                && start.at.since(self.input_since?) >= period;
            (missed || self.pair_available(start.at, period)).then_some(Following {
                started: start.at,
                following,
                fps,
            })
        });
        self.timing.occupied_until = self
            .timing
            .occupied_until
            .max(start.at)
            .plus(period)
            .min(start.at.plus(3 * period));
    }

    // 只改变本地开编时机。网络、参考确认和在途额度仍由 admission 判断。
    // 若把待确认参考记成节拍未到，收到确认也不会走 Recheck::Transport。
    fn pair_due(&self, capture: Capture, grant: SendBudget, demand: Demand, now: Time) -> bool {
        let eligible = match capture {
            Capture::RetainedPair { .. } => {
                self.pair_available(now, 1_000_000_u64.div_ceil(u64::from(self.fps().max(1))))
            }
            Capture::Operation { .. } => self.timing.following.as_ref().is_some_and(|slot| {
                self.sent_start == Some(slot.started)
                    && self.input_since == Some(slot.following)
                    && self.timing.last_change.is_some_and(|at| at <= slot.started)
                    && self.fps() >= slot.fps
            }),
            Capture::Idle | Capture::OutputReady | Capture::Changed | Capture::Interactive => false,
        };
        eligible
            && !self.timing.output_pending
            && !demand.loss_notice
            && demand.refresh == super::Refresh::default()
            && grant.reserved.wire_bytes() == 0
            && self.decode_cadence.interval(now).is_none()
            && self.network.recovery_drain(now).is_none()
            && (self.reports || self.start_probe.is_none_or(|p| p.started.is_none()))
    }

    /// 输入已注入，应用可能稍后才重绘。等待窗口与已观察到变化的 input_since 分开，
    /// 既不生成画面需求，也不借在途额度。没有观察到变化时，重复输入不能延长窗口。
    pub fn note_interaction(&mut self, now: Time) {
        if self.codec == super::Codec::H264 && self.cfg.fps <= 60 && self.input_since.is_none() {
            self.timing.interaction.get_or_insert(Interaction {
                at: now,
                discrete: false,
                resume: None,
            });
        }
    }

    /// 只有按键、文本和点击有独立操作时限，移动仍用原有的短窗口。
    pub fn note_operation(&mut self, now: Time) {
        self.note_interaction(now);
        if let Some(event) = &mut self.timing.interaction {
            event.discrete = true;
        }
    }

    /// 没有通知的序号来源，在原有 16 ms 内最多复查四次。让出静态编码
    /// 槽位不会延长轮询，也不追赶错过的点。已有回调的来源不设置这个定时器。
    #[must_use]
    pub fn input_poll_at(&self, now: Time) -> Option<Time> {
        let input = self.timing.interaction?;
        let offset =
            (now.since(input.at).min(INPUT_WINDOW_US) / INPUT_CHECK_US + 1) * INPUT_CHECK_US;
        (offset <= INPUT_WINDOW_US).then(|| input.at.plus(offset))
    }

    /// 硬编会在画面静止时借补清任务取回已提交的内容。等回调时不能把
    /// 这个任务当成可推迟的补清，仍须满足帧率、参考链和在途限制。
    pub fn set_output_pending(&mut self, pending: bool) {
        self.timing.output_pending = pending;
    }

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
        let demand = self.frame_demand(!matches!(capture, Capture::Idle | Capture::OutputReady));
        // 已经在途的成品与新画面共用准入，不能因它没有新的像素而失去解阻通知。
        // 丢失、尺寸和恢复请求可能导致重新编码，沿用原有调度。
        let pickup = capture == Capture::OutputReady
            && self.timing.output_pending
            && demand.encoder
            && !demand.loss_notice
            && demand.refresh == super::Refresh::default();
        // 只有按键、文本、点击引起的变化才让清晰起步让路。光标闪烁、动画只是源变化，不算操作
        if !encoding
            && matches!(
                capture,
                Capture::Operation { .. } | Capture::RetainedPair { .. }
            )
        {
            self.yield_sharp_start(now);
        }
        let path = self.path_budget(self.clock);
        let grant = path.grant(pacer);
        let pacing_bps = self.pacing_bps(pacing);
        let local_queue_us = grant.occupancy_us(pacing_bps);
        let local_limit_us = self.queue_limit_us(grant);
        let mut slot = Opportunity {
            wanted: demand.wanted(),
            // 成品在提交时已占过一拍。取回只受网络准入约束，不再等帧率节拍。
            due: self.due(now)
                || pickup
                || (demand.changed && self.change_due(now))
                || (!encoding && self.pair_due(capture, grant, demand, now)),
            encoding,
            pacer_busy: local_queue_us > local_limit_us,
            admission: self.planned_admission(now, path, grant, demand.changed),
        };
        let deadline = Deadline {
            encode_us: self.timing.estimate(now),
            queued_us: local_queue_us,
            age_us: self.input_since.map_or(0, |t| now.since(t)),
            ..self.output_deadline(now)
        };
        let operation = match capture {
            Capture::Operation { age_us } | Capture::RetainedPair { age_us } => {
                Some(Deadline { age_us, ..deadline })
            }
            Capture::Idle | Capture::OutputReady => self
                .timing
                .interaction
                .filter(|i| i.discrete && !demand.changed)
                .map(|i| Deadline {
                    age_us: now.since(i.at),
                    ..deadline
                }),
            Capture::Interactive | Capture::Changed => None,
        };
        // 只推迟本来可以开编的静态补清。首屏、丢失通知、参考恢复、升档和尺寸请求照旧处理。
        let mut resume = None;
        if let Some(input) = self.timing.interaction {
            // 降帧后下一次补清可能占用 33–200 ms。只有内容帧之后第一次
            // 真正可开编的静态任务可以让一拍，已提交的硬编取回始终先行。
            let period = 1_000_000 / u64::from(self.fps().max(1));
            let protect = self.fps() <= 30
                && self.fps() < self.cfg.fps
                && self.timing.last_content
                && operation.is_some_and(|d| d.at_risk(period));
            let horizon = input.at.plus(if protect {
                INPUT_WINDOW_US * 2
            } else {
                INPUT_WINDOW_US
            });
            if demand.changed || now >= input.resume.unwrap_or(horizon) {
                self.timing.interaction = None;
            } else if slot.decision() == Decision::Start
                && demand.encoder
                && !self.timing.output_pending
                && !demand.loss_notice
                && demand.refresh == super::Refresh::default()
                && !slot.admission.key_pending
                && self.network.recovery_drain(now).is_none()
                && !self.deferred
                && self.sent_start.is_some()
                && self.encoder.is_none()
            {
                let until = input.resume.unwrap_or_else(|| {
                    if protect {
                        now.plus(INPUT_WINDOW_US)
                    } else {
                        input.at.plus(INPUT_WINDOW_US)
                    }
                });
                self.timing.interaction = Some(Interaction {
                    resume: Some(until),
                    ..input
                });
                slot.due = false;
                resume = Some(until);
            }
        }
        let slot = self.record_opportunity(now, slot);
        let period = 1_000_000 / u64::from(self.cfg.fps.max(1));
        let at_risk = operation.map_or_else(
            || deadline.estimate_us(period) > Deadline::RECOVERY_WINDOW_US,
            |op| op.at_risk(period),
        );
        // 连续动画应保留原采集相位。一次源变化等满一个采样周期仍未开编，
        // 才能在两拍之间重查。真实交互继续沿用已有的输入唤醒。
        let isolated = self.input_since.is_some()
            && self.timing.last_change == self.input_since
            && deadline.age_us >= period;
        let interactive = matches!(
            capture,
            Capture::Interactive | Capture::Operation { .. } | Capture::RetainedPair { .. }
        ) || (capture == Capture::Changed
            && self.plan_clock_enabled()
            && self.codec == super::Codec::H264
            && self.cfg.fps <= 60
            && at_risk
            && isolated);
        // 普通变化只按约好的节拍重查。网络放行时不为它单独唤醒：放行的时刻和画面无关，
        // 常常赶在下一次采集前几毫秒把旧画面发出去，新画面要等这一帧走完。W18 起步的关键帧
        // 早发 2 ms，后一次变化就从 163 ms 拖到 207 ms。
        let on_slot = interactive || (capture == Capture::Changed && self.governor.steady());
        let recheck = match slot.decision() {
            Decision::Network(_) if interactive || pickup => Recheck::Transport,
            Decision::Cadence if demand.changed || pickup => {
                let input = if on_slot || pickup {
                    self.input_retry_at(now)
                } else {
                    None
                };
                Recheck::later(input, self.decode_retry_at(now))
            }
            Decision::Cadence => resume.map_or(Recheck::Normal, Recheck::Cadence),
            Decision::Start | Decision::Encoding | Decision::Unchanged | Decision::Network(_) => {
                Recheck::Normal
            }
        };
        // 一旦切到独立图，不因下一次估计多出几毫秒就来回切换、强制视频关键帧。
        // 普通画面、硬编成品和恢复仍沿用原路径，不能消耗尚未交付的参考。
        let prefer_independent = matches!(
            capture,
            Capture::Operation { .. } | Capture::RetainedPair { .. }
        ) && self.codec == super::Codec::H264
            && slot.decision() == Decision::Start
            && !self.timing.output_pending
            && !demand.loss_notice
            && demand.refresh == super::Refresh::default()
            && (self.independent_tile || at_risk);
        FramePlan {
            prefer_independent,
            pickup,
            at: now,
            demand,
            slot,
            recheck,
            grant,
            resources: Resources {
                deadline,
                operation,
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

    /// 在发布替换上一帧身份之前取最近一次同帧的解码回报。
    #[must_use]
    pub fn output_deadline(&self, now: Time) -> Deadline {
        Deadline {
            rtt_us: self.rtt_us,
            encode_us: None,
            decode_us: self
                .decoder_work(now)
                .map(crate::stage_feedback::receipt::DecodeWork::completion_us),
            age_us: 0,
            queued_us: 0,
        }
    }

    /// 仅决定是否值得唤醒采集，不能推进媒体时钟或重复登记网络受限。
    #[must_use]
    pub fn transport_ready(&self, now: Time, pacer: &Pacer, pacing: bool) -> bool {
        let path = self.path_budget(self.clock);
        let grant = path.grant(pacer);
        !self
            .planned_admission(now, path, grant, self.input_since.is_some())
            .blocked()
            && !self.pacer_busy(grant, pacing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::probe::ProbeCluster;
    use crate::media::{admission::Block, SenderConfig};
    use crate::video::Codec;

    #[cfg(feature = "h264-plan-repair")]
    #[test]
    fn preemption_requires_two_consecutive_measured_refinements() {
        let mut timing = Timing::default();
        timing.record_refinement(1, Some(12_000));
        assert!(!timing.can_overlap_refinement(20_000));
        timing.record_refinement(2, Some(20_000));
        assert!(timing.can_overlap_refinement(20_000));
        timing.record_refinement(3, Some(20_001));
        assert!(!timing.can_overlap_refinement(20_000));
        timing.record_refinement(4, Some(1_000));
        assert!(!timing.can_overlap_refinement(20_000));
        timing.record_refinement(5, Some(0));
        assert!(!timing.can_overlap_refinement(20_000));
        timing.record_refinement(6, None);
        assert_eq!(timing.last_refinement, Some(5));
        assert!(!timing.can_overlap_refinement(20_000));
    }

    fn sender() -> MediaSender {
        MediaSender::detached(SenderConfig::default(), Codec::H264)
    }

    #[test]
    fn probe_detail_requires_a_new_confirmed_train_and_preserves_the_media_budget() {
        let mut tx = sender();
        tx.set_reports(true);
        tx.set_probe_ids(true);
        tx.set_start_probe(true);
        let now = Time(200_000);
        tx.probe_on_candidate(now, tx.rate_bps() * 3);
        let first = tx.pending_probe.unwrap();
        tx.plan_policy.probe_detail = true;
        assert_eq!(tx.probe_detail_slots(now, first.id), 0);
        tx.record_start_probe(now, first.target_bps, true);
        let second = tx.pending_probe.unwrap();
        assert_ne!(first.id, second.id);
        let original = tx.rate_bps();
        assert_eq!(tx.probe_detail_slots(now, first.id), 0);
        let grant = tx.probe_detail_slots(now, second.id);
        assert!((1..=16).contains(&grant));
        assert_eq!(tx.rate_bps(), original);
        assert_eq!(tx.pending_probe.unwrap().packets, second.packets);
        assert_eq!(
            tx.probe_detail_slots(now.plus(Deadline::TARGET_US), second.id),
            0
        );
        tx.input_since = Some(now);
        assert_eq!(tx.probe_detail_slots(now, second.id), 0);
        tx.input_since = None;
        tx.set_probe_ids(false);
        assert_eq!(tx.probe_detail_slots(now, second.id), 0);
        tx.set_probe_ids(true);
        tx.plan_policy.probe_detail = false;
        assert_eq!(tx.probe_detail_slots(now, second.id), 0);
    }

    #[test]
    fn input_wait_does_not_create_a_frame_or_renew_on_repeats() {
        let mut tx = sender();
        let pacer = Pacer::new(Time::ZERO);
        tx.note_interaction(Time(40_000));
        assert_eq!(tx.input_poll_at(Time(40_000)), Some(Time(44_000)));
        assert_eq!(tx.input_poll_at(Time(49_100)), Some(Time(52_000)));
        let idle = tx.plan_frame(Time(50_000), &pacer, true, Capture::Idle, false);
        assert_eq!(idle.opportunity().decision(), Decision::Unchanged);
        assert_eq!(tx.input_since, None);
        tx.sent_start = Some(Time::ZERO);
        tx.refine = true;
        tx.note_interaction(Time(51_000));
        let wait = tx.plan_frame(Time(52_000), &pacer, true, Capture::Idle, false);
        assert!(wait.demand().encoder);
        assert_eq!(wait.recheck(), Recheck::Cadence(Time(56_000)));
        assert!(wait.into_start().is_none());
        assert_eq!(tx.input_poll_at(Time(56_000)), None);
        tx.note_interaction(Time(56_000));
        let resume = tx.plan_frame(Time(56_000), &pacer, true, Capture::Idle, false);
        assert_eq!(resume.recheck(), Recheck::Normal);
        assert!(resume.into_start().is_some());
    }

    #[test]
    fn operation_budget_charges_actual_work_once_and_keeps_decoder_reservation() {
        let plan = Deadline {
            age_us: 2_000,
            rtt_us: 40_000,
            encode_us: Some(3_000),
            decode_us: Some(6_000),
            queued_us: 6_000,
        };
        // 排空队列与本地编码重叠，等待超过 9 ms 才会失约。
        assert!(!plan.at_risk(9_000));
        assert!(plan.at_risk(9_001));
        let stamp = crate::reaction::FrameStamp {
            frame_id: 1,
            inputs: 1,
            busy: crate::reaction::Busy::Idle,
            gated: false,
            inject_to_change_us: 2_000,
            wait_us: 1_000,
            encode_us: 5_000,
        };
        let after = plan.queued(&stamp, 6_000);
        assert_eq!(after.estimate_us(0), 60_000);
        assert_eq!(after.encode_us, Some(0));
        assert!(!after.at_risk(0));
        assert!(plan.queued(&stamp, 6_001).at_risk(0));
        assert!(after.at_risk(u64::MAX));
    }

    #[test]
    fn repeated_operations_cannot_rearm_the_poll_or_postpone_the_same_slot() {
        let mut tx = MediaSender::detached(
            SenderConfig {
                fps: 60,
                ..SenderConfig::default()
            },
            Codec::H264,
        );
        let pacer = Pacer::new(Time::ZERO);
        let input = Time(100_000);
        tx.note_operation(input);
        assert_eq!(tx.input_poll_at(input), Some(input.plus(4_000)));
        assert_eq!(
            tx.input_poll_at(input.plus(11_999)),
            Some(input.plus(12_000))
        );
        tx.note_operation(input.plus(13_000));
        assert!(tx.input_poll_at(input.plus(16_000)).is_none());
        assert!(tx.input_poll_at(Time(u64::MAX)).is_none());
        tx.refine = true;
        tx.sent_start = Some(Time::ZERO);
        assert!(tx
            .plan_frame(input.plus(16_000), &pacer, true, Capture::Idle, false)
            .into_start()
            .is_some());
    }

    #[test]
    fn foreground_skips_only_the_competing_static_slot() {
        let pacer = Pacer::new(Time::ZERO);
        let mut tx = sender();
        tx.refine = true;
        tx.sent_start = Some(Time::ZERO);
        tx.note_interaction(Time(40_000));
        let idle = tx.plan_frame(Time(41_000), &pacer, true, Capture::Idle, false);
        assert!(idle.into_start().is_none());
        tx.screen_changed(Time(44_000));
        let ready = tx.plan_frame(Time(44_000), &pacer, true, Capture::Interactive, false);
        assert_eq!(ready.resources().change_age_us, Some(0));
        assert!(ready.into_start().is_some());
        assert_eq!(tx.input_poll_at(Time(44_001)), None);
        assert_eq!(tx.input_since, Some(Time(44_000)));

        for i in 0..5 {
            let mut tx = sender();
            tx.refine = true;
            tx.sent_start = Some(Time::ZERO);
            tx.note_interaction(Time(40_000));
            match i {
                0 => tx.set_view(Some((800, 600))),
                1 => tx.notes.0.push(3),
                2 => tx.sent_start = None,
                3 => tx.deferred = true,
                _ => tx.refresh.restore = true,
            }
            let plan = tx.plan_frame(Time(41_000), &pacer, true, Capture::Idle, false);
            assert!(plan.into_start().is_some(), "{i}");
        }
    }

    #[test]
    fn input_hold_allows_a_late_hardware_output_then_resumes_for_static_refinement() {
        let pacer = Pacer::new(Time::ZERO);
        let mut tx = sender();
        tx.refine = true;
        tx.sent_start = Some(Time::ZERO);
        tx.note_interaction(Time(40_000));
        let mut can_start = |at, pending, busy| {
            tx.set_output_pending(pending);
            tx.plan_frame(Time(at), &pacer, true, Capture::Idle, busy)
                .into_start()
                .is_some()
        };
        assert!(!can_start(41_000, false, false));
        assert!(!can_start(42_000, true, true));
        assert!(can_start(43_000, true, false));
        assert!(!can_start(44_000, false, false));
        assert!(can_start(56_000, false, false));
    }

    #[test]
    fn busy_operation_preserves_the_following_change_without_preallocating_it() {
        let mut tx = sender();
        let pacer = Pacer::new(Time::ZERO);
        let first = Time(100_000);
        let op = Capture::Operation { age_us: 2_000 };
        tx.screen_changed(first);
        for capture in [
            Capture::Idle,
            Capture::Changed,
            Capture::Interactive,
            Capture::OutputReady,
            Capture::Operation {
                age_us: crate::reaction::REACTION_LIMIT_US + 1,
            },
        ] {
            assert!(!tx
                .plan_frame(first, &pacer, true, capture, true)
                .retain_operation());
        }
        let held = tx.plan_frame(first, &pacer, true, op, true);
        assert!(held.retain_operation());
        assert!(held.into_start().is_none());
        let second = Time(230_000);
        tx.screen_changed(second);
        let now = Time(255_000);
        let ready = tx.plan_frame(now, &pacer, true, op, false);
        assert!(!ready.retain_operation());
        let job = tx.start_frame(ready.into_start().unwrap().followed_by(second), 40_000);
        assert_eq!(job.frame_id, 1);
        assert_eq!(tx.input_since, Some(second));
        let more = tx.plan_frame(now.plus(1_000), &pacer, true, op, true);
        assert_eq!(more.resources().change_age_us, Some(26_000));
        assert!(more.into_start().is_none());
        assert_eq!(tx.timing.last_change, Some(second));
    }

    #[test]
    fn only_a_real_missed_slot_can_advance_one_successor_under_reduced_fps() {
        let pacer = Pacer::new(Time::ZERO);
        let op = Capture::Operation { age_us: 20_000 };
        let pair = |previous, first| {
            let mut tx = sender();
            tx.cfg.fps = 60;
            tx.governor = crate::governor::FpsGovernor::new(50);
            tx.sent_start = Some(Time(previous));
            tx.screen_changed(Time(first));
            tx.screen_changed(Time(99_000));
            let now = Time(100_000);
            tx.start_frame(FrameStart::from(now).followed_by(Time(99_000)), 40_000);
            tx.governor.on_frame(now, 0, false, 120, 300, None);
            tx
        };
        let ready = |tx: &mut MediaSender, capture| {
            tx.plan_frame(Time(101_000), &pacer, true, capture, false)
                .into_start()
        };
        for mut tx in [pair(60_001, 70_000), pair(50_000, 80_001)] {
            tx.sent_start = Some(Time(100_000));
            assert!(ready(&mut tx, op).is_none());
        }
        let mut tx = pair(60_000, 80_000);
        assert!(ready(&mut tx, op).is_none(), "还未出图");
        tx.sent_start = Some(Time(100_000));
        assert!(ready(&mut tx, Capture::Changed).is_none());
        tx.set_output_pending(true);
        assert!(ready(&mut tx, op).is_none());
        tx.set_output_pending(false);
        let mut probe = Pacer::new(Time::ZERO);
        probe.push_probe(ProbeCluster {
            id: 1,
            packets: 2,
            target_bps: 200_000,
        });
        assert!(tx
            .plan_frame(Time(101_000), &probe, true, op, false)
            .into_start()
            .is_none());
        let start = ready(&mut tx, op).unwrap();
        tx.start_frame(start, 40_000);
        assert!(tx.timing.following.is_none());
        assert!(ready(&mut tx, op).is_none());
        let mut newer = pair(60_000, 80_000);
        newer.sent_start = Some(Time(100_000));
        newer.screen_changed(Time(100_500));
        assert!(ready(&mut newer, op).is_none());
    }

    #[test]
    fn a_short_pair_cannot_accelerate_a_third_frame_or_accumulate_idle_credit() {
        let mut tx = sender();
        tx.cfg.fps = 50;
        tx.governor = crate::governor::FpsGovernor::new(50);
        let mut pacer = Pacer::new(Time::ZERO);
        let pair = Capture::RetainedPair { age_us: 1_000 };
        let op = Capture::Operation { age_us: 1_000 };
        let finish = |tx: &mut MediaSender, at: Time| {
            tx.sent_start = Some(at);
            tx.governor.on_frame(at, 0, false, 120, 300, None);
        };
        let busy = Time(500_000);
        tx.screen_changed(busy);
        tx.start_frame(busy, 40_000);
        finish(&mut tx, busy);
        tx.screen_changed(Time(501_000));
        let next = Time(502_000);
        tx.screen_changed(next);
        assert!(tx
            .plan_frame(next, &pacer, true, op, false)
            .into_start()
            .is_none());
        assert!(tx
            .plan_frame(next, &pacer, true, pair, true)
            .into_start()
            .is_none());
        pacer.push_probe(ProbeCluster {
            id: 1,
            packets: 2,
            target_bps: 200_000,
        });
        assert!(tx
            .plan_frame(next, &pacer, true, pair, false)
            .into_start()
            .is_none());
        let clear = Pacer::new(next);
        let first = tx
            .plan_frame(next, &clear, true, pair, false)
            .into_start()
            .unwrap();
        tx.start_frame(first.followed_by(next), 40_000);
        finish(&mut tx, next);
        let now = Time(503_000);
        let second = tx
            .plan_frame(now, &clear, true, op, false)
            .into_start()
            .unwrap();
        tx.start_frame(second, 40_000);
        finish(&mut tx, now);
        tx.screen_changed(Time(504_000));
        for capture in [op, pair, Capture::Changed] {
            assert!(tx
                .plan_frame(Time(505_000), &clear, true, capture, false)
                .into_start()
                .is_none());
        }
        // 常规准入不受影响，但新的两笔提前必须等到编码余量恢复。
        assert!(tx
            .plan_frame(Time(523_000), &clear, true, op, false)
            .into_start()
            .is_some());
        assert!(!tx.pair_available(Time(539_999), 20_000));
        assert!(tx.pair_available(Time(540_000), 20_000));
    }

    #[test]
    fn a_retained_key_must_wait_for_delivery_but_not_another_tick() {
        let mut tx = sender();
        tx.set_reports(true);
        tx.sent_start = Some(Time::ZERO);
        tx.screen_changed(Time(10_000));
        tx.screen_changed(Time(70_000));
        let start = FrameStart::from(Time(100_000)).followed_by(Time(70_000));
        let job = tx.start_frame(start, 40_000);
        let key = crate::video::EncodedFrame {
            payload: crate::video::FrameHeader {
                codec: Codec::H264,
                key: true,
                width: 640,
                height: 360,
            }
            .frame(&[0; 40]),
            key: true,
            qp: None,
        };
        let sent = tx
            .finish_frame(Time(101_000), &job, Some(key), false)
            .unwrap();
        tx.on_packet_sent(Time(101_500), 1, &sent[0]);
        let pacer = Pacer::new(Time::ZERO);
        let op = Capture::Operation { age_us: 33_000 };
        let wait = tx.plan_frame(Time(102_000), &pacer, true, op, false);
        assert_eq!(
            wait.opportunity().decision(),
            Decision::Network(Block::Reference)
        );
        assert_eq!(wait.recheck(), Recheck::Transport);
        assert!(wait.into_start().is_none());
        tx.on_feedback(
            Time(103_000),
            &crate::adaptive::Feedback {
                floor: job.frame_id,
                delivered: 1,
                ..Default::default()
            },
        );
        let ready = tx.plan_frame(Time(104_000), &pacer, true, op, false);
        assert!(ready.into_start().is_some());
    }

    #[test]
    fn empty_hardware_submission_does_not_spend_a_display_slot() {
        let mut tx = sender();
        tx.governor = crate::governor::FpsGovernor::new(20);
        let pacer = Pacer::new(Time::ZERO);
        let first = tx.start_frame(Time::ZERO, 40_000);
        tx.set_output_pending(true);
        let empty = tx.finish_frame(Time(20_000), &first, None, true).unwrap();
        assert!(empty.is_empty());
        assert_eq!(tx.sent_start, None);
        assert_eq!(tx.stats().frames, 0);
        // 若空返回已经花掉 20 fps 的一拍，这里要等到 50 ms。
        let at = Time(21_000);
        let ready = tx.plan_frame(at, &pacer, true, Capture::OutputReady, false);
        let poll = tx.start_frame(ready.into_start().unwrap(), 40_000);
        assert_eq!(poll.frame_id, first.frame_id);
        let key = crate::video::EncodedFrame {
            payload: crate::video::FrameHeader {
                codec: Codec::H264,
                key: true,
                width: 640,
                height: 360,
            }
            .frame(&[0; 40]),
            key: true,
            qp: None,
        };
        tx.set_output_pending(false);
        assert!(!tx
            .finish_frame(Time(22_000), &poll, Some(key), false)
            .unwrap()
            .is_empty());
        assert_eq!(tx.stats().frames, 1);
        assert_eq!(tx.sent_start, Some(at));
        // 真正出图后，才有一拍必须尊重。后继通知不能让调度器再给一个机会。
        tx.set_output_pending(true);
        tx.refine = true;
        let next = tx.plan_frame(Time(23_000), &pacer, true, Capture::OutputReady, false);
        assert!(next.into_start().is_none());
        assert!(!tx.due(Time(23_000)));
    }

    #[test]
    fn a_light_slot_admits_a_change_but_never_static_refinement() {
        let plan = |on: bool, capture: Capture| {
            let mut tx = sender();
            tx.set_reports(true);
            tx.set_light_slots(on);
            for i in 0..4 {
                let (at, size) = (
                    Time([0, 20_000, 40_000, 200_000][i]),
                    [30_000, 30_000, 30_000, 100][i],
                );
                tx.governor.on_start(at);
                tx.governor.on_frame(at, 0, true, size, 10_000, None);
            }
            assert!(tx.governor.fit_limited());
            let pacer = Pacer::new(Time::ZERO);
            tx.plan_frame(Time(232_000), &pacer, true, capture, false)
                .opportunity()
                .due
        };
        assert!(!plan(false, Capture::Changed));
        assert!(plan(true, Capture::Changed));
        assert!(!plan(true, Capture::Idle));
    }

    #[test]
    fn steady_slots_recheck_a_plain_change_at_its_slot() {
        let recheck = |on: bool| {
            let mut tx = sender();
            tx.set_steady_slots(on);
            // 第二帧把这一秒的提前机会用掉
            tx.governor.on_submit(Time(1_000));
            tx.governor.on_submit(Time(3_000));
            let slot = tx.governor.next_slot();
            let pacer = Pacer::new(Time::ZERO);
            let plan = tx.plan_frame(Time(6_000), &pacer, true, Capture::Changed, false);
            (plan.recheck(), slot.map(Recheck::Cadence))
        };
        assert_eq!(recheck(false).0, Recheck::Normal);
        let (at, slot) = recheck(true);
        assert_eq!(Some(at), slot);
        // 被网络挡下时不约放行唤醒，等下一次采集带来的画面；真实交互照旧
        let mut tx = sender();
        tx.set_steady_slots(true);
        let mut pacer = Pacer::new(Time::ZERO);
        pacer.push_probe(ProbeCluster {
            id: 1,
            packets: 20,
            target_bps: 200_000,
        });
        let mut blocked = |capture| {
            let plan = tx.plan_frame(Time(33_333), &pacer, true, capture, false);
            assert!(matches!(plan.slot.decision(), Decision::Network(_)));
            plan.recheck()
        };
        assert_eq!(blocked(Capture::Changed), Recheck::Normal);
        assert_eq!(blocked(Capture::Interactive), Recheck::Transport);
    }

    #[test]
    fn completed_output_skips_cadence_but_not_transport() {
        let mut tx = sender();
        tx.governor = crate::governor::FpsGovernor::new(20);
        tx.governor.on_frame(Time::ZERO, 0, true, 100, 100, None);
        tx.refine = true;
        let mut pacer = Pacer::new(Time::ZERO);
        // 20 fps 的下一拍在 50 ms。成品在 33 ms 就绪。
        let early = Time(33_333);
        let ready = Capture::OutputReady;
        // 过期信号、普通补清，均不得占新机会。
        let stale = tx.plan_frame(early, &pacer, true, ready, false);
        assert_eq!(stale.recheck(), Recheck::Normal);
        assert!(stale.into_start().is_none());
        tx.set_output_pending(true);
        let idle = tx.plan_frame(early, &pacer, true, Capture::Idle, false);
        assert_eq!(idle.recheck(), Recheck::Normal);
        assert!(idle.into_start().is_none());
        // 网络挡下时仍要等，并保留解阻通知。
        pacer.push_probe(ProbeCluster {
            id: 1,
            packets: 20,
            target_bps: 200_000,
        });
        let blocked = tx.plan_frame(early, &pacer, true, ready, false);
        assert_eq!(blocked.recheck(), Recheck::Transport);
        assert!(blocked.into_start().is_none());
        // 编码线程忙时不派发。
        let clear = Pacer::new(early);
        let busy = tx.plan_frame(early, &clear, true, ready, true);
        assert!(busy.into_start().is_none());
        // 网络放行后立即取回，不等 50 ms 那一拍。
        let taken = tx.plan_frame(early, &clear, true, ready, false);
        assert!(!taken.demand().changed);
        let start = taken.into_start().unwrap();
        assert_eq!(start.at, early);
        assert!(start.pickup);
        assert_eq!(tx.input_since, None);
    }

    #[test]
    fn hardware_submission_spends_the_slot_and_pickup_does_not() {
        let mut tx = sender();
        tx.governor = crate::governor::FpsGovernor::new(20);
        let pacer = Pacer::new(Time::ZERO);
        // 提交后硬件 20 ms 内没出图，任务空返回。
        let first = tx.start_frame(Time::ZERO, 40_000);
        assert!(!first.pickup);
        tx.set_output_pending(true);
        assert!(tx
            .finish_frame(Time(20_000), &first, None, true)
            .unwrap()
            .is_empty());
        // 这一拍从提交时刻算。
        assert!(!tx.due(Time(30_000)));
        assert!(tx.due(Time(50_000)));
        // 成品在 26 ms 就绪，立即取回。
        let ready = tx.plan_frame(Time(26_000), &pacer, true, Capture::OutputReady, false);
        let poll = tx.start_frame(ready.into_start().unwrap(), 40_000);
        assert!(poll.pickup);
        let key = crate::video::EncodedFrame {
            payload: crate::video::FrameHeader {
                codec: Codec::H264,
                key: true,
                width: 640,
                height: 360,
            }
            .frame(&[0; 40]),
            key: true,
            qp: None,
        };
        tx.set_output_pending(false);
        assert!(!tx
            .finish_frame(Time(27_000), &poll, Some(key), false)
            .unwrap()
            .is_empty());
        // 取回不另占一拍：下一幅新画面仍在 50 ms 可以开编，而不是 26 + 50 ms。
        assert!(!tx.due(Time(40_000)));
        assert!(tx.due(Time(50_000)));
    }

    #[test]
    fn the_second_of_two_waiting_outputs_does_not_spend_a_slot_either() {
        let due = |on: bool| {
            let mut tx = sender();
            tx.governor = crate::governor::FpsGovernor::new(20);
            tx.set_steady_slots(on);
            let pacer = Pacer::new(Time::ZERO);
            // 连着两次提交都没等到成品
            for at in [Time::ZERO, Time(50_000)] {
                let job = tx.start_frame(at, 40_000);
                tx.set_output_pending(true);
                tx.finish_frame(at.plus(20_000), &job, None, true).unwrap();
            }
            // 前后脚取回来
            for (at, left) in [(Time(72_000), true), (Time(76_000), false)] {
                let ready = tx.plan_frame(at, &pacer, true, Capture::OutputReady, false);
                let poll = tx.start_frame(ready.into_start().unwrap(), 40_000);
                assert!(poll.pickup);
                tx.set_output_pending(left);
                let frame = crate::video::EncodedFrame {
                    payload: crate::video::FrameHeader {
                        codec: Codec::H264,
                        key: false,
                        width: 640,
                        height: 360,
                    }
                    .frame(&[0; 40]),
                    key: false,
                    qp: None,
                };
                tx.finish_frame(at, &poll, Some(frame), left).unwrap();
            }
            tx.due(Time(100_000))
        };
        assert!(!due(false));
        assert!(due(true));
    }

    #[test]
    fn only_an_admitted_operation_can_choose_an_independent_representation() {
        let mut tx = sender();
        let pacer = Pacer::new(Time::ZERO);
        let now = Time(200_000);
        tx.rtt_us = 40_000;
        tx.cfg.fps = 60;
        let short = Capture::Operation { age_us: 2_000 };
        let long = Capture::Operation { age_us: 8_000 };
        let prefer = |tx: &mut MediaSender, capture, busy| {
            tx.plan_frame(now, &pacer, true, capture, busy)
                .prefer_independent()
        };
        assert!(!prefer(&mut tx, short, false));
        assert!(prefer(&mut tx, long, false));
        assert!(!prefer(&mut tx, long, true));
        tx.set_output_pending(true);
        assert!(!prefer(&mut tx, long, false));
        tx.set_output_pending(false);
        tx.independent_tile = true;
        assert!(prefer(&mut tx, short, false));
        assert!(!prefer(&mut tx, Capture::Changed, false));
        assert!(!prefer(&mut tx, Capture::Idle, false));
        tx.notes.0.push(1);
        assert!(!prefer(&mut tx, long, false));
    }

    #[test]
    fn background_timeout_revalidates_network_and_encoder() {
        let mut tx = sender();
        tx.refine = true;
        tx.sent_start = Some(Time::ZERO);
        tx.note_interaction(Time(40_000));
        let mut pacer = Pacer::new(Time::ZERO);
        let held = tx.plan_frame(Time(43_000), &pacer, true, Capture::Idle, false);
        assert_eq!(held.recheck(), Recheck::Cadence(Time(56_000)));
        pacer.push_probe(ProbeCluster {
            id: 1,
            packets: 20,
            target_bps: 200_000,
        });
        for (busy, reason) in [
            (true, Decision::Encoding),
            (false, Decision::Network(Block::Pacer)),
        ] {
            let plan = tx.plan_frame(Time(56_000), &pacer, true, Capture::Idle, busy);
            assert_eq!(plan.opportunity().decision(), reason);
            assert!(plan.into_start().is_none());
        }
    }

    // 同一输入、就绪时刻、采样相位。只量到开编，不把理想时钟折算成真机操作延迟。
    // 固定 60 Hz，静止工作如获准则占用一拍。不替代有实际丢包和编解码耗时的回放。
    #[test]
    fn foreground_phase_sweep_never_postpones_changes_ready_inside_the_window() {
        fn start(foreground: bool, phase: u64, draw: u64, callback: bool, refine: bool) -> Time {
            let mut tx = MediaSender::detached(
                SenderConfig {
                    fps: 60,
                    ..SenderConfig::default()
                },
                Codec::H264,
            );
            tx.sent_start = Some(Time::ZERO);
            tx.refine = refine;
            let input = Time(100_000);
            let ready = input.plus(draw);
            let pacer = Pacer::new(input);
            if foreground {
                tx.note_interaction(input);
            }
            let mut tick = input.plus(phase);
            let mut now = input;
            loop {
                let probe = (!callback).then(|| tx.input_poll_at(now)).flatten();
                let next = if callback {
                    tick.min(ready)
                } else {
                    probe.map_or(tick, |p| tick.min(p))
                };
                now = next;
                if now >= ready {
                    break;
                }
                if tick == now {
                    let plan = tx.plan_frame(now, &pacer, true, Capture::Idle, false);
                    if plan.into_start().is_some() {
                        tx.governor.on_frame(now, 0, true, 100, 100, None);
                    }
                    tick = tick.plus(16_666);
                }
            }
            tx.screen_changed(now);
            let plan = tx.plan_frame(now, &pacer, true, Capture::Interactive, false);
            if let Recheck::Cadence(at) = plan.recheck() {
                assert!(tx
                    .plan_frame(at, &pacer, true, Capture::Interactive, false)
                    .into_start()
                    .is_some());
                at
            } else {
                assert!(plan.into_start().is_some());
                now
            }
        }
        for callback in [false, true] {
            for refine in [false, true] {
                let mut earlier = 0;
                for phase in 0..=16 {
                    for draw in 1..=15 {
                        let run = |on| start(on, phase * 1000, draw * 1000, callback, refine);
                        let (old, new) = (run(false), run(true));
                        assert!(
                            new <= old,
                            "callback={callback} refine={refine} phase={phase} draw={draw}"
                        );
                        earlier += usize::from(new < old);
                    }
                }
                assert_eq!(earlier > 0, !callback || refine);
            }
        }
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
