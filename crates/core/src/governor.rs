//! 帧率调节（适配处理器里管帧率的部分）：画质崩之前先降帧率。
//!
//! 调研里定的降级顺序是“画质 → 帧率 → 分辨率”。画质由码率控制连续地调；但有两种情况光调画质不够，
//! 两个信号各自给一个帧率上限，实际帧率取小的那个，换档的说明写明是哪个信号（照 WebRTC 把 CPU 和画质分开：
//! `OveruseFrameDetector`、`QualityScaler`）：
//! - **CPU 跟不上**（[`crate::cpu`]）：5 秒平均的编码占用连续两次 ≥ 85% 降一档，< 42% 且等够了升一档。
//!   不按单帧判断：一个关键帧、一次新开编码器慢一点，不该让帧率掉档。
//! - **内容装不进预算**：编出来的帧连续 3 帧超过预算 2 倍降一档。游戏和电影遇到持续满队列时，
//!   要看扣排队前是否仍超支、画质上限和原片交付进展。
//!   连续 1.5 秒都装得下升一档。帧率到底了还一直装不进，由发送端降分辨率（最后手段）。
//!
//! 不做 IO，时间由调用方传入。

mod cadence;
mod motion;
mod supply;
pub(crate) use motion::MotionSample;
pub use motion::Price;
pub use supply::MotionSupply;

use self::cadence::Cadence;
use crate::cpu::{CpuOveruse, Verdict};
use crate::policy::{ContentPolicy, Scene};
use crate::time::Time;

/// 连续多少帧装不进才降一档。
const DOWN_AFTER: u32 = 3;
/// 连续装得下多久（微秒）才升一档。按时间而不是帧数：远程桌面多数时候画面不动、每秒只有几帧，
/// 按帧数（原来 45 帧）要十几秒才升一档，降到 5 帧后几分钟都升不回来。
const UP_AFTER_US: u64 = 1_500_000;
/// 编出来的帧超过预算这么多倍算装不进。
pub(crate) const OVER_BUDGET_TIMES: usize = 2;

/// 画质让到这个 QP 还装不进预算，才让帧率（“画质 → 帧率 → 分辨率”，`docs/research/P-fps-bitrate.md` 第 9.1、10 节）。
/// 临时值：屏幕内容编码标准（JCT-VC SCC）主观测试里最粗的一档是 QP 37（锚点 22/27/32/37，
/// `docs/research/Q-redesign/industry-hw-refine-text.md` 2.1 节），再粗文字就不在标准考虑的范围里。
/// M3（清晰度底线 QP_text）量出我们自己的数以后换掉。
pub const QP_QUALITY_SPENT: u8 = 37;

/// 当前两路帧率上限。即使有效帧率没有变化，两项也可能各自换档。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FpsLimits {
    pub cpu_fps: u32,
    pub fit_fps: u32,
}

/// 一次已经完成的编码。硬件流水线的墙上时间与软件忙时分开处理。
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameCost {
    pub encode_us: u64,
    pub hardware: bool,
    pub size: usize,
    pub budget: usize,
    pub qp: Option<u8>,
    pub qp_cap: Option<u8>,
    pub key: bool,
}

/// 同一帧开编时的排队证据。排队可以收紧编码预算，不能同时冒充新内容的成本。
#[derive(Debug, Clone, Copy)]
pub(crate) struct QueueCost {
    pub original_sent: Option<Time>,
    pub original_gap: Option<Time>,
    pub full: bool,
    pub pressure_floor: usize,
}

impl QueueCost {
    pub(crate) fn pressure_at(self, size: usize) -> Option<Time> {
        self.original_sent
            .or(self.original_gap)
            .filter(|_| self.full && size > self.pressure_floor)
    }
}

/// 只区分能影响换档的证据。没有报价与普通轻微超额都不能累计恢复时间。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fit {
    Strained,
    /// 已在最低档，等待下一组新原片的结算。
    Checking,
    Hold,
    Calm,
}

impl FrameCost {
    fn fit(self, scene: Scene, quality_limit: u8) -> Fit {
        if self.key && scene.continuous() {
            return Fit::Hold;
        }
        if self.budget == 0 && scene != Scene::Office {
            return Fit::Hold;
        }
        if self.size <= self.budget {
            return Fit::Calm;
        }
        if self.over_limit(scene) && self.quality_spent(scene, quality_limit) {
            Fit::Strained
        } else {
            Fit::Hold
        }
    }

    fn quality_spent(self, scene: Scene, limit: u8) -> bool {
        // 只使用编码器实际执行的本帧上限，不从带宽反推编码器的迟滞状态。
        let active = self
            .qp_cap
            .filter(|_| scene != Scene::Office && !self.hardware);
        self.qp
            .is_none_or(|qp| qp >= active.unwrap_or(limit).min(limit))
    }

    fn over_limit(self, scene: Scene) -> bool {
        let tolerance = if scene == Scene::Design {
            1
        } else {
            OVER_BUDGET_TIMES
        };
        self.budget > 0 && self.size > self.budget.saturating_mul(tolerance)
    }
}

/// 帧率调节器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FpsGovernor {
    max_fps: u32,
    /// 已知采集时钟用于折算运动间隔和取整余量，不能提高会话帧率。
    capture_fps: u32,
    scene: Scene,
    quality_limit: u8,
    floor: u32,
    /// 帧率档位（从高到低，来自内容策略）。
    steps: &'static [u32],
    /// “装得进预算”允许的帧率。
    fit_fps: u32,
    /// CPU 允许的帧率。
    cpu_fps: u32,
    cpu: CpuOveruse,
    strained: u32,
    /// 从什么时候起一直装得下。
    calm_since: Option<Time>,
    /// 切路或持续满载降档后，只计之后实际交网并已证实到达的原片。
    recheck_after: Option<Time>,
    /// 明确缺口结束的退档不延长在途窗口。下一次定价仍须有动作后的原片。
    gap_drop: Option<Time>,
    /// 只在满载触发退档后延长在途记账。切路和确认排空后解除。
    draining: bool,
    cadence: Cadence,
    motion: motion::History,
    forecast: motion::Forecast,
    same_path: bool,
    /// 正在编的这一帧什么时候开始的（[`Self::on_start`]）。
    frame_start: Option<Time>,
    /// 从什么时候起帧率已经在最低档、编出来的帧还是装不进预算（再往下只能降分辨率，见 [`Self::overflowing_for`]）。
    overflow_since: Option<Time>,
    /// 最近一次换档的说明（诊断日志用，取走后清空）。
    change: Option<String>,
}

impl FpsGovernor {
    /// 创建，从 `max_fps` 开始，档位按办公策略。
    #[must_use]
    pub fn new(max_fps: u32) -> Self {
        Self::with_policy(max_fps, &ContentPolicy::OFFICE)
    }

    /// 创建，从 `max_fps` 开始，档位按内容策略 `policy`。
    #[must_use]
    pub fn with_policy(max_fps: u32, policy: &ContentPolicy) -> Self {
        let max_fps = max_fps.max(1);
        Self {
            max_fps,
            capture_fps: max_fps,
            scene: policy.scene,
            quality_limit: if policy.scene == Scene::Office {
                QP_QUALITY_SPENT
            } else {
                QP_QUALITY_SPENT.min(policy.max_qp)
            },
            steps: policy.fps_steps,
            floor: policy.min_fps().min(max_fps),
            fit_fps: max_fps,
            cpu_fps: max_fps,
            cpu: CpuOveruse::new(),
            strained: 0,
            calm_since: None,
            recheck_after: None,
            gap_drop: None,
            draining: false,
            cadence: Cadence::default(),
            motion: motion::History::default(),
            forecast: motion::Forecast::default(),
            same_path: false,
            frame_start: None,
            overflow_since: None,
            change: None,
        }
    }

