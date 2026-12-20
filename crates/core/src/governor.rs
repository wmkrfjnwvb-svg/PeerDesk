//! 帧率调节（适配处理器里管帧率的部分）：画质崩之前先降帧率。
//!
//! 调研里定的降级顺序是“画质 → 帧率 → 分辨率”。画质由码率控制连续地调；但有两种情况光调画质不够，
//! 两个信号各自给一个帧率上限，实际帧率取小的那个，换档的说明写明是哪个信号（照 WebRTC 把 CPU 和画质分开：
//! `OveruseFrameDetector`、`QualityScaler`）：
//! - **CPU 跟不上**（[`crate::cpu`]）：5 秒平均的编码占用连续两次 ≥ 85% 降一档，< 42% 且等够了升一档。
//!   不按单帧判断：一个关键帧、一次新开编码器慢一点，不该让帧率掉档。
//! - **内容装不进预算**：编出来的帧连续 3 帧超过预算 2 倍降一档（反应要快：带宽突发），
//!   连续 1.5 秒都装得下升一档。帧率到底了还一直装不进，由发送端降分辨率（最后手段）。
//!
//! 不做 IO，时间由调用方传入。

use crate::cpu::{CpuOveruse, Verdict};
use crate::policy::ContentPolicy;
use crate::time::Time;

/// 连续多少帧装不进才降一档。
pub(crate) const DOWN_AFTER: u32 = 3;

/// Hardware slice QP is evidence about the output bitstream, not a promise that the
/// encoder obeyed this job's requested quantizer. Keep these paths separate.
#[derive(Debug, Clone, Copy)]
pub enum OutputQuality {
    Encoder(Option<u8>),
    OfficeSlice(u8),
    /// 两端服务都有近期实测，链路最近能排空。是否能宽限一帧仍由原判据决定。
    OfficeMeasured {
        qp: u8,
        grace: bool,
    },
}
const OFFICE_STEP: u32 = 25;
pub(crate) const OFFICE_PERIOD_US: u64 = 1_000_000 / 30;

/// 连续装得下多久（微秒）才升一档。按时间而不是帧数：远程桌面多数时候画面不动、每秒只有几帧，
/// 按帧数（原来 45 帧）要十几秒才升一档，降到 5 帧后几分钟都升不回来。
pub(crate) const UP_AFTER_US: u64 = 1_500_000;
/// 编出来的帧超过预算这么多倍算装不进。
const OVER_BUDGET_TIMES: usize = 2;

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

