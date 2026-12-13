//! 本机发送首帧前可选的一次性核验。只用于同次采集的原尺寸 RGB 和本机软件编码器
//! 刚输出的单片 IDR。此模块不接收远端码流，不缓存原图，只在会话启动时使用。

use peerdesk_core::screen::Screen;
use peerdesk_core::video::{Codec, FrameHeader, VideoDecoder};
use peerdesk_core::Error;

use crate::H264Decoder;

/// 与仿真首帧清晰门槛一致（示例用独立回解交叉检查）。
pub const SHARP_DB: f64 = 38.0;
const MAX_PACKET: usize = 8 * 1024 * 1024;
const MAX_PIXELS: u32 = 3840 * 2160;

/// 产品与仿真按同一握手 RTT 选路。短往返维持原有逐步提高清晰度的路径。
#[derive(Clone, Copy, Debug)]
pub struct ClearStart(bool);

impl ClearStart {
    /// 仅适用于具备到达报告的真实 H.264 会话。
    pub fn negotiated(eligible: bool, rtt_us: u64) -> Self {
        use peerdesk_core::adaptive::Profile;
        Self(eligible && Profile::select(rtt_us, false, false) == Profile::LONG_HAUL)
    }

    /// 先确定发送端采用的尺寸和节奏，首个画面只发送原有媒体分片。
    pub fn prepare(self, sender: &mut peerdesk_core::media::MediaSender) {
        if self.0 {
            sender.start_native();
        }
    }

    /// 接收端重复携带首图的部分逐包报告，已经确认的原片不会再次计费或结算。
    pub fn receiver(self, rx: &mut peerdesk_core::media::MediaReceiver) {
        if self.0 {
            rx.protect_startup_reports();
        }
    }

    /// 不覆盖硬件路径。软件 RGB 首图在同一编码线程核验。
    pub fn encoder(self, mut enc: crate::H264Encoder) -> crate::H264Encoder {
        enc.verify_start = self.0;
        if self.0 {
            enc.soft.enable_static_detail();
            enc.progressive_detail = true;
        }
        enc
    }
}

