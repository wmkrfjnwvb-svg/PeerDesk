//! 仿 VideoToolbox 的“硬件编码器”：仿真里复现 Mac 硬件编码器的码控脾气（平均码率、窗口放不下就整帧丢、异步晚一帧交出），
//! 用来复现和验收“硬件编码器丢帧后的码率下限”（`peerdesk_media` 的 `hw_floor`）。
//!
//! 内部用 openh264 逐帧给 QP 编（结果在任何机器上都一样），QP 由这里的简化码控定，不是 VideoToolbox 的真实算法
//! （苹果没有公开）。下面每一条都对着真实记录定，和真机的差别写在后面。
//!
//! 依据：
//! - **窗口放不下就整帧丢**：`peerdesk_media` 的 `HW_FRAME_FLOOR_PIXELS_PER_BYTE` 注释（2026-11-27 用户日志，Mac
//!   2880×1800，344 kbps 时 100 ms 的窗口只有 4.3 KB，编码器编 30–50 帧/秒、出帧 0）。窗口取 [`WINDOW_US`] = 100 ms。
//! - **空窗口什么帧都收**：2026-12-06 Mac 记录（Intel Iris Plus 645，2880×1800，中继、蜂窝）开头 970×606 的
//!   第一个关键帧 14867 字节在 629 kbps 下照样交出（100 ms 窗口只有 7.9 KB），之后 3 帧被丢；CI 实测 300 kbps 时
//!   第一个关键帧 94786 字节也交出了（`peerdesk_media::vt` 的注释）。所以“丢不丢”看窗口里已经有的，第一帧不丢。
//! - **晚一帧交出**（[`LAG`]）：同一份记录里 2880×1800 的编码器连着两帧都报“在 6366 kbps 下丢了”，第二帧交进去时
//!   新码率还没送到，说明丢帧的结论比交帧晚一帧（Intel 上 VideoToolbox 是异步回调）。
//! - **每帧目标**：平均码率 ÷ 期望帧率（`ExpectedFrameRate`，产品设的是采集帧率）；关键帧是它的 [`KEY_TARGET_X`] 倍。
//!   同一份记录里 21–30 Mbps、60 帧时变化帧 33–66 KB（每帧目标 44–62 KB）、关键帧 160–230 KB（约 3 倍）。
//! - **QP 范围**：同一份记录里补清晰从 QP 43 收敛到 16，平时 19–30；下限取 [`MIN_QP`]，上限跟着
//!   [`HardwareEncoder::set_max_qp`]（产品给 VideoToolbox 设 `MaxAllowedFrameQP`）。
//!
//! 和真机的差别：
//! - 丢帧在编码前按预测大小决定（openh264 编出来的帧已经进了参考帧，编完再丢会让接收端解错；VideoToolbox 丢的帧
//!   不进参考）。预测用同类帧上一次的大小按 QP 换算，窗口里已经有的字节占大头，预测误差影响不大。
//! - QP 按这一帧画面变了多少（和上一个编出的帧比，每 4×4 取一个像素）和学到的系数预测大小，取放得进目标的最小 QP：
//!   硬件编码器编之前会先量一遍画面复杂度再定 QP。第一版只按上一帧大小调 QP（不看这一帧变了多少），
//!   打字、补清晰把 QP 压到最低后来一帧滚动就是 750 KB，比实测（重的时候 67–115 KB、关键帧 160–230 KB）大三倍，
//!   量尺不像，改成现在这样。
//! - 变化帧的 QP 一帧最多降 [`QP_DOWN_MAX`]：同一份记录里补清晰 12 帧从 QP 43 降到 16（一帧约 2.3）。不限的话关键帧（QP 30）
//!   之后第一个变化帧直接降到 16，整幅画面都要补，编出 600 KB。
use std::cell::{Cell, RefCell};

use peerdesk_media::backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted};
use peerdesk_media::soft::OpenH264Backend;
use peerdesk_media::HardwareEncoder;

/// 码控窗口（微秒）：任意这么长里按平均码率能发的量，窗口里放不下就整帧丢。
pub const WINDOW_US: u64 = 100_000;
/// 关键帧的目标是变化帧的几倍。
pub const KEY_TARGET_X: u64 = 3;
/// 最小 QP。
pub const MIN_QP: u8 = 16;
/// 刚打开时的 QP。
pub const START_QP: u8 = 30;
/// 晚几帧交出（只支持 0 和 1）。
pub const LAG: bool = true;
/// 变化帧的 QP 一帧最多降这么多（往上不限）。
pub const QP_DOWN_MAX: u8 = 3;
/// 量画面变了多少时的取样间隔（横竖各隔几个像素取一个）。
const SAMPLE_STEP: usize = 4;

