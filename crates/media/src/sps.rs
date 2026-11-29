//! 发送端改写 SPS，关掉解码器的帧缓冲：VUI 里写上 `max_num_reorder_frames = 0`、
//! `max_dec_frame_buffering = max_num_ref_frames`，没有 VUI 就补一个（与系统无关，有单元测试）。
//!
//! 照 WebRTC `common_video/h264/sps_vui_rewriter.cc`、`sps_parser.cc`、`h264_common.cc`（BSD-3，
//! 见 `THIRD_PARTY_NOTICES.md`），WebRTC 75c5724。WebRTC 在发送端（`video/frame_encode_metadata_writer.cc:288`）
//! 和接收端都这样改，原注释：
//! - “The rewriter disables frame buffering. This should force decoders to deliver decoded frame immediately
//!   and, thus, reduce latency.”（`sps_vui_rewriter.h:29-30`）
//! - “Streams in that format [POC type 0] incur additional delay because it allows decode order to differ from
//!   render order … This reduces latency significantly”（`sps_vui_rewriter.cc` `ParseOutgoingBitstreamAndRewrite`）。
//!
//! 硬件编码器（Quick Sync、VideoToolbox）多半出 POC 类型 0 的码流；VUI 里没有“不重排”的约定时，解码器可以先攒着几帧
//! 再交出（Chrome 的 VideoToolbox 解码就是按 SPS 决定攒几帧，`media/gpu/mac/video_toolbox_output_queue`）。
//!
//! 和 WebRTC 的区别：不改颜色描述（WebRTC 可以按外部给的色彩空间改写 `video_signal_type`；我们的编码器自己写，原样复制）。
//! 访问单元分隔符（AUD）照 WebRTC 去掉。

use std::borrow::Cow;

/// SPS 的 NAL 类型。
const NAL_SPS: u8 = 7;
/// 访问单元分隔符的 NAL 类型。
const NAL_AUD: u8 = 9;
/// SPS 编号的上限（`h264_common.h:41` `kMaxSpsId`）。
const MAX_SPS_ID: u32 = 31;
/// `log2_max_frame_num_minus4` 等的上限（`sps_parser.cc` `kMaxLog2Minus4`）。
const MAX_LOG2_MINUS4: u32 = 12;
/// 缩放表里 `delta_scale` 的范围（`sps_parser.cc:25-26`）。
const SCALING_DELTA: std::ops::RangeInclusive<i32> = -128..=127;
/// H.264 Level 5.2 的上限（`h264_common.h:49-52`）：一帧最多这么多宏块，宽高各最多这么多宏块。
const MAX_FRAME_MBS: i64 = 36_864;
const MAX_DIMENSION_PX: i64 = 543 * 16;

/// 去掉防竞争字节：`00 00 03` 里的 `03`（`h264_common.cc` `ParseRbsp`）。
fn unescape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0usize;
    while let Some(&b) = data.get(i) {
        if data.get(i..i.saturating_add(3)) == Some(&[0, 0, 3]) {
            out.extend_from_slice(&[0, 0]);
            i = i.saturating_add(3);
        } else {
            out.push(b);
            i = i.saturating_add(1);
        }
    }
    out
}

/// 加上防竞争字节：连着两个 0 之后的字节不大于 3 时前面插一个 3（`h264_common.cc` `WriteRbsp`）。
fn escape(rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rbsp.len().saturating_add(rbsp.len() / 64).saturating_add(4));
    let mut zeros = 0u32;
    for &b in rbsp {
        if b <= 3 && zeros >= 2 {
            out.push(3);
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0 { zeros.saturating_add(1) } else { 0 };
    }
    out
}

