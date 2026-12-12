//! 首图核验。原尺寸 RGB 和已读回的编码尺寸 NV12 分开评分，只对照同次输入与本机单片 IDR。
//! NV12 不能证明采集端缩放、转色前的原稿质量。此模块不接收远端码流，不缓存原图，不改变默认编码和发送路径。

use peerdesk_core::screen::Screen;
use peerdesk_core::video::{Codec, FrameHeader, VideoDecoder};
use peerdesk_core::Error;

use crate::H264Decoder;

/// 与仿真首帧清晰门槛一致（示例用独立回解交叉检查）。
pub const SHARP_DB: f64 = 38.0;
pub(super) const MAX_PACKET: usize = 8 * 1024 * 1024;
const MAX_PIXELS: u32 = 3840 * 2160;

/// 产品与仿真共享同一个显式开关，未协商到达报告、老编码器和独立对照保留原设置。
#[derive(Clone, Copy, Debug)]
pub struct ClearStart(bool);

impl ClearStart {
    /// 仅适用于具备到达报告的真实 H.264 会话。
    pub const fn negotiated(eligible: bool) -> Self {
        Self(eligible && cfg!(feature = "clear-start"))
    }

    /// 先确定发送端采用的尺寸和节奏，首个画面只发送原有媒体分片。
    pub fn prepare(self, sender: &mut peerdesk_core::media::MediaSender) {
        if self.0 {
            sender.start_native(Some(peerdesk_core::media::FlightPolicy::Windowed));
        }
    }

    /// 接收端重复携带首图的部分逐包报告，已经确认的原片不会再次计费或结算。
    pub fn receiver(self, rx: &mut peerdesk_core::media::MediaReceiver) {
        if self.0 {
            rx.protect_startup_reports();
        }
    }

    /// 不覆盖硬件路径。软件首图在同一编码线程核验，GPU 只使用已读回的画面。
    pub fn encoder(self, mut enc: crate::H264Encoder) -> crate::H264Encoder {
        enc.verify_start = self.0;
        #[cfg(feature = "clear-start")]
        {
            enc.verify_hardware = false;
        }
        enc
    }

    /// 额外启用硬件首图核验实验。仅用于已协商到达报告的新会话。
    /// 显卡首图需要一次同步读回，不能读回或 RGB 需要缩放时返回编码错误。
    /// 不能证明对应关系或质量的硬件输出会被丢弃，同次提交改用已核验的软件 IDR。
    #[cfg(feature = "clear-start")]
    pub fn encoder_with_hardware_proof(self, mut enc: crate::H264Encoder) -> crate::H264Encoder {
        enc.verify_start = self.0;
        enc.verify_hardware = self.0;
        enc
    }
}

/// 读回只有编码尺寸和 BT.601 有限范围信息，不能传给公开的原稿 RGB 核验接口。
pub(super) enum Reference<'a> {
    Rgb(&'a Screen),
    Readback(Screen),
}

impl Reference<'_> {
    pub(super) fn readback(
        nv12: &peerdesk_core::frame::Nv12,
        size: (u16, u16),
    ) -> Result<Self, Error> {
        if (nv12.width(), nv12.height()) != size {
            return Err(Error::Inconsistent("首图读回尺寸与显卡画面不符"));
        }
        checked_pixels(size)?;
        let (w, h) = (usize::from(size.0), usize::from(size.1));
        let (y, uv) = nv12.planes();
        let mut pixels = Vec::new();
        peerdesk_core::frame::nv12_to_rgb(y, uv, w, w, h, &mut pixels);
        Ok(Self::Readback(Screen::from_pixels(size.0, size.1, pixels)?))
    }

    fn screen(&self) -> &Screen {
        match self {
            Self::Rgb(rgb) => rgb,
            Self::Readback(rgb) => rgb,
        }
    }

    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::Rgb(_) => "原尺寸 RGB",
            Self::Readback(_) => "编码尺寸 NV12 读回（BT.601 有限范围）",
        }
    }
}