    /// 会话创建时记录采集能力。未知时沿用会话上限，不猜测更快的采集时钟。
    pub(crate) fn set_capture_clock(&mut self, fps: std::num::NonZeroU16) {
        self.capture_fps = u32::from(fps.get());
    }

    /// 当前帧率：两个信号允许的帧率取小的。
    #[must_use]
    pub fn fps(&self) -> u32 {
        self.fit_fps.min(self.cpu_fps)
    }

    /// 只读诊断，不触发占用检查，也不取走换档事件。
    #[must_use]
    pub const fn limits(&self) -> FpsLimits {
        FpsLimits {
            cpu_fps: self.cpu_fps,
            fit_fps: self.fit_fps,
        }
    }

    /// 查询下一次采集能否开编。重复查询不会扣减额度。
    #[must_use]
    pub fn due(&self, now: Time) -> bool {
        self.cadence.due(now, self.scene, self.fps())
    }

    /// 仅在节奏挡住新画面时预约，重复查询不改变时点。
    pub(crate) fn retry_at(&self, now: Time) -> Option<Time> {
        if self.due(now) {
            return None;
        }
        self.cadence.next_slot(self.fps())
    }

    /// 开始编一帧（帧间隔从这里算）。
    pub const fn on_start(&mut self, now: Time) {
        self.frame_start = Some(now);
        self.same_path = true;
    }

    /// 编完一帧：`encode_us` 是编码用的时间（不知道时给 0），`hardware` 是不是硬件编码，
    /// `size` 和 `budget` 是这帧的字节数和预算。返回新的帧率。
    ///
    /// 帧间隔从这一帧**开始编**的时刻算（[`Self::on_start`]），不从编完算：从编完算的话，编一帧要 2–4 ms 时
    /// 下一拍离“编完”不到 90% 的帧间隔，每隔一拍就跳过一拍（实测 100 帧只编出 50 帧；1080p 软件编码
    /// 15 ms、30 帧时会掉到 15 帧）。没调用过 `on_start` 时按编完的时刻算。
    ///
    /// `qp` 是这一帧编码用的 QP（硬件编码器不知道为 `None`）：帧超过预算、但 QP 还没到 [`QP_QUALITY_SPENT`]，
    /// 说明画质还有余地，先让码率控制把 QP 抬上去，不降帧率；不知道 QP 时照旧按大小判断。
    pub fn on_frame(
        &mut self,
        now: Time,
        encode_us: u64,
        hardware: bool,
        size: usize,
        budget: usize,
        qp: Option<u8>,
    ) -> u32 {
        self.on_publication(
            now,
            FrameCost {
                encode_us,
                hardware,
                size,
                budget,
                qp,
                qp_cap: None,
                key: false,
            },
        )
    }

    fn rates(&self) -> motion::Rates {
        motion::Rates {
            capture: self.capture_fps,
            output: self.max_fps,
        }
    }

    fn fresh_original(&self, at: Time) -> bool {
        self.recheck_after
            .max(self.gap_drop)
            .is_none_or(|since| at > since)
    }

    fn fit_evidence(&self, cost: FrameCost, queue: Option<QueueCost>, now: Time) -> (Fit, Time) {
        let fit = cost.fit(self.scene, self.quality_limit);
        if !self.scene.continuous() || cost.hardware {
            return (fit, now);
        }
        // 满载时由连续定价独占降档决策。旧路径上已在编的任务只计本机负载。
        if !self.same_path || queue.is_some_and(|q| q.full) {
            return (Fit::Hold, now);
        }
        // 自己已经扣过的排队不能再触发两倍超支的快速路径。
        if fit == Fit::Strained
            && queue
                .is_some_and(|q| cost.size <= q.pressure_floor.saturating_mul(OVER_BUDGET_TIMES))
        {
            return (Fit::Hold, now);
        }
        if fit == Fit::Calm && self.recheck_after.is_some() && self.fit_limited() && queue.is_some()
        {
            let sent = queue
                .and_then(|q| q.original_sent)
                .filter(|&at| self.fresh_original(at));
            return sent.map_or((Fit::Hold, now), |at| (Fit::Calm, at));
        }
        (fit, now)
    }

    pub(crate) fn publish(
        &mut self,
        now: Time,
        mut sample: Option<MotionSample>,
        cost: FrameCost,
        queue: Option<QueueCost>,
    ) {
        let gap_only = queue.is_some_and(|q| q.original_sent.is_none() && q.original_gap.is_some());
        let (fit, evidence_at) = self.fit_evidence(cost, queue, now);
        if self.same_path
            && queue.is_some_and(|q| {
                !q.full && q.original_sent.is_some_and(|at| self.fresh_original(at))
            })
        {
            self.draining = false;
        }
        if let Some(s) = &mut sample {
            s.pressure_at = s.pressure_at.filter(|&at| self.fresh_original(at));
            if gap_only {
                // 本次只有原片缺口。只有本组已经取得两次独立肯定回报，
                // 才能沿用第二次确认的交网时刻。缺口本身不续期。
                s.pressure_at = self.motion.before_gap(*s);
            }
        }
        let price = if self.same_path {
            if self.scene.continuous() {
                self.forecast.published(now, sample, cost, self.rates());
            }
            self.motion.observe(sample, cost)
        } else {
            None
        };
        // 最低档已证实仍超支。下一组的前两张仍在提供新证据时，
        // 不要每帧重置降分辨率计时。整组未获确认时仍要清零。
        let pending = self.overflow_since.is_some()
            && price.is_none()
            && sample.is_some_and(|s| s.pressure_at.is_some())
            && self.scene.continuous()
            && self.same_path;
        let fit = if pending { Fit::Checking } else { fit };
        self.settle(now, cost, price, fit, evidence_at, gap_only);
    }

    pub(crate) fn path_changed(&mut self, now: Time) {
        self.forget_motion();
        self.strained = 0;
        self.overflow_since = None;
        self.calm_since = None;
        self.recheck_after = Some(now);
        self.gap_drop = None;
        self.draining = false;
    }

    pub(crate) const fn draining(&self) -> bool {
        self.draining
    }

    pub(crate) fn capture_ready(&mut self, now: Time, changed: bool) {
        self.forecast.clock.ready(now, changed);
    }

    pub(crate) fn motion_supply(&self, now: Time) -> Option<MotionSupply> {
        self.forecast.clock.sample(now)
    }

    pub(crate) fn forget_motion(&mut self) {
        self.motion = motion::History::default();
        self.forecast = motion::Forecast::default();
        self.same_path = false;
    }

    /// 连续发布的成本只是估计。没有网络压力的证据时不改变节奏。
    #[must_use]
    pub const fn price(&self) -> Option<Price> {
        self.motion.price
    }

    pub(crate) fn recent_price(&self, now: Time) -> Option<Price> {
        self.price().filter(|_| !self.motion.expired(now))
    }

    pub(crate) fn forecast(&self, now: Time) -> Option<u64> {
        let batch = self.recent_price(now)?;
        Some(
            self.forecast
                .lookup(now, self.rates())
                .unwrap_or_else(|| batch.bytes.div_ceil(u64::from(DOWN_AFTER))),
        )
    }