/// 按位读。读过头以后每次都返回 `None`。
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let shift = 7 - (self.pos % 8);
        self.pos = self.pos.saturating_add(1);
        Some(u32::from((byte >> shift) & 1))
    }

    /// 读 `n` 位（`n` 不超过 32）。
    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u64;
        for _ in 0..n.min(32) {
            v = (v << 1) | u64::from(self.bit()?);
        }
        u32::try_from(v).ok()
    }

    /// 无符号指数哥伦布码（超过 31 个前导零按读不出处理）。
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0u32;
        while self.bit()? == 0 {
            zeros = zeros.saturating_add(1);
            if zeros > 31 {
                return None;
            }
        }
        let rest = u64::from(self.bits(zeros)?);
        u32::try_from((1u64 << zeros) - 1 + rest).ok()
    }

    /// 有符号指数哥伦布码。
    fn se(&mut self) -> Option<i32> {
        let k = self.ue()?;
        let half = i32::try_from(k.div_ceil(2)).ok()?;
        Some(if k % 2 == 1 { half } else { -half })
    }

    /// 还剩多少位。
    fn remaining(&self) -> usize {
        self.data.len().saturating_mul(8).saturating_sub(self.pos)
    }
}

/// 按位写。
struct Writer {
    out: Vec<u8>,
    /// 已经写了多少位。
    bits: usize,
}

impl Writer {
    /// 从 `rbsp` 的前 `bits` 位开始接着写（后面的位清零）。
    fn after(rbsp: &[u8], bits: usize) -> Self {
        let mut out: Vec<u8> = rbsp.iter().take(bits.div_ceil(8)).copied().collect();
        if let Some(last) = out.last_mut() {
            let used = bits % 8;
            if used > 0 {
                *last &= 0xff_u8 << (8 - used);
            }
        }
        Self { out, bits }
    }

    fn bit(&mut self, v: u32) {
        if self.bits.is_multiple_of(8) {
            self.out.push(0);
        }
        if v & 1 == 1 {
            if let Some(last) = self.out.last_mut() {
                *last |= 0x80 >> (self.bits % 8);
            }
        }
        self.bits = self.bits.saturating_add(1);
    }

    /// 写 `v` 的低 `n` 位（高位在前，`n` 不超过 32）。
    fn bits(&mut self, v: u32, n: u32) {
        for i in (0..n.min(32)).rev() {
            self.bit(v >> i);
        }
    }

    /// 无符号指数哥伦布码。
    fn ue(&mut self, v: u32) {
        let plus = u64::from(v) + 1;
        let len = 64 - plus.leading_zeros();
        for _ in 1..len {
            self.bit(0);
        }
        for i in (0..len).rev() {
            self.bit(u32::from((plus >> i) & 1 == 1));
        }
    }

    /// 补 0 到整字节。
    fn pad(&mut self) {
        while !self.bits.is_multiple_of(8) {
            self.bit(0);
        }
    }
}

/// SPS 里改写要用的几项（`SpsParser::SpsState` 的一部分）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SpsState {
    max_num_ref_frames: u32,
    vui_present: bool,
    width: u32,
    height: u32,
}