thread_local! {
    /// 仿真时钟（微秒）：会话编帧前设（见 [`set_now`]），码控按它算两帧之间漏掉多少。仿真一个会话在一个线程上跑。
    static NOW_US: Cell<u64> = const { Cell::new(0) };
    /// 正在编帧的是哪一对（几对共享网络时分开记）。
    static PAIR: Cell<usize> = const { Cell::new(0) };
}

/// 会话编帧前告诉这里现在几点（仿真时钟，微秒）、是哪一对。没用仿 VideoToolbox 编码器的场景设了也没有影响。
pub fn set_now(us: u64, pair: usize) {
    NOW_US.with(|n| n.set(us));
    PAIR.with(|p| p.set(pair));
}

fn now_us() -> u64 {
    NOW_US.with(Cell::get)
}

/// 一次交帧（逐帧记录，量尺用）：什么时候、给的码率（含发送端的下限）、尺寸、丢没丢、编出多少字节。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VtEvent {
    /// 哪一对。
    pub pair: usize,
    /// 仿真时间（微秒）。
    pub at_us: u64,
    /// 交帧时给编码器的码率（比特每秒）：发送端的码率和硬件编码器码率下限里大的那个。
    pub bps: u64,
    /// 编码尺寸。
    pub size: (u32, u32),
    /// 整帧丢了。
    pub dropped: bool,
    /// 编出的字节（丢了为 0）。
    pub bytes: u64,
    /// 是关键帧。
    pub key: bool,
    /// 这一帧定的 QP 和当时的 QP 上限。
    pub qp: u8,
    pub max_qp: u8,
    /// 按这个 QP 预测的字节、交帧前窗口里已有的字节、窗口能放的字节（丢不丢就看这三个）。
    pub predicted: u64,
    pub fill: u64,
    pub window: u64,
}

thread_local! {
    /// 这个线程上交过的帧（[`take_log`] 取走）。
    static LOG: RefCell<Vec<VtEvent>> = const { RefCell::new(Vec::new()) };
}

/// 取走这个线程上记下的交帧（一个会话跑完后取；开始前先取一次清掉）。
#[must_use]
pub fn take_log() -> Vec<VtEvent> {
    LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))
}

fn log_event(e: VtEvent) {
    LOG.with(|l| l.borrow_mut().push(e));
}

/// 仿 VideoToolbox 的编码器（见模块文档）。
pub struct VtLike {
    inner: OpenH264Backend,
    size: (u32, u32),
    fps: u32,
    max_qp: u8,
    /// 大小系数（见 [`coefficient`]）：关键帧、变化帧各一个，还没编过为 `None`。
    k_key: Option<u128>,
    k_p: Option<u128>,
    /// 上一个编出的帧的亮度（量这一帧变了多少）。
    prev_luma: Vec<u8>,
    /// 上一个编出的帧的 QP。
    last_qp: Option<u8>,
    /// 码控窗口里现在有多少字节。
    fill: u64,
    /// 上一次交帧的仿真时间。
    last_at: Option<u64>,
    /// 晚一帧交出：上一帧的结果（空码流是丢了）。
    held: Option<(Vec<u8>, bool)>,
    drained: bool,
    token: u64,
    first: bool,
    /// 计数：丢了几帧（测试和汇总用）。
    dropped: u64,
}

impl std::fmt::Debug for VtLike {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VtLike")
            .field("size", &self.size)
            .field("fill", &self.fill)
            .field("k", &(self.k_key, self.k_p))
            .finish_non_exhaustive()
    }
}

/// 打开（[`peerdesk_media::HardwareOpener`] 的签名：宽、高、帧率、码率）。
///
/// # Errors
/// openh264 打不开。
pub fn open(w: u32, h: u32, fps: u32, bps: u64) -> Result<Box<dyn HardwareEncoder>, String> {
    let mut inner = OpenH264Backend::new();
    let size = (
        u16::try_from(w).map_err(|_| "画面太大".to_owned())?,
        u16::try_from(h).map_err(|_| "画面太大".to_owned())?,
    );
    inner
        .reconfigure(size, Rates { bps, fps })
        .map_err(|e| format!("{e:?}"))?;
    Ok(Box::new(VtLike {
        inner,
        size: (w, h),
        fps: fps.max(1),
        max_qp: 51,
        k_key: None,
        k_p: None,
        prev_luma: Vec::new(),
        last_qp: None,
        fill: 0,
        last_at: None,
        held: None,
        drained: false,
        token: 0,
        first: true,
        dropped: 0,
    }))
}