    fn on_publication(&mut self, now: Time, cost: FrameCost) -> u32 {
        self.forget_motion();
        self.settle(
            now,
            cost,
            None,
            cost.fit(self.scene, self.quality_limit),
            now,
            false,
        )
    }

    fn settle(
        &mut self,
        now: Time,
        cost: FrameCost,
        price: Option<Price>,
        fit: Fit,
        evidence_at: Time,
        gap_only: bool,
    ) -> u32 {
        let start = self.frame_start.take().unwrap_or(now);
        let at_start = self.fps();
        let cpu_before = self.cpu_fps;
        self.on_cpu(now, start, cost.encode_us, cost.hardware);
        // 办公保留既有换档规则。新策略的两路限额从同一次发布前的帧率独立计算。
        let quoted = if self.scene == Scene::Office {
            self.fps()
        } else {
            at_start
        };
        if self.scene.continuous()
            && price.is_some_and(|p| p.backlogged && p.affordable_fps < quoted)
        {
            // 已有整组超支和排队证据。最多降一个档位，再按新间隔重新定价。
            self.over_budget(now, quoted, cost, true);
            if gap_only {
                // 只见到缺口时，没有证据把迟到的帧继续按排队计费。
                self.gap_drop = Some(now);
                self.draining = false;
            } else {
                self.gap_drop = None;
                self.recheck_after = Some(now);
                self.draining = true;
            }
            self.forget_motion();
        } else {
            self.on_fit(evidence_at, quoted, cost, fit);
        }
        let next = self.fps();
        // 轻载检查只建议升档。最终许可超过旧 CPU 上限，才开始计算升档后的观察期。
        if next > cpu_before {
            self.cpu.ramped_up(now);
        }
        // 只补偿源时钟取整。占满编码槽或已经超支时，不能把欠下的工作折成下一帧的余量。
        let spare = fit == Fit::Calm && now.since(start) <= 1_000_000 / u64::from(next);
        self.cadence
            .published(start, self.scene, self.capture_fps, at_start, next, spare);
        next
    }

    /// CPU 信号：5 秒检查一次（见 [`crate::cpu`]）。
    fn on_cpu(&mut self, now: Time, start: Time, encode_us: u64, hardware: bool) {
        self.cpu.on_frame(start, encode_us, hardware);
        let from = self.fps();
        match self.cpu.assess(now) {
            Some((Verdict::Overuse(usage), supply)) => {
                self.cpu_fps = self.cpu_limit(from, supply);
                if self.fps() != from {
                    self.change = Some(format!(
                        "帧率 {from} → {}：CPU 跟不上（最近 5 秒编码占用 {usage}%）",
                        self.fps()
                    ));
                }
            }
            Some((Verdict::Underuse(usage), _)) if self.cpu_fps < self.max_fps => {
                self.cpu_fps = self.step_from(self.cpu_fps, true);
                if self.fps() != from {
                    self.change = Some(format!(
                        "帧率 {from} → {}：CPU 轻松了（最近 5 秒编码占用 {usage}%）",
                        self.fps()
                    ));
                }
            }
            Some((Verdict::Underuse(_), _)) | None => {}
        }
    }

    fn cpu_limit(&self, from: u32, supply: Option<u32>) -> u32 {
        let next = self.step_from(from, false);
        let Some(rate) = supply.filter(|_| self.scene.continuous()) else {
            return next;
        };
        let floor = self.floor.min(from);
        let bound = rate.min(from.saturating_sub(1)).max(floor);
        self.aligned(bound).max(floor)
    }

    /// 电影按输入拍数取整。操作响应优先时允许用完当前的处理额度。
    fn aligned(&self, bound: u32) -> u32 {
        if self.scene == Scene::Video {
            self.max_fps / self.max_fps.div_ceil(bound)
        } else {
            bound
        }
    }

    /// “装不进预算”信号：反应快（帧级），装得下一阵子再升。
    fn on_fit(&mut self, now: Time, quoted: u32, cost: FrameCost, fit: Fit) {
        if fit == Fit::Strained {
            self.over_budget(now, quoted, cost, false);
            return;
        }
        self.strained = 0;
        if fit == Fit::Checking {
            self.calm_since = None;
            return;
        }
        self.overflow_since = None;
        if fit == Fit::Hold {
            self.calm_since = None;
            return;
        }
        let from = self.fps();
        let since = *self.calm_since.get_or_insert(now);
        if now.since(since) >= UP_AFTER_US && self.fit_fps < self.max_fps {
            self.calm_since = Some(now);
            self.fit_fps = self.step_from(self.fit_fps, true);
            if self.fit_fps == self.max_fps {
                self.recheck_after = None;
            }
            if self.fps() != from {
                self.change = Some(format!(
                    "帧率 {from} → {}：装得下预算 {} 秒了",
                    self.fps(),
                    UP_AFTER_US / 1_000_000
                ));
            }
        }
    }

    fn over_budget(&mut self, now: Time, quoted: u32, cost: FrameCost, confirmed: bool) {
        self.calm_since = None;
        let next = self.step_from(quoted, false);
        if next == quoted {
            self.overflow_since.get_or_insert(now);
        }
        self.strained = self.strained.saturating_add(1);
        if !confirmed && self.strained < DOWN_AFTER {
            return;
        }
        self.strained = 0;
        let from = self.fps();
        self.fit_fps = next;
        if self.fps() != from {
            self.change = Some(format!(
                "帧率 {from} → {}：内容装不进预算（这帧 {} 字节，预算 {}）",
                self.fps(),
                cost.size,
                cost.budget
            ));
        }
    }

    /// 帧率是不是因为内容装不进预算降了档（CPU 跟不上降的不算：那不是网络的原因）。
    #[must_use]
    pub const fn fit_limited(&self) -> bool {
        self.fit_fps < self.max_fps
    }

    /// 帧率是不是已经在最低档。
    #[must_use]
    pub fn at_floor(&self) -> bool {
        self.step_from(self.fps(), false) == self.fps()
    }

    /// 帧率已经在最低档、帧还一直装不进预算多久了（微秒）；不是这种情况为 0。
    #[must_use]
    pub fn overflowing_for(&self, now: Time) -> u64 {
        self.overflow_since.map_or(0, |t| now.since(t))
    }

    /// 已经按“装不进”采取了措施（降了分辨率）：重新计时。
    pub const fn reset_overflow(&mut self) {
        self.overflow_since = None;
    }

    /// 取走最近一次换档的说明（诊断日志用）。
    pub fn take_change(&mut self) -> Option<String> {
        self.change.take()
    }

