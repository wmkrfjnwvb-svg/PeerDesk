//! 自己管码控、放不下就把整帧丢掉的硬件编码器，照 2027-01-01 Mac 真机日志里的 VideoToolbox。
//! 外面包的是产品的 `H264Encoder`：码率下限、丢帧翻倍、QP 上限这些规则跑的都是产品代码，这里只有编码器本身。
//!
//! 照日志的：
//! - 打开时的码率管不住首个关键帧：给它 1036 kbps，2880×1800 仍出约 105 KB、QP 38；
//! - 首个关键帧之后，码率不够时后面的帧整个丢掉（空成品）。20 场里 16.6 Mbps 全都还丢、30 Mbps 全都不丢，
//!   和隔了多久没有关系（0.35–1.4 秒）；
//! - 画面不动时每帧细一两档，约 12 帧补到 QP 16。
//!
//! 假设的：日志分不出是“码率到了某个数就不丢”还是“丢满 5 帧就不丢”，两条都算出口；码率的门槛只知道在
//! 16.6–30 Mbps，取 [`ENOUGH_BPS`]。清晰起步要的第二个关键帧会不会也被丢，日志里没有，这里按同一条规则。
//! 字节数是 openh264 的。

use peerdesk_media::backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted};
use peerdesk_media::soft::OpenH264Backend;
use peerdesk_media::HardwareEncoder;

/// 首个关键帧的 QP。
const KEY_QP: u8 = 38;
/// 关键帧之后第一个增量帧的 QP。日志里是 41，照样有 7 KB；openh264 比关键帧粗时静止画面什么都不出，所以取细一档。
const DELTA_QP: u8 = 36;
const BEST_QP: u8 = 16;
/// 关键帧之后，码率到了这么多就不再丢。
const ENOUGH_BPS: u64 = 25_000_000;
/// 最多连丢这么多帧。
const MOST_DROPS: u8 = 5;
/// 码控按这个帧率分配一帧的量。
const FPS: u64 = 60;

#[derive(Debug)]
struct DroppingHw {
    size: (u32, u32),
    inner: OpenH264Backend,
    qp: u8,
    cap: Option<u8>,
    /// 超出码率的关键帧之后，还会丢几帧。
    drops_left: u8,
    chroma: (Vec<u8>, Vec<u8>),
}

/// 见模块说明。签名是 [`peerdesk_media::HardwareOpener`]。
///
/// # Errors
/// 尺寸放不下或 openh264 打不开。
pub fn open(w: u32, h: u32, fps: u32, bps: u64) -> Result<Box<dyn HardwareEncoder>, String> {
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
        drops_left: 0,
        chroma: (Vec::new(), Vec::new()),
    }))
}

impl DroppingHw {
    fn drops(&mut self, bps: u64) -> bool {
        if bps >= ENOUGH_BPS {
            self.drops_left = 0;
        }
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

    fn drops_over_budget(&self) -> bool {
        true
    }

    fn encode(
        &mut self,
        nv12: &[u8],
        bps: u64,
        force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        if self.drops(bps) {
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
        let qp = if force_key { KEY_QP } else { self.qp }.min(self.cap.unwrap_or(51));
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
            // 100 ms 的窗口里放不下才算超出
            let bits = u64::try_from(out.data.len()).unwrap_or(u64::MAX) * 8;
            if bits.saturating_mul(10) > bps {
                self.drops_left = MOST_DROPS;
            }
            self.qp = DELTA_QP.min(qp);
        } else {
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
    fn a_coarse_key_is_followed_by_drops_until_the_rate_fits_it() {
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
        // 码率够了马上不丢；一直不够也只丢 5 帧
        for enough in [true, false] {
            let mut hw = open(w, h, 60, 64_000).unwrap();
            hw.encode(&nv12, 64_000, true).unwrap();
            let mut out = Vec::new();
            for i in 0..6 {
                let bps = if enough && i == 2 { ENOUGH_BPS } else { 64_000 };
                out.push(!hw.encode(&nv12, bps, false).unwrap().unwrap().0.is_empty());
            }
            let want = if enough {
                [false, false, true, true, true, true]
            } else {
                [false, false, false, false, false, true]
            };
            assert_eq!(out, want);
        }
    }

    #[test]
    fn the_cap_bounds_the_key() {
        let nv12 = vec![90u8; 640 * 384 * 3 / 2];
        let mut hw = open(640, 384, 60, 1_000_000).unwrap();
        hw.set_max_qp(Some(25));
        assert!(hw.encode(&nv12, 1_000_000, true).unwrap().unwrap().1);
    }
}