/// 2^(qp/6) × 10^6（6 个 QP 一倍）。
#[must_use]
pub fn pow6(qp: u8) -> u128 {
    (0..qp).fold(1_000_000u128, |v, _| v * 11_225 / 10_000)
}

/// 大小系数：`qp` 编、画面变了 `activity` 个取样点时编出 `bytes` 字节，字节 ≈ 系数 × 变化量 ÷ 2^(qp/6)。
#[must_use]
pub fn coefficient(bytes: u64, qp: u8, activity: u64) -> u128 {
    u128::from(bytes) * pow6(qp) / u128::from(activity.max(1))
}

/// 按系数预测 `qp` 编出多少字节。
#[must_use]
pub fn predict(k: u128, activity: u64, qp: u8) -> u64 {
    u64::try_from(k * u128::from(activity.max(1)) / pow6(qp).max(1)).unwrap_or(u64::MAX)
}

/// 放得进 `target` 的最小 QP（在 `lo`..=`hi` 里；都放不进取 `hi`）。没学到系数时用 [`START_QP`]。
#[must_use]
pub fn choose_qp(k: Option<u128>, activity: u64, target: u64, lo: u8, hi: u8) -> u8 {
    let hi = hi.max(lo);
    let Some(k) = k else {
        return START_QP.clamp(lo, hi);
    };
    (lo..=hi)
        .find(|q| predict(k, activity, *q) <= target)
        .unwrap_or(hi)
}

/// 画面变了多少：`cur` 和 `prev`（同尺寸的亮度）每 [`SAMPLE_STEP`]×[`SAMPLE_STEP`] 取一个点，不同的点数；
/// 没有上一帧（或尺寸不同）时是全部取样点。
#[must_use]
pub fn activity(prev: &[u8], cur: &[u8], w: usize) -> u64 {
    let rows = cur.chunks_exact(w.max(1)).step_by(SAMPLE_STEP);
    if prev.len() != cur.len() {
        let per_row = w.div_ceil(SAMPLE_STEP);
        return u64::try_from(rows.count().saturating_mul(per_row)).unwrap_or(u64::MAX);
    }
    let before = prev.chunks_exact(w.max(1)).step_by(SAMPLE_STEP);
    let changed: usize = rows
        .zip(before)
        .map(|(a, b)| {
            a.iter()
                .step_by(SAMPLE_STEP)
                .zip(b.iter().step_by(SAMPLE_STEP))
                .filter(|(x, y)| x != y)
                .count()
        })
        .sum();
    u64::try_from(changed).unwrap_or(u64::MAX)
}

/// NV12 换成 I420 的三个平面；长度对不上时为 `None`。
fn split_nv12(nv12: &[u8], w: usize, h: usize) -> Option<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    let luma = w.checked_mul(h)?;
    let chroma = (w / 2).checked_mul(h / 2)?;
    let y = nv12.get(..luma)?;
    let uv = nv12.get(luma..luma.checked_add(chroma.checked_mul(2)?)?)?;
    let mut u = Vec::with_capacity(chroma);
    let mut v = Vec::with_capacity(chroma);
    for pair in uv.chunks_exact(2) {
        if let [a, b] = pair {
            u.push(*a);
            v.push(*b);
        }
    }
    Some((y.to_vec(), u, v))
}

