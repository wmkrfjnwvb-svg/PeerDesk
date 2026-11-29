//! 硬件编码器补清晰什么时候算补完（与系统无关，有单元测试）。设计和数据见 `docs/research/H-hw-encoder-quality.md`。
//!
//! 只用在要我们帮着管码控的硬件编码器上（现在只有 Media Foundation，见 `HardwareEncoder::own_rate_control_needs_help`）；
//! VideoToolbox、VA-API 单独量过之前留在原来的规则（补 12 帧，或者帧很小就停）。
//!
//! 硬件编码器的码控在编码器里面，以前不知道 QP，只能“补 12 帧就停”。2026-11-29 用户实测（Windows Quick Sync）：
//! 12 帧只有 70–100 KB，96% 的情况最后一帧还有 1 KB 以上，画面远没有补清晰就不再发了。
//! 现在从码流里读片 QP（[`crate::slice_qp`]），按 QP 判断收敛，照 WebRTC 屏幕共享的
//! `video/quality_convergence_monitor.cc`：
//! - **静态门限**：QP 不高于 [`SHARP_QP`]，算清晰；
//! - **动态判断**：补清晰帧的 QP 不再下降——最近 [`WINDOW`] 帧的平均不低于之前 [`WINDOW`] 帧的平均，
//!   而且之前那几帧的平均不高于 [`PLATEAU_QP`]，算收敛（编码器在这个码率下到头了）。
//!
//! WebRTC 没收敛就一直按原帧率重复下去；我们每个状态都要有出口，另加：
//! - 帧很小（[`TINY_BYTES`] 以下）：编码器已经没有残差可出（原来就有的出口）；
//! - 一大半是填充数据：恒定码率的编码器在凑码率，不带画面信息，再发是白费流量；
//! - 帧数上限、字节上限：到了就停，结论记成“没收敛”，日志里看得到；
//! - QP 读不出（码流不认识）：退回原来的规则（[`FALLBACK_FRAMES`] 帧），日志里说明。
//!
//! 每次补清晰都有且只有一个结论（[`Verdict`]）。

use std::collections::VecDeque;

/// 片 QP 不高于它就算清晰。Chromium 给 Media Foundation 的 H.264 用的最小量化器是 16（`kH264MinQuantizer`），
/// Media Foundation 质量模式的 QP 下限也是 16；OpenH264 对照补到收敛时最后几帧是 QP 14–17（边缘 PSNR 37–38 dB）。
pub const SHARP_QP: u8 = 16;
/// 动态判断里“之前那几帧”的平均 QP 不高于它才算收敛：静态门限加最大 QP 的 6%（WebRTC 的 `alpha = 0.06`），16 + 3。
pub const PLATEAU_QP: u8 = 19;
/// 动态判断的窗口：之前、最近各这么多帧（WebRTC 的默认值）。
pub const WINDOW: usize = 6;
/// 补清晰的一帧小于这么多字节，说明已经补不出什么了。
pub const TINY_BYTES: usize = 64;
/// QP 读不出时最多补这么多帧（原来的规则）。
pub const FALLBACK_FRAMES: u32 = 12;
/// 一次补清晰最多这么久（按帧率换成帧数）：3 秒。OpenH264 对照 0.6–0.8 秒补完；到 3 秒还没完，说明这个码率补不动。
pub const CAP_MS: u32 = 3_000;
/// 一次补清晰最多发这么多字节：每个像素 1 字节（2240×1400 约 3.1 MB；OpenH264 对照补完要 1.2–1.4 MB）。
pub const CAP_BYTES_PER_PIXEL: u64 = 1;

/// 一次补清晰为什么结束。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// QP 到了静态门限：清晰了。
    Sharp,
    /// QP 不再下降，而且已经够低：收敛了。
    Plateau,
    /// 帧很小：编码器没有残差可出了。
    Tiny,
    /// 一大半是填充数据：编码器在凑码率。
    Filler,
    /// QP 读不出，按帧数停（原来的规则）。
    NoQp,
    /// 到了时间上限还没收敛。
    TimeCap,
    /// 到了字节上限还没收敛。
    ByteCap,
}