/// 读 SPS 到 `vui_parameters_present_flag` 为止（含这一位）。`r` 从 NAL 头之后开始（`sps_parser.cc` `ParseSpsUpToVui`）。
fn parse_up_to_vui(r: &mut Reader<'_>) -> Option<SpsState> {
    let profile_idc = r.bits(8)?;
    // constraint_set0..5_flag、reserved_zero_2bits、level_idc
    r.bits(16)?;
    if r.ue()? > MAX_SPS_ID {
        return None;
    }
    let mut chroma_format_idc = 1u32;
    let mut separate_colour_plane = false;
    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134
    ) {
        chroma_format_idc = r.ue()?;
        if chroma_format_idc > 3 {
            return None;
        }
        if chroma_format_idc == 3 {
            separate_colour_plane = r.bit()? == 1;
        }
        // bit_depth_luma_minus8、bit_depth_chroma_minus8、qpprime_y_zero_transform_bypass_flag
        r.ue()?;
        r.ue()?;
        r.bit()?;
        // seq_scaling_matrix_present_flag
        if r.bit()? == 1 {
            let lists = if chroma_format_idc == 3 { 12 } else { 8 };
            for i in 0..lists {
                if r.bit()? == 1 {
                    skip_scaling_list(r, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    // log2_max_frame_num_minus4
    if r.ue()? > MAX_LOG2_MINUS4 {
        return None;
    }
    match r.ue()? {
        0 => {
            // log2_max_pic_order_cnt_lsb_minus4
            if r.ue()? > MAX_LOG2_MINUS4 {
                return None;
            }
        }
        1 => {
            // delta_pic_order_always_zero_flag、offset_for_non_ref_pic、offset_for_top_to_bottom_field
            r.bit()?;
            r.se()?;
            r.se()?;
            // num_ref_frames_in_pic_order_cnt_cycle，每个 offset_for_ref_frame
            for _ in 0..r.ue()? {
                r.se()?;
            }
        }
        2 => {}
        _ => return None,
    }
    let max_num_ref_frames = r.ue()?;
    // gaps_in_frame_num_value_allowed_flag
    r.bit()?;
    let width_mbs = i64::from(r.ue()?) + 1;
    let height_units = i64::from(r.ue()?) + 1;
    let frame_mbs_only = r.bit()? == 1;
    if !frame_mbs_only {
        // mb_adaptive_frame_field_flag
        r.bit()?;
    }
    // direct_8x8_inference_flag
    r.bit()?;
    let mut crop = [0i64; 4];
    if r.bit()? == 1 {
        for c in &mut crop {
            *c = i64::from(r.ue()?);
        }
    }
    let vui_present = r.bit()? == 1;
    // 宽高（裁剪前），照 H.264 Level 5.2 检查（`h264_common.h` `IsValidResolution`）
    let width = width_mbs.saturating_mul(16);
    let field = if frame_mbs_only { 1 } else { 2 };
    let height = height_units.saturating_mul(16).saturating_mul(field);
    let mbs = width.saturating_add(15) / 16 * (height.saturating_add(15) / 16);
    if width > MAX_DIMENSION_PX || height > MAX_DIMENSION_PX || mbs > MAX_FRAME_MBS {
        return None;
    }
    // 裁剪单位（H.264 7.4.2.1.1）
    let (sub_w, sub_h) = match (separate_colour_plane, chroma_format_idc) {
        (false, 1) => (2, 2),
        (false, 2) => (2, 1),
        _ => (1, 1),
    };
    let [left, right, top, bottom] = crop;
    let crop_x = sub_w * left.saturating_add(right);
    let crop_y = sub_h * field * top.saturating_add(bottom);
    if crop_x >= width || crop_y >= height {
        return None;
    }
    Some(SpsState {
        max_num_ref_frames,
        vui_present,
        width: u32::try_from(width - crop_x).ok()?,
        height: u32::try_from(height - crop_y).ok()?,
    })
}

/// 跳过一张缩放表（`sps_parser.cc:96-118`）。
fn skip_scaling_list(r: &mut Reader<'_>, size: u32) -> Option<()> {
    let (mut last, mut next) = (8i32, 8i32);
    for _ in 0..size {
        if next != 0 {
            let delta = r.se()?;
            if !SCALING_DELTA.contains(&delta) {
                return None;
            }
            next = (last + delta + 256) % 256;
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

/// 原样复制 `n` 位。
fn copy(r: &mut Reader<'_>, w: &mut Writer, n: u32) -> Option<u32> {
    let v = r.bits(n)?;
    w.bits(v, n);
    Some(v)
}

/// 原样复制一个无符号指数哥伦布码。
fn copy_ue(r: &mut Reader<'_>, w: &mut Writer) -> Option<u32> {
    let v = r.ue()?;
    w.ue(v);
    Some(v)
}

/// 写一段 `bitstream_restriction`：其他项取标准里“没有时”的默认值，不重排、解码缓冲只留参考帧
/// （`sps_vui_rewriter.cc` `AddBitstreamRestriction`）。
fn add_bitstream_restriction(w: &mut Writer, max_num_ref_frames: u32) {
    // motion_vectors_over_pic_boundaries_flag、max_bytes_per_pic_denom、max_bits_per_mb_denom、
    // log2_max_mv_length_horizontal、log2_max_mv_length_vertical
    w.bit(1);
    w.ue(2);
    w.ue(1);
    w.ue(16);
    w.ue(16);
    // max_num_reorder_frames、max_dec_frame_buffering
    w.ue(0);
    w.ue(max_num_ref_frames);
}

/// 复制一段 HRD 参数（`sps_vui_rewriter.cc` `CopyHrdParameters`）。
fn copy_hrd(r: &mut Reader<'_>, w: &mut Writer) -> Option<()> {
    let cpb_cnt_minus1 = copy_ue(r, w)?;
    // bit_rate_scale、cpb_size_scale
    copy(r, w, 8)?;
    for _ in 0..=cpb_cnt_minus1 {
        // bit_rate_value_minus1、cpb_size_value_minus1、cbr_flag
        copy_ue(r, w)?;
        copy_ue(r, w)?;
        copy(r, w, 1)?;
    }
    // initial_cpb_removal_delay_length_minus1、cpb_removal_delay_length_minus1、
    // dpb_output_delay_length_minus1、time_offset_length
    copy(r, w, 20)?;
    Some(())
}

/// 从 `vui_parameters_present_flag` 那一位开始复制并改写 VUI。返回改了没有（`sps_vui_rewriter.cc` `CopyAndRewriteVui`，
/// 色彩空间不给）。
fn copy_and_rewrite_vui(sps: &SpsState, r: &mut Reader<'_>, w: &mut Writer) -> Option<bool> {
    w.bit(1);
    if !sps.vui_present {
        // aspect_ratio_info_present_flag、overscan_info_present_flag、video_signal_type_present_flag、
        // chroma_loc_info_present_flag、timing_info_present_flag、nal_hrd_parameters_present_flag、
        // vcl_hrd_parameters_present_flag、pic_struct_present_flag 都是 0，bitstream_restriction_flag 1
        w.bits(0, 8);
        w.bit(1);
        add_bitstream_restriction(w, sps.max_num_ref_frames);
        return Some(true);
    }
    // aspect_ratio_info_present_flag
    if copy(r, w, 1)? == 1 && copy(r, w, 8)? == 255 {
        // Extended_SAR：sar_width、sar_height
        copy(r, w, 32)?;
    }
    // overscan_info_present_flag → overscan_appropriate_flag
    if copy(r, w, 1)? == 1 {
        copy(r, w, 1)?;
    }
    // video_signal_type_present_flag → video_format、video_full_range_flag、colour_description_present_flag
    if copy(r, w, 1)? == 1 {
        copy(r, w, 4)?;
        if copy(r, w, 1)? == 1 {
            // colour_primaries、transfer_characteristics、matrix_coefficients
            copy(r, w, 24)?;
        }
    }
    // chroma_loc_info_present_flag → chroma_sample_loc_type_top_field、bottom_field
    if copy(r, w, 1)? == 1 {
        copy_ue(r, w)?;
        copy_ue(r, w)?;
    }
    // timing_info_present_flag → num_units_in_tick、time_scale、fixed_frame_rate_flag
    if copy(r, w, 1)? == 1 {
        copy(r, w, 32)?;
        copy(r, w, 32)?;
        copy(r, w, 1)?;
    }
    let nal_hrd = copy(r, w, 1)? == 1;
    if nal_hrd {
        copy_hrd(r, w)?;
    }
    let vcl_hrd = copy(r, w, 1)? == 1;
    if vcl_hrd {
        copy_hrd(r, w)?;
    }
    if nal_hrd || vcl_hrd {
        // low_delay_hrd_flag
        copy(r, w, 1)?;
    }
    // pic_struct_present_flag
    copy(r, w, 1)?;
    // bitstream_restriction_flag：一定写 1
    let restriction = r.bit()? == 1;
    w.bit(1);
    if !restriction {
        add_bitstream_restriction(w, sps.max_num_ref_frames);
        return Some(true);
    }
    // motion_vectors_over_pic_boundaries_flag、max_bytes_per_pic_denom、max_bits_per_mb_denom、
    // log2_max_mv_length_horizontal、log2_max_mv_length_vertical
    copy(r, w, 1)?;
    for _ in 0..4 {
        copy_ue(r, w)?;
    }
    let reorder = r.ue()?;
    let buffering = r.ue()?;
    w.ue(0);
    w.ue(sps.max_num_ref_frames);
    Some(reorder != 0 || buffering > sps.max_num_ref_frames)
}

/// 改写一个 SPS 的载荷（NAL 头之后、带防竞争字节）。`None`：读不出（原样留着）；`Some(None)`：不用改；
/// `Some(Some(新载荷))`：改过了（`sps_vui_rewriter.cc` `ParseAndRewriteSps`）。
fn rewrite_sps_payload(payload: &[u8]) -> Option<Option<Vec<u8>>> {
    let rbsp = unescape(payload);
    let mut r = Reader::new(&rbsp);
    let sps = parse_up_to_vui(&mut r)?;
    // 退回一位：`vui_parameters_present_flag` 要重写
    let mut w = Writer::after(&rbsp, r.pos.checked_sub(1)?);
    if !copy_and_rewrite_vui(&sps, &mut r, &mut w)? {
        return Some(None);
    }
    // 剩下的（含 rbsp_trailing_bits）原样复制，再补齐整字节
    while r.remaining() > 0 {
        let n = u32::try_from(r.remaining().min(32)).ok()?;
        copy(&mut r, &mut w, n)?;
    }
    w.pad();
    Some(Some(escape(&w.out)))
}

/// 这个 SPS NAL（含 NAL 头）是不是已经约定了“不重排、不多攒帧”（读不出时返回 `false`）。诊断和测试用。
#[must_use]
pub fn forbids_reordering(sps_nal: &[u8]) -> bool {
    matches!(sps_nal.get(1..).map(rewrite_sps_payload), Some(Some(None)))
}

/// 把 Annex B 码流切成（起始码, NAL）：起始码是 `00 00 01`，前面再有一个 0 就算 4 字节的；
/// NAL 到下一个起始码为止（多出来的 0 算前一个 NAL 的，和 WebRTC `H264::FindNaluIndices` 一样，改写后才能逐字节对上）。
fn nal_spans(data: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i.saturating_add(3) < data.len() {
        if data.get(i..i.saturating_add(3)) == Some(&[0, 0, 1]) {
            let begin = if i > 0 && data.get(i - 1) == Some(&0) {
                i - 1
            } else {
                i
            };
            starts.push((begin, i.saturating_add(3)));
            i = i.saturating_add(3);
        } else {
            i = i.saturating_add(1);
        }
    }
    let mut out = Vec::with_capacity(starts.len());
    for (n, &(begin, payload)) in starts.iter().enumerate() {
        let end = starts
            .get(n.saturating_add(1))
            .map_or(data.len(), |next| next.0);
        if let (Some(code), Some(nal)) = (data.get(begin..payload), data.get(payload..end)) {
            out.push((code, nal));
        }
    }
    out
}

/// 改写一帧 Annex B 码流：SPS 的 VUI 改成不重排、不多攒帧，去掉访问单元分隔符。
/// 什么都不用改时原样返回（不复制）（`sps_vui_rewriter.cc` `ParseOutgoingBitstreamAndRewrite`）。
#[must_use]
pub fn rewrite_outgoing(annexb: &[u8]) -> Cow<'_, [u8]> {
    let nals = nal_spans(annexb);
    if !nals
        .iter()
        .any(|(_, n)| matches!(crate::annexb::nal_type(n), NAL_SPS | NAL_AUD))
    {
        return Cow::Borrowed(annexb);
    }
    let mut changed = false;
    let mut out = Vec::with_capacity(annexb.len().saturating_add(64));
    for (code, nal) in nals {
        match crate::annexb::nal_type(nal) {
            NAL_AUD => {
                changed = true;
                continue;
            }
            NAL_SPS => {
                if let (Some(&header), Some(Some(payload))) =
                    (nal.first(), nal.get(1..).and_then(rewrite_sps_payload))
                {
                    out.extend_from_slice(code);
                    out.push(header);
                    out.extend_from_slice(&payload);
                    changed = true;
                    continue;
                }
            }
            _ => {}
        }
        out.extend_from_slice(code);
        out.extend_from_slice(nal);
    }
    if changed {
        Cow::Owned(out)
    } else {
        Cow::Borrowed(annexb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: [u8; 4] = [0, 0, 0, 1];
    const AUD: [u8; 3] = [NAL_AUD, 0x09, 0x10];
    const IDR1: [u8; 5] = [5, 0xFF, 0x00, 0x00, 0x04];
    const IDR2: [u8; 4] = [5, 0xFF, 0x00, 0x11];
    const WIDTH: u32 = 640;
    const HEIGHT: u32 = 480;

    /// WebRTC 测试里的 `VuiHeader`（`sps_vui_rewriter_unittest.cc:46-57`）。
    #[derive(Default, Clone, Copy)]
    struct Vui {
        present: bool,
        restriction: bool,
        reorder: u32,
        buffering: u32,
        signal_type: bool,
        full_range: bool,
        colour: Option<[u8; 3]>,
    }

    const NOT_PRESENT: Vui = Vui {
        present: false,
        restriction: false,
        reorder: 0,
        buffering: 0,
        signal_type: false,
        full_range: false,
        colour: None,
    };
    const NO_RESTRICTION: Vui = Vui {
        present: true,
        ..NOT_PRESENT
    };
    const NO_FRAME_BUFFERING: Vui = Vui {
        present: true,
        restriction: true,
        buffering: 1,
        ..NOT_PRESENT
    };
    const FRAME_BUFFERING: Vui = Vui {
        present: true,
        restriction: true,
        reorder: 3,
        buffering: 3,
        ..NOT_PRESENT
    };
    const LIMITED_BT709: Vui = Vui {
        signal_type: true,
        colour: Some([1, 1, 1]),
        ..NO_FRAME_BUFFERING
    };
    const FULL_RANGE: Vui = Vui {
        signal_type: true,
        full_range: true,
        ..NO_FRAME_BUFFERING
    };

    /// 造一个 SPS 载荷（不含 NAL 头），照 WebRTC 的 `GenerateFakeSps`（`sps_vui_rewriter_unittest.cc:144-240`）：
    /// 前两个字节总是 0、`level_idc` 是 3，所以一定带防竞争字节。
    fn fake_sps(vui: Vui) -> Vec<u8> {
        let mut w = Writer {
            out: Vec::new(),
            bits: 0,
        };
        w.bits(0, 8);
        w.bits(0, 8);
        w.bits(3, 8);
        w.ue(0);
        w.ue(0);
        w.ue(0);
        w.ue(0);
        w.ue(1);
        w.bit(0);
        w.ue(WIDTH.div_ceil(16) - 1);
        w.ue((HEIGHT.div_ceil(16) - 1) / 2);
        w.bit(0);
        w.bit(0);
        w.bit(0);
        w.bit(1);
        w.ue(((16 - (WIDTH % 16)) % 16) / 2);
        w.ue(0);
        w.ue(((16 - (HEIGHT % 16)) % 16) / 2);
        w.ue(0);
        w.bit(u32::from(vui.present));
        if vui.present {
            w.bits(0, 2);
            w.bit(u32::from(vui.signal_type));
            if vui.signal_type {
                w.bits(5, 3);
                w.bit(u32::from(vui.full_range));
                w.bit(u32::from(vui.colour.is_some()));
                if let Some(colour) = vui.colour {
                    for c in colour {
                        w.bits(u32::from(c), 8);
                    }
                }
            }
            w.bits(0, 5);
            w.bit(u32::from(vui.restriction));
            if vui.restriction {
                w.bit(1);
                w.ue(2);
                w.ue(1);
                w.ue(16);
                w.ue(16);
                w.ue(vui.reorder);
                w.ue(vui.buffering);
            }
        }
        w.pad();
        escape(&w.out)
    }

    fn parse(payload: &[u8]) -> SpsState {
        let rbsp = unescape(payload);
        parse_up_to_vui(&mut Reader::new(&rbsp)).unwrap()
    }

    /// WebRTC `RewriteVui` 的各组（不给色彩空间的那些，`sps_vui_rewriter_unittest.cc:302-342`）。
    #[test]
    fn vui_is_rewritten_only_when_it_allows_buffering() {
        for (vui, rewritten) in [
            (NO_FRAME_BUFFERING, false),
            (LIMITED_BT709, false),
            (FULL_RANGE, false),
            (NOT_PRESENT, true),
            (NO_RESTRICTION, true),
            (FRAME_BUFFERING, true),
        ] {
            let original = fake_sps(vui);
            let sps = parse(&original);
            assert_eq!((sps.width, sps.height), (WIDTH, HEIGHT));
            assert_eq!(sps.vui_present, vui.present);
            let result = rewrite_sps_payload(&original).unwrap();
            assert_eq!(result.is_some(), rewritten);
            if let Some(new) = result {
                // 改过的还能读，再改一次就不用改了
                let again = parse(&new);
                assert_eq!((again.width, again.height), (WIDTH, HEIGHT));
                assert!(again.vui_present);
                assert_eq!(rewrite_sps_payload(&new), Some(None));
            }
        }
    }

    /// 改写以后的 VUI 正好是“不重排、解码缓冲 = 参考帧数”，颜色描述原样保留。
    #[test]
    fn the_rewritten_vui_forbids_reordering_and_keeps_the_colour() {
        let with_colour = Vui {
            restriction: false,
            ..LIMITED_BT709
        };
        let new = rewrite_sps_payload(&fake_sps(with_colour))
            .unwrap()
            .unwrap();
        let rbsp = unescape(&new);
        let mut r = Reader::new(&rbsp);
        let sps = parse_up_to_vui(&mut r).unwrap();
        assert!(sps.vui_present);
        // aspect、overscan 没有；signal type 有：video_format 5、limited、颜色 1/1/1
        assert_eq!(r.bits(2), Some(0));
        assert_eq!(r.bit(), Some(1));
        assert_eq!(r.bits(3), Some(5));
        assert_eq!(r.bit(), Some(0));
        assert_eq!(r.bit(), Some(1));
        assert_eq!(r.bits(24), Some(0x01_01_01));
        // chroma loc、timing、两个 HRD、pic struct 没有；bitstream_restriction 有
        assert_eq!(r.bits(5), Some(0));
        assert_eq!(r.bit(), Some(1));
        assert_eq!(r.bit(), Some(1));
        assert_eq!(
            (r.ue(), r.ue(), r.ue(), r.ue()),
            (Some(2), Some(1), Some(16), Some(16))
        );
        assert_eq!((r.ue(), r.ue()), (Some(0), Some(1)));
    }

    /// WebRTC `ParseOutgoingBitstreamOptimalVui`、`ParseOutgoingBitstreamNoVui`、`ParseOutgoingBitstreamWithAud`
    /// （`sps_vui_rewriter_unittest.cc:344-410`）。
    #[test]
    fn outgoing_frames_are_rewritten_byte_for_byte_like_webrtc() {
        // 已经最优：原样返回，不复制
        let mut optimal = START.to_vec();
        optimal.push(NAL_SPS);
        optimal.extend_from_slice(&fake_sps(NO_FRAME_BUFFERING));
        optimal.extend_from_slice(&START);
        optimal.extend_from_slice(&IDR1);
        assert!(matches!(rewrite_outgoing(&optimal), Cow::Borrowed(_)));
        assert!(matches!(rewrite_outgoing(&IDR1), Cow::Borrowed(_)));
        assert!(forbids_reordering(optimal.get(4..).unwrap()));
        assert!(!forbids_reordering(&[NAL_SPS]));
        // 没有 VUI：补上，结果和直接造一个最优 SPS 逐字节相同
        let build = |sps: &[u8]| {
            let mut b = START.to_vec();
            b.extend_from_slice(&IDR1);
            b.extend_from_slice(&START);
            b.push(NAL_SPS);
            b.extend_from_slice(sps);
            b.extend_from_slice(&START);
            b.extend_from_slice(&IDR2);
            b
        };
        let input = build(&fake_sps(NOT_PRESENT));
        assert_eq!(
            rewrite_outgoing(&input).as_ref(),
            build(&fake_sps(NO_FRAME_BUFFERING)).as_slice()
        );
        // 访问单元分隔符去掉
        let mut with_aud = START.to_vec();
        with_aud.extend_from_slice(&AUD);
        with_aud.extend_from_slice(&optimal);
        assert_eq!(rewrite_outgoing(&with_aud).as_ref(), optimal.as_slice());
    }

    #[test]
    fn broken_or_odd_sps_is_left_alone() {
        // 截断的 SPS 读不出：原样留着
        let mut short = START.to_vec();
        short.extend_from_slice(&[NAL_SPS, 0x42, 0x00]);
        assert!(matches!(rewrite_outgoing(&short), Cow::Borrowed(_)));
        assert_eq!(rewrite_sps_payload(&[]), None);
        // High profile 带缩放表、POC 类型 1、HRD、timing、宽高比：照样读得过去，改写后读回来一致
        let mut w = Writer {
            out: Vec::new(),
            bits: 0,
        };
        w.bits(100, 8);
        w.bits(0, 8);
        w.bits(40, 8);
        w.ue(0);
        w.ue(1); // chroma_format_idc 4:2:0
        w.ue(0);
        w.ue(0);
        w.bit(0);
        w.bit(1); // seq_scaling_matrix_present
        w.bit(1); // 第一张表
        for _ in 0..16 {
            w.ue(0); // se(0)
        }
        for _ in 1..8 {
            w.bit(0);
        }
        w.ue(0);
        w.ue(1); // POC 类型 1
        w.bit(0);
        w.ue(1); // se(-1)
        w.ue(2); // se(1)
        w.ue(2);
        w.ue(1);
        w.ue(2);
        w.ue(4); // max_num_ref_frames
        w.bit(0);
        w.ue(119);
        w.ue(67);
        w.bit(1);
        w.bit(1);
        w.bit(0);
        w.bit(1); // VUI
        w.bit(1); // aspect
        w.bits(255, 8);
        w.bits(0x0001_0001, 32);
        w.bit(1); // overscan
        w.bit(0);
        w.bit(0); // signal type
        w.bit(1); // chroma loc
        w.ue(0);
        w.ue(0);
        w.bit(1); // timing
        w.bits(1, 32);
        w.bits(60, 32);
        w.bit(1);
        w.bit(1); // nal hrd
        w.ue(0);
        w.bits(0x44, 8);
        w.ue(10);
        w.ue(20);
        w.bit(1);
        w.bits(0x7_7777, 20);
        w.bit(0); // vcl hrd
        w.bit(0); // low delay
        w.bit(0); // pic struct
        w.bit(1); // restriction
        w.bit(1);
        w.ue(2);
        w.ue(1);
        w.ue(16);
        w.ue(16);
        w.ue(2);
        w.ue(4);
        w.bit(1); // rbsp_stop_one_bit
        w.pad();
        let payload = escape(&w.out);
        let sps = parse(&payload);
        assert_eq!(
            (sps.width, sps.height, sps.max_num_ref_frames),
            (1920, 1088, 4)
        );
        let new = rewrite_sps_payload(&payload).unwrap().unwrap();
        assert_eq!(rewrite_sps_payload(&new), Some(None));
        assert_eq!(parse(&new), sps);
        // 超出 Level 5.2 的尺寸：读不出
        let mut big = Writer {
            out: Vec::new(),
            bits: 0,
        };
        big.bits(66, 8);
        big.bits(0, 16);
        big.ue(0);
        big.ue(0);
        big.ue(2);
        big.ue(1);
        big.bit(0);
        big.ue(600);
        big.ue(10);
        // frame_mbs_only 1、direct_8x8 0、不裁剪、没有 VUI
        big.bits(0b1000, 4);
        big.pad();
        assert_eq!(rewrite_sps_payload(&escape(&big.out)), None);
    }

    #[test]
    fn escaping_round_trips() {
        let raw = [0u8, 0, 0, 0, 1, 0, 0, 2, 0, 0, 3, 7];
        let escaped = escape(&raw);
        assert_eq!(escaped, [0, 0, 3, 0, 0, 3, 1, 0, 0, 3, 2, 0, 0, 3, 3, 7]);
        assert_eq!(unescape(&escaped), raw);
    }
}