    /// `fps` 相邻的档位，不超过上限。
    fn step_from(&self, fps: u32, up: bool) -> u32 {
        let allowed = ContentPolicy::valid_steps(self.steps).filter(|f| *f <= self.max_fps);
        let allowed = allowed.map(|f| self.aligned(f).max(self.floor));
        let next = if up {
            allowed.filter(|f| *f > fps).min()
        } else {
            allowed.filter(|f| *f < fps).max()
        };
        next.unwrap_or(if up { self.max_fps } else { fps })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn publish_motion(g: &mut FpsGovernor, us: u64, bytes: usize, budget: usize) {
        let started = Time(us);
        g.on_start(started);
        let sample = MotionSample {
            started,
            dimensions: (2560, 1440),
            cap: 30,
            rate_bps: 16_790_400,
            pressure_at: None,
        };
        let cost = FrameCost {
            encode_us: 4100,
            hardware: false,
            size: bytes,
            budget,
            qp: Some(30),
            qp_cap: Some(30),
            key: false,
        };
        g.publish(started.plus(4100), Some(sample), cost, None);
    }

    /// 按真实发布顺序推进，输入为同尺寸、达到上限的变化帧。
    fn pressure_frame(
        g: &mut FpsGovernor,
        us: u64,
        queue: QueueCost,
        bytes: usize,
        moved: bool,
    ) -> u32 {
        let started = Time(us);
        g.on_start(started);
        if moved {
            g.path_changed(started);
        }
        let sample = MotionSample {
            started,
            dimensions: (2560, 1440),
            cap: 30,
            rate_bps: 16_790_400,
            pressure_at: queue.pressure_at(bytes),
        };
        let cost = FrameCost {
            encode_us: 1000,
            hardware: false,
            size: bytes,
            budget: if queue.full { 5000 } else { 20000 },
            qp: Some(30),
            qp_cap: Some(30),
            key: false,
        };
        g.publish(started.plus(1000), Some(sample), cost, Some(queue));
        g.fps()
    }

    fn report(at: u64, full: bool) -> QueueCost {
        QueueCost {
            original_sent: Some(Time(at)),
            original_gap: None,
            full,
            pressure_floor: 20_000,
        }
    }

    fn missed(at: u64) -> QueueCost {
        QueueCost {
            original_sent: None,
            original_gap: Some(Time(at)),
            ..report(at, true)
        }
    }

    #[test]
    fn only_a_newer_gap_can_finish_a_group_with_two_confirmations() {
        for (first, second, third, expected) in [
            (report(9000, true), report(19000, true), missed(29000), 240),
            (report(9000, true), report(9000, true), missed(29000), 360),
            (report(9000, true), report(19000, true), missed(19000), 360),
            (missed(9000), report(19000, true), missed(29000), 360),
            (missed(9000), missed(19000), missed(29000), 360),
        ] {
            let mut g = FpsGovernor::with_policy(360, &ContentPolicy::GAME);
            pressure_frame(&mut g, 10000, first, 47000, false);
            pressure_frame(&mut g, 20000, second, 47000, false);
            assert_eq!(pressure_frame(&mut g, 30000, third, 47000, false), expected);
            assert!(!g.draining());
        }
    }

    #[test]
    fn a_gap_neither_renews_the_next_price_nor_extends_the_queue() {
        let mut g = FpsGovernor::with_policy(360, &ContentPolicy::GAME);
        for (i, q) in [
            report(9000, true),
            report(19000, true),
            missed(29000),
            report(21000, true),
            report(22000, true),
            report(23000, true),
        ]
        .into_iter()
        .enumerate()
        {
            pressure_frame(
                &mut g,
                (u64::try_from(i).unwrap() + 1) * 10000,
                q,
                47000,
                false,
            );
        }
        assert_eq!(g.fps(), 240);
        assert!(!g.draining());
        for us in [70000, 80000, 90000] {
            pressure_frame(&mut g, us, report(us - 1, true), 47000, false);
        }
        assert_eq!(g.fps(), 144);
        assert!(g.draining());
    }

    #[test]
    fn pressure_steps_once_per_group_and_requires_new_receipts_to_recover() {
        let mut g = FpsGovernor::with_policy(360, &ContentPolicy::GAME);
        for (i, expected) in [360, 360, 240, 240, 240, 144].into_iter().enumerate() {
            let us = 10_000 * (1 + u64::try_from(i).unwrap());
            assert_eq!(
                pressure_frame(&mut g, us, report(us - 1, true), 25_000, false),
                expected
            );
        }
        // 付得起下一张也不能在队列仍满时升档。
        for us in [70_000, 1_600_000] {
            assert_eq!(
                pressure_frame(&mut g, us, report(us - 1, true), 4000, false),
                144
            );
        }
        let start = 1_700_000;
        let clear = report(start, false);
        for us in [start, start + UP_AFTER_US] {
            assert_eq!(
                pressure_frame(&mut g, us, clear, 4000, false),
                144,
                "旧回报不能续期"
            );
        }
        let next = start + UP_AFTER_US + 10_000;
        assert_eq!(
            pressure_frame(&mut g, next, report(next, false), 4000, false),
            240
        );
        let end = next + UP_AFTER_US;
        assert_eq!(
            pressure_frame(&mut g, end, report(end, false), 4000, false),
            360
        );
    }

    #[test]
    fn queue_discount_and_a_short_spike_are_not_sustained_overload() {
        let mut g = FpsGovernor::with_policy(360, &ContentPolicy::GAME);
        for us in [10_000, 20_000, 30_000] {
            assert_eq!(
                pressure_frame(&mut g, us, report(us, true), 19_999, false),
                360
            );
        }
        for (us, full) in [(40_000, true), (50_000, true), (60_000, false)] {
            assert_eq!(
                pressure_frame(&mut g, us, report(us, full), 25_000, false),
                360
            );
        }
    }

    #[test]
    fn path_change_discards_both_the_fast_counter_and_the_unfinished_job() {
        let mut g = FpsGovernor::with_policy(360, &ContentPolicy::GAME);
        for us in [10_000, 20_000, 30_000, 40_000, 50_000] {
            assert_eq!(
                pressure_frame(&mut g, us, report(us, false), 41_000, us == 30_000),
                360
            );
        }
        assert_eq!(
            pressure_frame(&mut g, 60_000, report(60_000, false), 41_000, false),
            240
        );
    }

    #[test]
    fn continuous_pressure_at_the_floor_can_still_reach_the_scale_timer() {
        let mut g = FpsGovernor::with_policy(5, &ContentPolicy::GAME);
        for us in (200_000..=3_000_000).step_by(200_000) {
            assert_eq!(
                pressure_frame(&mut g, us, report(us - 1, true), 450_000, false),
                5
            );
        }
        assert_eq!(g.overflowing_for(Time(3_001_000)), 2_400_000);
        pressure_frame(&mut g, 3_200_000, report(3_199_999, false), 4000, false);
        assert_eq!(g.overflowing_for(Time(3_201_000)), 0);
    }

    #[test]
    fn renewed_pressure_must_measure_the_new_cadence_before_the_next_drop() {
        let mut g = FpsGovernor::with_policy(360, &ContentPolicy::GAME);
        for us in [10_000, 20_000, 30_000] {
            pressure_frame(&mut g, us, report(us, true), 25_000, false);
        }
        assert_eq!(g.fps(), 240);
        // 前两帧沿用旧档反馈，第三帧只见到一份新档反馈。
        for (us, feedback) in [(40_000, 30_000), (50_000, 30_000), (60_000, 59_000)] {
            assert_eq!(
                pressure_frame(&mut g, us, report(feedback, true), 25_000, false),
                240
            );
        }
    }

    #[test]
    fn motion_price_splits_capture_ticks_inside_a_single_output_period() {
        let mut g = FpsGovernor::with_policy(144, &ContentPolicy::GAME);
        g.set_capture_clock(std::num::NonZeroU16::new(240).unwrap());
        for (at, size) in [(0, 24_000), (8_333, 22_000), (12_500, 18_000)] {
            publish_motion(&mut g, at, size, 17_000);
        }
        // 输出时钟均取整为一拍，采集时钟分得出两种运动幅度。
        assert_eq!(g.forecast(Time(16_667)), Some(18_000));
        assert_eq!(g.forecast(Time(20_833)), Some(22_000));
        assert_eq!(g.forecast(Time(25_000)), Some(21_334));
        publish_motion(&mut g, 25_000, 28_000, 17_000);
        // 未见过四个采集周期，先借两个输出周期的 28 KB，不能借两个采集周期的 22 KB。
        assert_eq!(g.forecast(Time(41_666)), Some(28_000));
        publish_motion(&mut g, 41_666, 32_000, 17_000);
        assert_eq!(g.forecast(Time(54_166)), Some(28_000));
        assert_eq!(g.forecast(Time(58_332)), Some(32_000));
        g.forget_motion();
        assert_eq!(g.forecast(Time(58_332)), None);
    }

    #[test]
    fn motion_supply_counts_each_source_wake_once_without_setting_a_second_limit() {
        let mut g = FpsGovernor::with_policy(360, &ContentPolicy::GAME);
        for t in [0, 8331, 16662, 24993] {
            publish_motion(&mut g, t, 15_000, 16_000);
            if t < 24993 {
                assert!(g.motion_supply(Time(t + 4100)).is_none());
            }
            // 第一次采集已到点，下一次才获准，无论查询几次都只收一次。
            g.capture_ready(Time(t + 5554), true);
            g.capture_ready(Time(t + 7000), true);
        }
        let witness = g.motion_supply(Time(30_000)).unwrap();
        assert_eq!(witness.cycles, 3);
        assert_eq!(witness.occupied_us, 12_300);
        assert_eq!(witness.next_source_us, 4_362);
        assert_eq!(witness.admission_us, 8_331);
        assert_eq!(witness.opportunity_fps(), 180);
        assert_eq!(witness.started_fps(), 120);
        assert_eq!(g.motion_supply(Time(30_000)), Some(witness));
        assert!(g.price().is_none());
        assert_eq!(g.fps(), 360);
        assert_eq!(g.motion_supply(Time(500_000)), None);
        g.forget_motion();
        assert_eq!(g.motion_supply(Time(31_000)), None);
    }

    #[test]
    fn motion_supply_does_not_invent_a_capture_between_publications() {
        let mut g = FpsGovernor::with_policy(240, &ContentPolicy::GAME);
        for t in [0, 8000, 16000, 24000] {
            publish_motion(&mut g, t, 15_000, 16_000);
        }
        assert_eq!(g.motion_supply(Time(30_000)), None);
        for t in [32000, 40000, 48000] {
            g.capture_ready(Time(t), true);
            publish_motion(&mut g, t, 15_000, 16_000);
        }
        assert_eq!(
            g.motion_supply(Time(54_000)).unwrap().opportunity_fps(),
            125
        );
        g.capture_ready(Time(55_000), false);
        assert_eq!(g.motion_supply(Time(56_000)), None);
    }

    #[test]
    fn motion_cost_belongs_to_the_end_of_the_interval_including_paid_frames() {
        // 第 61 帧还在支付上一档 QP 的静止区。第 62 帧才有相同条件的起点。
        let mut g = FpsGovernor::with_policy(360, &ContentPolicy::GAME);
        for (at, size) in [
            (699804, 233368),
            (741459, 30501),
            (752567, 30619),
            (766452, 26552),
        ] {
            g.capture_ready(Time(at), true);
            publish_motion(&mut g, at, size, 32_000);
        }
        let supply = g.motion_supply(Time(772006)).unwrap();
        assert_eq!(supply.payload_bytes, 87_672);
        assert_eq!(supply.affordable_fps(16_790_400), Some(71));
        assert_eq!(supply.affordable_fps(0), None);
        assert_eq!(supply.affordable_fps(1), Some(0));
        assert_eq!(MotionSupply::default().affordable_fps(100), None);
        assert_eq!(supply.affordable_fps(87_672 * 8), Some(3));
        assert_eq!(supply.affordable_fps(87_672 * 8 - 1), Some(2));
        for (at, size) in [
            (772006, 21990),
            (783114, 27966),
            (791445, 25219),
            (802553, 28582),
        ] {
            g.capture_ready(Time(at), true);
            publish_motion(&mut g, at, size, 24_000);
        }
        let all = g.motion_supply(Time(813661)).unwrap();
        assert_eq!((all.cycles, all.payload_bytes), (7, 191_429));
        assert_eq!(all.affordable_fps(16_790_400), Some(76));
        assert_eq!(g.price().unwrap().affordable_fps, 77);
        assert_eq!(g.fps(), 360);
    }

    #[test]
    fn forecast_distinguishes_capture_intervals_without_spending_the_quote() {
        let mut g = FpsGovernor::with_policy(360, &ContentPolicy::GAME);
        publish_motion(&mut g, 0, 26_000, 16_000);
        publish_motion(&mut g, 5554, 22_000, 16_000);
        assert_eq!(g.forecast(Time(13885)), None);
        publish_motion(&mut g, 13885, 25_000, 16_000);
        let price = g.price().unwrap();
        assert_eq!(price.bytes, 73_000);
        assert_eq!(g.forecast(Time(19439)), Some(22_000));
        assert_eq!(g.forecast(Time(22216)), Some(25_000));
        assert_eq!(g.forecast(Time(24993)), Some(24_334));
        assert_eq!(g.forecast(Time(19439)), Some(22_000));
        assert_eq!(g.price(), Some(price));
        publish_motion(&mut g, 19439, 23_001, 16_000);
        assert_eq!(g.forecast(Time(24993)), Some(22_251));
        assert_eq!(g.forecast(Time(519439)), None);
    }

    #[test]
    fn supply_snapshot_keeps_both_limits_and_does_not_consume_events() {
        let mut g = FpsGovernor::new(360);
        // 两次过载后 CPU 在 60 档；之后的预算降档以当时有效值为起点。
        for i in 0..=510 {
            g.on_frame(Time(i * 10_000), 9_000, false, 100, 100, Some(30));
        }
        assert_eq!(
            g.limits(),
            FpsLimits {
                cpu_fps: 60,
                fit_fps: 360
            }
        );
        for i in 511..=513 {
            g.on_frame(Time(i * 10_000), 9_000, false, 201, 100, Some(37));
        }
        let before = g.clone();
        assert_eq!(
            g.limits(),
            FpsLimits {
                cpu_fps: 60,
                fit_fps: 30
            }
        );
        assert_eq!(g, before);
        assert!(g.take_change().is_some());
    }

    /// 画质 → 帧率（#71 第 2 步，`P-fps-bitrate.md` 第 10 节）：帧超过预算 2 倍，但 QP 还没到头，先让画质，
    /// 帧率不降、也不算进降分辨率的计时；QP 到了头还装不进，才降帧率。不知道 QP（硬件编码器）照旧按大小判断。
    #[test]
    fn frames_over_budget_lower_the_quality_before_the_frame_rate() {
        let mut g = FpsGovernor::new(30);
        let mut t = Time::ZERO;
        // QP 30，画质还有余地：连着 10 帧超过预算 10 倍，帧率不动
        for _ in 0..10 {
            t = t.plus(100_000);
            g.on_frame(t, 1_000, false, 10_000, 1_000, Some(30));
        }
        assert_eq!(g.fps(), 30, "画质还有余地，不让帧率");
        assert_eq!(g.take_change(), None);
        // QP 到头：连着 3 帧装不进，降一档
        for _ in 0..DOWN_AFTER {
            t = t.plus(100_000);
            g.on_frame(t, 1_000, false, 10_000, 1_000, Some(QP_QUALITY_SPENT));
        }
        assert!(g.fps() < 30);
        assert!(g.take_change().unwrap().contains("内容装不进预算"));
        // 中间夹一帧 QP 没到头的：重新数（不是连着 3 帧画质让到头还装不进）
        let fps = g.fps();
        for qp in [
            QP_QUALITY_SPENT,
            QP_QUALITY_SPENT,
            30,
            QP_QUALITY_SPENT,
            QP_QUALITY_SPENT,
        ] {
            t = t.plus(100_000);
            g.on_frame(t, 1_000, false, 10_000, 1_000, Some(qp));
        }
        assert_eq!(g.fps(), fps);
        // 画质有余地的超大帧也不算“装得下”：不会因此升档
        let mut h = FpsGovernor::new(30);
        let mut u = Time::ZERO;
        for _ in 0..DOWN_AFTER {
            u = u.plus(100_000);
            h.on_frame(u, 1_000, false, 10_000, 1_000, None);
        }
        let low = h.fps();
        assert!(low < 30);
        for _ in 0..40 {
            u = u.plus(100_000);
            h.on_frame(u, 1_000, false, 10_000, 1_000, Some(20));
        }
        assert_eq!(h.fps(), low, "画质在让的时候不升帧率");
    }

    /// 帧率到底以后，画质还有余地的超大帧不算进“降分辨率”的计时（降分辨率是最后手段，画质要先让到头）。
    #[test]
    fn the_resolution_timer_waits_until_the_quality_is_spent() {
        let mut g = FpsGovernor::new(30);
        let mut t = Time::ZERO;
        while !g.at_floor() {
            t = t.plus(100_000);
            g.on_frame(t, 1_000, false, 10_000, 1_000, None);
        }
        t = t.plus(200_000);
        g.on_frame(t, 1_000, false, 10_000, 1_000, Some(QP_QUALITY_SPENT));
        t = t.plus(1_000_000);
        g.on_frame(t, 1_000, false, 10_000, 1_000, Some(QP_QUALITY_SPENT + 3));
        assert!(g.overflowing_for(t) > 0);
        t = t.plus(100_000);
        g.on_frame(t, 1_000, false, 10_000, 1_000, Some(25));
        assert_eq!(g.overflowing_for(t), 0, "画质还有余地：不算");
    }

    #[test]
    fn overflow_at_the_floor_is_timed_for_the_resolution_decision() {
        let mut g = FpsGovernor::new(30);
        let mut t = Time::ZERO;
        // 一直装不进：一档档降到最低（5 帧），降到底之前不计时
        while !g.at_floor() {
            assert_eq!(g.overflowing_for(t), 0);
            t = t.plus(100_000);
            g.on_frame(t, 1_000, false, 10_000, 1_000, None);
        }
        assert_eq!(g.fps(), 5);
        t = t.plus(200_000);
        g.on_frame(t, 1_000, false, 10_000, 1_000, None);
        let since = t;
        t = t.plus(1_000_000);
        g.on_frame(t, 1_000, false, 10_000, 1_000, None);
        assert_eq!(g.overflowing_for(t), t.since(since));
        // 有一帧装得下：重新计时
        g.on_frame(t.plus(200_000), 1_000, false, 500, 1_000, None);
        assert_eq!(g.overflowing_for(t.plus(300_000)), 0);
        g.on_frame(t.plus(400_000), 1_000, false, 10_000, 1_000, None);
        assert!(g.overflowing_for(t.plus(500_000)) > 0);
        g.reset_overflow();
        assert_eq!(g.overflowing_for(t.plus(500_000)), 0);
    }

    /// 回归（2026-11-27 Windows 局域网日志，`P-fps-bitrate.md` W2）：软件编码一帧 18 ms，但读回显卡画面要等锁 200 ms，
    /// 每秒 4.5 帧。整个任务的时间算进去是“编码占用 98%”，帧率 60 → 30 → 20；只算 CPU 在忙的时间是 8%，不该降。
    #[test]
    fn waiting_for_the_gpu_is_not_cpu_overuse() {
        use crate::video::EncodeTiming;
        let timing = EncodeTiming {
            wait_us: 200_000,
            ..EncodeTiming::default()
        };
        let took = 218_000u64;
        assert_eq!(timing.busy_us(took), 18_000);
        assert_eq!(EncodeTiming::default().busy_us(took), took);
        assert_eq!(timing.busy_us(1_000), 0, "等待比总时间长（计时误差）不下溢");
        let run = |encode_us: u64| {
            let mut g = FpsGovernor::new(60);
            let mut t = Time::ZERO;
            for _ in 0..90 {
                g.on_start(t);
                t = t.plus(222_000);
                g.on_frame(t, encode_us, false, 1_000, 10_000, None);
            }
            (g.fps(), g.take_change())
        };
        let (fps, why) = run(took);
        assert!(fps < 60 && why.is_some_and(|w| w.contains("CPU 跟不上")));
        assert_eq!(run(timing.busy_us(took)), (60, None));
    }

    #[test]
    fn an_early_wake_gets_one_full_slot_without_spending_the_jitter_margin() {
        let mut g = FpsGovernor::new(10);
        assert_eq!(g.retry_at(Time::ZERO), None);
        g.on_start(Time(1_020_000));
        g.on_frame(Time(1_022_000), 2_000, false, 100, 1_000, None);
        // 新画面与普通节拍都早到，不能每次都把下一次唤醒往后推。
        for at in [1_060_000, 1_100_000, 1_109_999] {
            assert_eq!(g.retry_at(Time(at)), Some(Time(1_120_000)));
        }
        // 外部机会若已经可用，不能再预约一次，也不能按 90% 周期主动提速。
        for at in [1_110_000, 1_120_000, 1_200_000] {
            assert!(g.due(Time(at)));
            assert_eq!(g.retry_at(Time(at)), None);
        }
    }

    #[test]
    fn frame_interval_counts_from_when_the_frame_started() {
        // 30 帧（33 ms 一拍），编一帧 15 ms：下一拍离开始 33 ms、离编完只有 18 ms，照样该编
        let mut g = FpsGovernor::new(30);
        g.on_start(Time::ZERO);
        g.on_frame(Time(15_000), 15_000, false, 100, 1000, None);
        assert!(g.due(Time(33_000)));
        assert!(!g.due(Time(20_000)));
    }

    #[test]
    fn slows_down_when_the_cpu_cannot_keep_up_and_recovers() {
        let mut g = FpsGovernor::new(60);
        assert_eq!(g.fps(), 60);
        assert!(g.due(Time::ZERO));
        let mut t = Time::ZERO;
        // 一个慢帧（关键帧、新开编码器）不降档：CPU 按 5 秒平均判断
        g.on_start(t);
        g.on_frame(t, 50_000, false, 100, 1000, None);
        assert_eq!(g.fps(), 60);
        // 每帧编 20 ms，60 帧的间隔只有 16.7 ms（占用 120%）：两次检查都过载 → 降到 30，说明是 CPU
        while g.fps() == 60 {
            t = t.plus(16_667);
            g.on_start(t);
            g.on_frame(t, 20_000, false, 100, 1000, None);
            assert!(t.micros() < 6_000_000, "5 秒左右就该降");
        }
        assert_eq!(g.fps(), 30);
        let why = g.take_change().unwrap();
        assert!(why.contains("帧率 60 → 30：CPU 跟不上"), "{why}");
        assert!(g.take_change().is_none(), "取走后清空");
        assert!(!g.due(t.plus(10_000)), "30 帧：33 ms 一帧");
        assert!(g.due(t.plus(31_000)));
        // 硬件编码是流水线的：同样的占用不算过载
        let mut hw = FpsGovernor::new(60);
        let mut h = Time::ZERO;
        for _ in 0..800 {
            h = h.plus(16_667);
            hw.on_frame(h, 20_000, true, 100, 1000, None);
        }
        assert_eq!(hw.fps(), 60);
        // 之后很轻松：等够升档等待（10 秒起）再一档档升回 60，不超过上限
        for _ in 0..3000 {
            t = t.plus(33_000);
            g.on_start(t);
            g.on_frame(t, 1_000, false, 100, 1000, None);
        }
        assert_eq!(g.fps(), 60);
        assert!(g.take_change().unwrap().contains("CPU 轻松了"));
    }

    #[test]
    fn recovers_by_time_even_when_frames_are_rare() {
        // 用户日志：降到 5 帧后画面大多静止、每秒只有几帧，按帧数要几分钟才升回来
        let mut g = FpsGovernor::new(60);
        let mut t = Time::ZERO;
        for _ in 0..30 {
            t = t.plus(100_000);
            g.on_frame(t, 0, false, 50_000, 10_000, None);
        }
        assert_eq!(g.fps(), 5);
        // 之后每秒只有 3 帧，都很轻松：每 1.5 秒升一档，10 秒内回到 60
        let start = t;
        while g.fps() < 60 {
            t = t.plus(333_000);
            g.on_frame(t, 1_000, false, 100, 10_000, None);
            assert!(t.since(start) < 12_000_000, "{} 帧", g.fps());
        }
    }

    #[test]
    fn zero_is_not_a_frame_rate_in_a_custom_policy() {
        let policy = ContentPolicy {
            fps_steps: &[240, 144, 0],
            ..ContentPolicy::OFFICE
        };
        let mut g = FpsGovernor::with_policy(240, &policy);
        for _ in 0..6 {
            g.on_frame(Time::ZERO, 0, false, 99, 10, None);
        }
        assert_eq!(g.fps(), 144);
        assert_eq!(policy.min_fps(), g.fps());
        assert!(g.due(Time(6_944)));
    }

    #[test]
    fn slows_down_when_frames_do_not_fit_the_budget() {
        let mut g = FpsGovernor::new(30);
        let mut t = Time::ZERO;
        for _ in 0..30 {
            t = t.plus(100_000);
            g.on_frame(t, 0, false, 50_000, 10_000, None);
        }
        assert_eq!(g.fps(), 5, "一直装不进：降到最低一档");
        assert!(g.take_change().unwrap().contains("内容装不进预算"));
        // 偶尔超一点、又不算轻松：不升也不降
        for _ in 0..100 {
            t = t.plus(200_000);
            g.on_frame(t, 0, false, 15_000, 10_000, None);
        }
        assert_eq!(g.fps(), 5);
        // 上限不在档位里（例如 24）：从 24 开始，降到 20，升回 24
        let mut odd = FpsGovernor::new(24);
        for _ in 0..3 {
            odd.on_frame(Time::ZERO, 0, false, 99, 10, None);
        }
        assert_eq!(odd.fps(), 20);
        odd.on_frame(Time::ZERO, 0, false, 1, 10, None);
        odd.on_frame(Time::ZERO.plus(UP_AFTER_US), 0, false, 1, 10, None);
        assert_eq!(odd.fps(), 24);
        // 档位来自内容策略：例如高帧率的档位表，144 帧装不进时降到 120，而不是办公的档位
        let fast = ContentPolicy {
            fps_steps: &[144, 120, 60],
            ..ContentPolicy::OFFICE
        };
        let mut game = FpsGovernor::with_policy(144, &fast);
        for _ in 0..3 {
            game.on_frame(Time::ZERO, 0, false, 99, 10, None);
        }
        assert_eq!(game.fps(), 120);
        // 预算为 0（不知道）时不算超
        let mut zero = FpsGovernor::new(30);
        for _ in 0..10 {
            zero.on_frame(Time::ZERO, 0, false, 99, 0, None);
        }
        assert_eq!(zero.fps(), 30);
    }

    #[test]
    fn a_startup_key_does_not_price_sustained_game_motion() {
        let mut g = FpsGovernor::with_policy(360, &ContentPolicy::GAME);
        for (at, size, budget, key) in [
            (5_257, 10_177, 194, true),
            (49_047, 4009, 1312, false),
            (67_867, 3107, 1348, false),
        ] {
            g.on_publication(
                Time(at),
                FrameCost {
                    encode_us: 7_000,
                    hardware: false,
                    size,
                    budget,
                    qp: Some(51),
                    qp_cap: None,
                    key,
                },
            );
        }
        assert_eq!(g.fps(), 360, "起步时只有两帧增量超额");
    }

    #[test]
    fn detail_exchanges_cadence_earlier_without_overriding_the_encoder() {
        let mut design = FpsGovernor::with_policy(60, &ContentPolicy::DESIGN);
        let mut office = FpsGovernor::new(60);
        for t in 0..3 {
            for g in [&mut design, &mut office] {
                g.on_frame(
                    Time(t * 16_667),
                    1000,
                    false,
                    101,
                    100,
                    Some(QP_QUALITY_SPENT),
                );
            }
        }
        assert_eq!((design.fps(), office.fps()), (30, 60));
    }

    #[test]
    fn unpipelined_service_and_cadence_are_distinct_limits() {
        let at_360 = |policy| {
            let mut g = FpsGovernor::with_policy(360, &policy);
            for i in 0..=650 {
                g.on_frame(Time(i * 8_000), 7_000, false, 100, 1000, Some(30));
            }
            g.limits()
        };
        assert_eq!(
            at_360(ContentPolicy::GAME),
            FpsLimits {
                cpu_fps: 121,
                fit_fps: 360
            }
        );
        assert_eq!(
            at_360(ContentPolicy::VIDEO),
            FpsLimits {
                cpu_fps: 120,
                fit_fps: 360
            }
        );
        assert_eq!(
            at_360(ContentPolicy::OFFICE),
            FpsLimits {
                cpu_fps: 60,
                fit_fps: 360
            }
        );
    }

    #[test]
    fn film_rate_stays_on_source_ticks_during_fit_and_recovery() {
        let mut g = FpsGovernor::with_policy(360, &ContentPolicy::VIDEO);
        for rate in [180, 120, 60] {
            for _ in 0..DOWN_AFTER {
                g.on_frame(Time::ZERO, 100, false, 301, 100, None);
            }
            assert_eq!(g.fps(), rate);
        }
        for (i, rate) in [60, 120, 180, 360].into_iter().enumerate() {
            g.on_frame(Time(i as u64 * UP_AFTER_US), 100, false, 100, 100, None);
            assert_eq!(g.fps(), rate);
        }
    }

    #[test]
    fn same_publication_charges_one_drop_when_both_limits_change() {
        let mut g = FpsGovernor::with_policy(360, &ContentPolicy::GAME);
        for i in 0..=510 {
            let bytes = if i >= 508 { 201 } else { 100 };
            g.on_frame(Time(i * 10_000), 9_000, false, bytes, 100, Some(37));
        }
        assert_eq!(
            g.limits(),
            FpsLimits {
                cpu_fps: 94,
                fit_fps: 240
            }
        );
        assert_eq!(g.fps(), 94);
    }

    #[test]
    fn respect_selected_detail_ceiling_and_require_evidence_for_recovery() {
        let p = ContentPolicy {
            max_qp: 30,
            ..ContentPolicy::DESIGN
        };
        let mut g = FpsGovernor::with_policy(60, &p);
        for i in 0..6 {
            let qp = if i < 3 { 29 } else { 30 };
            g.on_frame(Time(i * 10000), 100, false, 101, 100, Some(qp));
        }
        assert_eq!(g.fps(), 30);
        for i in 1..=3 {
            g.on_frame(Time(i * UP_AFTER_US), 100, false, 0, 0, Some(30));
        }
        assert_eq!(g.fps(), 30);
    }

    #[test]
    fn cpu_recovery_only_pays_backoff_after_an_effective_ramp() {
        let mut g = FpsGovernor::new(30);
        // 首次检查只有 10% 占用，帧率原本已到 30。随后两轮过载之间有一次实际升档。
        let mut changes = Vec::new();
        for t in (0..=35_250_000).step_by(50_000) {
            let start = Time(t);
            assert!(g.due(start));
            let busy = match t {
                150_000..=10_150_000 | 15_300_000..=25_250_000 => 45_000,
                _ => 5_000,
            };
            let before = g.fps();
            g.on_start(start);
            let after = g.on_frame(start.plus(busy), busy, false, 100, 3_000, Some(24));
            if after != before {
                changes.push((t, after));
            }
            assert_eq!(g.limits().fit_fps, 30);
            if t == 15_250_000 {
                assert!(g.due(Time(15_283_333)));
            }
        }
        // 首次低负载即可恢复。真正升档后又过载，则仍要等足 20 秒才能再升。
        assert_eq!(
            changes,
            [
                (10_100_000, 20),
                (15_150_000, 30),
                (25_150_000, 20),
                (35_200_000, 30)
            ]
        );
    }

    #[test]
    fn missing_cost_or_a_hardware_pipeline_cannot_quote_software_supply() {
        let mut cpu = CpuOveruse::new();
        assert_eq!(cpu.software_fps(), None);
        cpu.on_frame(Time::ZERO, 1_000, false);
        cpu.on_frame(Time(50_000), 5_000, false);
        assert_eq!(cpu.software_fps(), Some(170));
        cpu.on_frame(Time(100_000), 0, false);
        assert_eq!(cpu.software_fps(), None);
        cpu.check(Time(100_000));
        cpu.on_frame(Time(200_000), 7_000, true);
        assert_eq!(cpu.software_fps(), None);
        cpu.on_frame(Time(300_000), 7_000, false);
        assert_eq!(cpu.software_fps(), None);
        cpu.check(Time(5_100_000));
        cpu.on_frame(Time(5_200_000), 10_000, false);
        assert_eq!(cpu.software_fps(), Some(85));
    }

    #[test]
    fn game_phase_requires_a_faster_source_even_on_late_wakes() {
        // 源时钟和目标相同时，偶尔两次晚唤醒不能给下一次提前采集的额度。
        let mut g = FpsGovernor::with_policy(144, &ContentPolicy::GAME);
        g.set_capture_clock(std::num::NonZeroU16::new(144).unwrap());
        for at in [0, 8_333, 16_666] {
            g.on_start(Time(at));
            g.on_frame(Time(at + 100), 100, false, 100, 100, Some(30));
        }
        assert!(!g.due(Time(20_833)));
        assert!(g.due(Time(23_610)));
    }

    #[test]
    fn game_phase_requires_both_encoder_and_byte_headroom() {
        // 源 240、请求 144。前两次整拍各多等 1.389 ms，第三次可早一拍。
        for (occupied, bytes, budget, has_credit) in [
            (6_944, 100, 100, true),
            (6_945, 100, 100, false),
            (1_000, 101, 100, false),
            (1_000, 100, 0, false),
        ] {
            let mut g = FpsGovernor::with_policy(144, &ContentPolicy::GAME);
            g.set_capture_clock(std::num::NonZeroU16::new(240).unwrap());
            for (start, busy, size, share) in [
                (0, 100, 100, 100),
                (8_333, occupied, bytes, budget),
                (16_666, 100, 100, 100),
            ] {
                let start = Time(start);
                assert!(g.due(start));
                g.on_start(start);
                g.on_frame(start.plus(busy), 100, false, size, share, Some(30));
            }
            assert_eq!(g.fps(), 144);
            assert_eq!(
                g.due(Time(20_833)),
                has_credit,
                "occupied={occupied} bytes={bytes} budget={budget}"
            );
            assert!(g.due(Time(25_000)));
        }
    }

    #[test]
    fn game_keeps_fractional_ticks_without_banking_silence() {
        for (source, rate) in [(144, 121), (360, 240), (360, 144), (240, 144), (144, 60)] {
            let mut g = FpsGovernor::with_policy(source, &ContentPolicy::GAME);
            g.fit_fps = rate;
            let mut accepted = 0;
            for i in 0..source {
                let at = Time(u64::from(i) * 1_000_000 / u64::from(source));
                let first = g.due(at);
                assert_eq!(g.due(at), first);
                if first {
                    g.on_frame(at, 100, false, 100, 100, Some(30));
                    assert!(!g.due(at));
                    accepted += 1;
                }
            }
            assert_eq!(accepted, rate, "source={source}");
            // 暂停后第一帧不能把积存的额度带给第二帧。
            let idle = Time(1_250_000);
            assert_eq!(g.fps(), rate);
            g.on_frame(idle, 100, false, 100, 100, Some(30));
            assert!(!g.due(idle.plus(1_000_000 / u64::from(source))));
            assert!(g.due(idle.plus(1_000_000 / u64::from(rate))));
        }
    }

    #[test]
    fn changing_limits_discards_the_old_phase_and_never_advances_a_movie_tick() {
        let mut game = FpsGovernor::with_policy(360, &ContentPolicy::GAME);
        game.fit_fps = 240;
        for i in 0..3 {
            game.on_frame(Time(i * 5_555), 100, false, 250, 100, None);
        }
        assert_eq!(game.fps(), 144);
        assert!(!game.due(Time(16_666)));
        assert!(game.due(Time(18_055)));
        let mut film = FpsGovernor::with_policy(360, &ContentPolicy::VIDEO);
        film.fit_fps = 30;
        film.on_frame(Time::ZERO, 100, false, 100, 100, None);
        assert!(!film.due(Time(11 * 1_000_000 / 360)));
        assert!(film.due(Time(12 * 1_000_000 / 360)));
    }

    #[test]
    fn integer_periods_have_an_exact_edge_and_one_source_tick_expires() {
        let mut legacy = FpsGovernor::new(100);
        legacy.on_frame(Time::ZERO, 1, false, 1, 1, None);
        assert!(!legacy.due(Time(8999)));
        assert!(legacy.due(Time(9000)));

        for (policy, source, start, wait) in [
            (ContentPolicy::GAME, 100, 10_001, 10_000),
            (ContentPolicy::VIDEO, 200, 10_001, 10_000),
            (ContentPolicy::GAME, 200, 14_999, 5_001),
            (ContentPolicy::GAME, 200, 15_000, 10_000),
        ] {
            let mut g = FpsGovernor::with_policy(source, &policy);
            g.fit_fps = 100;
            g.on_frame(Time::ZERO, 1, false, 1, 1, None);
            g.on_frame(Time(start), 1, false, 1, 1, None);
            assert!(!g.due(Time(start + wait - 1)));
            assert!(g.due(Time(start + wait)));
        }
    }
}