impl Verdict {
    /// 日志里的说法。
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::Sharp => "清晰了：QP 到了门限",
            Self::Plateau => "收敛了：QP 不再下降",
            Self::Tiny => "补完了：帧已经很小",
            Self::Filler => "停下：编码器在出填充数据",
            Self::NoQp => "按帧数停：码流里读不出 QP",
            Self::TimeCap => "没收敛：到了时间上限",
            Self::ByteCap => "没收敛：到了字节上限",
        }
    }

    /// 画面是不是补清晰了（没收敛的三种不算）。
    #[must_use]
    pub const fn sharp(self) -> bool {
        matches!(self, Self::Sharp | Self::Plateau | Self::Tiny)
    }
}

/// 一次补清晰的进度。画面一变就 [`Self::reset`]，每出一个补清晰的帧调一次 [`Self::on_refine`]。
#[derive(Debug, Clone, Default)]
pub struct RefineMonitor {
    /// 补清晰帧的 QP（最多两个窗口）。
    window: VecDeque<u8>,
    frames: u32,
    bytes: u64,
    /// 第一帧、最近一帧的 QP（日志用）。
    first_qp: Option<u8>,
    last_qp: Option<u8>,
}

impl RefineMonitor {
    /// 画面变了（或者出了关键帧）：重新开始。
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// 这一次补清晰到现在：（帧数，字节数，第一帧的 QP，最近一帧的 QP）。
    #[must_use]
    pub const fn progress(&self) -> (u32, u64, Option<u8>, Option<u8>) {
        (self.frames, self.bytes, self.first_qp, self.last_qp)
    }

    /// 只记账（帧数、字节数、第一帧和最近一帧的 QP），不下结论：按原来的规则补清晰的编码器（见
    /// `HardwareEncoder::own_rate_control_needs_help`）用它，补完时把这些写进日志。
    pub fn record(&mut self, qp: Option<u8>, bytes: usize) {
        self.frames = self.frames.saturating_add(1);
        self.bytes = self
            .bytes
            .saturating_add(u64::try_from(bytes).unwrap_or(u64::MAX));
        if let Some(q) = qp {
            self.first_qp = self.first_qp.or(Some(q));
            self.last_qp = Some(q);
        }
    }

    /// 出了一个补清晰的帧：`qp` 是码流里读到的片 QP，`bytes` 是帧的字节数，其中 `filler` 字节是填充数据；
    /// `pixels` 是画面像素数，`fps` 是帧率。记账（[`Self::record`]），返回结论；还要接着补时为 `None`。
    pub fn on_refine(
        &mut self,
        qp: Option<u8>,
        bytes: usize,
        filler: usize,
        pixels: u64,
        fps: u32,
    ) -> Option<Verdict> {
        self.record(qp, bytes);
        if bytes < TINY_BYTES {
            return Some(Verdict::Tiny);
        }
        if filler.saturating_mul(2) >= bytes {
            return Some(Verdict::Filler);
        }
        let Some(q) = qp else {
            // 读不出 QP：窗口作废（不拿隔开的帧拼在一起比），按原来的帧数规则
            self.window.clear();
            return (self.frames >= FALLBACK_FRAMES).then_some(Verdict::NoQp);
        };
        if q <= SHARP_QP {
            return Some(Verdict::Sharp);
        }
        self.window.push_back(q);
        if self.window.len() > WINDOW * 2 {
            self.window.pop_front();
        }
        if self.window.len() > WINDOW {
            let recent = self.window.len() - WINDOW;
            let sum = |it: &mut dyn Iterator<Item = &u8>| it.map(|q| u64::from(*q)).sum::<u64>();
            let past_n = u64::try_from(recent).unwrap_or(1);
            let recent_n = u64::try_from(WINDOW).unwrap_or(1);
            let past = sum(&mut self.window.iter().take(recent));
            let last = sum(&mut self.window.iter().skip(recent));
            // 平均值相比，交叉相乘免得用小数：past / past_n <= last / recent_n
            let not_falling = past.saturating_mul(recent_n) <= last.saturating_mul(past_n);
            let low_enough = past <= u64::from(PLATEAU_QP).saturating_mul(past_n);
            if not_falling && low_enough {
                return Some(Verdict::Plateau);
            }
        }
        if u64::from(self.frames).saturating_mul(1000)
            >= u64::from(CAP_MS).saturating_mul(u64::from(fps.max(1)))
        {
            return Some(Verdict::TimeCap);
        }
        if self.bytes >= pixels.saturating_mul(CAP_BYTES_PER_PIXEL) {
            return Some(Verdict::ByteCap);
        }
        None
    }
}

