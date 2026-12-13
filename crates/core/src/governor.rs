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
use crate::policy::{ContentPolicy, Quality, UsageMode};
use crate::time::Time;

/// 连续多少帧装不进才降一档。
const DOWN_AFTER: u32 = 3;
/// 连续装得下多久（微秒）才升一档。按时间而不是帧数：远程桌面多数时候画面不动、每秒只有几帧，
/// 按帧数（原来 45 帧）要十几秒才升一档，降到 5 帧后几分钟都升不回来。
const UP_AFTER_US: u64 = 1_500_000;
/// 编出来的帧超过预算这么多倍算装不进。
const OVER_BUDGET_TIMES: usize = 2;

/// 画质让到这个 QP 还装不进预算，才让帧率（“画质 → 帧率 → 分辨率”，`docs/research/P-fps-bitrate.md` 第 9.1、10 节）。
/// 临时值：屏幕内容编码标准（JCT-VC SCC）主观测试里最粗的一档是 QP 37（锚点 22/27/32/37，
/// `docs/research/Q-redesign/industry-hw-refine-text.md` 2.1 节），再粗文字就不在标准考虑的范围里。
/// M3（清晰度底线 QP_text）量出我们自己的数以后换掉。
pub const QP_QUALITY_SPENT: u8 = 37;