impl crate::H264Encoder {
    /// 失败的关键帧不进入参考传输链。重试仍须是独立 IDR，不允许增量帧引用未发送的数据。
    pub(super) fn verified_start(
        &mut self,
        reference: Reference<'_>,
        budget: usize,
    ) -> Result<(crate::backend::EncodedOut, u8), Error> {
        let start = std::time::Instant::now();
        let rgb = reference.screen();
        let header = FrameHeader {
            codec: Codec::H264,
            key: true,
            width: rgb.width(),
            height: rgb.height(),
        };
        for qp in [25, 24, 20, crate::qp::MIN_QP] {
            let mut key = self.submit_soft(None, budget, qp, true, None)?;
            if !key.key {
                return Err(Error::Inconsistent("首图重试必须是独立关键帧"));
            }
            let verified = reference.verify(&header.frame(&key.data))?;
            log::debug!(
                "首图回解（{}）QP {qp}，{} B，亮度 {:.4} dB",
                reference.label(),
                key.data.len(),
                verified.luma_psnr()
            );
            if verified.is_sharp() {
                key.timing.compute_us = crate::micros_since(start);
                return Ok((key, qp));
            }
        }
        Err(Error::Inconsistent(match reference {
            Reference::Rgb(_) => "原尺寸 H.264 首图回解未达到 38 dB",
            Reference::Readback(_) => "NV12 读回尺寸 H.264 首图回解未达到 38 dB",
        }))
    }
}

/// 单张原尺寸 RGB 亮度对照的结果。不能证明采集时间、链路交付或真实显示。
#[derive(Debug, Clone, Copy)]
#[must_use]
pub struct Verification(f64);

impl Verification {
    /// 未舍入的亮度峰值信噪比，单位 dB。
    #[must_use]
    pub const fn luma_psnr(self) -> f64 {
        self.0
    }

    /// 必须用未舍入结果比较门槛，非有限值不通过。
    #[must_use]
    pub fn is_sharp(self) -> bool {
        self.0.is_finite() && self.0 >= SHARP_DB
    }
}

/// 对照**同一次采集、缩放之前**的完整 RGB 和含 [`FrameHeader`] 的待发送载荷。
/// 调用方负责配对；没有原图时不要用缩小后的帧、NV12 或稍后重采的图代替。
///
/// # Errors
/// 非本机支持的单片 IDR、缩放、超限或解码失败均返回错误。成功只表示完成了测量，
/// 是否达到 38 dB 还要看 [`Verification::is_sharp`]。
pub fn verify_first_idr(source: &Screen, payload: &[u8]) -> Result<Verification, Error> {
    Reference::Rgb(source).verify(payload)
}

pub(super) fn checked_pixels(size: (u16, u16)) -> Result<u32, Error> {
    let count = u32::from(size.0) * u32::from(size.1);
    if !(1..=MAX_PIXELS).contains(&count) || size.0.max(size.1) > 4096 {
        return Err(Error::Inconsistent("首帧核验超出资源限制"));
    }
    Ok(count)
}

impl Reference<'_> {
    pub(super) fn verify(&self, payload: &[u8]) -> Result<Verification, Error> {
        let source = self.screen();
        let size = (source.width(), source.height());
        let count = checked_pixels(size)?;
        if payload.len() > MAX_PACKET {
            return Err(Error::Inconsistent("首帧核验超出资源限制"));
        }
        let (header, data) = FrameHeader::parse(payload)?;
        if header.codec != Codec::H264
            || !header.key
            || (header.width, header.height) != size
            || !one_idr(data, size)
        {
            return Err(Error::Inconsistent("首帧不是支持的原尺寸单片 H.264 IDR"));
        }
        let mut decoder = H264Decoder::new()?;
        let displayed;
        let missing = Error::Inconsistent("首帧没有解码输出");
        let image = match self {
            Self::Rgb(_) => decoder.decode(&header, data)?.ok_or(missing)?,
            Self::Readback(_) => {
                // 与接收端走相同的 NV12 → RGB 转换，避免混用另一种色域或舍入。
                displayed = decoder
                    .decode_picture(&header, data)?
                    .ok_or(missing)?
                    .to_screen()?;
                &displayed
            }
        };
        if (image.width(), image.height()) != size || image.pixels().len() != source.pixels().len()
        {
            return Err(Error::Inconsistent("首帧与原图尺寸不符"));
        }
        // 与 peerdesk_e2e::luma_psnr 保持相同的逐像素运算和求和顺序，不能改用编码器内部 Y 平面。
        let luma = |p: u32| {
            0.299 * f64::from((p >> 16) & 255)
                + 0.587 * f64::from((p >> 8) & 255)
                + 0.114 * f64::from(p & 255)
        };
        let sse: f64 = image
            .pixels()
            .iter()
            .zip(source.pixels())
            .map(|(&x, &y)| (luma(x) - luma(y)).powi(2))
            .sum();
        let mse = sse / f64::from(count);
        Ok(Verification(if mse <= 1e-9 {
            99.0
        } else {
            10.0 * (255.0 * 255.0 / mse).log10()
        }))
    }
}