/// 恒定码率的硬件编码器补清晰时用不满预算（Quick Sync 实测：补清晰的帧只有预算的 13–32%），就把给它的码率临时抬高，
/// 让实际出的量接近预算。按结果调（实际字节数和预算比），不写死倍数；画面一变就回到 1 倍。
///
/// 一个信号只表示一件事：这里只看“补清晰的帧比预算小多少”。帧里一大半是填充数据时补清晰已经结束（[`Verdict::Filler`]），
/// 不会走到这里再抬。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefineBoost {
    permille: u32,
}

/// 最多抬到这么多倍（千分比）。4 倍：实测最少用到预算的八分之一，抬 4 倍后大致能用到一半以上；
/// 再高的话编码器真把它用满时一帧是预算的好几倍。
pub const BOOST_MAX_PERMILLE: u32 = 4_000;
/// 每次调整的步子（千分比）：1.5 倍。
const BOOST_STEP_PERMILLE: u32 = 1_500;

impl Default for RefineBoost {
    fn default() -> Self {
        Self { permille: 1000 }
    }
}

impl RefineBoost {
    /// 画面变了：回到 1 倍。
    pub fn reset(&mut self) {
        self.permille = 1000;
    }

    /// 现在的倍数（千分比）。
    #[must_use]
    pub const fn permille(&self) -> u32 {
        self.permille
    }

    /// 补清晰时给编码器的码率。
    #[must_use]
    pub fn apply(&self, bps: u64, max_bps: u64) -> u64 {
        (bps.saturating_mul(u64::from(self.permille)) / 1000).min(max_bps.max(bps))
    }

    /// 出了一个补清晰的帧：`bytes` 字节，预算 `budget` 字节。不到预算的一半就抬一步，超过预算就降一步。
    pub fn on_refine(&mut self, bytes: usize, budget: usize) {
        if bytes.saturating_mul(2) < budget {
            self.permille =
                (self.permille.saturating_mul(BOOST_STEP_PERMILLE) / 1000).min(BOOST_MAX_PERMILLE);
        } else if bytes > budget {
            self.permille = (self.permille.saturating_mul(1000) / BOOST_STEP_PERMILLE).max(1000);
        }
    }
}

/// 自己管码控的硬件编码器有没有跟着我们给的码率走。
///
/// 2026-11-29 用户 14 场 Quick Sync 会话：打开时每帧预算在 7 KB 以上的 7 场，之后平均帧大小是**打开时**每帧预算的 0.95–0.99 倍，
/// 和后来的码率目标（高出 2–5 倍）无关——运行中改码率（`AVEncCommonMeanBitRate`）对它不起作用，编码器一直按打开时的码率编。
/// 会话是按 1 Mbps 起步打开的，所以整场都糊。接口不报错时光看返回值发现不了，只能看结果：
/// - **饿着**：我们要的码率已经是打开时的 [`FOLLOW_RATIO_PERMILLE`] 以上，可连续 [`FOLLOW_FRAMES`] 帧都不到预算的一半、
///   而且 QP 还高（[`STARVED_QP`] 以上，不是画面简单用不着）；
/// - **撑着**：我们要的码率已经降到打开时的那么多分之一以下，可连续那么多帧都超过预算的两倍。
///
/// 两种都只有一个办法：按现在的码率重开编码器（出一个关键帧）。重开之后“打开时的码率”就是现在的码率，
/// 条件不再成立，所以不会连着重开（出口）。码率没怎么变时不判：那是编码器自己的码控习惯，重开也没用。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RateFollow {
    starved: u32,
    overfed: u32,
}

/// 要的码率和打开时差到这么多倍（千分比）才判。
pub const FOLLOW_RATIO_PERMILLE: u64 = 1_500;
/// 连续这么多帧。
pub const FOLLOW_FRAMES: u32 = 12;
/// QP 不低于它才算“饿着”（比收敛的门限 [`PLATEAU_QP`] 高一截：QP 已经低了说明画面够清晰，字节少是因为内容简单）。
pub const STARVED_QP: u8 = 28;

/// [`RateFollow`] 的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mismatch {
    /// 码率抬了，编码器没跟上。
    Starved,
    /// 码率降了，编码器没跟着降。
    Overfed,
}