impl VtLike {
    /// 这一帧的结论：（码流，是不是关键帧），空码流是丢了。
    fn one(&mut self, nv12: &[u8], bps: u64, force_key: bool) -> Result<(Vec<u8>, bool), String> {
        let now = now_us();
        let frame_us = 1_000_000 / u64::from(self.fps);
        let dt = match self.last_at {
            Some(at) if now > at => now - at,
            _ => frame_us,
        };
        self.last_at = Some(now);
        let leak = u128::from(bps) * u128::from(dt) / 8_000_000;
        self.fill = self
            .fill
            .saturating_sub(u64::try_from(leak).unwrap_or(u64::MAX));
        let window = bps.saturating_mul(WINDOW_US) / 8_000_000;
        let per_frame = (bps / 8 / u64::from(self.fps)).max(1);
        let key = force_key || self.first;
        let (w, h) = (
            usize::try_from(self.size.0).unwrap_or(0),
            usize::try_from(self.size.1).unwrap_or(0),
        );
        let (y, u, v) = split_nv12(nv12, w, h).ok_or("NV12 画面的大小和尺寸对不上")?;
        // 关键帧整幅都要编：和“没有上一帧”一样算
        let act = activity(if key { &[] } else { &self.prev_luma }, &y, w);
        let (k, target) = if key {
            (self.k_key, per_frame.saturating_mul(KEY_TARGET_X))
        } else {
            (self.k_p.or(self.k_key), per_frame)
        };
        let hi = self.max_qp.max(MIN_QP);
        // 变化帧一帧最多降 QP_DOWN_MAX
        let lo = match (key, self.last_qp) {
            (false, Some(last)) => last.saturating_sub(QP_DOWN_MAX).clamp(MIN_QP, hi),
            _ => MIN_QP,
        };
        let qp = choose_qp(k, act, target, lo, hi);
        let predicted = k.map_or(target, |k| predict(k, act, qp));
        // 窗口里已经有东西、再放这一帧就超了：整帧丢（不编，不进参考帧）
        let mut event = VtEvent {
            pair: PAIR.with(Cell::get),
            at_us: now,
            bps,
            size: self.size,
            dropped: false,
            bytes: 0,
            key: false,
            qp,
            max_qp: hi,
            predicted,
            fill: self.fill,
            window,
        };
        if self.fill > 0 && self.fill.saturating_add(predicted) > window {
            self.dropped += 1;
            event.dropped = true;
            log_event(event);
            return Ok((Vec::new(), false));
        }
        self.token = self.token.wrapping_add(1);
        let ask = FrameAsk {
            token: self.token,
            budget: usize::MAX,
            qp: Some(qp),
            keyframe: key,
        };
        let got = self
            .inner
            .submit(
                FrameInput::I420 {
                    y: &y,
                    u: &u,
                    v: &v,
                },
                ask,
            )
            .map_err(|e| format!("{e:?}"))?;
        let out = match got {
            Submitted::Ready(Finished::Frame(f)) => f,
            Submitted::Ready(Finished::Dropped { .. }) | Submitted::Pending => {
                return Err("openh264 没有当场出帧".into())
            }
        };
        self.first = false;
        let bytes = u64::try_from(out.data.len()).unwrap_or(u64::MAX);
        self.fill = self.fill.saturating_add(bytes);
        event.bytes = bytes;
        event.key = out.key;
        log_event(event);
        // 学系数：和上一次的平均（单帧的偏差不至于把下一帧带偏太多）
        let measured = coefficient(bytes, qp, act);
        let learn = |old: Option<u128>| Some(old.map_or(measured, |o| (o + measured) / 2));
        if out.key {
            self.k_key = learn(self.k_key);
        } else {
            self.k_p = learn(self.k_p);
        }
        self.prev_luma = y;
        self.last_qp = Some(qp);
        Ok((out.data, out.key))
    }

    /// 丢了几帧。
    #[must_use]
    pub const fn dropped(&self) -> u64 {
        self.dropped
    }
}

impl HardwareEncoder for VtLike {
    fn name(&self) -> &str {
        "仿 VideoToolbox（openh264）"
    }

    fn set_max_qp(&mut self, qp: Option<u8>) {
        self.max_qp = qp.unwrap_or(51).clamp(MIN_QP, 51);
    }

    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn encode(
        &mut self,
        nv12: &[u8],
        bps: u64,
        force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        let out = self.one(nv12, bps, force_key)?;
        self.drained = false;
        Ok(if LAG {
            self.held.replace(out)
        } else {
            Some(out)
        })
    }

    fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
        Ok(if self.drained { self.held.take() } else { None })
    }

    fn drain(&mut self) -> Result<(), String> {
        self.drained = true;
        Ok(())
    }

    fn describe(&self) -> Vec<String> {
        vec![format!(
            "仿 VideoToolbox：平均码率，{} ms 窗口放不下整帧丢，晚一帧交出，QP {MIN_QP}–{}",
            WINDOW_US / 1000,
            self.max_qp
        )]
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn nv12(w: usize, h: usize, shade: u8) -> Vec<u8> {
        // 杂点（压不小）：关键帧远大于低码率的窗口
        let mut f: Vec<u8> = (0..w * h)
            .map(|i| u8::try_from((i * 2_654_435_761) >> 13 & 0xFF).unwrap() ^ shade)
            .collect();
        f.extend(std::iter::repeat_n(128, w * h / 2));
        f
    }

    #[test]
    fn qp_is_chosen_from_the_learned_size_model() {
        // 6 个 QP 一倍
        let r = pow6(6) * 100 / pow6(0);
        assert!((199..=201).contains(&r), "{r}");
        // QP 30 编、变了 1000 个点出 10000 字节：QP 36 约 5000 字节
        let k = coefficient(10_000, 30, 1_000);
        assert!((4_950..=5_050).contains(&predict(k, 1_000, 36)));
        // 变化量翻倍：同一个 QP 字节翻倍
        assert!((19_900..=20_100).contains(&predict(k, 2_000, 30)));
        // 放得进 5000 字节的最小 QP 是 36；放不进取上限；没学到用起始 QP
        assert_eq!(choose_qp(Some(k), 1_000, 5_000, 16, 51), 36);
        assert_eq!(choose_qp(Some(k), 1_000, 1, 16, 40), 40);
        assert_eq!(choose_qp(None, 1_000, 1, 16, 51), START_QP);
        // 变化量：每 4×4 取一个点
        let a = vec![0u8; 8 * 8];
        let mut b = a.clone();
        b[0] = 1; // 取样点
        b[1] = 1; // 不是取样点
        b[4 * 8 + 4] = 1; // 取样点
        assert_eq!(activity(&a, &b, 8), 2);
        assert_eq!(activity(&[], &b, 8), 4);
    }

    #[test]
    fn nv12_splits_into_planes() {
        let f = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        // 4×2：亮度 8 字节，色度 2×1 对
        let (y, u, v) = split_nv12(&f, 4, 2).unwrap();
        assert_eq!((y.len(), u, v), (8, vec![9, 11], vec![10, 12]));
        assert!(split_nv12(&f[..10], 4, 2).is_none());
    }

    /// 窗口放不下就整帧丢、晚一帧交出、空窗口第一帧不丢、漏掉之后又收；关键帧和画面停下后取回。
    #[test]
    fn drops_when_the_window_is_full_and_hands_out_one_frame_late() {
        let (w, h) = (320, 240);
        let mut e = open(320, 240, 60, 100_000).unwrap();
        set_now(0, 0);
        // 第一帧：晚一帧交出，这次没有
        assert!(e.encode(&nv12(w, h, 0), 100_000, false).unwrap().is_none());
        // 第二帧交进去时取回第一帧：关键帧、不空
        set_now(16_666, 0);
        let first = e
            .encode(&nv12(w, h, 0x55), 100_000, false)
            .unwrap()
            .unwrap();
        assert!(first.1 && !first.0.is_empty());
        // 100 kbps 的 100 ms 窗口只有 1.25 KB，第一帧之后窗口满着：第二帧被丢（空码流）
        set_now(33_333, 0);
        let second = e
            .encode(&nv12(w, h, 0x0F), 100_000, false)
            .unwrap()
            .unwrap();
        assert!(second.0.is_empty(), "{}", second.0.len());
        // 过很久窗口漏空了：再交的帧收下；画面停下后取回
        set_now(5_000_000, 0);
        let _ = e.encode(&nv12(w, h, 0x33), 100_000, false).unwrap();
        e.drain().unwrap();
        let last = e.poll().unwrap().unwrap();
        assert!(!last.0.is_empty());
        assert!(e.poll().unwrap().is_none());
        assert_eq!(e.size(), (320, 240));
        e.set_max_qp(Some(40));
        assert!(e.describe()[0].contains("QP 16–40"));
        assert!(e.name().contains("VideoToolbox"));
        // 窗口漏空之后交一幅大小不对的画面：出错（不记）
        set_now(10_000_000, 0);
        assert!(e.encode(&nv12(w, h, 0)[..10], 100_000, false).is_err());
        // 逐帧记录：4 次交帧，丢了 2 次
        let log = take_log();
        assert_eq!(log.len(), 4);
        assert_eq!(log.iter().filter(|e| e.dropped).count(), 2);
        assert!(log[0].key && log[0].bytes > 0 && log[0].bps == 100_000);
        assert!(take_log().is_empty());
    }
}