fn one_idr(data: &[u8], size: (u16, u16)) -> bool {
    if !data.starts_with(&[0, 0, 1]) && !data.starts_with(&[0, 0, 0, 1]) {
        return false;
    }
    // 流式取前三个 NAL。遇到额外分隔符立即拒绝，不按输入中起始码的数量分配数组。
    let mut units = openh264::nal_units(data).filter_map(|n| n.strip_prefix(&[0, 0, 1]));
    let (Some(sps), Some(pps), Some(idr), None) =
        (units.next(), units.next(), units.next(), units.next())
    else {
        return false;
    };
    // 本机 OpenH264 输出 SPS、PPS 和从宏块 0 开始的一片 IDR。
    matches!(sps, [0x67, 66 | 77, ..])
        && sps.len() <= 256
        && matches!(pps, [0x68, _, _, ..])
        && pps.len() <= 256
        && matches!(idr, [0x65, first, _, ..] if first & 0x80 != 0)
        && native_sps(sps, size) == Some(true)
}

// 仅解析本机 Baseline / Main 使用的短无符号指数哥伦布码。
fn ue(bits: &mut impl Iterator<Item = u8>) -> Option<u32> {
    let zeros = (0..=16).find(|_| bits.next() == Some(1))?;
    let mut value = 1;
    for _ in 0..zeros {
        value = value * 2 + u32::from(bits.next()?);
    }
    Some(value - 1)
}