impl RateFollow {
    /// 重新开始数（编码器刚打开）。
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// 出了一帧（不是关键帧）：`bytes` 字节、预算 `budget` 字节、片 QP `qp`；现在要的码率 `asked_bps`，
    /// 编码器打开时的码率 `opened_bps`。读不出 QP 的帧不算“饿着”（没有证据说它还糊）。
    pub fn on_frame(
        &mut self,
        bytes: usize,
        budget: usize,
        qp: Option<u8>,
        asked_bps: u64,
        opened_bps: u64,
    ) -> Option<Mismatch> {
        let raised =
            asked_bps.saturating_mul(1000) >= opened_bps.saturating_mul(FOLLOW_RATIO_PERMILLE);
        let lowered =
            asked_bps.saturating_mul(FOLLOW_RATIO_PERMILLE) <= opened_bps.saturating_mul(1000);
        let hungry =
            raised && bytes.saturating_mul(2) < budget && qp.is_some_and(|q| q >= STARVED_QP);
        self.starved = if hungry { self.starved + 1 } else { 0 };
        let stuffed = lowered && bytes > budget.saturating_mul(2);
        self.overfed = if stuffed { self.overfed + 1 } else { 0 };
        if self.starved >= FOLLOW_FRAMES {
            self.reset();
            Some(Mismatch::Starved)
        } else if self.overfed >= FOLLOW_FRAMES {
            self.reset();
            Some(Mismatch::Overfed)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_follow_sees_an_encoder_stuck_at_its_opening_rate() {
        let mut f = RateFollow::default();
        // 打开时 1 Mbps，现在要 7.4 Mbps；每帧 3 KB、预算 15 KB、QP 38：第 12 帧判“饿着”
        for i in 1..=12 {
            let got = f.on_frame(3_000, 15_000, Some(38), 7_400_000, 1_000_000);
            assert_eq!(got, (i == 12).then_some(Mismatch::Starved), "第 {i} 帧");
        }
        // 判完从头数
        assert_eq!(f, RateFollow::default());
        // 不算饿着的几种：码率没怎么变；QP 已经低了；读不出 QP；用到了预算的一半以上——中间断一帧就重新数
        for (bytes, qp, asked) in [
            (3_000, Some(38), 1_400_000),
            (3_000, Some(20), 7_400_000),
            (3_000, None, 7_400_000),
            (8_000, Some(38), 7_400_000),
        ] {
            for _ in 0..11 {
                assert_eq!(
                    f.on_frame(3_000, 15_000, Some(38), 7_400_000, 1_000_000),
                    None
                );
            }
            assert_eq!(f.on_frame(bytes, 15_000, qp, asked, 1_000_000), None);
        }
        // 码率降了、编码器还按原来的出：连续 12 帧超过预算两倍判“撑着”；码率没降到三分之二以下不判
        for i in 1..=12 {
            let got = f.on_frame(40_000, 15_000, Some(20), 7_400_000, 20_000_000);
            assert_eq!(got, (i == 12).then_some(Mismatch::Overfed), "第 {i} 帧");
        }
        for _ in 0..30 {
            assert_eq!(
                f.on_frame(40_000, 15_000, Some(20), 7_400_000, 9_000_000),
                None
            );
        }
        f.reset();
    }

    const PIXELS: u64 = 2240 * 1400;

    fn feed(m: &mut RefineMonitor, qps: &[u8], bytes: usize) -> (usize, Option<Verdict>) {
        for (i, q) in qps.iter().enumerate() {
            if let Some(v) = m.on_refine(Some(*q), bytes, 0, PIXELS, 60) {
                return (i + 1, Some(v));
            }
        }
        (qps.len(), None)
    }

    #[test]
    fn stops_when_qp_reaches_the_sharp_threshold() {
        let mut m = RefineMonitor::default();
        // QP 每帧降 1，像 OpenH264 对照那样：到 16 那一帧结束，远超过原来的 12 帧
        let qps: Vec<u8> = (16..=44).rev().collect();
        assert_eq!(feed(&mut m, &qps, 30_000), (29, Some(Verdict::Sharp)));
        assert_eq!(m.progress(), (29, 29 * 30_000, Some(44), Some(16)));
        assert!(Verdict::Sharp.sharp());
    }

    #[test]
    fn stops_when_qp_stops_falling_and_is_low_enough() {
        // 降到 18 之后不动：之前 6 帧平均 18 ≤ 19，最近 6 帧不比它低
        let mut m = RefineMonitor::default();
        let mut qps = vec![30, 26, 22, 20];
        qps.extend([18; 20]);
        let (n, v) = feed(&mut m, &qps, 5_000);
        assert_eq!(v, Some(Verdict::Plateau));
        // 窗口里要等前面的高 QP 滑出去：之前 6 帧全是 18 时才成立
        assert_eq!(n, 16);
        // 停在 30 不动：不够低，不算收敛，补到时间上限（60 帧时 3 秒是 180 帧），结论是没收敛
        let mut m = RefineMonitor::default();
        let (n, v) = feed(&mut m, &[30; 400], 5_000);
        assert_eq!((n, v), (180, Some(Verdict::TimeCap)));
        assert!(!Verdict::TimeCap.sharp());
        // 还在降（每两帧降 1）：不算收敛
        let mut m = RefineMonitor::default();
        let falling: Vec<u8> = (0..24).map(|i| 30 - i / 2).collect();
        assert_eq!(feed(&mut m, &falling, 5_000).1, None);
    }

    #[test]
    fn has_an_exit_for_tiny_frames_filler_byte_cap_and_unreadable_qp() {
        let mut m = RefineMonitor::default();
        assert_eq!(
            m.on_refine(Some(30), 63, 0, PIXELS, 60),
            Some(Verdict::Tiny)
        );
        // 一半以上是填充数据
        let mut m = RefineMonitor::default();
        assert_eq!(m.on_refine(Some(30), 5_303, 100, PIXELS, 60), None);
        assert_eq!(
            m.on_refine(Some(30), 5_303, 2_700, PIXELS, 60),
            Some(Verdict::Filler)
        );
        // 字节上限：每像素 1 字节
        let mut m = RefineMonitor::default();
        let mut got = None;
        let mut n = 0;
        while got.is_none() {
            n += 1;
            got = m.on_refine(Some(40 - (n % 2)), 400_000, 0, PIXELS, 60);
        }
        assert_eq!((n, got), (8, Some(Verdict::ByteCap)));
        // 读不出 QP：原来的 12 帧；中间读得出的那几帧不和前后拼成窗口
        let mut m = RefineMonitor::default();
        for i in 1..12 {
            let qp = (i == 5).then_some(30);
            assert_eq!(m.on_refine(qp, 5_000, 0, PIXELS, 60), None, "第 {i} 帧");
        }
        assert_eq!(m.on_refine(None, 5_000, 0, PIXELS, 60), Some(Verdict::NoQp));
        assert_eq!(m.progress().2, Some(30));
        m.reset();
        assert_eq!(m.progress(), (0, 0, None, None));
        // 每个结论都有说法
        for v in [
            Verdict::Sharp,
            Verdict::Plateau,
            Verdict::Tiny,
            Verdict::Filler,
            Verdict::NoQp,
            Verdict::TimeCap,
            Verdict::ByteCap,
        ] {
            assert!(!v.text().is_empty());
        }
        assert!(Verdict::Plateau.sharp() && Verdict::Tiny.sharp());
        assert!(!Verdict::Filler.sharp() && !Verdict::NoQp.sharp() && !Verdict::ByteCap.sharp());
    }

    #[test]
    fn boost_follows_how_much_of_the_budget_was_used() {
        let mut b = RefineBoost::default();
        assert_eq!(b.apply(8_000_000, 30_000_000), 8_000_000);
        // 只用了预算的四分之一：一步一步抬，最多 4 倍
        for want in [1500, 2250, 3375, 4000, 4000] {
            b.on_refine(3_000, 12_000);
            assert_eq!(b.permille(), want);
        }
        // 不超过码率上限；上限比现在的码率还低时不往下压
        assert_eq!(b.apply(8_000_000, 30_000_000), 30_000_000);
        assert_eq!(b.apply(8_000_000, 5_000_000), 8_000_000);
        // 用到一半以上、没超：不动；超了：降一步，不低于 1 倍
        b.on_refine(8_000, 12_000);
        assert_eq!(b.permille(), 4000);
        for want in [2666, 1777, 1184, 1000, 1000] {
            b.on_refine(13_000, 12_000);
            assert_eq!(b.permille(), want);
        }
        b.on_refine(1, 12_000);
        b.reset();
        assert_eq!(b.permille(), 1000);
    }
}
