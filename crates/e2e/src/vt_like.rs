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
//! - QP 每帧按“上一帧比目标大多少”一步调整（6 个 QP 一倍），比真机的码控粗。
use std::cell::{Cell, RefCell};

use peerdesk_media::backend::{
    EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted,
};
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
/// 一帧 QP 最多变这么多。
const QP_STEP_MAX: u8 = 6;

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

/// 同类帧上一次：（QP, 字节）。
type Last = Option<(u8, u64)>;

/// 仿 VideoToolbox 的编码器（见模块文档）。
pub struct VtLike {
    inner: OpenH264Backend,
    size: (u32, u32),
    fps: u32,
    max_qp: u8,
    /// 下一帧用的 QP：关键帧、变化帧各一个。
    qp_key: u8,
    qp_p: u8,
    last_key: Last,
    last_p: Last,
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
            .field("qp", &(self.qp_key, self.qp_p))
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
        qp_key: START_QP,
        qp_p: START_QP,
        last_key: None,
        last_p: None,
        fill: 0,
        last_at: None,
        held: None,
        drained: false,
        token: 0,
        first: true,
        dropped: 0,
    }))
}

/// `qp` 编出 `bytes` 字节，要 `target` 字节该用的 QP（6 个 QP 一倍，一次最多变 [`QP_STEP_MAX`]）。
#[must_use]
pub fn next_qp(qp: u8, bytes: u64, target: u64, lo: u8, hi: u8) -> u8 {
    let (mut a, mut b) = (bytes.max(1), target.max(1));
    let mut steps: u8 = 0;
    // 2^(1/6) ≈ 1.1225
    if a > b {
        while a > b.saturating_mul(1_1225) / 1_0000 && steps < QP_STEP_MAX {
            b = b.saturating_mul(1_1225) / 1_0000;
            steps += 1;
        }
        qp.saturating_add(steps).clamp(lo, hi.max(lo))
    } else {
        while b > a.saturating_mul(1_1225) / 1_0000 && steps < QP_STEP_MAX {
            a = a.saturating_mul(1_1225) / 1_0000;
            steps += 1;
        }
        qp.saturating_sub(steps).clamp(lo, hi.max(lo))
    }
}

/// 同类帧上一次在 `last.0` 编出 `last.1` 字节，换成 `qp` 大约多少字节（没有上一次时按目标算）。
#[must_use]
pub fn predict(last: Last, qp: u8, target: u64) -> u64 {
    let Some((at, bytes)) = last else {
        return target;
    };
    let mut b = bytes;
    if qp > at {
        for _ in at..qp {
            b = b.saturating_mul(1_0000) / 1_1225;
        }
    } else {
        for _ in qp..at {
            b = b.saturating_mul(1_1225) / 1_0000;
        }
    }
    b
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
        let (qp, last, target) = if key {
            (self.qp_key, self.last_key, per_frame.saturating_mul(KEY_TARGET_X))
        } else {
            (self.qp_p, self.last_p, per_frame)
        };
        let qp = qp.clamp(MIN_QP, self.max_qp.max(MIN_QP));
        // 窗口里已经有东西、再放这一帧就超了：整帧丢（不编，不进参考帧）
        let mut event = VtEvent {
            pair: PAIR.with(Cell::get),
            at_us: now,
            bps,
            size: self.size,
            dropped: false,
            bytes: 0,
            key: false,
        };
        if self.fill > 0 && self.fill.saturating_add(predict(last, qp, target)) > window {
            self.dropped += 1;
            event.dropped = true;
            log_event(event);
            return Ok((Vec::new(), false));
        }
        let (w, h) = (
            usize::try_from(self.size.0).unwrap_or(0),
            usize::try_from(self.size.1).unwrap_or(0),
        );
        let (y, u, v) = split_nv12(nv12, w, h).ok_or("NV12 画面的大小和尺寸对不上")?;
        self.token = self.token.wrapping_add(1);
        let ask = FrameAsk {
            token: self.token,
            budget: usize::MAX,
            qp: Some(qp),
            keyframe: key,
        };
        let got = self
            .inner
            .submit(FrameInput::I420 { y: &y, u: &u, v: &v }, ask)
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
        let hi = self.max_qp.max(MIN_QP);
        if out.key {
            self.last_key = Some((qp, bytes));
            self.qp_key = next_qp(qp, bytes, target, MIN_QP, hi);
        } else {
            self.last_p = Some((qp, bytes));
            self.qp_p = next_qp(qp, bytes, target, MIN_QP, hi);
        }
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
        Ok(if LAG { self.held.replace(out) } else { Some(out) })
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
        let mut f: Vec<u8> = (0..w * h)
            .map(|i| u8::try_from((i % w) * 7 % 251).unwrap() ^ shade)
            .collect();
        f.extend(std::iter::repeat_n(128, w * h / 2));
        f
    }

    #[test]
    fn qp_follows_the_size_ratio() {
        // 大一倍：加 6；小一倍：减 6；差不多：不变
        assert_eq!(next_qp(30, 2_000, 1_000, 16, 51), 36);
        assert_eq!(next_qp(30, 500, 1_000, 16, 51), 24);
        assert_eq!(next_qp(30, 1_050, 1_000, 16, 51), 30);
        // 一次最多 6，夹在范围里
        assert_eq!(next_qp(30, 100_000, 1_000, 16, 51), 36);
        assert_eq!(next_qp(48, 100_000, 1_000, 16, 51), 51);
        assert_eq!(next_qp(18, 1, 1_000, 16, 51), 16);
        // 预测：QP 加 6 约小一半，没有上一次按目标
        let p = predict(Some((30, 10_000)), 36, 1);
        assert!((4_900..=5_100).contains(&p), "{p}");
        let p = predict(Some((36, 5_000)), 30, 1);
        assert!((9_900..=10_100).contains(&p), "{p}");
        assert_eq!(predict(None, 30, 777), 777);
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
        let first = e.encode(&nv12(w, h, 0x55), 100_000, false).unwrap().unwrap();
        assert!(first.1 && !first.0.is_empty());
        // 100 kbps 的 100 ms 窗口只有 1.25 KB，第一帧之后窗口满着：第二帧被丢（空码流）
        set_now(33_333, 0);
        let second = e.encode(&nv12(w, h, 0x0F), 100_000, false).unwrap().unwrap();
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
