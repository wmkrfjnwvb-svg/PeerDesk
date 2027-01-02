//! 自己管码控、放不下就把整帧丢掉的硬件编码器，照 2027-01-01 Mac 真机日志里的 VideoToolbox。
//! 外面包的是产品的 `H264Encoder`：码率下限、丢帧翻倍、QP 上限这些规则跑的都是产品代码，这里只有编码器本身。
//!
//! 照日志的：
//! - 打开时的码率管不住首个关键帧：给它 1036 kbps，2880×1800 仍出约 105 KB、QP 38；
//! - 关键帧远超当时的码率（74–209 KB，按 1036 kbps 打开），后面必定连丢 15 帧：2027-01-02 的 24 场全是 15，
//!   和关键帧多大、隔了多久（0.27–2.4 秒）、之后马上把码率抬到 30 Mbps 都没有关系；
//! - 再出来的第一帧是增量帧时，后面还要丢 7 帧、3 帧、1 帧（5 场里 4 场有记录）；是关键帧就不再丢；
//! - 30 Mbps 下的清晰关键帧（171–422 KB）之后一帧不丢，19 场都是；
//! - 画面不动时每帧细一两档，约 12 帧补到 QP 16。
//!
//! 2027-01-01 的 20 场丢的是 5 帧，那时码率是丢一帧翻一倍；现在的产品一次抬到顶，不再是那种走法，这里不模拟。
//! - 最低 QP（`MinAllowedFrameQP`）压得住关键帧，码率再多也不编得更细。
//!
//! 假设的：第一个关键帧就按够用的码率交，和后来的清晰关键帧一样不丢（24 场里第一个都是低码率交的，没有这样的样本）；
//! 码率够用又没有最低 QP 时，关键帧编到 [`RICH_KEY_QP`]；多大才算“远超”，日志只知道在 113–570 毫秒的量之间，取 [`WINDOW_MS`]。
//! 字节数是 openh264 的。

use peerdesk_media::backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted};
use peerdesk_media::soft::OpenH264Backend;
use peerdesk_media::HardwareEncoder;

/// 首个关键帧的 QP。
const KEY_QP: u8 = 38;
/// 码率够用时的关键帧。
const RICH_KEY_QP: u8 = 25;
/// 到这个码率算够用（比特每秒）。
const RICH_BPS: u64 = 10_000_000;
/// 关键帧之后第一个增量帧的 QP。日志里是 41，照样有 7 KB；openh264 比关键帧粗时静止画面什么都不出，所以取细一档。
const DELTA_QP: u8 = 36;
const BEST_QP: u8 = 16;
/// 关键帧按当时的码率要发这么久以上（毫秒）就算远超。
const WINDOW_MS: u64 = 200;
/// 远超之后连丢这么多帧。
const DROPS: u8 = 15;
/// 码控按这个帧率分配一帧的量。
const FPS: u64 = 60;

#[derive(Debug)]
struct DroppingHw {
    size: (u32, u32),
    inner: OpenH264Backend,
    qp: u8,
    cap: Option<u8>,
    /// 最低 QP；`None` 是不认这个属性。
    floor: Option<u8>,
    /// 还要连丢几帧。
    drops_left: u8,
    /// 刚才这一轮一共丢几帧：出一个增量帧之后再丢一半。
    round: u8,
    chroma: (Vec<u8>, Vec<u8>),
}

/// 见模块说明。签名是 [`peerdesk_media::HardwareOpener`]。
///
/// # Errors
/// 尺寸放不下或 openh264 打不开。
pub fn open(w: u32, h: u32, fps: u32, bps: u64) -> Result<Box<dyn HardwareEncoder>, String> {
    open_with(w, h, fps, bps, Some(1))
}

/// 同上，不认最低 QP（macOS 13 之前）。
///
/// # Errors
/// 同 [`open`]。
pub fn open_without_min_qp(
    w: u32,
    h: u32,
    fps: u32,
    bps: u64,
) -> Result<Box<dyn HardwareEncoder>, String> {
    open_with(w, h, fps, bps, None)
}

fn open_with(
    w: u32,
    h: u32,
    fps: u32,
    bps: u64,
    floor: Option<u8>,
) -> Result<Box<dyn HardwareEncoder>, String> {
    let size = u16::try_from(w)
        .ok()
        .zip(u16::try_from(h).ok())
        .ok_or("尺寸太大")?;
    let mut inner = OpenH264Backend::new();
    inner
        .reconfigure(size, Rates { bps, fps })
        .map_err(|e| e.to_string())?;
    Ok(Box::new(DroppingHw {
        size: (w, h),
        inner,
        qp: DELTA_QP,
        cap: None,
        floor,
        drops_left: 0,
        round: 0,
        chroma: (Vec::new(), Vec::new()),
    }))
}

impl DroppingHw {
    const fn drops(&mut self) -> bool {
        let drop = self.drops_left > 0;
        self.drops_left = self.drops_left.saturating_sub(1);
        drop
    }
}