/// 帧率调节器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FpsGovernor {
    max_fps: u32,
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
    last_frame: Option<Time>,
    /// 本次任务采用的服务周期下限和上一次承诺的绝对时刻。没有独立的慢端或 25 档时钟。
    service_us: u64,
    phase: Option<(u64, Time)>,
    /// 只在重建相位时用源时刻。CPU 计费和最小开编间隔仍按实际起点。
    source_at: Option<Time>,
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
            steps: policy.fps_steps,
            fit_fps: max_fps,
            cpu_fps: max_fps,
            cpu: CpuOveruse::new(),
            strained: 0,
            calm_since: None,
            last_frame: None,
            service_us: 0,
            phase: None,
            source_at: None,
            frame_start: None,
            overflow_since: None,
            change: None,
        }
    }

    /// 当前帧率：两个信号允许的帧率取小的。
    #[must_use]
    pub fn fps(&self) -> u32 {
        self.fit_fps.min(self.cpu_fps)
    }

    /// 若再一次超支就会触发常规降档，先让现有码控收敛，不追加本帧的画质额度。
    /// 额外一帧宽限不能当成新的码率预算。
    pub(crate) const fn can_spend_headroom(&self) -> bool {
        self.strained.saturating_add(1) < DOWN_AFTER
    }

    /// 只读诊断，不触发占用检查，也不取走换档事件。
    #[must_use]
    pub const fn limits(&self) -> FpsLimits {
        FpsLimits {
            cpu_fps: self.cpu_fps,
            fit_fps: self.fit_fps,
        }
    }

    pub(crate) fn period_us(&self, service_us: u64) -> u64 {
        (1_000_000 / u64::from(self.fps())).max(service_us).max(1)
    }

    /// (最早接受采集事件的时间，未收到事件时的唤醒时间)。时钟只随实际输出前进。
    #[must_use]
    pub fn window(&self, last: Option<Time>, service_us: u64) -> (Time, Time) {
        let Some(start) = last else {
            return (Time::ZERO, Time::ZERO);
        };
        let period = self.period_us(service_us);
        let target = self
            .phase
            .filter(|(p, _)| *p == period && self.last_frame == last)
            .map_or_else(|| start.plus(period), |(_, t)| t);
        let tolerance = if service_us > 0 {
            period / 10
        } else {
            period.div_ceil(10)
        };
        // 60Hz 采集的 25 档可以使用两拍或三拍。设备限制不能靠相位补偿绕开。
        let floor = if self.measured_step() && service_us <= OFFICE_PERIOD_US {
            30_000
        } else {
            period.saturating_sub(tolerance)
        };
        let target = target.max(start.plus(floor));
        // 慢端的服务周期来自实测。反复提前接受采集，随后又因队列变化重置相位，
        // 会让发送持续跑在解码前面。保留绝对时钟吸收偶发的晚唤醒。
        let open = if service_us > OFFICE_PERIOD_US && service_us == period {
            target
        } else {
            Time(target.micros().saturating_sub(tolerance)).max(start.plus(floor))
        };
        (open, target)
    }

    fn measured_step(&self) -> bool {
        self.fps() == OFFICE_STEP && self.max_fps == 60 && !self.steps.contains(&OFFICE_STEP)
    }

    #[must_use]
    pub fn due(&self, now: Time) -> bool {
        now >= self.window(self.last_frame, 0).0
    }

    pub const fn on_start(&mut self, now: Time) {
        self.on_start_with_service(now, 0);
    }

    /// 开编时冻结本帧的设备及运动周期约束。
    pub const fn on_start_with_service(&mut self, now: Time, service_us: u64) {
        self.frame_start = Some(now);
        self.service_us = service_us;
        self.source_at = None;
    }

    pub(crate) fn on_capture_start(&mut self, now: Time, service_us: u64, latest: Option<Time>) {
        self.on_start_with_service(now, service_us);
        self.source_at = latest.filter(|&at| {
            service_us == OFFICE_PERIOD_US && at <= now && now.since(at) < OFFICE_PERIOD_US
        });
    }

    /// 只在同档连续工作时保留相位。长停顿或换档以实际开编为原点，不补欠帧。
    fn advance(&mut self, start: Time, previous: Option<Time>) {
        let source = self.source_at.take();
        if self.service_us == 0 && !self.measured_step() {
            self.phase = None;
            return;
        }
        let period = self.period_us(self.service_us);
        // 网络阻塞解除后，以本次编入的最新变化重建相位。否则一次 14 ms 的
        // 晚开编会永久落后 14 ms。window 仍按真实起点强制最短间隔。
        let origin = source
            .filter(|_| period == OFFICE_PERIOD_US)
            .unwrap_or(start);
        let base = self
            .phase
            .filter(|(p, t)| {
                *p == period
                    && previous.is_some_and(|last| start.since(last) < period + period / 2)
                    && t.micros().abs_diff(start.micros()) < period / 2
            })
            .map_or(origin, |(_, t)| t);
        self.phase = Some((period, base.plus(period)));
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
        self.on_output(
            now,
            encode_us,
            hardware,
            size,
            budget,
            OutputQuality::Encoder(qp),
        )
    }

    pub fn on_output(
        &mut self,
        now: Time,
        encode_us: u64,
        hardware: bool,
        size: usize,
        budget: usize,
        quality: OutputQuality,
    ) -> u32 {
        let start = self.frame_start.take().unwrap_or(now);
        let previous = self.last_frame.replace(start);
        self.on_cpu(now, start, encode_us, hardware);
        self.on_fit(now, size, budget, quality);
        self.advance(start, previous);
        self.fps()
    }

    /// 首屏、重建参考和静态补清是独立的一次工作。只累计真实设备占用，不用静态输出判断运动档位。
    pub fn on_non_motion(&mut self, now: Time, encode_us: u64, hardware: bool) {
        let start = self.frame_start.take().unwrap_or(now);
        let previous = self.last_frame.replace(start);
        self.on_cpu(now, start, encode_us, hardware);
        self.interrupt_load();
        self.advance(start, previous);
    }

    /// 真实停手或历史证据中断。保留已选档位，丢弃不连续的升降档样本。
    pub fn interrupt_load(&mut self) {
        self.strained = 0;
        self.calm_since = None;
        self.overflow_since = None;
    }

    /// CPU 信号：5 秒检查一次（见 [`crate::cpu`]）。
    fn on_cpu(&mut self, now: Time, start: Time, encode_us: u64, hardware: bool) {
        self.cpu.on_frame(start, encode_us, hardware);
        let from = self.fps();
        match self.cpu.check(now) {
            Some(Verdict::Overuse(usage)) => {
                self.cpu_fps = self.step_from(self.motion_limit(from), false);
                if self.fps() != from {
                    self.change = Some(format!(
                        "帧率 {from} → {}：CPU 跟不上（最近 5 秒编码占用 {usage}%）",
                        self.fps()
                    ));
                }
            }
            Some(Verdict::Underuse(usage)) if self.cpu_fps < self.max_fps => {
                self.cpu_fps = self.motion_limit(self.step_from(self.cpu_fps, true));
                if self.fps() != from {
                    self.change = Some(format!(
                        "帧率 {from} → {}：CPU 轻松了（最近 5 秒编码占用 {usage}%）",
                        self.fps()
                    ));
                }
            }
            Some(Verdict::Underuse(_)) | None => {}
        }
    }

    /// “装不进预算”信号：反应快（帧级），装得下一阵子再升。
    fn on_fit(&mut self, now: Time, size: usize, budget: usize, quality: OutputQuality) {
        let too_big = budget > 0 && size > budget.saturating_mul(OVER_BUDGET_TIMES);
        // 画质还有余地（QP 没到头）时，装不进先由画质让：不算进降帧率（也不算进降分辨率），但也不算“装得下”
        let quality_spent =
            !matches!(quality, OutputQuality::Encoder(Some(q)) if q < QP_QUALITY_SPENT);
        if too_big && !quality_spent {
            self.strained = 0;
            self.calm_since = None;
            self.overflow_since = None;
            return;
        }
        let over = too_big;
        // 帧率到底了还装不进：记下从什么时候开始的（发送端据此决定是否降分辨率）
        if over && self.at_floor() {
            self.overflow_since.get_or_insert(now);
        } else if !over {
            self.overflow_since = None;
        }
        let from = self.fps();
        if over {
            self.calm_since = None;
            self.strained = self.strained.saturating_add(1);
            // One frame of grace for a measured hardware burst. Do not clear the
            // consecutive overrun count or delay protection at lower frame rates.
            let grace = from >= 20
                && !self.at_floor()
                && matches!(quality, OutputQuality::OfficeSlice(q)
                    | OutputQuality::OfficeMeasured { qp: q, grace: true } if q < QP_QUALITY_SPENT);
            if grace && self.strained == DOWN_AFTER && self.change.is_none() {
                self.change = Some(format!(
                    "office_slice_grace fps={from} bytes={size} budget={budget}"
                ));
            }
            if self.strained >= DOWN_AFTER + u32::from(grace) {
                self.strained = 0;
                let next = self.step_from(self.motion_limit(from), false);
                // 保留常规降档时刻。仅对有服务余量的办公硬编内容，先降至 25。
                // 继续超支时仍会到 20 及以下，CPU 档、弱网保护和发送准入都独立生效。
                self.fit_fps = if self.max_fps == 60
                    && self.cpu_fps > self.motion_limit(from)
                    && self.motion_limit(from) == 30
                    && next == 20
                    && matches!(quality, OutputQuality::OfficeMeasured { qp, .. } if qp < QP_QUALITY_SPENT)
                {
                    OFFICE_STEP
                } else {
                    next
                };
                if self.fps() != from {
                    self.change = Some(format!(
                        "帧率 {from} → {}：内容装不进预算（这帧 {size} 字节，预算 {budget}）",
                        self.fps()
                    ));
                }
            }
            return;
        }
        self.strained = 0;
        if size > budget {
            self.calm_since = None;
            return;
        }
        let since = *self.calm_since.get_or_insert(now);
        // 当前档花得下并不代表下一档也花得下。按同一画质下的实际字节核算。
        let next = self.motion_limit(self.step_from(self.fit_fps, true));
        let proposed = self.period_us(self.service_us);
        let feasible = self.service_us == 0
            || (size as u128) * u128::from(next.min(30)) * u128::from(proposed)
                <= (budget as u128) * 1_000_000;
        if !feasible {
            self.calm_since = None;
            return;
        }
        if now.since(since) >= UP_AFTER_US && self.fit_fps < next {
            self.calm_since = Some(now);
            self.fit_fps = next;
            if self.fps() != from {
                self.change = Some(format!(
                    "帧率 {from} → {}：装得下预算 {} 秒了",
                    self.fps(),
                    UP_AFTER_US / 1_000_000
                ));
            }
        }
    }

    /// 撤回最近一次内容降档。只能恢复相邻的一档，CPU 上限仍独立生效。
    pub(crate) fn recover_burst(&mut self, now: Time, previous: u32) -> bool {
        let regular = self.step_from(self.fit_fps, true);
        // 只有真实发生过 25 → 20 降档，才会携带 25 这个 previous 值。
        let intermediate =
            self.max_fps == 60 && previous == OFFICE_STEP && self.fit_fps == 20 && regular == 30;
        if self.cpu_fps < previous
            || self.fit_fps >= previous
            || (regular != previous && !intermediate)
            || self.strained != 0
            || self.calm_since.is_none()
        {
            return false;
        }
        self.change = Some(format!(
            "office_burst_recovered from={} to={previous}",
            self.fit_fps
        ));
        self.fit_fps = previous;
        if let Some(start) = self.last_frame {
            self.advance(start, None);
        }
        self.calm_since = Some(now);
        true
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

    /// 上一项任务在实际运动节拍下的有效上限，独立于采集上限。
    #[must_use]
    pub fn motion_fps(&self) -> u32 {
        self.motion_limit(self.fps())
    }

    fn motion_limit(&self, fps: u32) -> u32 {
        if self.service_us > 0 {
            fps.min(30)
        } else {
            fps
        }
    }

    /// `fps` 相邻的档位，不超过上限。
    fn step_from(&self, fps: u32, up: bool) -> u32 {
        let allowed = ContentPolicy::valid_steps(self.steps).filter(|f| *f <= self.max_fps);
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

    #[test]
    fn office_clock_retains_phase_but_never_catches_up_after_idle() {
        let mut g = FpsGovernor::new(30);
        g.fit_fps = 20;
        for (start, next) in [(0, 50_000), (52_000, 100_000), (490_000, 540_000)] {
            g.on_start_with_service(Time(start), 33_333);
            g.on_frame(Time(start + 5_000), 5_000, false, 99, 100, None);
            assert_eq!(g.window(Some(Time(start)), 33_333).1, Time(next));
        }
        g.fit_fps = 30;
        assert_eq!(g.window(Some(Time(490_000)), 33_333).1, Time(523_333));
    }

    #[test]
    fn a_late_release_rejoins_the_source_clock_without_an_extra_start() {
        let mut g = FpsGovernor::new(30);
        let mut start = Time(280_574);
        // 30 Hz 输入的第 9 拍在 266664，开编晚了 13910 微秒。
        for n in 8..100 {
            let capture = Time(n * OFFICE_PERIOD_US);
            assert!(start >= capture);
            g.on_capture_start(start, OFFICE_PERIOD_US, Some(capture));
            g.on_frame(start.plus(7_000), 7_000, false, 700, 1_000, None);
            let (open, next) = g.window(Some(start), OFFICE_PERIOD_US);
            assert!(open.since(start) >= 30_000);
            let source = capture.plus(OFFICE_PERIOD_US);
            start = if source >= open { source } else { next };
            if n >= 12 {
                assert_eq!(start, source);
                assert_eq!(next, source);
            }
        }
    }

    #[test]
    fn a_slow_or_stale_capture_cannot_set_the_motion_phase() {
        for (service, age) in [(40_000, 5_000), (33_333, 33_333), (67_000, 20_000)] {
            let mut g = FpsGovernor::new(30);
            let start = Time(80_000);
            g.on_capture_start(start, service, Some(Time(80_000 - age)));
            g.on_frame(start.plus(7_000), 7_000, false, 700, 1_000, None);
            assert_eq!(g.window(Some(start), service).1, start.plus(service));
        }
    }

    #[test]
    fn slow_service_does_not_borrow_the_next_capture_window() {
        let mut g = FpsGovernor::new(60);
        let mut start = Time::ZERO;
        // 60 Hz 的第四拍略早于服务结束。回报每次略变，不能依赖同周期相位纠偏。
        for service in [67_000, 67_001].into_iter().cycle().take(120) {
            g.on_start_with_service(start, service);
            g.on_frame(start.plus(1_000), 1_000, true, 99, 100, None);
            let (open, wake) = g.window(Some(start), service);
            assert!(open > start.plus(4 * 16_666));
            assert_eq!((open, wake), (start.plus(service), start.plus(service)));
            start = wake;
        }
        // 设备恢复后，普通源事件重新可以提前到达。
        let last = g.last_frame.unwrap();
        assert_eq!(
            g.window(Some(last), OFFICE_PERIOD_US),
            (last.plus(30_000), last.plus(OFFICE_PERIOD_US))
        );
    }

    #[test]
    fn slow_service_keeps_phase_after_a_late_wake() {
        let mut g = FpsGovernor::new(60);
        for (start, next) in [(0, 40_000), (42_000, 80_000), (300_000, 340_000)] {
            g.on_start_with_service(Time(start), 40_000);
            g.on_frame(Time(start + 1_000), 1_000, true, 99, 100, None);
            assert_eq!(
                g.window(Some(Time(start)), 40_000),
                (Time(next), Time(next))
            );
        }
    }

    #[test]
    fn office_still_frames_and_idle_do_not_prove_sustained_load_or_headroom() {
        let mut g = FpsGovernor::new(30);
        for t in [0, 33_333] {
            g.on_start_with_service(Time(t), 33_333);
            g.on_frame(Time(t + 50), 50, false, 301, 100, Some(40));
        }
        assert_eq!(g.strained, 2);
        g.on_start_with_service(Time(66_666), 33_333);
        g.on_non_motion(Time(67_000), 334, false);
        assert_eq!(g.strained, 0);
        assert_eq!(g.fps(), 30);
        g.fit_fps = 20;
        for t in [100_000, 2_000_000] {
            if t == 2_000_000 {
                g.interrupt_load();
            }
            g.on_start_with_service(Time(t), 33_333);
            g.on_frame(Time(t + 50), 50, false, 75, 200, Some(30));
        }
        assert_eq!(g.fps(), 20);
    }

    #[test]
    fn slow_admission_is_not_source_idle() {
        for fps in [30, 60] {
            let mut g = FpsGovernor::new(fps);
            for t in [0, 80_000, 160_000] {
                g.on_start_with_service(Time(t), 33_333);
                g.on_frame(Time(t + 50), 50, false, 301, 100, Some(40));
            }
            assert_eq!(g.period_us(33_333), 50_000);
        }
    }

    fn measured() -> OutputQuality {
        OutputQuality::OfficeMeasured {
            qp: 29,
            grace: false,
        }
    }

    #[test]
    fn frame_before_a_budget_downshift_cannot_spend_extra_even_with_grace() {
        let mut g = FpsGovernor::new(60);
        let hardware = OutputQuality::OfficeMeasured {
            qp: 27,
            grace: true,
        };
        for i in 0..DOWN_AFTER {
            assert_eq!(g.can_spend_headroom(), i + 1 < DOWN_AFTER);
            g.on_fit(Time(u64::from(i) * 33_333), 2_001, 1_000, hardware);
        }
        assert_eq!(g.fps(), 60);
        assert!(!g.can_spend_headroom());
        g.on_fit(Time(133_332), 1_000, 1_000, hardware);
        assert!(g.can_spend_headroom());
    }

    fn stepped() -> FpsGovernor {
        let mut g = FpsGovernor::new(60);
        for (i, expected) in (0u64..).zip([60, 60, 30, 30, 30, 25]) {
            let fps = g.on_output(Time(i * 40_000), 1_000, true, 201, 100, measured());
            assert_eq!(fps, expected);
        }
        g
    }

    #[test]
    fn measured_step_uses_two_and_three_capture_ticks_without_drifting() {
        let mut g = stepped();
        let mut count = 0;
        let mut intervals = std::collections::BTreeSet::new();
        let mut last = 0;
        for tick in 1..=600 {
            let t = Time(200_000 + tick * 16_666);
            if g.due(t) {
                intervals.insert(tick - last);
                last = tick;
                count += 1;
                g.on_output(t, 1_000, true, 150, 100, measured());
            }
        }
        assert_eq!(intervals, [2, 3].into_iter().collect());
        assert_eq!(count, 250);
    }

    #[test]
    fn measured_step_restarts_after_a_missed_tick_or_cpu_recovery() {
        let mut g = stepped();
        for at in [260_000, 10_260_000] {
            g.on_output(Time(at), 1_000, true, 150, 100, measured());
            assert!(!g.due(Time(at + 35_999)));
            assert!(g.due(Time(at + 36_000)));
        }
        g.cpu_fps = 20;
        g.on_output(Time(10_310_000), 1_000, true, 150, 100, measured());
        assert_eq!(g.phase.map(|(_, t)| t), None);
        g.cpu_fps = 30;
        g.on_output(Time(10_360_000), 1_000, true, 150, 100, measured());
        assert_eq!(g.phase.map(|(_, t)| t), Some(Time(10_400_000)));
    }

    #[test]
    fn a_second_drop_can_only_recover_one_measured_step() {
        let mut g = stepped();
        for i in 1..=3 {
            g.on_output(
                Time(200_000 + i * 40_000),
                1_000,
                true,
                201,
                100,
                measured(),
            );
        }
        assert_eq!(g.fps(), 20);
        g.on_output(Time(370_000), 1_000, true, 10, 100, measured());
        assert!(g.recover_burst(Time(380_000), 25));
        assert_eq!(g.fps(), 25);
        assert_eq!(g.phase.map(|(_, t)| t), Some(Time(410_000)));
    }

    #[test]
    fn measured_step_rebases_after_idle_and_keeps_overload_protection() {
        let mut g = stepped();
        g.on_output(Time(500_000), 1_000, true, 201, 100, measured());
        assert!(!g.due(Time(535_999)));
        assert!(g.due(Time(536_000)));
        g.on_output(Time(540_000), 1_000, true, 201, 100, measured());
        assert_eq!(
            g.on_output(Time(580_000), 1_000, true, 201, 100, measured()),
            20
        );
        assert!(!g.due(Time(620_000)));
        assert!(g.due(Time(625_000)));
    }

    #[test]
    fn no_intermediate_step_on_cpu_limit_or_spent_quality() {
        for (cpu, qp) in [(30, 29), (60, QP_QUALITY_SPENT)] {
            let mut g = FpsGovernor::new(60);
            g.cpu_fps = cpu;
            g.fit_fps = 30;
            for i in 0..3 {
                g.on_output(
                    Time(i * 40_000),
                    1_000,
                    true,
                    201,
                    100,
                    OutputQuality::OfficeMeasured { qp, grace: false },
                );
            }
            assert_eq!(g.fps(), 20);
            assert_eq!(g.phase.map(|(_, t)| t), None);
        }
    }

    #[test]
    fn returning_to_thirty_immediately_restores_normal_clock() {
        let mut g = stepped();
        g.on_output(Time(250_000), 1_000, true, 50, 100, measured());
        assert!(g.recover_burst(Time(260_000), 30));
        assert!(g.due(Time(280_000)));
        assert_eq!(g.phase.map(|(_, t)| t), None);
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
}