/// 帧率调节器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FpsGovernor {
    max_fps: u32,
    /// 仅本机显式开放时可高于自适应上限。
    view_peak: u32,
    /// 本机的手动上限，以及与这次观看请求取小后的上限。空值沿用原自动节拍。
    host_target: Option<u32>,
    fixed_cap: Option<u32>,
    /// 两端共用一条固定节拍，防止每帧提前 10% 持续超发。
    ideal_start: Option<Time>,
    /// 帧率档位（从高到低，来自内容策略）。
    steps: &'static [u32],
    quality: Quality,
    mode: UsageMode,
    /// “装得进预算”允许的帧率。
    fit_fps: u32,
    /// CPU 允许的帧率。
    cpu_fps: u32,
    cpu: CpuOveruse,
    strained: u32,
    /// 从什么时候起一直装得下。
    calm_since: Option<Time>,
    last_frame: Option<Time>,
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
        let max_fps = policy.sending_fps(max_fps).max(1);
        let host_target = policy.has_fixed_target().then_some(max_fps);
        Self {
            max_fps,
            view_peak: max_fps,
            host_target,
            fixed_cap: host_target,
            ideal_start: None,
            steps: policy.fps_steps,
            quality: policy.quality,
            mode: policy.mode,
            fit_fps: max_fps,
            cpu_fps: max_fps,
            cpu: CpuOveruse::new(),
            strained: 0,
            calm_since: None,
            last_frame: None,
            frame_start: None,
            overflow_since: None,
            change: None,
        }
    }

    /// 在第一幅画面之前由本机设置一次。固定上限及本机设计模式不接受扩展。
    pub(crate) fn allow_view_peak(&mut self, peak: u32) {
        if self.host_target.is_some()
            || self.mode == UsageMode::Design
            || self.last_frame.is_some()
            || self.frame_start.is_some()
            || self.view_peak != self.max_fps
        {
            return;
        }
        let highest = crate::view_fps::ViewFps::Fps360
            .cap()
            .unwrap_or(self.max_fps);
        self.view_peak = peak.min(highest).max(self.max_fps);
        self.fit_fps = self.view_peak;
        self.cpu_fps = self.view_peak;
    }

    /// 采集请求只因用户选择而变，不跟随瞬时 CPU 和链路波动重新打开采集源。
    pub(crate) fn source_rate(&self) -> u32 {
        if self.view_peak == self.max_fps {
            self.max_fps
        } else {
            self.cadence_target().unwrap_or(self.max_fps)
        }
    }

    pub(crate) const fn view_peak(&self) -> u32 {
        self.view_peak
    }

    /// 低于自动帧率的观看限制不能被误判成带宽不够。
    const fn recovery_limit(&self) -> u32 {
        match self.fixed_cap {
            Some(cap) if cap > self.max_fps => cap,
            _ => self.max_fps,
        }
    }

    /// 解除观看限制不能重置 CPU 或超预算保护。
    pub fn set_view_fps(&mut self, request: crate::view_fps::ViewFps) {
        let cap = request
            .cap()
            .map(|fps| fps.min(self.view_peak))
            .or(self.host_target);
        if cap != self.fixed_cap {
            self.fixed_cap = cap;
            self.ideal_start = None;
        }
    }

    /// 本次会话的画质与使用模式只更新调节条件，不重置已经降档的 CPU、内容预算和观看请求。
    pub fn set_picture(&mut self, policy: &ContentPolicy) {
        let old = self.cadence_target();
        self.quality = policy.quality;
        self.mode = policy.mode;
        if old != self.cadence_target() {
            self.ideal_start = None;
        }
    }

    /// 观看者切到设计模式时，和帧率菜单共用节拍，避免每帧提前量累积。
    fn cadence_target(&self) -> Option<u32> {
        let ceiling = self.mode.sending_fps(self.view_peak);
        self.fixed_cap
            .map(|cap| cap.min(ceiling))
            .or_else(|| (ceiling < self.max_fps).then_some(ceiling))
    }

    /// 当前帧率：本机策略、CPU、内容预算和观看窗口的上限共同约束。
    #[must_use]
    pub fn fps(&self) -> u32 {
        self.fit_fps
            .min(self.cpu_fps)
            .min(self.cadence_target().unwrap_or(self.max_fps))
    }

    /// 到时间编下一帧了吗（离上一帧至少一个帧间隔；留 10% 余量，免得定时器稍早几毫秒就错过一拍）。
    #[must_use]
    pub fn due(&self, now: Time) -> bool {
        let interval = 1_000_000 / u64::from(self.fps().max(1));
        self.ideal_start
            .or(self.last_frame)
            .is_none_or(|t| now.since(t) >= interval.saturating_mul(9) / 10)
    }

    /// 开始编一帧（帧间隔从这里算）。
    pub const fn on_start(&mut self, now: Time) {
        self.frame_start = Some(now);
    }

    /// 编完一帧：`encode_us` 是编码用的时间（不知道时给 0），`hardware` 是不是硬件编码，
    /// `size` 和 `budget` 是这帧的字节数和预算。返回新的帧率。
    ///
    /// 帧间隔从这一帧**开始编**的时刻算（[`Self::on_start`]），不从编完算：从编完算的话，编一帧要 2–4 ms 时
    /// 下一拍离“编完”不到 90% 的帧间隔，每隔一拍就跳过一拍（实测 100 帧只编出 50 帧；1080p 软件编码
    /// 15 ms、30 帧时会掉到 15 帧）。没调用过 `on_start` 时按编完的时刻算。
    ///
    /// `qp` 是这一帧编码用的 QP（硬件编码器不知道为 `None`）：帧超过预算、但 QP 还没到降帧阈值（默认 [`QP_QUALITY_SPENT`]），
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
        let start = self.frame_start.take().unwrap_or(now);
        // 保留单帧提早唤醒的余量，但提前量不能累积。静止过后从实际开编时刻重算。
        self.ideal_start = self
            .cadence_target()
            .filter(|cap| *cap <= self.fit_fps.min(self.cpu_fps))
            .map(|cap| {
                let interval = 1_000_000_u64.div_ceil(u64::from(cap));
                self.ideal_start
                    .map_or(start, |t| start.max(t.plus(interval)))
            });
        self.last_frame = Some(start);
        self.on_cpu(now, start, encode_us, hardware);
        self.on_fit(now, size, budget, qp);
        self.fps()
    }

    /// CPU 信号：5 秒检查一次（见 [`crate::cpu`]）。
    fn on_cpu(&mut self, now: Time, start: Time, encode_us: u64, hardware: bool) {
        self.cpu.on_frame(start, encode_us, hardware);
        let from = self.fps();
        match self.cpu.check(now) {
            Some(Verdict::Overuse(usage)) => {
                self.cpu_fps = self.step_from(from, false);
                if self.fps() != from {
                    self.change = Some(format!(
                        "帧率 {from} → {}：CPU 跟不上（最近 5 秒编码占用 {usage}%）",
                        self.fps()
                    ));
                }
            }
            Some(Verdict::Underuse(usage)) if self.cpu_fps < self.recovery_limit() => {
                self.cpu_fps = self.step_from(self.cpu_fps, true);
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
    fn on_fit(&mut self, now: Time, size: usize, budget: usize, qp: Option<u8>) {
        // 设计和原画更早让帧率，给每帧留出预算。硬件不报告 QP 时也只根据实际超支降档。
        let (limit, spent) = match self.quality {
            _ if self.mode == UsageMode::Design => (budget.saturating_add(budget / 4), 22),
            Quality::Auto | Quality::Smooth => {
                (budget.saturating_mul(OVER_BUDGET_TIMES), QP_QUALITY_SPENT)
            }
            Quality::Hd => (budget.saturating_mul(OVER_BUDGET_TIMES), 34),
            Quality::Ultra => (budget.saturating_mul(OVER_BUDGET_TIMES), 30),
            Quality::Original => (budget.saturating_add(budget / 2), 26),
        };
        let too_big = budget > 0 && size > limit;
        // 画质还有余地（QP 没到头）时，装不进先由画质让：不算进降帧率（也不算进降分辨率），但也不算“装得下”
        let quality_spent = qp.is_none_or(|q| q >= spent);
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
            if self.strained >= DOWN_AFTER {
                self.strained = 0;
                self.fit_fps = self.step_from(from, false);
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
        if now.since(since) >= UP_AFTER_US && self.fit_fps < self.recovery_limit() {
            self.calm_since = Some(now);
            self.fit_fps = self.step_from(self.fit_fps, true);
            if self.fps() != from {
                self.change = Some(format!(
                    "帧率 {from} → {}：装得下预算 {} 秒了",
                    self.fps(),
                    UP_AFTER_US / 1_000_000
                ));
            }
        }
    }

    /// 帧率是不是因为内容装不进预算降了档（CPU 跟不上降的不算：那不是网络的原因）。
    #[must_use]
    pub const fn fit_limited(&self) -> bool {
        self.fit_fps < self.recovery_limit()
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
        let limit = self.recovery_limit();
        let steps = if limit > self.max_fps {
            ContentPolicy::FIXED_TARGET.fps_steps
        } else {
            self.steps
        };
        let allowed = steps.iter().copied().filter(|f| *f <= limit);
        let next = if up {
            allowed.filter(|f| *f > fps).min()
        } else {
            allowed.filter(|f| *f < fps).max()
        };
        next.unwrap_or(if up { limit } else { fps })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn fixed_targets_back_off_and_recover_without_exceeding_the_target() {
        for (target, lower) in [(30, 24), (60, 48), (144, 120), (240, 144), (360, 240)] {
            let mut g = FpsGovernor::with_policy(target, &ContentPolicy::FIXED_TARGET);
            assert_eq!(g.fps(), target);
            let interval = 1_000_000 / u64::from(target);
            let mut now = Time::ZERO;
            for _ in 0..3 {
                g.on_frame(now, 0, false, 99, 10, None);
                assert!(!g.due(now.plus(interval / 2)));
                now = now.plus(interval);
            }
            assert_eq!(g.fps(), lower);
            for _ in 0..4 {
                g.on_frame(now, 0, false, 1, 10, None);
                now = now.plus(UP_AFTER_US);
                assert!(g.fps() <= target);
            }
            assert_eq!(g.fps(), target);
            assert!(g.due(now));
        }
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
    fn original_trades_cadence_before_quality_on_sustained_overshoot() {
        let run = |quality, qp, size| {
            let mut g = FpsGovernor::with_policy(60, &ContentPolicy::OFFICE.with_quality(quality));
            for i in 1..=DOWN_AFTER {
                g.on_frame(
                    Time::from_millis(u64::from(i) * 20),
                    1_000,
                    false,
                    size,
                    1000,
                    qp,
                );
            }
            g.fps()
        };
        assert_eq!(run(Quality::Auto, Some(30), 2200), 60);
        assert_eq!(run(Quality::Original, Some(30), 2200), 30);
        assert_eq!(run(Quality::Original, None, 1600), 30);
        assert_eq!(run(Quality::Original, None, 1000), 60);
        assert_eq!(run(Quality::Smooth, None, 1600), 60);
    }

    #[test]
    fn design_trades_cadence_for_detail_only_on_sustained_overshoot() {
        let run = |mode, qp, size| {
            let policy = ContentPolicy::OFFICE.with_mode(mode);
            let target = if mode == UsageMode::Design { 120 } else { 30 };
            let mut g = FpsGovernor::with_policy(target, &policy);
            for i in 1..=DOWN_AFTER {
                assert_eq!(g.fps(), 30);
                g.on_frame(
                    Time::from_millis(u64::from(i) * 34),
                    1000,
                    false,
                    size,
                    1000,
                    qp,
                );
            }
            g.fps()
        };
        assert_eq!(run(UsageMode::Everyday, Some(25), 1400), 30);
        assert_eq!(run(UsageMode::Design, Some(25), 1400), 20);
        assert_eq!(run(UsageMode::Design, Some(20), 1400), 30);
        assert_eq!(run(UsageMode::Design, None, 1400), 20);
        assert_eq!(run(UsageMode::Design, None, 1250), 30);
    }
}

#[cfg(test)]
mod viewer_tests {
    use super::*;
    use crate::view_fps::ViewFps;

    #[test]
    fn desktop_view_rate_selection_is_not_the_automatic_target() {
        let mut g = FpsGovernor::new(60);
        g.allow_view_peak(360);
        assert_eq!(g.fps(), 60);
        for rate in ViewFps::ALL.into_iter().chain([ViewFps::Adaptive]) {
            g.set_view_fps(rate);
            assert_eq!(g.fps(), rate.cap().unwrap_or(60));
        }
        assert_eq!(g.cadence_target(), None);
        assert!(!g.fit_limited());
        assert_eq!(g.step_from(60, false), 30);
    }

    #[test]
    fn desktop_view_rate_protects_budget_cpu_design_and_local_limits() {
        let mut hard = FpsGovernor::with_policy(30, &ContentPolicy::FIXED_TARGET);
        hard.allow_view_peak(360);
        hard.set_view_fps(ViewFps::Fps360);
        assert_eq!(hard.fps(), 30);
        let mut g = FpsGovernor::new(60);
        g.allow_view_peak(240);
        g.set_view_fps(ViewFps::Fps360);
        assert_eq!(g.fps(), 240);
        assert_eq!(g.step_from(240, false), 144);
        g.set_picture(&ContentPolicy::OFFICE.with_mode(UsageMode::Design));
        assert_eq!(g.fps(), 30);
        g.set_picture(&ContentPolicy::OFFICE);
        assert_eq!(g.fps(), 240);
        for n in 0..3 {
            g.on_frame(Time::from_millis(n * 5), 100, false, 3000, 1000, None);
        }
        assert_eq!(g.fps(), 144);
        g.set_view_fps(ViewFps::Adaptive);
        assert_eq!(g.fps(), 60);
        assert!(!g.fit_limited());
        g.set_view_fps(ViewFps::Fps240);
        assert_eq!(g.fps(), 144);
        assert!(g.fit_limited());
        g.cpu_fps = 60;
        g.set_view_fps(ViewFps::Fps30);
        g.set_view_fps(ViewFps::Fps240);
        assert_eq!(g.fps(), 60);
    }

    #[test]
    fn viewer_fps_can_only_reduce_and_never_resets_protection() {
        let mut g = FpsGovernor::with_policy(240, &ContentPolicy::FIXED_TARGET);
        for choice in ViewFps::ALL {
            g.set_view_fps(choice);
            assert_eq!(g.fps(), choice.cap().unwrap_or(240).min(240));
        }
        g.set_view_fps(ViewFps::Fps30);
        for n in 0..3 {
            g.on_frame(Time::from_millis(n * 40), 1000, false, 3000, 1000, None);
        }
        assert_eq!(g.fps(), 24);
        for choice in [ViewFps::Adaptive, ViewFps::Fps360, ViewFps::Fps60] {
            g.set_view_fps(choice);
            assert_eq!(g.fps(), 24);
        }
        let design = ContentPolicy::FIXED_TARGET.with_mode(UsageMode::Design);
        let mut g = FpsGovernor::with_policy(360, &design);
        g.set_view_fps(ViewFps::Fps144);
        assert_eq!(g.fps(), 30);
        let mut cpu = FpsGovernor::new(60);
        cpu.cpu_fps = 20;
        cpu.set_view_fps(ViewFps::Fps30);
        cpu.set_view_fps(ViewFps::Adaptive);
        assert_eq!(cpu.fps(), 20);
    }

    #[test]
    fn viewer_fps_changes_the_next_deadline_and_restores_auto() {
        let mut g = FpsGovernor::new(60);
        g.on_frame(Time::ZERO, 0, false, 50, 100, None);
        let original = g.clone();
        g.set_view_fps(ViewFps::Fps30);
        assert!(!g.due(Time::from_millis(17)));
        assert!(g.due(Time::from_millis(34)));
        g.set_view_fps(ViewFps::Adaptive);
        assert_eq!(g, original);
        assert!(g.due(Time::from_millis(17)));
    }

    /// 每 100 微秒唤醒一次，只量 10 秒内允许的编码起点，不模拟设备性能。
    fn starts(g: &mut FpsGovernor) -> u32 {
        let mut count = 0;
        for us in (0..10_000_000).step_by(100) {
            let now = Time(us);
            if g.due(now) {
                g.on_frame(now, 100, false, 100, 1000, None);
                count += 1;
            }
        }
        count
    }

    #[test]
    fn early_capture_wakes_do_not_accumulate_above_the_viewer_limit() {
        for choice in ViewFps::ALL {
            let mut g = FpsGovernor::with_policy(360, &ContentPolicy::FIXED_TARGET);
            g.set_view_fps(choice);
            let expected = choice.cap().unwrap_or(360) * 10;
            let count = starts(&mut g);
            assert!(
                (expected..=expected + 1).contains(&count),
                "{choice:?} 允许开编 {count} 次"
            );
        }
    }

    #[test]
    fn fixed_host_and_viewer_use_one_clock_but_auto_keeps_old_timing() {
        let mut auto = FpsGovernor::new(60);
        assert_eq!(starts(&mut auto), 667);
        let mut host =
            FpsGovernor::with_policy(60, &ContentPolicy::FIXED_TARGET.with_quality(Quality::Hd));
        host.set_view_fps(ViewFps::Fps30);
        host.set_view_fps(ViewFps::Adaptive);
        assert!((600..=601).contains(&starts(&mut host)));
        let mut lower = FpsGovernor::new(60);
        lower.set_view_fps(ViewFps::Fps30);
        assert!((300..=301).contains(&starts(&mut lower)));
    }
}

#[cfg(test)]
mod picture_tests {
    use super::*;

    #[test]
    fn viewer_picture_design_uses_a_single_30_fps_clock() {
        let mut g = FpsGovernor::new(60);
        let automatic = g.clone();
        g.set_picture(&ContentPolicy::OFFICE.with_mode(UsageMode::Design));
        let mut frames = 0;
        for us in (0..10_000_000).step_by(100) {
            let now = Time(us);
            if g.due(now) {
                g.on_frame(now, 100, false, 100, 1000, None);
                frames += 1;
            }
        }
        assert!((300..=301).contains(&frames), "{frames}");
        g.set_picture(&ContentPolicy::OFFICE);
        assert_eq!(g.fps(), automatic.fps());
        assert_eq!(g.ideal_start, None);
    }

    #[test]
    fn viewer_picture_switch_keeps_cpu_budget_and_explicit_fps() {
        let base = ContentPolicy::FIXED_TARGET;
        let mut g = FpsGovernor::with_policy(240, &base);
        g.set_view_fps(crate::view_fps::ViewFps::Fps144);
        let design = base.with_quality(Quality::Hd).with_mode(UsageMode::Design);
        g.set_picture(&design);
        assert_eq!(g.fps(), 30);
        g.set_picture(&base);
        assert_eq!(g.fps(), 144);
        g.set_picture(&design);
        for n in 0..3 {
            g.on_frame(Time::from_millis(n * 40), 100, false, 1300, 1000, Some(22));
        }
        assert_eq!(g.fps(), 24);
        g.set_picture(&base);
        assert_eq!(g.fps(), 24);
        g.cpu_fps = 10;
        g.set_picture(&design);
        g.set_picture(&base);
        assert_eq!(g.fps(), 10);
    }
}
