//! CPU 过载检测：编码占用（编码时间 ÷ 帧间隔）一直太高就让帧率降一档，很低且等够了才升回去。
//!
//! 照 WebRTC `video/adaptation/overuse_frame_detector.cc`（`OveruseFrameDetector`）：
//! - 占用 = 一段时间里编码时间之和 ÷ 帧间隔之和；
//! - 长空闲后，降档需计入 1 秒空闲和本帧软件忙时，升档仍取两者中较长者，避免仅凭停手升档；
//! - 第一次 100 ms 后检查，之后每 5 秒；连续两次 ≥ 85% 算过载；
//! - < 42% 而且离上次升档过了“升档等待”才算轻松：等待从 10 秒起，升上去之后很快又过载就加倍，最多 240 秒
//!   （WebRTC `kQuickRampUpDelayMs`、`kStandardRampUpDelayMs`、`kMaxRampUpDelayMs`）；
//! - 硬件编码器是流水线的（交进去和取出来之间编码器在并行干活），门限放宽到 200% / 150%
//!   （WebRTC `GetCpuOveruseOptions`）。
//!
//! 只管 CPU：“内容装不进预算”是另一个信号（[`crate::governor`]），两个信号各给一个帧率上限，
//! 帧率调节取小的那个，日志写明是哪个。不做 IO，时间由调用方传入。

use crate::time::Time;

/// 第一次检查在开始后多久（微秒）。
const FIRST_CHECK_US: u64 = 100_000;
/// 之后每隔多久检查一次（微秒）。
const CHECK_US: u64 = 5_000_000;
/// 连续几次超过门限才算过载。
const OVERUSE_CHECKS: u32 = 2;
/// 截断长时间静止造成的空闲间隔（微秒）。
const MAX_INTERVAL_US: u64 = 1_000_000;
/// 升档等待：开始、标准、最长（微秒）。
const QUICK_RAMP_UP_US: u64 = 10_000_000;
const STANDARD_RAMP_UP_US: u64 = 40_000_000;
const MAX_RAMP_UP_US: u64 = 240_000_000;

/// 检查的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// CPU 跟不上，降一档。占用（百分比）。
    Overuse(u64),
    /// 一直很轻松，可以升一档。占用（百分比）。
    Underuse(u64),
}

/// CPU 过载检测。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuOveruse {
    started: Option<Time>,
    next_check: Option<Time>,
    /// 软件用完成时刻，硬件用提交时刻。
    last_frame: Option<Time>,
    /// 这一段的编码时间之和、帧间隔之和（微秒）。
    encode_sum: u64,
    /// 窗口内纳入平均忙时的软件帧。缺少计时或当前使用硬件时不报价。
    software_frames: Option<u64>,
    interval_sum: u64,
    /// 长空闲与本次忙时分开计量时，相比升档窗口多出的已知空闲。
    idle_overlap_us: u64,
    /// 是不是硬件编码（门限放宽）。
    hardware: bool,
    above: u32,
    last_ramp_up: Option<Time>,
    ramp_up_us: u64,
}

impl Default for CpuOveruse {
    fn default() -> Self {
        Self::new()
    }
}

