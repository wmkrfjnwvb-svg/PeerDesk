//! 帧率调节（适配处理器里管帧率的部分）：画质崩之前先降帧率。
//!
//! 调研里定的降级顺序是“画质 → 帧率 → 分辨率”。画质由码率控制连续地调；但有两种情况光调画质不够，
//! 两个信号各自给一个帧率上限，实际帧率取小的那个，换档的说明写明是哪个信号（照 WebRTC 把 CPU 和画质分开：
//! `OveruseFrameDetector`、`QualityScaler`）：
//! - **CPU 跟不上**（[`crate::cpu`]）：5 秒平均的编码占用连续两次 ≥ 85% 降一档，< 42% 且等够了升一档。
//!   不按单帧判断：一个关键帧、一次新开编码器慢一点，不该让帧率掉档。
//! - **内容装不进预算**：编出来的帧连续 3 帧超过预算 2 倍降一档（反应要快：带宽突发），
//!   通常连续 1.5 秒都装得下升一档。短促连降后可凭下一档的余量提前恢复一档。帧率到底了还一直装不进，由发送端降分辨率（最后手段）。
//!
//! 不做 IO，时间由调用方传入。

use crate::cpu::{CpuOveruse, Verdict};
use crate::policy::ContentPolicy;
use crate::time::Time;

/// 连续多少帧装不进才降一档。
const DOWN_AFTER: u32 = 3;
/// 连续装得下多久（微秒）才升一档。按时间而不是帧数：远程桌面多数时候画面不动、每秒只有几帧，
/// 按帧数（原来 45 帧）要十几秒才升一档，降到 5 帧后几分钟都升不回来。
const UP_AFTER_US: u64 = 1_500_000;
/// 同一阵突发内的两次降档。只允许提前恢复一次，不能借连续升档抵消降档。
const BURST_US: u64 = 500_000;
/// 600 ms 可覆盖 20 fps 下约 12 帧，最长允许三拍的间隔。
const OBSERVE_US: u64 = 600_000;
/// 编出来的帧超过预算这么多倍算装不进。
const OVER_BUDGET_TIMES: usize = 2;

/// 画质让到这个 QP 还装不进预算，才让帧率（“画质 → 帧率 → 分辨率”，`docs/research/P-fps-bitrate.md` 第 9.1、10 节）。
/// 临时值：屏幕内容编码标准（JCT-VC SCC）主观测试里最粗的一档是 QP 37（锚点 22/27/32/37，
/// `docs/research/Q-redesign/industry-hw-refine-text.md` 2.1 节），再粗文字就不在标准考虑的范围里。
/// M3（清晰度底线 QP_text）量出我们自己的数以后换掉。
pub const QP_QUALITY_SPENT: u8 = 37;

/// 小帧最多连着提前几帧，见 [`FpsGovernor::content_slot`]。
const LIGHT_RUN: u32 = 2;

/// 画面变化多久可以提前开编一次（微秒），见 [`FpsGovernor::early_due`]。每秒最多多编一帧。
const EARLY_EVERY_US: u64 = 1_000_000;

/// 当前两路帧率上限。即使有效帧率没有变化，两项也可能各自换档。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FpsLimits {
    pub cpu_fps: u32,
    pub fit_fps: u32,
}