// 通用解码器会按帧头截取左上角。调用前还须核对 SPS 确定实际分配及可见区域，
// 只允许偶数对齐时复制末列、末行；不允许拿较大码流重新包装或靠裁切隐藏缩放。
fn native_sps(sps: &[u8], (width, height): (u16, u16)) -> Option<bool> {
    let mut zeros = 0;
    let mut bits = sps
        .get(4..)?
        .iter()
        .copied()
        .filter(|&b| {
            let escaped = zeros >= 2 && b == 3;
            zeros = if b == 0 { zeros + 1 } else { 0 };
            !escaped
        })
        .flat_map(|b| (0..8).rev().map(move |n| (b >> n) & 1));
    if ue(&mut bits)? > 31 || ue(&mut bits)? > 12 {
        return None;
    }
    match ue(&mut bits)? {
        0 if ue(&mut bits)? <= 12 => {}
        2 => {}
        _ => return None,
    }
    // 最大参考帧数，限制回解时需要保留的帧。
    if ue(&mut bits)? > 4 {
        return None;
    }
    bits.next()?; // gaps_in_frame_num_value_allowed_flag
    let w = (ue(&mut bits)? + 1) * 16;
    let h = (ue(&mut bits)? + 1) * 16;
    let (width, height) = (u32::from(width), u32::from(height));
    if bits.next()? != 1 || w != width.next_multiple_of(16) || h != height.next_multiple_of(16) {
        return None;
    }
    bits.next()?; // direct_8x8_inference_flag
    let (right, bottom) = if bits.next()? == 1 {
        if ue(&mut bits)? != 0 {
            return None;
        }
        let right = ue(&mut bits)?;
        if ue(&mut bits)? != 0 {
            return None;
        }
        (right, ue(&mut bits)?)
    } else {
        (0, 0)
    };
    Some(w == width.next_multiple_of(2) + right * 2 && h == height.next_multiple_of(2) + bottom * 2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::H264Encoder;
    use peerdesk_core::video::VideoEncoder;

    #[test]
    fn verified_idr_cutoff_is_not_rounded() {
        assert!(!Verification(37.999999999).is_sharp());
        assert!(Verification(38.0).is_sharp());
        assert!(!Verification(f64::NAN).is_sharp());
        assert!(!Verification(f64::INFINITY).is_sharp());
    }

    fn encode(source: &Screen) -> Vec<u8> {
        H264Encoder::new(30)
            .encode(1, source, true, 1_000_000)
            .unwrap()
            .unwrap()
            .payload
    }

    #[test]
    fn verified_idr_requires_a_single_native_idr_and_the_original_rgb() {
        let image = Screen::new(64, 64, 0);
        let packet = encode(&image);
        assert!(verify_first_idr(&image, &packet).unwrap().is_sharp());
        assert!(!verify_first_idr(&Screen::new(64, 64, 0xffffff), &packet)
            .unwrap()
            .is_sharp());
        assert!(verify_first_idr(&Screen::new(128, 128, 0), &packet).is_err());
        let (mut header, nals) = FrameHeader::parse(&packet).unwrap();
        for bytes in [
            vec![],
            header.frame(&[]),
            header.frame(&[0, 0, 1, 0x65, 0x88]),
            header.frame(&nals[..nals.len() / 2]),
            header.frame(&[nals, nals].concat()),
            header.frame(&[nals, &[0, 0, 1, 0x61, 0x88]].concat()),
        ] {
            assert!(verify_first_idr(&image, &bytes).is_err());
        }
        header.codec = Codec::Tile;
        assert!(verify_first_idr(&image, &header.frame(nals)).is_err());
        header.codec = Codec::H264;
        header.key = false;
        assert!(verify_first_idr(&image, &header.frame(nals)).is_err());
        header.key = true;
        header.width = 62;
        assert!(verify_first_idr(&Screen::new(62, 64, 0), &header.frame(nals)).is_err());
        header.width = 32;
        assert!(verify_first_idr(&Screen::new(32, 64, 0), &header.frame(nals)).is_err());
    }

    #[test]
    fn verified_idr_rejects_resource_and_sps_anomalies_before_decoding() {
        let err = Error::Inconsistent("首帧核验超出资源限制");
        assert_eq!(
            verify_first_idr(&Screen::new(4097, 1, 0), &[]).unwrap_err(),
            err
        );
        assert_eq!(
            verify_first_idr(&Screen::new(0, 1, 0), &[]).unwrap_err(),
            err
        );
        assert_eq!(
            verify_first_idr(&Screen::new(1, 1, 0), &vec![0; MAX_PACKET + 1]).unwrap_err(),
            err
        );
        assert!(native_sps(&[0x67, 66, 0, 52, 0, 0, 3, 0], (16, 16)).is_none());
        assert!(native_sps(&[0x67, 66, 0, 52, 0xff], (16, 16)).is_none());
        assert!(!one_idr(
            &[0, 0, 1, 0x67, 66, 0, 0, 1, 0x68, 1, 1, 0, 0, 1, 0x65, 0x80, 2],
            (16, 16)
        ));
    }

    #[test]
    fn verified_idr_counts_the_last_visible_row_and_column() {
        let mut source = Screen::new(63, 61, 0);
        let packet = encode(&source);
        assert!(verify_first_idr(&source, &packet).unwrap().is_sharp());
        source.fill(62, 0, 1, 61, 0xffffff);
        let column = verify_first_idr(&source, &packet).unwrap();
        assert!(!column.is_sharp());
        source.fill(0, 60, 63, 1, 0xffffff);
        let both = verify_first_idr(&source, &packet).unwrap();
        assert!(both.luma_psnr() < column.luma_psnr());
    }

    #[test]
    fn startup_scores_the_published_idr_and_never_repeats_for_a_delta() {
        let mut encoder = ClearStart(true).encoder(
            H264Encoder::new(30).with_hardware(|_, _, _, _| Err("software reference".into())),
        );
        let mut rgb = Screen::new(127, 95, 0x383838);
        for x in 0..127 {
            for y in 0..95 {
                let sample = (u32::from(x) * 19 + u32::from(y) * 37) % 256;
                rgb.fill(x, y, 1, 1, sample * 0x010101);
            }
        }
        let first = encoder.encode(1, &rgb, true, 1_000).unwrap().unwrap();
        assert!(verify_first_idr(&rgb, &first.payload).unwrap().is_sharp());
        assert!(!encoder.verify_start);
        rgb.fill(1, 1, 6, 6, 0xeeeeee);
        let next = encoder.encode(2, &rgb, true, 10_000).unwrap().unwrap();
        assert!(!next.key);
        assert!(verify_first_idr(&rgb, &next.payload).is_err());
    }

    #[test]
    fn a_limited_first_picture_is_never_proof_of_native_quality() -> Result<(), Error> {
        let mut encoder = ClearStart(true)
            .encoder(H264Encoder::new(30).with_hardware(|_, _, _, _| Err("只测软件".into())));
        let rgb = Screen::new(1280, 800, 0x383838);
        encoder.set_view(Some(peerdesk_core::scale::ViewLimit::ALL[0].request()));
        let limited = encoder
            .encode(1, &rgb, true, 500_000)?
            .ok_or(Error::Inconsistent("缺少限尺寸首帧"))?;
        let (header, _) = FrameHeader::parse(&limited.payload)?;
        assert!(header.key);
        assert_eq!((header.width, header.height), (1152, 720));
        assert!(verify_first_idr(&rgb, &limited.payload).is_err());

        // 不需要桌面再次变化，解除上限也应能恢复独立的原尺寸帧。
        encoder.set_view(None);
        let native = encoder
            .encode(2, &rgb, false, 500_000)?
            .ok_or(Error::Inconsistent("缺少恢复原尺寸的关键帧"))?;
        assert!(verify_first_idr(&rgb, &native.payload)?.is_sharp());
        Ok(())
    }

    #[test]
    fn failed_verification_cannot_be_bypassed_by_a_same_size_retry() -> Result<(), Error> {
        use crate::fake::{FakeBackend, FakeConfig, ManualClock};
        use std::sync::Arc;

        // 这个同步后端按要求生成相应大小的字节、记住参考帧，但不产生合法 H.264。
        let invalid = FakeBackend::with_default_model(
            FakeConfig::like_openh264(),
            Arc::new(ManualClock::new()),
        );
        let mut encoder = ClearStart(true).encoder(
            H264Encoder::new(30)
                .with_hardware(|_, _, _, _| Err("只测软件".into()))
                .with_soft_backend(Box::new(invalid)),
        );
        let rgb = Screen::new(128, 96, 0x303030);
        for id in [1, 2] {
            assert!(matches!(
                encoder.encode(id, &rgb, true, 30_000),
                Err(Error::Inconsistent("首帧不是支持的原尺寸单片 H.264 IDR"))
            ));
        }
        // 在任何帧实际交给上层之前换成正常后端，首个可发布的画面可以单独回解。
        let mut recovered =
            encoder.with_soft_backend(Box::new(crate::soft::OpenH264Backend::new()));
        let picture = recovered
            .encode(3, &rgb, true, 30_000)?
            .ok_or(Error::Inconsistent("恢复后没有独立首帧"))?;
        assert!(verify_first_idr(&rgb, &picture.payload)?.is_sharp());
        Ok(())
    }

    #[test]
    fn no_transport_report_means_no_opt_in() {
        let encoder = ClearStart::negotiated(false).encoder(H264Encoder::new(30));
        assert!(!encoder.verify_start);
        let encoder = ClearStart::negotiated(true).encoder(H264Encoder::new(30));
        assert_eq!(encoder.verify_start, cfg!(feature = "clear-start"));
    }
}