impl CpuOveruse {
    /// 创建。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            started: None,
            next_check: None,
            last_frame: None,
            encode_sum: 0,
            software_frames: Some(0),
            interval_sum: 0,
            idle_overlap_us: 0,
            hardware: false,
            above: 0,
            last_ramp_up: None,
            ramp_up_us: QUICK_RAMP_UP_US,
        }
    }

    /// 过载、轻松的门限（百分比）。
    const fn thresholds(&self) -> (u64, u64) {
        if self.hardware {
            (200, 150)
        } else {
            (85, 42)
        }
    }

    /// 编完一帧：开始的时刻 `start`，编了 `encode_us`，`hardware` 是不是硬件编码。
    pub fn on_frame(&mut self, start: Time, encode_us: u64, hardware: bool) {
        // 两种后端的忙时含义和门槛都不同。不能把先前计时、连续过载和升档等待
        // 交给新后端。有效帧率上限仍由调节器保存，等新后端独立完成检查后再调整。
        if self.hardware != hardware {
            *self = Self {
                hardware,
                ..Self::new()
            };
        }
        self.started.get_or_insert(start);
        // 软件串行编码：本帧忙时属于上次完成到本次完成之间。用开编间隔会把
        // 慢帧的分子和分母算到不同窗口。限制空闲时也必须容纳完整的本帧忙时。
        // 硬件提交可重叠，保持按提交间隔估计流水线占用。
        let busy = if hardware { 0 } else { encode_us };
        let at = start.plus(busy);
        if let Some(last) = self.last_frame {
            let elapsed = at.since(last);
            let interval = if start.since(last) >= MAX_INTERVAL_US {
                // 升档沿用原有的保守间隔。降档则要求确实持续繁忙，
                // max(空闲, 忙时) + min(空闲, 忙时) 恰好是两段时间之和。
                self.idle_overlap_us = self
                    .idle_overlap_us
                    .saturating_add(MAX_INTERVAL_US.min(busy));
                MAX_INTERVAL_US.max(busy)
            } else {
                elapsed.max(busy)
            };
            self.interval_sum = self.interval_sum.saturating_add(interval);
            self.encode_sum = self.encode_sum.saturating_add(encode_us);
            self.software_frames = self
                .software_frames
                .filter(|_| !hardware && encode_us > 0)
                .map(|n| n.saturating_add(1));
        }
        self.last_frame = Some(at);
    }

    /// 按本轮软件编码的平均忙时给过载后的帧率报价。先取值再结算窗口。
    /// 硬件编码器可并行，不能按单次延迟推断吞吐量。
    pub(crate) fn software_fps(&self) -> Option<u32> {
        let busy_us = self.thresholds().0 * 10_000;
        let fps = self
            .software_frames?
            .saturating_mul(busy_us)
            .checked_div(self.encode_sum)?;
        Some(u32::try_from(fps).unwrap_or(u32::MAX).max(1))
    }

    /// 定时检查（会话每次编帧、或定时调用都行）：到了检查时刻就给出结论。
    pub fn check(&mut self, now: Time) -> Option<Verdict> {
        // 独立调用沿用检查通过即升档的约定。多项限额共同决策时由调节器确认。
        let (verdict, _) = self.assess(now)?;
        if matches!(verdict, Verdict::Underuse(_)) {
            self.ramped_up(now);
        }
        Some(verdict)
    }

    pub(crate) const fn ramped_up(&mut self, now: Time) {
        self.last_ramp_up = Some(now);
    }

    /// 同一段计时同时给出负载判断和可持续帧率，只在检查时计算。
    pub(crate) fn assess(&mut self, now: Time) -> Option<(Verdict, Option<u32>)> {
        let started = self.started?;
        let due = *self
            .next_check
            .get_or_insert_with(|| started.plus(FIRST_CHECK_US));
        if now < due || self.interval_sum == 0 {
            return None;
        }
        self.next_check = Some(now.plus(CHECK_US));
        let work = self.encode_sum.saturating_mul(100);
        let high_estimate = work / self.interval_sum;
        let low_estimate = work / self.interval_sum.saturating_add(self.idle_overlap_us);
        self.idle_overlap_us = 0;
        let supply = self.software_fps();
        self.encode_sum = 0;
        self.software_frames = Some(0);
        self.interval_sum = 0;
        self.verdict(now, low_estimate, high_estimate)
            .map(|v| (v, supply))
    }

    fn verdict(&mut self, now: Time, low_estimate: u64, high_estimate: u64) -> Option<Verdict> {
        let (high, low) = self.thresholds();
        if low_estimate >= high {
            self.above = self.above.saturating_add(1);
            if self.above >= OVERUSE_CHECKS {
                self.above = 0;
                // 升上去不久又过载：下次等更久（WebRTC：升档之后标准等待内又过载就加倍）
                if self
                    .last_ramp_up
                    .is_some_and(|t| now.since(t) < STANDARD_RAMP_UP_US)
                {
                    self.ramp_up_us = self.ramp_up_us.saturating_mul(2).min(MAX_RAMP_UP_US);
                }
                return Some(Verdict::Overuse(low_estimate));
            }
            return None;
        }
        self.above = 0;
        let waited = self
            .last_ramp_up
            .is_none_or(|t| now.since(t) >= self.ramp_up_us);
        if high_estimate < low && waited {
            return Some(Verdict::Underuse(high_estimate));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每 `interval` 一帧、每帧编 `encode` 微秒，跑到 `until`，返回所有结论。
    fn run(
        c: &mut CpuOveruse,
        from: u64,
        until: u64,
        interval: u64,
        encode: u64,
        hardware: bool,
    ) -> Vec<(u64, Verdict)> {
        let mut out = Vec::new();
        let mut t = from;
        while t < until {
            c.on_frame(Time(t), encode, hardware);
            if let Some(v) = c.check(Time(t)) {
                out.push((t, v));
            }
            t += interval;
        }
        out
    }

    #[test]
    fn two_isolated_slow_frames_do_not_prove_sustained_overload() {
        let mut cpu = CpuOveruse::new();
        cpu.on_frame(Time::ZERO, 20_000, false);
        // 每次真正空闲 3 秒，随后编码 2 秒。不能把空闲和正在编码的时间算成同一秒。
        for start in [3_020_000, 8_020_000] {
            cpu.on_frame(Time(start), 2_000_000, false);
            assert_eq!(cpu.assess(Time(start + 2_000_000)), None);
        }
        // 两个完整繁忙窗口后才能降档。软件帧率仍由实编忙时算。
        for start in [10_020_000, 15_020_000] {
            for n in 0..100 {
                cpu.on_frame(Time(start + n * 50_000), 45_000, false);
            }
            let expected = (start == 15_020_000).then_some((Verdict::Overuse(90), Some(18)));
            assert_eq!(cpu.assess(Time(start + 5_000_000)), expected);
        }
    }

    #[test]
    fn long_silence_alone_cannot_authorize_a_ramp_up() {
        let mut cpu = CpuOveruse::new();
        cpu.on_frame(Time::ZERO, 20_000, false);
        cpu.on_frame(Time(9_020_000), 500_000, false);
        // 无输出期间无法验证新的持续吞吐量。只凭空闲把 50% 降成 33% 会过早升档。
        assert_eq!(cpu.check(Time(9_520_000)), None);
    }

    #[test]
    fn software_charges_the_work_that_finished_in_this_window() {
        let mut cpu = CpuOveruse::new();
        // 先连续忙 100 ms，下一张在 20 ms 空隙后编码 4.77 s。
        cpu.on_frame(Time::ZERO, 50_000, false);
        cpu.on_frame(Time(50_000), 50_000, false);
        assert_eq!(cpu.check(Time(100_000)), None);
        cpu.on_frame(Time(120_000), 4_770_000, false);
        cpu.on_frame(Time(4_890_000), 210_000, false);
        assert_eq!(
            cpu.assess(Time(5_100_000)),
            Some((Verdict::Overuse(99), Some(1)))
        );
    }

    #[test]
    fn a_slow_previous_encode_does_not_fake_an_idle_window() {
        let mut cpu = CpuOveruse::new();
        cpu.on_frame(Time::ZERO, 4_770_000, false);
        cpu.on_frame(Time(4_780_000), 200_000, false);
        assert_eq!(cpu.check(Time(4_980_000)), None);
        assert_eq!(cpu.above, 1);
    }

    #[test]
    fn two_busy_checks_are_overuse_and_quiet_ones_ramp_up_after_a_delay() {
        let mut c = CpuOveruse::new();
        assert_eq!(c.check(Time(0)), None, "还没有帧");
        // 30 帧、每帧 30 ms（90%）：100 ms 后第一次检查、5 秒后第二次 → 过载
        let v = run(&mut c, 0, 6_000_000, 33_333, 30_000, false);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(matches!(v[0].1, Verdict::Overuse(u) if u >= 85));
        // 降下来以后很轻松（10%）：第一次轻松的检查就可以升（还没升过）
        let v = run(&mut c, 6_000_000, 11_200_000, 33_333, 3_333, false);
        let Some(&(up_at, Verdict::Underuse(u))) = v.last() else {
            panic!("{v:?}");
        };
        assert!(u < 42);
        // 升上去之后不久（40 秒内）又过载：升档等待从 10 秒加倍到 20 秒
        let v = run(&mut c, 11_200_000, 27_000_000, 33_333, 30_000, false);
        assert!(
            v.iter().any(|(_, x)| matches!(x, Verdict::Overuse(_))),
            "{v:?}"
        );
        // 又轻松了：离上次升档不到 20 秒不升，够了才升
        let ramp = run(&mut c, 27_000_000, 60_000_000, 33_333, 3_333, false);
        let first_up = ramp
            .iter()
            .find(|(_, x)| matches!(x, Verdict::Underuse(_)))
            .map_or(u64::MAX, |(t, _)| *t);
        assert!(
            first_up >= up_at + 20_000_000 && first_up < 60_000_000,
            "{up_at} {ramp:?}"
        );
    }

    #[test]
    fn a_software_fallback_is_assessed_only_on_its_own_frames() {
        let mut mixed = CpuOveruse::new();
        let mut fresh = CpuOveruse::new();
        // 45 ms 占用、50 ms 一拍。对硬件是轻载，对软件已是过载。
        let history = run(&mut mixed, 0, 5_000_000, 50_000, 45_000, true);
        assert!(history
            .iter()
            .all(|(_, v)| matches!(v, Verdict::Underuse(_))));
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        for start in (5_000_000..=15_200_000).step_by(50_000) {
            let busy = if start < 5_200_000 { 5_000 } else { 45_000 };
            for (detector, decisions) in [(&mut mixed, &mut actual), (&mut fresh, &mut expected)] {
                detector.on_frame(Time(start), busy, false);
                if let Some(verdict) = detector.check(Time(start + busy)) {
                    decisions.push((start, verdict));
                }
            }
        }
        assert_eq!(
            expected,
            [
                (5_100_000, Verdict::Underuse(10)),
                (15_100_000, Verdict::Overuse(90))
            ]
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn new_hardware_must_finish_a_window_before_relaxing_a_software_limit() {
        let mut c = CpuOveruse::new();
        c.on_frame(Time::ZERO, 45_000, false);
        c.on_frame(Time(50_000), 45_000, false);
        c.on_frame(Time(100_000), 1_000, true);
        assert_eq!(c.check(Time(100_000)), None);
        c.on_frame(Time(150_000), 1_000, true);
        assert_eq!(c.check(Time(199_999)), None);
        assert_eq!(c.check(Time(200_000)), Some(Verdict::Underuse(2)));
        assert!(c.software_fps().is_none());
    }

    #[test]
    fn hardware_encoders_get_more_headroom_and_idle_gaps_do_not_count() {
        // 硬件编码：占用 150%（流水线）不算过载，也不算轻松
        let mut c = CpuOveruse::new();
        let v = run(&mut c, 0, 12_000_000, 33_333, 50_000, true);
        assert!(v.is_empty(), "{v:?}");
        // 软件编码同样的数：过载
        let mut s = CpuOveruse::new();
        let v = run(&mut s, 0, 12_000_000, 33_333, 50_000, false);
        assert!(v.iter().any(|(_, x)| matches!(x, Verdict::Overuse(_))));
        // 画面停了 30 秒（没有帧）：间隔按 1 秒算，占用不会被算成 0 然后立刻升档
        let mut g = CpuOveruse::new();
        g.on_frame(Time(0), 30_000, false);
        g.on_frame(Time(30_000_000), 30_000, false);
        assert_eq!(g.check(Time(30_000_000)), Some(Verdict::Underuse(3)));
        assert_eq!(CpuOveruse::default(), CpuOveruse::new());
    }
}