/// 大帧突发导致连降两档后，按下一档的编码速率观察余量。
/// 状态只保存当前窗口。不把无更新时的长间隔折算成额外预算。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Recovery {
    down: Option<Time>,
    burst: bool,
    advanced: bool,
    window: Option<Headroom>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Headroom {
    start: Time,
    last: Time,
    frames: u32,
    load: u64,
    light: u32,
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
    recovery: Recovery,
    /// 从什么时候起一直装得下。
    calm_since: Option<Time>,
    last_frame: Option<Time>,
    /// 上一拍的计时起点，不晚于 `last_frame`（见 [`Self::set_steady_slots`]）。
    slot: Option<Time>,
    steady_slots: bool,
    /// 上一次提前开编。
    early: Option<Time>,
    /// 上一帧用掉了预算的多少（‰，封顶 1000）。大小还不知道时按用满算。
    spent_permille: u32,
    /// 连着几帧没等满一拍就开编了，停顿过才清零。
    light_run: u32,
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
            recovery: Recovery::default(),
            calm_since: None,
            last_frame: None,
            slot: None,
            steady_slots: false,
            early: None,
            spent_permille: 1000,
            light_run: 0,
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

    /// 只读诊断，不触发占用检查，也不取走换档事件。
    #[must_use]
    pub const fn limits(&self) -> FpsLimits {
        FpsLimits {
            cpu_fps: self.cpu_fps,
            fit_fps: self.fit_fps,
        }
    }

    /// 到时间编下一帧了吗（离上一帧至少一个帧间隔；留 10% 余量，免得定时器稍早几毫秒就错过一拍）。
    #[must_use]
    pub fn due(&self, now: Time) -> bool {
        let interval = 1_000_000 / u64::from(self.fps());
        self.slot_start()
            .is_none_or(|t| now.since(t) >= interval.saturating_mul(9) / 10)
    }

    /// 迟到的一帧不把后面的节拍一起推迟。这里默认关，产品的会话默认打开。
    ///
    /// 等编码线程、等网络而晚开编的一帧，下一拍仍从它本该开编的时刻算，最多让半个间隔。
    /// 屏幕按固定的刷新出画面，从迟到的时刻重新计时的话，下一幅准点到的画面会被判成没到节拍。
    /// 每一拍仍然至少隔一个间隔，长期帧率不超过上限。
    ///
    /// 只在帧率没降的时候起作用。降了档就是网络或者 CPU 跟不上，等待是有意的：窄带照样放宽，
    /// 冻结反而变多（`ms-05729` 5 个种子平均 6.2 → 9.6 次）。
    pub(crate) const fn set_steady_slots(&mut self, on: bool) {
        self.steady_slots = on;
    }

    /// 新变化能不能不等节拍，提前开编一次。
    ///
    /// 画面和节拍一样快时，两者错开的相位会一直保持：一帧补清占了拍子，后面连续滚动的每一帧都要等同样久。
    /// 提前一次就对齐了，之后每幅画面到的时候正好到节拍。降了档的时候等待来自上限本身，不提前。
    pub(crate) fn early_due(&self, now: Time) -> bool {
        self.steady() && self.early.is_none_or(|at| now.since(at) >= EARLY_EVERY_US)
    }

    /// 上一帧什么时候开编的。
    pub(crate) const fn last_start(&self) -> Option<Time> {
        self.last_frame
    }

    /// 节拍不推迟这条规则此刻起不起作用。
    pub(crate) fn steady(&self) -> bool {
        self.steady_slots && self.fps() == self.max_fps
    }

    /// 满帧时攒下的迟到不带进降了档的帧率。装不进才降的档，第一拍就因此提前的话，
    /// 紧接着又发一帧，在途更早占满（`ms-05729` 48 个种子平均冻结 5.90 → 6.54 次）。
    fn slot_start(&self) -> Option<Time> {
        if self.steady() {
            self.slot
        } else {
            self.last_frame
        }
    }

    /// 记下一帧的开编时刻。同一帧提交和取回各报一次，第二次不动节拍。
    fn started(&mut self, start: Time) {
        if self.last_frame.is_some_and(|last| start <= last) {
            return;
        }
        if self.steady() && !self.due(start) {
            self.early = Some(start);
        }
        let interval = 1_000_000 / u64::from(self.fps());
        let gap = self.last_frame.map_or(u64::MAX, |last| start.since(last));
        if gap >= interval.saturating_mul(3) / 2 {
            self.light_run = 0;
        } else if gap < interval.saturating_mul(9) / 10 {
            self.light_run = self.light_run.saturating_add(1);
        }
        let late = self
            .slot
            .filter(|_| self.steady())
            .map_or(0, |slot| start.since(slot.plus(interval)))
            .min(interval / 2);
        self.slot = Some(Time(start.micros().saturating_sub(late)));
        self.last_frame = Some(start);
    }

    /// 当前档位下一拍的标称时刻。定时唤醒不用 due() 为采集抖动保留的提前量。
    pub(crate) fn next_slot(&self) -> Option<Time> {
        self.slot_start()
            .map(|at| at.plus(1_000_000 / u64::from(self.fps())))
    }

    /// 内容变化的下一拍，按上一帧实际用掉的字节付间隔。
    ///
    /// 内容装不进预算才降的帧率是为了管住字节：上一帧只用了预算的百分之几，就只欠这一档间隔的百分之几。
    /// 大帧照旧欠满一拍。只给零散的变化：连着提前 [`LIGHT_RUN`] 帧以后回到整拍，画面停过一拍半才重新给。
    /// 连续的视频一直提前，编码器按降了档的帧率分码率，攒几个小帧就发一个大帧：1 Mbps 上 13 KB 以上的帧
    /// 从 73 个多到 113 个（40 场），冻结跟着从 52 次多到 72 次。
    /// 间隔不短于 CPU 允许的帧率，CPU 降的档不放宽。
    pub(crate) fn content_slot(&self) -> Option<Time> {
        let full = 1_000_000 / u64::from(self.fps());
        let floor = 1_000_000 / u64::from(self.cpu_fps.min(self.max_fps).max(1));
        self.slot_start().map(|at| {
            let spent = if self.light_run < LIGHT_RUN {
                self.spent_permille
            } else {
                1000
            };
            let owed = full.saturating_mul(u64::from(spent)) / 1000;
            at.plus(owed.max(floor).min(full))
        })
    }

    /// 内容变化到时间了吗，留的余量和 [`Self::due`] 相同。
    pub(crate) fn content_due(&self, now: Time) -> bool {
        self.slot_start()
            .zip(self.content_slot())
            .is_none_or(|(at, slot)| now.since(at) >= slot.since(at).saturating_mul(9) / 10)
    }

    /// 开始编一帧（帧间隔从这里算）。
    pub const fn on_start(&mut self, now: Time) {
        self.frame_start = Some(now);
    }

    /// 硬件已收下一帧，成品稍后才取回：这一拍从提交时刻算。
    /// 取回成品不再另占一拍，否则编好的画面要白等一个帧间隔。
    pub fn on_submit(&mut self, start: Time) {
        self.started(start);
        self.spent_permille = 1000;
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
        let start = self.frame_start.take().unwrap_or(now);
        // 硬编成品稍后取回时，节拍已在提交时记过，不能被更早的时刻拉回去。
        self.started(start);
        self.spent_permille = size
            .saturating_mul(1000)
            .checked_div(budget)
            .and_then(|spent| u32::try_from(spent).ok())
            .map_or(1000, |spent| spent.min(1000));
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
                self.recovery = Recovery::default();
                self.cpu_fps = self.step_from(from, false);
                if self.fps() != from {
                    self.change = Some(format!(
                        "帧率 {from} → {}：CPU 跟不上（最近 5 秒编码占用 {usage}%）",
                        self.fps()
                    ));
                }
            }
            Some(Verdict::Underuse(usage)) if self.cpu_fps < self.max_fps => {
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
        let too_big = budget > 0 && size > budget.saturating_mul(OVER_BUDGET_TIMES);
        // 画质还有余地（QP 没到头）时，装不进先由画质让：不算进降帧率（也不算进降分辨率），但也不算“装得下”
        let quality_spent = qp.is_none_or(|q| q >= QP_QUALITY_SPENT);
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
                if self.fps() < from {
                    self.recovery = Recovery {
                        down: Some(now),
                        burst: self
                            .recovery
                            .down
                            .is_some_and(|last| now.since(last) <= BURST_US),
                        advanced: false,
                        window: None,
                    };
                }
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
        if now.since(since) >= UP_AFTER_US && self.fit_fps < self.max_fps {
            self.calm_since = Some(now);
            // 提前升档只改变第一档的生效时间，下一次正常升档要先抵扣这一档。
            if std::mem::take(&mut self.recovery).advanced {
                return;
            }
            self.fit_fps = self.step_from(self.fit_fps, true);
            if self.fps() != from {
                self.change = Some(format!(
                    "帧率 {from} → {}：装得下预算 {} 毫秒了",
                    self.fps(),
                    UP_AFTER_US / 1_000
                ));
            }
        }
    }

    /// 只恢复被同一阵突发挤掉的一档。由发送端排除重传、积压和缺报。
    pub(crate) fn recover_burst(&mut self, now: Time, size: usize, bps: u64, eligible: bool) {
        if !self.recovery.burst {
            return;
        }
        // 两次正常恢复的时间已过，之后的轻载不能归因于这次突发。
        if self
            .recovery
            .down
            .is_none_or(|t| now.since(t) > 2 * UP_AFTER_US)
        {
            self.recovery = Recovery::default();
            return;
        }
        let fps = self.fit_fps;
        let next = self.step_from(fps, true);
        if !eligible
            || bps == 0
            || fps < 20
            || next > self.cpu_fps.min(60)
            || next <= fps
            || self.strained != 0
            || self.recovery.down == Some(now)
        {
            self.recovery.window = None;
            return;
        }
        let interval = 1_000_000 / u64::from(fps);
        if self
            .recovery
            .window
            .is_some_and(|w| now.since(w.last) > interval * 3)
        {
            self.recovery.window = None;
        }
        let sample = self.recovery.window.get_or_insert(Headroom {
            start: now,
            last: now,
            frames: 0,
            load: 0,
            light: 0,
        });
        // 以每秒净编码预算评估下一档，不能借低帧率攒下的大帧预算。
        let usage = u64::try_from(size)
            .unwrap_or(u64::MAX)
            .saturating_mul(8000 * u64::from(next))
            .div_ceil(bps);
        sample.last = now;
        sample.frames = sample.frames.saturating_add(1);
        sample.load = sample.load.saturating_add(usage);
        sample.light = if usage <= 1000 {
            sample.light.saturating_add(1)
        } else {
            0
        };
        if now.since(sample.start) < OBSERVE_US {
            return;
        }
        let safe = sample.light >= DOWN_AFTER
            && sample.frames >= fps.div_ceil(2)
            && sample.load <= 800 * u64::from(sample.frames);
        self.recovery.window = None;
        if safe {
            self.recovery = Recovery {
                advanced: true,
                ..Recovery::default()
            };
            // 保留原始平稳起点，提前恢复不应拖慢下一次常规恢复。
            self.fit_fps = next;
            self.change = Some(format!(
                "帧率 {fps} → {next}：突发后连续 {} 毫秒有下一档的编码余量",
                OBSERVE_US / 1000
            ));
        }
    }

    /// 满档和单次降档无需查询网络状态。
    pub(crate) const fn can_recover_burst(&self) -> bool {
        self.recovery.burst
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
    fn next_slot_uses_start_and_full_interval_even_with_early_tick_tolerance() {
        let mut g = FpsGovernor::new(30);
        assert_eq!(g.next_slot(), None);
        g.on_start(Time(1_000));
        g.on_frame(Time(8_000), 7_000, false, 100, 100, Some(30));
        assert!(g.due(Time(32_000)));
        assert_eq!(g.next_slot(), Some(Time(34_333)));
    }

    #[test]
    fn small_frames_go_early_only_until_the_motion_is_sustained() {
        let mut g = lowered();
        let mut frame = |at| {
            g.on_start(Time(at));
            g.on_frame(Time(at + 5_000), 5_000, true, 1_000, 10_000, None);
            g.content_slot().unwrap().since(Time(at))
        };
        // 停过之后连着两帧提前，再往后等满一拍；等满一拍不算停过
        let waits = [200_000, 216_666, 233_332, 266_666, 300_000].map(&mut frame);
        assert_eq!(waits, [16_666, 16_666, 33_333, 33_333, 33_333]);
        assert_eq!(frame(360_000), 16_666);
    }

    #[test]
    fn a_late_start_does_not_push_the_next_slot() {
        let admitted = |on: bool| {
            let mut g = FpsGovernor::new(60);
            g.set_steady_slots(on);
            // 屏幕每 16.667 ms 出一幅，第二幅等编码线程晚了 5 ms 才开编
            g.on_submit(Time::ZERO);
            g.on_submit(Time(21_667));
            g.due(Time(33_333))
        };
        assert!(!admitted(false));
        assert!(admitted(true));
    }

    #[test]
    fn one_early_start_realigns_the_slots_with_the_screen() {
        let waits = |on: bool| {
            let mut g = FpsGovernor::new(60);
            g.set_steady_slots(on);
            // 画面开始连续变化前 5 ms，一帧补清占了拍子
            g.on_submit(Time(95_000));
            let mut waited = Vec::new();
            for i in 0..30 {
                let shown = Time(100_000 + i * 16_667);
                let at = if g.due(shown) || g.early_due(shown) {
                    shown
                } else {
                    g.next_slot().unwrap()
                };
                g.on_submit(at);
                waited.push(at.since(shown));
            }
            waited
        };
        assert!(waits(false).iter().all(|w| *w > 11_000));
        assert!(waits(true).iter().all(|w| *w == 0));
        // 每秒只有一次
        let mut g = FpsGovernor::new(60);
        g.set_steady_slots(true);
        g.on_submit(Time(1_000));
        assert!(g.early_due(Time(3_000)));
        g.on_submit(Time(3_000));
        assert!(!g.early_due(Time(900_000)) && g.early_due(Time(1_003_000)));
    }

    #[test]
    fn lateness_at_the_full_rate_does_not_shorten_a_lowered_slot() {
        let next = |on: bool| {
            let mut g = FpsGovernor::new(60);
            g.set_steady_slots(on);
            // 每一帧都等网络等了很久，第三帧起降到 30 帧
            for i in 0..3 {
                g.on_start(Time(i * 100_000));
                g.on_frame(Time(i * 100_000 + 5_000), 5_000, true, 30_000, 10_000, None);
            }
            assert_eq!(g.fps(), 30);
            (g.next_slot(), g.due(Time(229_000)))
        };
        assert_eq!(next(true), (Some(Time(233_333)), false));
        assert_eq!(next(true), next(false));
    }

    #[test]
    fn steady_slots_keep_the_rate_under_the_cap() {
        let mut g = FpsGovernor::new(60);
        g.set_steady_slots(true);
        let mut starts = Vec::new();
        // 每毫秒都有新画面，中间停过几次
        for ms in (0..2_000).filter(|ms| ms % 500 > 90) {
            let now = Time::from_millis(ms);
            if g.next_slot().is_none_or(|at| at <= now) {
                g.on_submit(now);
                starts.push(now);
            }
        }
        // 停顿之后最多早半拍，不攒更多
        assert!(starts.windows(2).all(|w| w[1].since(w[0]) >= 8_000));
        for w in starts.windows(12) {
            assert!(w[11].since(w[0]) >= 10 * 16_666, "{w:?}");
        }
    }

    /// 连着三帧装不进预算，60 → 30。
    fn lowered() -> FpsGovernor {
        let mut g = FpsGovernor::new(60);
        for i in 0..3 {
            g.on_start(Time(i * 20_000));
            g.on_frame(Time(i * 20_000 + 5_000), 5_000, true, 30_000, 10_000, None);
        }
        assert_eq!(g.fps(), 30);
        g
    }

    #[test]
    fn a_small_frame_owes_only_its_share_of_a_lowered_slot() {
        let mut g = lowered();
        // 刚发的是大帧：内容也要等满一拍
        assert_eq!(g.content_slot(), Some(Time(73_333)));
        assert!(!g.content_due(Time(60_000)));
        g.on_start(Time(100_000));
        g.on_frame(Time(105_000), 5_000, true, 1_000, 10_000, None);
        // 只用了一成预算，但不短于 60 帧的一拍；补清仍按 30 帧
        assert_eq!(g.content_slot(), Some(Time(116_666)));
        assert!(g.content_due(Time(116_000)) && !g.due(Time(116_000)));
        g.on_start(Time(200_000));
        g.on_frame(Time(205_000), 5_000, true, 8_000, 10_000, None);
        assert_eq!(g.content_slot(), Some(Time(226_666)));
        // 新提交的大小还不知道，按用满算
        g.on_submit(Time(230_000));
        assert_eq!(g.content_slot(), Some(Time(263_333)));
        // 没降档时两种节拍相同
        let mut full = FpsGovernor::new(60);
        full.on_start(Time::ZERO);
        full.on_frame(Time(5_000), 5_000, true, 1, 10_000, None);
        assert_eq!(full.content_slot(), full.next_slot());
    }

    #[test]
    fn paying_by_bytes_never_exceeds_the_lowered_byte_rate() {
        let budget = 10_000usize;
        let mut g = lowered();
        let (mut now, mut x, mut sent) = (1_000_000u64, 7u64, 0u64);
        let from = now;
        for _ in 0..2_000 {
            while !g.content_due(Time(now)) {
                now += 250;
            }
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let size = usize::try_from((x >> 33) % 10_001).unwrap();
            g.on_start(Time(now));
            g.fit_fps = 30;
            g.on_frame(Time(now), 0, true, size, budget, None);
            g.fit_fps = 30;
            sent += u64::try_from(size).unwrap();
        }
        // 原来的上限：每拍一份预算，含既有的 10% 提前量
        let slots = (now - from) / 30_000 + 1;
        assert!(
            sent <= slots * u64::try_from(budget).unwrap(),
            "{sent} {slots}"
        );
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

    fn after_burst(spacing: u64) -> FpsGovernor {
        let mut gov = FpsGovernor::new(60);
        for t in [
            0,
            20_000,
            40_000,
            spacing,
            spacing + 40_000,
            spacing + 80_000,
        ] {
            gov.on_frame(Time(t), 8000, true, 300_000, 90_000, None);
        }
        assert_eq!(gov.fps(), 20);
        gov
    }

    #[test]
    fn short_burst_only_advances_one_step_with_real_headroom() {
        let mut gov = after_burst(80_000);
        // 20 fps 下有余量，恢复至 30 fps 仍可保留超过两成预算。
        for i in 0..=12 {
            let t = Time(210_000 + i * 50_000);
            gov.on_frame(t, 8000, true, 40_000, 90_000, None);
            gov.recover_burst(t, 40_000, 16_000_000, true);
            assert_eq!(gov.fps(), if i == 12 { 30 } else { 20 });
        }
        // 满 1.5 秒的普通上调已提前使用，不能再升一次。
        for (t, expected) in [(1_710_000, 30), (3_209_999, 30), (3_210_000, 60)] {
            assert_eq!(
                gov.on_frame(Time(t), 8000, true, 10_000, 55_000, None),
                expected
            );
        }
    }

    #[test]
    fn measured_burst_needs_continuous_delivery_and_reacts_to_renewed_pressure() {
        let mut gov = after_burst(80_000);
        // W18 连降后的一小段变化帧。第一帧到最后一帧跨度 600209 µs。
        // 单帧偶尔偏大，但下一档平均仍有余量。反馈条件由调用方判断。
        for (dt, bytes, bps) in [
            (0, 26031, 9565600),
            (46133, 34646, 14735840),
            (105492, 34950, 12344480),
            (150138, 88583, 16058880),
            (200867, 64371, 15689120),
            (253985, 50824, 12149280),
            (304474, 53942, 14526400),
            (353586, 21859, 17645280),
            (401103, 56580, 15816640),
            (501321, 60445, 14791360),
            (551185, 26572, 14791360),
            (600209, 38228, 16332160),
        ] {
            let now = Time(2_200_000 + dt);
            gov.on_frame(now, 9000, true, bytes, 100_000, None);
            gov.recover_burst(now, bytes, bps, true);
            assert_eq!(gov.fps(), if dt == 600209 { 30 } else { 20 });
        }
        for i in 1..=3 {
            let t = Time(2_800_209 + i * 35_000);
            gov.on_frame(t, 8000, true, 150_000, 65_000, None);
            gov.recover_burst(t, 150_000, 16_000_000, false);
        }
        assert_eq!(gov.fps(), 20);
        assert!(!gov.can_recover_burst());
    }

    #[test]
    fn stale_burst_and_fresh_cpu_pressure_do_not_grant_headroom() {
        let mut g = after_burst(80_000);
        assert!(g.can_recover_burst());
        g.recover_burst(Time(4_000_000), 1, 10_000_000, true);
        assert!(!g.can_recover_burst());
        let mut g = after_burst(80_000);
        g.cpu_fps = 20;
        for i in 0..=12 {
            let time = Time(210_000 + i * 50_000);
            g.on_frame(time, 8000, true, 10_000, 90_000, None);
            g.recover_burst(time, 10_000, 16_000_000, true);
        }
        assert_eq!(g.limits().fit_fps, 20);
    }

    #[test]
    fn no_early_raise_on_pressure_sparse_delivery_or_separate_drops() {
        for (spacing, gap, size, rate, blocked) in [
            (800_000, 50_000, 20_000, 16_000_000, false),
            (80_000, 50_000, 60_000, 16_000_000, false),
            (80_000, 50_000, 20_000, 0, false),
            (80_000, 50_000, 20_000, 16_000_000, true),
            (80_000, 200_000, 20_000, 16_000_000, false),
        ] {
            let mut gov = after_burst(spacing);
            for i in 0..=600_000 / gap {
                let t = Time(spacing + 130_000 + i * gap);
                gov.on_frame(t, 8000, true, size, 90_000, None);
                gov.recover_burst(t, size, rate, !blocked || i != 9);
            }
            assert_eq!(gov.fps(), 20);
        }
    }
}