impl crate::H264Encoder {
    /// 失败的关键帧不进入参考传输链。重试仍须是独立 IDR，不允许增量帧引用未发送的数据。
    pub(super) fn verified_start(
        &mut self,
        rgb: &Screen,
        budget: usize,
    ) -> Result<(crate::backend::EncodedOut, u8), Error> {
        let start = std::time::Instant::now();
        let header = FrameHeader {
            codec: Codec::H264,
            key: true,
            width: rgb.width(),
            height: rgb.height(),
        };
        for qp in [25, 24, 20, crate::qp::MIN_QP] {
            let mut key = self.submit_soft(None, budget, qp, true, None)?.frame;
            if !key.key {
                return Err(Error::Inconsistent("首图重试必须是独立关键帧"));
            }
            let verified = verify_first_idr(rgb, &header.frame(&key.data))?;
            log::debug!(
                "首图回解 QP {qp}，{} B，亮度 {:.4} dB",
                key.data.len(),
                verified.luma_psnr()
            );
            if verified.is_sharp() {
                key.timing.compute_us = crate::micros_since(start);
                return Ok((key, qp));
            }
        }
        Err(Error::Inconsistent("原尺寸 H.264 首图回解未达到 38 dB"))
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
    let size = (source.width(), source.height());
    let count = u32::from(size.0) * u32::from(size.1);
    if !(1..=MAX_PIXELS).contains(&count) || size.0.max(size.1) > 4096 || payload.len() > MAX_PACKET
    {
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
    let image = decoder
        .decode(&header, data)?
        .ok_or(Error::Inconsistent("首帧没有解码输出"))?;
    if (image.width(), image.height()) != size || image.pixels().len() != source.pixels().len() {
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
    fn no_transport_report_means_no_opt_in() {
        let encoder = ClearStart::negotiated(false, 180_000).encoder(H264Encoder::new(30));
        assert!(!encoder.verify_start);
        let encoder = ClearStart::negotiated(true, 180_000).encoder(H264Encoder::new(30));
        assert!(encoder.verify_start);
        assert!(!ClearStart::negotiated(true, 119_999).0);
        assert!(ClearStart::negotiated(true, 120_000).0);
    }
}

#[cfg(test)]
mod delivery_tests {
    use super::*;
    use peerdesk_core::media::{MediaReceiver, MediaSender, SenderConfig};
    use peerdesk_core::Time;

    #[test]
    fn verified_native_first_picture_survives_packetization_and_acknowledgement() {
        let rtt = 180_000;
        let start = ClearStart::negotiated(true, rtt);
        let encoder = start.encoder(
            crate::H264Encoder::new(30).with_hardware(|_, _, _, _| Err("software loopback".into())),
        );
        let mut sender = MediaSender::new(
            SenderConfig {
                max_payload: 400,
                ..SenderConfig::default()
            },
            Box::new(encoder),
        );
        sender.set_reports(true);
        start.prepare(&mut sender);
        let mut receiver =
            MediaReceiver::new(Time::ZERO, 250_000, Box::new(H264Decoder::new().unwrap()));
        receiver.set_reports(true);
        receiver.set_keyframe_grace(true);
        start.receiver(&mut receiver);

        let mut rgb = Screen::new(160, 96, 0x181818);
        for y in (0..96).step_by(8) {
            for x in (0..160).step_by(8) {
                rgb.fill(x, y, 4, 6, 0xf2f2f2);
            }
        }
        let packets = sender.on_frame(Time::ZERO, &rgb, true, rtt).unwrap();
        assert!(packets.len() > 1);
        assert!(sender.key_pending());
        assert!(sender.pacing_bps(true) > 0);
        let mut frames = Vec::new();
        let mut end = Time::ZERO;
        for (seq, packet) in (0u32..).zip(packets) {
            let sent = Time::ZERO.plus(u64::from(seq) * 1_000);
            end = sent.plus(rtt / 2);
            sender.on_packet_sent(sent, seq, &packet);
            if let Some(shown) = receiver
                .on_datagram(end, sent, seq, packet.flags, &packet.body)
                .unwrap()
            {
                assert!(shown.key);
                assert_eq!((shown.screen.width(), shown.screen.height()), (160, 96));
                frames.push(shown.frame_id);
            }
        }
        assert_eq!(frames, [1]);
        let report = receiver.feedback_datagram(end.plus(1_000));
        let retries = sender
            .on_feedback_datagram(end.plus(rtt / 2 + 1_000), &report)
            .unwrap();
        assert!(retries.is_empty());
        assert!(!sender.key_pending());
        assert_eq!(sender.stats().retransmitted, 0);
        assert_eq!(sender.stats().keyframes, 1);
    }
}

#[cfg(test)]
mod sps_tests {
    use super::native_sps;

    // 在解码前仅核对本机编码器的 SPS 子集，不把测试样本交给解码器。
    fn sps(fields: &[&str]) -> Vec<u8> {
        let mut bytes = vec![0x67, 66, 0, 31];
        let bits = fields.concat();
        for group in bits.as_bytes().chunks(8) {
            let mut byte = 0u8;
            for (i, bit) in group.iter().enumerate() {
                byte |= u8::from(*bit == b'1') << (7 - i);
            }
            bytes.push(byte);
        }
        bytes
    }

    #[test]
    fn visible_size_requires_the_original_origin_and_bounded_reference_memory() {
        // id 0、帧号宽度 0、POC 类型 2、1 张参考帧，单个宏块逐行扫描。
        let block = ["11", "011", "010", "01111"];
        let cropped = |crop: &str| {
            let mut bits = block.to_vec();
            bits.extend(["1", crop]);
            sps(&bits)
        };
        assert_eq!(native_sps(&cropped("10101010"), (14, 14)), Some(true));
        assert_eq!(native_sps(&cropped("010111"), (14, 16)), None);
        assert_eq!(native_sps(&cropped("110101"), (16, 14)), None);
        for fields in [
            vec!["00000100001", "1", "011", "010", "011110"], // id 32
            vec!["11", "010", "010", "011110"],               // 不支持的 POC 类型
            vec!["11", "011", "00110", "011110"],             // 5 张参考帧
        ] {
            assert_eq!(native_sps(&sps(&fields), (16, 16)), None);
        }
    }
}