impl HardwareEncoder for DroppingHw {
    fn name(&self) -> &'static str {
        "仿真的 VideoToolbox"
    }

    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn set_max_qp(&mut self, qp: Option<u8>) {
        self.cap = qp;
    }

    fn set_min_qp(&mut self, qp: Option<u8>) -> bool {
        if let Some(floor) = self.floor.as_mut() {
            *floor = qp.unwrap_or(1);
        }
        self.floor.is_some()
    }

    fn drops_over_budget(&self) -> bool {
        true
    }

    fn encode(
        &mut self,
        nv12: &[u8],
        bps: u64,
        force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        if self.drops() {
            return Ok(Some((Vec::new(), false)));
        }
        let (w, h) = self.size;
        let luma = usize::try_from(u64::from(w) * u64::from(h)).map_err(|e| e.to_string())?;
        let (y, uv) = nv12.split_at_checked(luma).ok_or("NV12 太短")?;
        let (u, v) = &mut self.chroma;
        u.clear();
        v.clear();
        for pair in uv.chunks_exact(2) {
            if let [a, b] = *pair {
                u.push(a);
                v.push(b);
            }
        }
        let free = match (force_key, bps >= RICH_BPS) {
            (true, true) => RICH_KEY_QP,
            (true, false) => KEY_QP,
            (false, _) => self.qp,
        };
        let qp = free
            .min(self.cap.unwrap_or(51))
            .max(self.floor.unwrap_or(1));
        let ask = FrameAsk {
            token: 0,
            budget: usize::MAX,
            qp: Some(qp),
            keyframe: force_key,
        };
        let out = match self
            .inner
            .submit(FrameInput::I420 { y, u, v }, ask)
            .map_err(|e| e.to_string())?
        {
            Submitted::Ready(Finished::Frame(out)) => out,
            Submitted::Ready(Finished::Dropped { .. }) | Submitted::Pending => return Ok(None),
        };
        if out.key {
            let bits = u64::try_from(out.data.len()).unwrap_or(u64::MAX) * 8;
            self.round = if bits.saturating_mul(1000) > bps.saturating_mul(WINDOW_MS) {
                DROPS
            } else {
                0
            };
            self.drops_left = self.round;
            self.qp = DELTA_QP.min(qp);
        } else {
            self.round /= 2;
            self.drops_left = self.round;
            let bytes = u64::try_from(out.data.len()).unwrap_or(u64::MAX);
            let share = bps / 8 / FPS;
            if bytes > share.saturating_mul(2) {
                self.qp = self.qp.saturating_add(4).min(51);
            } else {
                self.qp = self.qp.saturating_sub(2).max(BEST_QP);
            }
        }
        Ok(Some((out.data, out.key)))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_key_far_over_the_rate_costs_fifteen_frames_then_seven_three_one() {
        let (w, h) = (640u32, 384u32);
        // 黑白相间的细纹，关键帧才有分量
        let luma: Vec<u8> = (0..w * h)
            .map(|i| if (i / 3 + i / w * 7) % 5 < 2 { 30 } else { 220 })
            .collect();
        let mut nv12 = luma;
        nv12.resize(usize::try_from(w * h * 3 / 2).unwrap(), 128);
        let mut hw = open(w, h, 60, 64_000).unwrap();
        let (key, is_key) = hw.encode(&nv12, 64_000, true).unwrap().unwrap();
        assert!(is_key && !key.is_empty(), "首个关键帧不受码率管");
        // 之后码率给够也一样丢
        let kept: Vec<usize> = (0..40)
            .filter(|_| {
                !hw.encode(&nv12, 30_000_000, false)
                    .unwrap()
                    .unwrap()
                    .0
                    .is_empty()
            })
            .collect();
        assert_eq!(kept.get(..5), Some(&[15, 23, 27, 29, 30][..]));
        // 新会话按够用的码率打开：关键帧之后不丢
        let mut hw = open(w, h, 60, 30_000_000).unwrap();
        hw.encode(&nv12, 30_000_000, true).unwrap();
        assert!(!hw
            .encode(&nv12, 30_000_000, false)
            .unwrap()
            .unwrap()
            .0
            .is_empty());
    }

    #[test]
    fn the_floor_keeps_a_rich_key_as_small_as_a_poor_one() {
        let luma: Vec<u8> = (0..640u32 * 384)
            .map(|i| {
                if (i / 3 + i / 640 * 7) % 5 < 2 {
                    30
                } else {
                    220
                }
            })
            .collect();
        let mut nv12 = luma;
        nv12.resize(640 * 384 * 3 / 2, 128);
        let key = |bps, floor| {
            let mut hw = open(640, 384, 60, bps).unwrap();
            assert!(hw.set_min_qp(floor));
            hw.encode(&nv12, bps, true).unwrap().unwrap().0.len()
        };
        let poor = key(1_000_000, None);
        assert_eq!(key(30_000_000, Some(KEY_QP)), poor);
        assert!(key(30_000_000, None) > poor, "码率多了又不压着，编得更细");
        assert!(!open_without_min_qp(640, 384, 60, 1_000_000)
            .unwrap()
            .set_min_qp(Some(KEY_QP)));
    }

    #[test]
    fn the_cap_bounds_the_key() {
        let nv12 = vec![90u8; 640 * 384 * 3 / 2];
        let mut hw = open(640, 384, 60, 1_000_000).unwrap();
        hw.set_max_qp(Some(25));
        assert!(hw.encode(&nv12, 1_000_000, true).unwrap().unwrap().1);
    }
}
