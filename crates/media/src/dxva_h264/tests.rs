#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap
)]
//! DXVA 结构的测试。
//!
//! 预期值的来源（都不是被测代码自己生成的）：
//! - 结构大小、字段偏移、位域位置：mingw-w64 的 `dxva.h`（Ubuntu 软件包 `mingw-w64-x86-64-dev` 11.0.1-3build1）
//!   加 `x86_64-w64-mingw32-gcc` 13-win32 量出来的，见 `dxva_h264.rs` 文件头。
//! - 真实码流里的字段：本文件里自己写的一个小 SPS/PPS/片头解码器（`Raw*`，只看比特，不用 cros-codecs 的解析器），
//!   按 H.264 规范 7.3.2.1.1、7.3.2.2、7.3.3 的语法读出来，再和填好的 DXVA 结构比。
//! - 缩放矩阵：自己手写比特写出 SPS/PPS（每张表的值是我们选的），按规范表 7-2（回退规则 A、B）和表 7-3、7-4（默认表）推出预期。
//! - 参考帧表、码流缓冲切分：手算。

use std::io::Cursor;
use std::mem::{offset_of, size_of};
use std::rc::Rc;

use cros_codecs::codec::h264::dpb::Dpb;
use cros_codecs::codec::h264::parser::{Nalu, NaluType, Parser, Pps, Slice, Sps};
use cros_codecs::codec::h264::picture::{PictureData, Reference};

use super::*;
use crate::annexb;

// ---------------------------------------------------------------------------------------------
// 结构布局（mingw-w64 量出来的数字）
// ---------------------------------------------------------------------------------------------

#[test]
fn layout_sizes_match_dxva_h() {
    assert_eq!(size_of::<DxvaPicEntryH264>(), 1);
    assert_eq!(size_of::<DxvaPicParamsH264>(), 1040);
    assert_eq!(size_of::<DxvaQmatrixH264>(), 224);
    assert_eq!(size_of::<DxvaSliceH264Short>(), 10);
    assert_eq!(PIC_PARAMS_SIZE, 1040);
    assert_eq!(QMATRIX_SIZE, 224);
    assert_eq!(SLICE_SHORT_SIZE, 10);
}

#[test]
fn layout_offsets_match_dxva_h() {
    let table: &[(&str, usize, usize)] = &[
        (
            "wFrameWidthInMbsMinus1",
            offset_of!(DxvaPicParamsH264, w_frame_width_in_mbs_minus1),
            0,
        ),
        (
            "wFrameHeightInMbsMinus1",
            offset_of!(DxvaPicParamsH264, w_frame_height_in_mbs_minus1),
            2,
        ),
        ("CurrPic", offset_of!(DxvaPicParamsH264, curr_pic), 4),
        (
            "num_ref_frames",
            offset_of!(DxvaPicParamsH264, num_ref_frames),
            5,
        ),
        ("wBitFields", offset_of!(DxvaPicParamsH264, w_bit_fields), 6),
        (
            "bit_depth_luma_minus8",
            offset_of!(DxvaPicParamsH264, bit_depth_luma_minus8),
            8,
        ),
        (
            "bit_depth_chroma_minus8",
            offset_of!(DxvaPicParamsH264, bit_depth_chroma_minus8),
            9,
        ),
        (
            "Reserved16Bits",
            offset_of!(DxvaPicParamsH264, reserved16_bits),
            10,
        ),
        (
            "StatusReportFeedbackNumber",
            offset_of!(DxvaPicParamsH264, status_report_feedback_number),
            12,
        ),
        (
            "RefFrameList",
            offset_of!(DxvaPicParamsH264, ref_frame_list),
            16,
        ),
        (
            "CurrFieldOrderCnt",
            offset_of!(DxvaPicParamsH264, curr_field_order_cnt),
            32,
        ),
        (
            "FieldOrderCntList",
            offset_of!(DxvaPicParamsH264, field_order_cnt_list),
            40,
        ),
        (
            "pic_init_qs_minus26",
            offset_of!(DxvaPicParamsH264, pic_init_qs_minus26),
            168,
        ),
        (
            "chroma_qp_index_offset",
            offset_of!(DxvaPicParamsH264, chroma_qp_index_offset),
            169,
        ),
        (
            "second_chroma_qp_index_offset",
            offset_of!(DxvaPicParamsH264, second_chroma_qp_index_offset),
            170,
        ),
        (
            "ContinuationFlag",
            offset_of!(DxvaPicParamsH264, continuation_flag),
            171,
        ),
        (
            "pic_init_qp_minus26",
            offset_of!(DxvaPicParamsH264, pic_init_qp_minus26),
            172,
        ),
        (
            "num_ref_idx_l0_active_minus1",
            offset_of!(DxvaPicParamsH264, num_ref_idx_l0_active_minus1),
            173,
        ),
        (
            "num_ref_idx_l1_active_minus1",
            offset_of!(DxvaPicParamsH264, num_ref_idx_l1_active_minus1),
            174,
        ),
        (
            "Reserved8BitsA",
            offset_of!(DxvaPicParamsH264, reserved8_bits_a),
            175,
        ),
        (
            "FrameNumList",
            offset_of!(DxvaPicParamsH264, frame_num_list),
            176,
        ),
        (
            "UsedForReferenceFlags",
            offset_of!(DxvaPicParamsH264, used_for_reference_flags),
            208,
        ),
        (
            "NonExistingFrameFlags",
            offset_of!(DxvaPicParamsH264, non_existing_frame_flags),
            212,
        ),
        ("frame_num", offset_of!(DxvaPicParamsH264, frame_num), 214),
        (
            "log2_max_frame_num_minus4",
            offset_of!(DxvaPicParamsH264, log2_max_frame_num_minus4),
            216,
        ),
        (
            "pic_order_cnt_type",
            offset_of!(DxvaPicParamsH264, pic_order_cnt_type),
            217,
        ),
        (
            "log2_max_pic_order_cnt_lsb_minus4",
            offset_of!(DxvaPicParamsH264, log2_max_pic_order_cnt_lsb_minus4),
            218,
        ),
        (
            "delta_pic_order_always_zero_flag",
            offset_of!(DxvaPicParamsH264, delta_pic_order_always_zero_flag),
            219,
        ),
        (
            "direct_8x8_inference_flag",
            offset_of!(DxvaPicParamsH264, direct_8x8_inference_flag),
            220,
        ),
        (
            "entropy_coding_mode_flag",
            offset_of!(DxvaPicParamsH264, entropy_coding_mode_flag),
            221,
        ),
        (
            "pic_order_present_flag",
            offset_of!(DxvaPicParamsH264, pic_order_present_flag),
            222,
        ),
        (
            "num_slice_groups_minus1",
            offset_of!(DxvaPicParamsH264, num_slice_groups_minus1),
            223,
        ),
        (
            "slice_group_map_type",
            offset_of!(DxvaPicParamsH264, slice_group_map_type),
            224,
        ),
        (
            "deblocking_filter_control_present_flag",
            offset_of!(DxvaPicParamsH264, deblocking_filter_control_present_flag),
            225,
        ),
        (
            "redundant_pic_cnt_present_flag",
            offset_of!(DxvaPicParamsH264, redundant_pic_cnt_present_flag),
            226,
        ),
        (
            "Reserved8BitsB",
            offset_of!(DxvaPicParamsH264, reserved8_bits_b),
            227,
        ),
        (
            "slice_group_change_rate_minus1",
            offset_of!(DxvaPicParamsH264, slice_group_change_rate_minus1),
            228,
        ),
        (
            "SliceGroupMap",
            offset_of!(DxvaPicParamsH264, slice_group_map),
            230,
        ),
        (
            "Qmatrix.bScalingLists8x8",
            offset_of!(DxvaQmatrixH264, scaling_lists_8x8),
            96,
        ),
        (
            "Slice_Short.SliceBytesInBuffer",
            offset_of!(DxvaSliceH264Short, slice_bytes_in_buffer),
            4,
        ),
        (
            "Slice_Short.wBadSliceChopping",
            offset_of!(DxvaSliceH264Short, w_bad_slice_chopping),
            8,
        ),
    ];
    for (name, got, want) in table {
        assert_eq!(got, want, "{name} 的偏移");
    }
}

/// `wBitFields` 每一位的位置：mingw-w64 里 `static const DXVA_PicParams_H264 x = { .字段 = 值 }` 之后读出 `wBitFields`。
#[test]
fn bit_positions_match_dxva_h() {
    let measured: &[(&str, u16, u16)] = &[
        ("field_pic_flag", bits::FIELD_PIC_FLAG, 0x0001),
        ("MbaffFrameFlag", bits::MBAFF_FRAME_FLAG, 0x0002),
        (
            "residual_colour_transform_flag",
            bits::RESIDUAL_COLOUR_TRANSFORM_FLAG,
            0x0004,
        ),
        ("sp_for_switch_flag", bits::SP_FOR_SWITCH_FLAG, 0x0008),
        ("RefPicFlag", bits::REF_PIC_FLAG, 0x0040),
        (
            "constrained_intra_pred_flag",
            bits::CONSTRAINED_INTRA_PRED_FLAG,
            0x0080,
        ),
        ("weighted_pred_flag", bits::WEIGHTED_PRED_FLAG, 0x0100),
        ("MbsConsecutiveFlag", bits::MBS_CONSECUTIVE_FLAG, 0x0800),
        ("frame_mbs_only_flag", bits::FRAME_MBS_ONLY_FLAG, 0x1000),
        (
            "transform_8x8_mode_flag",
            bits::TRANSFORM_8X8_MODE_FLAG,
            0x2000,
        ),
        (
            "MinLumaBipredSize8x8Flag",
            bits::MIN_LUMA_BIPRED_SIZE_8X8_FLAG,
            0x4000,
        ),
        ("IntraPicFlag", bits::INTRA_PIC_FLAG, 0x8000),
    ];
    for (name, got, want) in measured {
        assert_eq!(got, want, "{name}");
    }
    // 两位的字段：chroma_format_idc = 1 → 0x10、3 → 0x30；weighted_bipred_idc = 1 → 0x200、3 → 0x600。
    let mut pp = DxvaPicParamsH264::default();
    pp.set_two_bits("c", bits::CHROMA_FORMAT_IDC_SHIFT, 1)
        .unwrap();
    assert_eq!({ pp.w_bit_fields }, 0x0010);
    pp.set_two_bits("c", bits::CHROMA_FORMAT_IDC_SHIFT, 3)
        .unwrap();
    assert_eq!({ pp.w_bit_fields }, 0x0030);
    assert_eq!(pp.chroma_format_idc(), 3);
    pp.set_two_bits("b", bits::WEIGHTED_BIPRED_IDC_SHIFT, 1)
        .unwrap();
    assert_eq!({ pp.w_bit_fields }, 0x0230);
    pp.set_two_bits("b", bits::WEIGHTED_BIPRED_IDC_SHIFT, 3)
        .unwrap();
    assert_eq!({ pp.w_bit_fields }, 0x0630);
    assert_eq!(pp.weighted_bipred_idc(), 3);
    // 改小要把旧的位清掉，不碰邻居。
    pp.set_two_bits("c", bits::CHROMA_FORMAT_IDC_SHIFT, 0)
        .unwrap();
    assert_eq!({ pp.w_bit_fields }, 0x0600);
    // 超过 2 位的值报错，不截断。
    let err = pp
        .set_two_bits("chroma_format_idc", bits::CHROMA_FORMAT_IDC_SHIFT, 4)
        .unwrap_err();
    assert_eq!(
        err,
        DxvaError::OutOfRange {
            field: "chroma_format_idc",
            value: 4
        }
    );
    assert_eq!({ pp.w_bit_fields }, 0x0600);
}

#[test]
fn flags_set_and_clear_independently() {
    let mut pp = DxvaPicParamsH264::default();
    for mask in [
        bits::FIELD_PIC_FLAG,
        bits::MBAFF_FRAME_FLAG,
        bits::REF_PIC_FLAG,
        bits::INTRA_PIC_FLAG,
    ] {
        pp.set_flag(mask, true);
    }
    assert_eq!({ pp.w_bit_fields }, 0x8043);
    pp.set_flag(bits::MBAFF_FRAME_FLAG, false);
    assert_eq!({ pp.w_bit_fields }, 0x8041);
    assert!(pp.flag(bits::FIELD_PIC_FLAG));
    assert!(!pp.flag(bits::MBAFF_FRAME_FLAG));
}

/// `DXVA_PicEntry_H264`：`Index7Bits = 0x55` → 0x55，`AssociatedFlag = 1` → 0x80（mingw-w64 量的）。
#[test]
fn pic_entry_bits_match_dxva_h() {
    assert_eq!(DxvaPicEntryH264::new(0x55, false).unwrap().0, 0x55);
    assert_eq!(DxvaPicEntryH264::new(0, true).unwrap().0, 0x80);
    let e = DxvaPicEntryH264::new(0x55, true).unwrap();
    assert_eq!(e.0, 0xD5);
    assert_eq!(e.index7(), 0x55);
    assert!(e.associated());
    assert_eq!(DxvaPicEntryH264::UNUSED.0, 0xFF);
    // 126 是上限；127 会和“没用”的 0xFF 撞。
    assert_eq!(DxvaPicEntryH264::new(126, true).unwrap().0, 0xFE);
    assert_eq!(
        DxvaPicEntryH264::new(127, true),
        Err(DxvaError::SurfaceIndex { index: 127 })
    );
    let mut e = DxvaPicEntryH264::new(9, true).unwrap();
    e.set_associated(false);
    assert_eq!(e.0, 9);
}

/// 每个字段填一个不同的值，序列化后在 mingw-w64 量出的偏移处读回来，并且总长是 1040。
#[test]
fn pic_params_serialize_at_measured_offsets() {
    let mut pp = DxvaPicParamsH264 {
        w_frame_width_in_mbs_minus1: 0x0102,
        w_frame_height_in_mbs_minus1: 0x0304,
        curr_pic: DxvaPicEntryH264(0x05),
        num_ref_frames: 0x06,
        w_bit_fields: 0x0708,
        bit_depth_luma_minus8: 0x09,
        bit_depth_chroma_minus8: 0x0A,
        reserved16_bits: 0x0B0C,
        status_report_feedback_number: 0x0D0E_0F10,
        pic_init_qs_minus26: -1,
        chroma_qp_index_offset: -2,
        second_chroma_qp_index_offset: -3,
        continuation_flag: 0x11,
        pic_init_qp_minus26: -4,
        num_ref_idx_l0_active_minus1: 0x12,
        num_ref_idx_l1_active_minus1: 0x13,
        reserved8_bits_a: 0x14,
        used_for_reference_flags: 0x1516_1718,
        non_existing_frame_flags: 0x191A,
        frame_num: 0x1B1C,
        log2_max_frame_num_minus4: 0x1D,
        pic_order_cnt_type: 0x1E,
        log2_max_pic_order_cnt_lsb_minus4: 0x1F,
        delta_pic_order_always_zero_flag: 0x20,
        direct_8x8_inference_flag: 0x21,
        entropy_coding_mode_flag: 0x22,
        pic_order_present_flag: 0x23,
        num_slice_groups_minus1: 0x24,
        slice_group_map_type: 0x25,
        deblocking_filter_control_present_flag: 0x26,
        redundant_pic_cnt_present_flag: 0x27,
        reserved8_bits_b: 0x28,
        slice_group_change_rate_minus1: 0x292A,
        ..DxvaPicParamsH264::default()
    };
    for i in 0..16usize {
        pp.ref_frame_list[i] = DxvaPicEntryH264(0x40 + i as u8);
        pp.field_order_cnt_list[i] = [i as i32 * 1000 + 1, -(i as i32 * 1000 + 2)];
        pp.frame_num_list[i] = 0x5000 + i as u16;
    }
    pp.curr_field_order_cnt = [-7, 0x0102_0304];
    pp.slice_group_map[0] = 0xAA;
    pp.slice_group_map[809] = 0xBB;
    let b = pp.to_bytes();
    assert_eq!(b.len(), 1040);
    let u16_at = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let i32_at = |o: usize| u32_at(o) as i32;
    assert_eq!(u16_at(0), 0x0102);
    assert_eq!(u16_at(2), 0x0304);
    assert_eq!(b[4], 0x05);
    assert_eq!(b[5], 0x06);
    assert_eq!(u16_at(6), 0x0708);
    assert_eq!(b[8], 0x09);
    assert_eq!(b[9], 0x0A);
    assert_eq!(u16_at(10), 0x0B0C);
    assert_eq!(u32_at(12), 0x0D0E_0F10);
    for i in 0..16usize {
        assert_eq!(b[16 + i], 0x40 + i as u8, "RefFrameList[{i}]");
        assert_eq!(i32_at(40 + 8 * i), i as i32 * 1000 + 1);
        assert_eq!(i32_at(44 + 8 * i), -(i as i32 * 1000 + 2));
        assert_eq!(u16_at(176 + 2 * i), 0x5000 + i as u16);
    }
    assert_eq!(i32_at(32), -7);
    assert_eq!(i32_at(36), 0x0102_0304);
    assert_eq!(b[168] as i8, -1);
    assert_eq!(b[169] as i8, -2);
    assert_eq!(b[170] as i8, -3);
    assert_eq!(b[171], 0x11);
    assert_eq!(b[172] as i8, -4);
    assert_eq!(b[173], 0x12);
    assert_eq!(b[174], 0x13);
    assert_eq!(b[175], 0x14);
    assert_eq!(u32_at(208), 0x1516_1718);
    assert_eq!(u16_at(212), 0x191A);
    assert_eq!(u16_at(214), 0x1B1C);
    for (i, want) in (0x1D..=0x28u8).enumerate() {
        assert_eq!(b[216 + i], want, "偏移 {}", 216 + i);
    }
    assert_eq!(u16_at(228), 0x292A);
    assert_eq!(b[230], 0xAA);
    assert_eq!(b[1039], 0xBB);
}

#[test]
fn qmatrix_and_slice_serialize_at_measured_offsets() {
    let mut q = DxvaQmatrixH264 {
        scaling_lists_4x4: [[0; 16]; 6],
        scaling_lists_8x8: [[0; 64]; 2],
    };
    q.scaling_lists_4x4[0][0] = 1;
    q.scaling_lists_4x4[5][15] = 2;
    q.scaling_lists_8x8[0][0] = 3;
    q.scaling_lists_8x8[1][63] = 4;
    let b = q.to_bytes();
    assert_eq!(b.len(), 224);
    assert_eq!((b[0], b[95], b[96], b[223]), (1, 2, 3, 4));
    assert_eq!(b[96 + 64 + 63], 4);

    let s = DxvaSliceH264Short {
        bs_nal_unit_data_location: 0x0102_0304,
        slice_bytes_in_buffer: 0x0506_0708,
        w_bad_slice_chopping: 0x090A,
    };
    assert_eq!(
        s.to_bytes(),
        [4, 3, 2, 1, 8, 7, 6, 5, 0x0A, 0x09],
        "BSNALunitDataLocation@0、SliceBytesInBuffer@4、wBadSliceChopping@8，小端"
    );
}

#[test]
fn error_messages_say_why_and_what_to_do() {
    let all = [
        DxvaError::SliceGroups {
            num_slice_groups_minus1: 2,
        },
        DxvaError::TooManyDpbEntries { entries: 17 },
        DxvaError::OutOfRange {
            field: "frame_num",
            value: 70000,
        },
        DxvaError::SurfaceIndex { index: 127 },
        DxvaError::EmptySlice,
        DxvaError::BufferTooSmall { capacity: 3 },
    ];
    let must_contain = ["FMO", "17", "70000", "127", "空", "3 字节"];
    for (e, needle) in all.iter().zip(must_contain) {
        let text = e.to_string();
        assert!(text.contains(needle), "{text}");
        // 都写了该怎么办（回退软解、请求关键帧或调整）
        assert!(
            ["软件解码", "关键帧", "开得太大", "无法交给显卡解码"]
                .iter()
                .any(|k| text.contains(k)),
            "{text}"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// 独立的比特级解码（只给测试用，不用 cros-codecs 的解析器）
// ---------------------------------------------------------------------------------------------

/// 去掉 NAL 头和防竞争字节（`00 00 03` 里的 03），得到 RBSP。
fn rbsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut zeros = 0;
    for &b in &nal[1..] {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

struct Bits {
    data: Vec<u8>,
    pos: usize,
}

impl Bits {
    fn new(nal: &[u8]) -> Self {
        Self {
            data: rbsp(nal),
            pos: 0,
        }
    }
    fn bit(&mut self) -> u32 {
        let byte = self.data[self.pos / 8];
        let v = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        u32::from(v)
    }
    fn u(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |acc, _| (acc << 1) | self.bit())
    }
    fn ue(&mut self) -> u32 {
        let mut zeros = 0;
        while self.bit() == 0 {
            zeros += 1;
        }
        (1 << zeros) - 1 + self.u(zeros)
    }
    fn se(&mut self) -> i32 {
        let k = self.ue();
        if k % 2 == 1 {
            k.div_ceil(2) as i32
        } else {
            -((k / 2) as i32)
        }
    }
    /// 规范 7.2：RBSP 里最后一个 1 比特（停止位）之前还有数据吗。
    fn more_rbsp_data(&self) -> bool {
        let last_byte = self.data.iter().rposition(|&b| b != 0).unwrap();
        let stop = last_byte * 8 + 7 - self.data[last_byte].trailing_zeros() as usize;
        self.pos < stop
    }
}

#[derive(Debug)]
struct RawSps {
    level_idc: u32,
    chroma_format_idc: u32,
    separate_colour_plane: u32,
    bit_depth_luma_minus8: u32,
    bit_depth_chroma_minus8: u32,
    log2_max_frame_num_minus4: u32,
    poc_type: u32,
    log2_max_poc_lsb_minus4: u32,
    delta_pic_order_always_zero: u32,
    max_num_ref_frames: u32,
    width_mbs_minus1: u32,
    height_map_units_minus1: u32,
    frame_mbs_only: u32,
    mbaff: u32,
    direct_8x8: u32,
}

fn raw_sps(nal: &[u8]) -> RawSps {
    let mut r = Bits::new(nal);
    let profile = r.u(8);
    let _constraints = r.u(8);
    let level_idc = r.u(8);
    let _sps_id = r.ue();
    let (mut chroma_format_idc, mut separate, mut bd_l, mut bd_c) = (1, 0, 0, 0);
    if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profile) {
        chroma_format_idc = r.ue();
        if chroma_format_idc == 3 {
            separate = r.bit();
        }
        bd_l = r.ue();
        bd_c = r.ue();
        let _bypass = r.bit();
        assert_eq!(r.bit(), 0, "这些测试码流的 SPS 不带缩放矩阵");
    }
    let log2_max_frame_num_minus4 = r.ue();
    let poc_type = r.ue();
    let (mut lsb, mut always_zero) = (0, 0);
    if poc_type == 0 {
        lsb = r.ue();
    } else if poc_type == 1 {
        always_zero = r.bit();
        let _ = r.se();
        let _ = r.se();
        let n = r.ue();
        for _ in 0..n {
            let _ = r.se();
        }
    }
    let max_num_ref_frames = r.ue();
    let _gaps = r.bit();
    let width_mbs_minus1 = r.ue();
    let height_map_units_minus1 = r.ue();
    let frame_mbs_only = r.bit();
    let mbaff = if frame_mbs_only == 0 { r.bit() } else { 0 };
    let direct_8x8 = r.bit();
    RawSps {
        level_idc,
        chroma_format_idc,
        separate_colour_plane: separate,
        bit_depth_luma_minus8: bd_l,
        bit_depth_chroma_minus8: bd_c,
        log2_max_frame_num_minus4,
        poc_type,
        log2_max_poc_lsb_minus4: lsb,
        delta_pic_order_always_zero: always_zero,
        max_num_ref_frames,
        width_mbs_minus1,
        height_map_units_minus1,
        frame_mbs_only,
        mbaff,
        direct_8x8,
    }
}

#[derive(Debug)]
struct RawPps {
    entropy: u32,
    bottom_field_pic_order: u32,
    num_slice_groups_minus1: u32,
    l0_default_minus1: u32,
    l1_default_minus1: u32,
    weighted_pred: u32,
    weighted_bipred_idc: u32,
    qp_minus26: i32,
    qs_minus26: i32,
    chroma_qp_index_offset: i32,
    deblocking_control: u32,
    constrained_intra: u32,
    redundant_pic_cnt: u32,
    transform_8x8: u32,
    second_chroma_qp_index_offset: i32,
}

fn raw_pps(nal: &[u8]) -> RawPps {
    let mut r = Bits::new(nal);
    let _pps_id = r.ue();
    let _sps_id = r.ue();
    let entropy = r.bit();
    let bottom_field_pic_order = r.bit();
    let num_slice_groups_minus1 = r.ue();
    assert_eq!(num_slice_groups_minus1, 0, "测试码流不用 FMO");
    let l0_default_minus1 = r.ue();
    let l1_default_minus1 = r.ue();
    let weighted_pred = r.bit();
    let weighted_bipred_idc = r.u(2);
    let qp_minus26 = r.se();
    let qs_minus26 = r.se();
    let chroma_qp_index_offset = r.se();
    let deblocking_control = r.bit();
    let constrained_intra = r.bit();
    let redundant_pic_cnt = r.bit();
    let (mut transform_8x8, mut second) = (0, chroma_qp_index_offset);
    if r.more_rbsp_data() {
        transform_8x8 = r.bit();
        assert_eq!(r.bit(), 0, "这些测试码流的 PPS 不带缩放矩阵");
        second = r.se();
    }
    RawPps {
        entropy,
        bottom_field_pic_order,
        num_slice_groups_minus1,
        l0_default_minus1,
        l1_default_minus1,
        weighted_pred,
        weighted_bipred_idc,
        qp_minus26,
        qs_minus26,
        chroma_qp_index_offset,
        deblocking_control,
        constrained_intra,
        redundant_pic_cnt,
        transform_8x8,
        second_chroma_qp_index_offset: second,
    }
}

/// 片头前几个字段（逐行、不分场的码流）：`slice_type % 5` 和 `frame_num`。
fn raw_slice(nal: &[u8], sps: &RawSps) -> (u32, u32) {
    assert_eq!(sps.frame_mbs_only, 1);
    assert_eq!(sps.separate_colour_plane, 0);
    let mut r = Bits::new(nal);
    let _first_mb = r.ue();
    let slice_type = r.ue() % 5;
    let _pps_id = r.ue();
    let frame_num = r.u(sps.log2_max_frame_num_minus4 + 4);
    (slice_type, frame_num)
}

// ---------------------------------------------------------------------------------------------
// 真实码流：逐个 slice 对照独立解码的预期
// ---------------------------------------------------------------------------------------------

/// 把一个 NAL（不带起始码）交给 cros-codecs 的 NAL 切分，得到它的 `Nalu`。
fn cros_nalu(nal: &[u8]) -> Vec<u8> {
    let mut v = vec![0, 0, 0, 1];
    v.extend_from_slice(nal);
    v
}

struct Seen {
    slices: usize,
    i: usize,
    p: usize,
    b: usize,
    refs: usize,
    non_refs: usize,
}

/// 解析整个 Annex B 码流，对每个 slice 建 DXVA 图像参数并逐字段对照独立解码的预期。
fn check_stream(stream: &[u8]) -> Seen {
    let mut parser = Parser::default();
    let mut sps_nal: Option<Vec<u8>> = None;
    let mut pps_nal: Option<Vec<u8>> = None;
    let (mut sps, mut pps): (Option<Rc<Sps>>, Option<Rc<Pps>>) = (None, None);
    let mut seen = Seen {
        slices: 0,
        i: 0,
        p: 0,
        b: 0,
        refs: 0,
        non_refs: 0,
    };
    for nal in annexb::nal_units(stream) {
        let buf = cros_nalu(nal);
        let nalu = Nalu::next(&mut Cursor::new(&buf[..])).unwrap();
        let kind = nalu.header.type_;
        if kind == NaluType::Sps {
            sps = Some(parser.parse_sps(&nalu).unwrap().clone());
            sps_nal = Some(nal.to_vec());
        } else if kind == NaluType::Pps {
            let id = parser.parse_pps(&nalu).unwrap().pic_parameter_set_id;
            pps = Some(parser.get_pps(id).unwrap().clone());
            pps_nal = Some(nal.to_vec());
        } else if kind == NaluType::Slice || kind == NaluType::SliceIdr {
            let (sps, pps) = (sps.clone().unwrap(), pps.clone().unwrap());
            let raw_s = raw_sps(sps_nal.as_ref().unwrap());
            let raw_p = raw_pps(pps_nal.as_ref().unwrap());
            let (slice_type, frame_num) = raw_slice(nal, &raw_s);
            let nal_ref_idc = u32::from((nal[0] >> 5) & 3);
            let slice: Slice = parser.parse_slice_header(nalu).unwrap();
            let n = seen.slices;
            let mut pic = PictureData::new_from_slice(&slice, &sps, n as u64, None);
            pic.top_field_order_cnt = 2 * n as i32;
            pic.bottom_field_order_cnt = 2 * n as i32 + 1;
            let surface = (n % 8) as u8;
            let pp = build_pic_params(
                &sps,
                &pps,
                &slice.header,
                &pic,
                surface,
                &FrameRefs::empty(),
            )
            .unwrap();
            check_params(&pp, &raw_s, &raw_p, slice_type, frame_num, nal_ref_idc, n);
            seen.slices += 1;
            match slice_type {
                0 => seen.p += 1,
                1 => seen.b += 1,
                2 => seen.i += 1,
                other => panic!("意外的 slice_type {other}"),
            }
            if nal_ref_idc != 0 {
                seen.refs += 1;
            } else {
                seen.non_refs += 1;
            }
            // 缩放矩阵：这些码流都没带，SPS、PPS 都是平的（规范 7-8、7-9：全 16）。
            let q = build_qmatrix(&sps, &pps);
            assert!(q.scaling_lists_4x4.iter().flatten().all(|&v| v == 16));
            assert!(q.scaling_lists_8x8.iter().flatten().all(|&v| v == 16));
        }
    }
    seen
}

#[allow(clippy::too_many_arguments)]
fn check_params(
    pp: &DxvaPicParamsH264,
    s: &RawSps,
    p: &RawPps,
    slice_type: u32,
    frame_num: u32,
    nal_ref_idc: u32,
    n: usize,
) {
    let pp = *pp;
    assert_eq!(
        u32::from(pp.w_frame_width_in_mbs_minus1),
        s.width_mbs_minus1
    );
    // 逐行码流：帧高（宏块数）= 地图单位数。
    assert_eq!(
        u32::from(pp.w_frame_height_in_mbs_minus1),
        s.height_map_units_minus1
    );
    assert_eq!(u32::from(pp.num_ref_frames), s.max_num_ref_frames);
    assert_eq!(u32::from(pp.bit_depth_luma_minus8), s.bit_depth_luma_minus8);
    assert_eq!(
        u32::from(pp.bit_depth_chroma_minus8),
        s.bit_depth_chroma_minus8
    );
    assert_eq!(
        u32::from(pp.log2_max_frame_num_minus4),
        s.log2_max_frame_num_minus4
    );
    assert_eq!(u32::from(pp.pic_order_cnt_type), s.poc_type);
    assert_eq!(
        u32::from(pp.log2_max_pic_order_cnt_lsb_minus4),
        s.log2_max_poc_lsb_minus4
    );
    assert_eq!(
        u32::from(pp.delta_pic_order_always_zero_flag),
        s.delta_pic_order_always_zero
    );
    assert_eq!(u32::from(pp.direct_8x8_inference_flag), s.direct_8x8);
    assert_eq!(u32::from(pp.entropy_coding_mode_flag), p.entropy);
    assert_eq!(
        u32::from(pp.pic_order_present_flag),
        p.bottom_field_pic_order
    );
    assert_eq!(
        u32::from(pp.num_slice_groups_minus1),
        p.num_slice_groups_minus1
    );
    assert_eq!(
        u32::from(pp.num_ref_idx_l0_active_minus1),
        p.l0_default_minus1
    );
    assert_eq!(
        u32::from(pp.num_ref_idx_l1_active_minus1),
        p.l1_default_minus1
    );
    assert_eq!(i32::from(pp.pic_init_qp_minus26), p.qp_minus26);
    assert_eq!(i32::from(pp.pic_init_qs_minus26), p.qs_minus26);
    assert_eq!(
        i32::from(pp.chroma_qp_index_offset),
        p.chroma_qp_index_offset
    );
    assert_eq!(
        i32::from(pp.second_chroma_qp_index_offset),
        p.second_chroma_qp_index_offset
    );
    assert_eq!(
        u32::from(pp.deblocking_filter_control_present_flag),
        p.deblocking_control
    );
    assert_eq!(
        u32::from(pp.redundant_pic_cnt_present_flag),
        p.redundant_pic_cnt
    );
    assert_eq!(u32::from(pp.frame_num), frame_num);
    assert_eq!(pp.curr_pic.index7(), (n % 8) as u8);
    assert!(!pp.curr_pic.associated(), "逐行码流不是底场");
    assert_eq!(
        { pp.curr_field_order_cnt },
        [2 * n as i32, 2 * n as i32 + 1]
    );
    // 常量
    assert_eq!({ pp.reserved16_bits }, 3);
    assert_eq!(pp.continuation_flag, 1);
    assert_eq!({ pp.status_report_feedback_number }, 1);
    assert_eq!(pp.reserved8_bits_a, 0);
    assert_eq!(pp.reserved8_bits_b, 0);
    assert_eq!(pp.slice_group_map_type, 0);
    assert_eq!({ pp.slice_group_change_rate_minus1 }, 0);
    assert!({ pp.slice_group_map }.iter().all(|&b| b == 0));
    // 没有参考帧表
    assert!({ pp.ref_frame_list }
        .iter()
        .all(|e| *e == DxvaPicEntryH264::UNUSED));
    assert_eq!({ pp.used_for_reference_flags }, 0);
    assert_eq!({ pp.non_existing_frame_flags }, 0);
    // 位域：用 mingw-w64 量出的字面值拼预期，不用 `bits::`。
    let mut want: u16 = 0x0800; // MbsConsecutiveFlag
    want |= (s.chroma_format_idc as u16) << 4;
    if s.separate_colour_plane == 1 {
        want |= 0x0004;
    }
    if s.frame_mbs_only == 1 {
        want |= 0x1000;
    }
    if s.mbaff == 1 {
        want |= 0x0002;
    }
    if s.level_idc >= 31 {
        want |= 0x4000;
    }
    if p.constrained_intra == 1 {
        want |= 0x0080;
    }
    if p.weighted_pred == 1 {
        want |= 0x0100;
    }
    want |= (p.weighted_bipred_idc as u16) << 9;
    if p.transform_8x8 == 1 {
        want |= 0x2000;
    }
    if nal_ref_idc != 0 {
        want |= 0x0040;
    }
    if slice_type == 2 {
        want |= 0x8000;
    }
    assert_eq!({ pp.w_bit_fields }, want, "wBitFields，第 {n} 个 slice");
}

/// 两个 x264 码流各 3 帧（cros-codecs 的 README：`num-buffers=3`，`bframes=1`）：解码顺序 I、P、B。
/// NAL 头里的 `nal_ref_idc` 手工读过：IDR 3、第二帧 2、第三帧高档次那个是 0（B，不做参考）、普通那个是 2。
#[test]
fn x264_high_profile_with_b_frames() {
    let seen = check_stream(include_bytes!(
        "../../testdata/h264/64x64-I-P-B-P-high.h264"
    ));
    assert_eq!(seen.slices, 3);
    assert_eq!((seen.i, seen.p, seen.b), (1, 1, 1));
    assert_eq!((seen.refs, seen.non_refs), (2, 1));
}

#[test]
fn x264_constrained_baseline_stream() {
    let seen = check_stream(include_bytes!("../../testdata/h264/64x64-I-P-B-P.h264"));
    assert_eq!(seen.slices, 3);
    assert_eq!(seen.i, 1);
    assert_eq!(seen.p + seen.b, 2);
    assert_eq!((seen.refs, seen.non_refs), (3, 0));
}

/// 我们自己的编码器（OpenH264，屏幕内容模式）现编一段：160×90，高度不是 16 的倍数（6 行宏块，带裁剪）。
#[cfg(feature = "soft")]
#[test]
fn openh264_stream_with_cropped_height() {
    use openh264::encoder::{
        Complexity, Encoder, EncoderConfig, FrameRate, Level, RateControlMode, UsageType,
    };
    use openh264::formats::YUVBuffer;
    use openh264::OpenH264API;

    let (w, h) = (160usize, 90usize);
    let config = EncoderConfig::new()
        .usage_type(UsageType::ScreenContentRealTime)
        .rate_control_mode(RateControlMode::Off)
        .max_frame_rate(FrameRate::from_hz(30.0))
        .level(Level::Level_5_2)
        .complexity(Complexity::Low)
        .skip_frames(false);
    let mut enc = Encoder::with_api_config(OpenH264API::from_source(), config).unwrap();
    let mut stream = Vec::new();
    for frame in 0..5usize {
        let mut yuv = vec![128u8; w * h * 3 / 2];
        for (i, y) in yuv[..w * h].iter_mut().enumerate() {
            // 渐变加一块移动的方块，这样 P 帧里真有运动
            let (x, row) = (i % w, i / w);
            let inside = x >= 10 + frame * 12 && x < 50 + frame * 12 && (20..60).contains(&row);
            *y = if inside { 235 } else { (x * 2 % 200) as u8 };
        }
        let buf = YUVBuffer::from_vec(yuv, w, h);
        stream.extend_from_slice(&enc.encode(&buf).unwrap().to_vec());
    }
    let seen = check_stream(&stream);
    assert!(seen.slices >= 5, "{}", seen.slices);
    assert!(seen.i >= 1 && seen.p >= 1);
    // 独立的预期：160/16 = 10 列、ceil(90/16) = 6 行
    let nal = annexb::nal_units(&stream)
        .into_iter()
        .find(|n| annexb::nal_type(n) == annexb::NAL_SPS)
        .unwrap();
    let raw = raw_sps(nal);
    assert_eq!(raw.width_mbs_minus1, 9);
    assert_eq!(raw.height_map_units_minus1, 5);
    assert!(
        raw.level_idc >= 31,
        "Level_5_2 ≥ 3.1，MinLumaBipredSize8x8Flag 应当置位"
    );
}

// ---------------------------------------------------------------------------------------------
// 从 SPS/PPS/片头/图像逐项改，检查各个分支（用解析出来的真实对象改字段）
// ---------------------------------------------------------------------------------------------

struct Parsed {
    sps: Sps,
    pps: Pps,
    slice: Slice<'static>,
    pic: PictureData,
}

/// 取高档次码流里第一个 IDR 的 SPS/PPS/slice，拿到自己的一份（cros-codecs 的 Sps、Pps 没有 Clone：
/// 解析器放掉以后用 `Rc::try_unwrap` 取出所有权），可以随便改字段。
fn first_idr() -> Parsed {
    let stream: &'static [u8] = include_bytes!("../../testdata/h264/64x64-I-P-B-P-high.h264");
    let nals = annexb::nal_units(stream);
    let find = |t: u8| *nals.iter().find(|n| annexb::nal_type(n) == t).unwrap();
    let (sps_nal, pps_nal, idr) = (
        find(annexb::NAL_SPS),
        find(annexb::NAL_PPS),
        find(annexb::NAL_IDR),
    );
    // 数据活得够久的 Nalu（测试里直接泄漏）
    let leak = |nal: &[u8]| -> &'static [u8] { cros_nalu(nal).leak() };
    let (sps_buf, pps_buf, idr_buf) = (leak(sps_nal), leak(pps_nal), leak(idr));
    let next = |buf: &'static [u8]| Nalu::next(&mut Cursor::new(buf)).unwrap();

    // 只解析 SPS 的解析器：放掉后 SPS 只剩一个所有者
    let mut a = Parser::default();
    let sps = a.parse_sps(&next(sps_buf)).unwrap().clone();
    drop(a);
    let sps = Rc::try_unwrap(sps).ok().unwrap();

    // 再解析一遍 SPS、PPS、片头：PPS 和片头都要用
    let mut b = Parser::default();
    let _ = b.parse_sps(&next(sps_buf)).unwrap();
    let id = b.parse_pps(&next(pps_buf)).unwrap().pic_parameter_set_id;
    let pps = b.get_pps(id).unwrap().clone();
    let slice = b.parse_slice_header(next(idr_buf)).unwrap();
    drop(b);
    let pps = Rc::try_unwrap(pps).ok().unwrap();
    let pic = PictureData::new_from_slice(&slice, &sps, 0, None);
    Parsed {
        sps,
        pps,
        slice,
        pic,
    }
}

fn build(p: &Parsed) -> Result<DxvaPicParamsH264, DxvaError> {
    build_pic_params(
        &p.sps,
        &p.pps,
        &p.slice.header,
        &p.pic,
        5,
        &FrameRefs::empty(),
    )
}

#[test]
fn fmo_is_rejected_with_reason() {
    let mut p = first_idr();
    p.pps.num_slice_groups_minus1 = 1;
    let err = build(&p).unwrap_err();
    assert_eq!(
        err,
        DxvaError::SliceGroups {
            num_slice_groups_minus1: 1
        }
    );
}

#[test]
fn out_of_range_values_fail_instead_of_truncating() {
    let mut p = first_idr();
    p.sps.chroma_format_idc = 4;
    assert!(matches!(
        build(&p),
        Err(DxvaError::OutOfRange {
            field: "chroma_format_idc",
            value: 4
        })
    ));
    let mut p = first_idr();
    p.pps.weighted_bipred_idc = 4;
    assert!(matches!(
        build(&p),
        Err(DxvaError::OutOfRange {
            field: "weighted_bipred_idc",
            ..
        })
    ));
    let mut p = first_idr();
    p.pic.frame_num = 70_000;
    assert!(matches!(
        build(&p),
        Err(DxvaError::OutOfRange {
            field: "frame_num",
            value: 70_000
        })
    ));
    // 隔行：帧高 = 地图单位 × 2，65536 个地图单位放不进 16 位
    let mut p = first_idr();
    p.sps.frame_mbs_only_flag = false;
    p.sps.pic_height_in_map_units_minus1 = 65_535;
    assert!(matches!(
        build(&p),
        Err(DxvaError::OutOfRange {
            field: "帧高（宏块数）",
            value: 131_071
        })
    ));
    let mut p = first_idr();
    assert!(matches!(
        build_pic_params(
            &p.sps,
            &p.pps,
            &p.slice.header,
            &p.pic,
            127,
            &FrameRefs::empty()
        ),
        Err(DxvaError::SurfaceIndex { index: 127 })
    ));
    p.pic.frame_num = 3;
    assert!(build(&p).is_ok());
}

#[test]
fn levels_decide_min_luma_bipred_size_by_number() {
    use cros_codecs::codec::h264::parser::Level;
    let mut p = first_idr();
    // 3.0 以下不置位，3.1 起置位（规范：level_idc >= 31）；1b（level_idc 9）当然更小
    for (level, want) in [
        (Level::L1B, false),
        (Level::L1, false),
        (Level::L3, false),
        (Level::L3_1, true),
        (Level::L4, true),
        (Level::L6_2, true),
    ] {
        p.sps.level_idc = level;
        assert_eq!(build(&p).unwrap().flag(0x4000), want, "{level:?}");
    }
}

#[test]
fn field_pictures_and_mbaff_follow_the_spec() {
    let mut p = first_idr();
    // 隔行序列里的 MBAFF 帧图：MbaffFrameFlag = mb_adaptive && !field_pic（规范；Chromium 写的是 && field_pic）
    p.sps.frame_mbs_only_flag = false;
    p.sps.mb_adaptive_frame_field_flag = true;
    p.sps.pic_height_in_map_units_minus1 = 2; // 3 个地图单位 → 帧高 6 个宏块
    let pp = build(&p).unwrap();
    assert!(pp.flag(0x0002), "MBAFF 帧图应置位");
    assert!(!pp.flag(0x0001));
    assert!(!pp.flag(0x1000), "frame_mbs_only_flag 应为 0");
    assert_eq!({ pp.w_frame_height_in_mbs_minus1 }, 5);

    // 底场图：field_pic_flag、AssociatedFlag 置位，只填底场的 POC，MBAFF 不置位
    p.slice.header.field_pic_flag = true;
    p.slice.header.bottom_field_flag = true;
    p.pic.top_field_order_cnt = 40;
    p.pic.bottom_field_order_cnt = 41;
    let pp = build(&p).unwrap();
    assert!(pp.flag(0x0001));
    assert!(!pp.flag(0x0002));
    assert!(pp.curr_pic.associated());
    assert_eq!(pp.curr_pic.index7(), 5);
    assert_eq!({ pp.curr_field_order_cnt }, [0, 41]);

    // 顶场图
    p.slice.header.bottom_field_flag = false;
    let pp = build(&p).unwrap();
    assert!(!pp.curr_pic.associated());
    assert_eq!({ pp.curr_field_order_cnt }, [40, 0]);
}

#[test]
fn slice_header_flags_are_copied() {
    let mut p = first_idr();
    p.slice.header.sp_for_switch_flag = true;
    let pp = build(&p).unwrap();
    assert!(pp.flag(0x0008));
    // 第一个 slice 不是 I slice（P）时不置 IntraPicFlag；SI 也不算（和 Chromium 的 IsISlice 一样）
    for (t, want) in [
        (cros_codecs::codec::h264::parser::SliceType::I, true),
        (cros_codecs::codec::h264::parser::SliceType::P, false),
        (cros_codecs::codec::h264::parser::SliceType::B, false),
        (cros_codecs::codec::h264::parser::SliceType::Si, false),
        (cros_codecs::codec::h264::parser::SliceType::Sp, false),
    ] {
        p.slice.header.slice_type = t;
        assert_eq!(build(&p).unwrap().flag(0x8000), want, "{t:?}");
    }
    // 非参考图不置 RefPicFlag
    p.pic.set_reference(Reference::None, false);
    assert!(!build(&p).unwrap().flag(0x0040));
    p.pic.set_reference(Reference::LongTerm, false);
    assert!(build(&p).unwrap().flag(0x0040));
}

// ---------------------------------------------------------------------------------------------
// 参考帧表
// ---------------------------------------------------------------------------------------------

fn short_term(frame_num: u32, top: i32, bottom: i32) -> PictureData {
    let mut pic = PictureData::default();
    pic.frame_num = frame_num;
    pic.top_field_order_cnt = top;
    pic.bottom_field_order_cnt = bottom;
    pic.set_reference(Reference::ShortTerm, false);
    pic
}

fn store(dpb: &mut Dpb<u8>, pic: PictureData, texture: Option<u8>) {
    dpb.store_picture(pic.into_rc(), texture).unwrap();
}

#[test]
fn frame_refs_follow_dpb_positions() {
    let mut dpb = Dpb::<u8>::default();
    dpb.set_limits(32, 0);
    // 位置 0：短期参考，纹理 3
    store(&mut dpb, short_term(5, 10, 11), Some(3));
    // 位置 1：不做参考（等着输出），纹理 4：跳过，位置不让出来
    let mut non_ref = short_term(6, 12, 13);
    non_ref.set_reference(Reference::None, false);
    store(&mut dpb, non_ref, Some(4));
    // 位置 2：长期参考，纹理 7，long_term_pic_num = 2（帧号放这个，不放 frame_num = 9）
    let mut long = short_term(9, 4, 5);
    long.set_reference(Reference::LongTerm, false);
    long.long_term_pic_num = 2;
    store(&mut dpb, long, Some(7));
    // 位置 3：没有纹理（补缺口造的，Chromium 里“不是 D3D 的图”）：跳过
    store(&mut dpb, short_term(10, 20, 21), None);
    // 位置 4：补缺口造的“不存在”的参考帧，有纹理 9
    store(&mut dpb, PictureData::new_non_existing(12, 0), Some(9));

    let refs = FrameRefs::from_dpb(&dpb, |e| e.reference).unwrap();
    let list = refs.ref_frame_list;
    let want_entries = [0x03, 0xFF, 0x87, 0xFF, 0x09];
    for (i, want) in want_entries.iter().enumerate() {
        assert_eq!(list[i].0, *want, "RefFrameList[{i}]");
    }
    assert!(list[5..].iter().all(|e| e.0 == 0xFF));
    let order = refs.field_order_cnt_list;
    assert_eq!(order[0], [10, 11]);
    assert_eq!(order[1], [0, 0]);
    assert_eq!(order[2], [4, 5]);
    assert_eq!(order[4], [0, 0]);
    let nums = refs.frame_num_list;
    assert_eq!(&nums[..5], &[5, 0, 2, 0, 12]);
    // 位 0-1、4-5、8-9 各 3（位置 0、2、4）
    assert_eq!(refs.used_for_reference_flags, 0x0333);
    // 只有位置 4 是“不存在”的
    assert_eq!(refs.non_existing_frame_flags, 0x0010);

    // 整个表进图像参数里，序列化后在 mingw-w64 量的偏移处
    let p = first_idr();
    let pp = build_pic_params(&p.sps, &p.pps, &p.slice.header, &p.pic, 5, &refs).unwrap();
    let b = pp.to_bytes();
    assert_eq!(&b[16..21], &[0x03, 0xFF, 0x87, 0xFF, 0x09]);
    assert_eq!(i32::from_le_bytes(b[40..44].try_into().unwrap()), 10);
    assert_eq!(u16::from_le_bytes(b[176..178].try_into().unwrap()), 5);
    assert_eq!(u32::from_le_bytes(b[208..212].try_into().unwrap()), 0x0333);
    assert_eq!(u16::from_le_bytes(b[212..214].try_into().unwrap()), 0x0010);
}

#[test]
fn frame_refs_empty_dpb_and_limits() {
    let dpb = Dpb::<u8>::default();
    let refs = FrameRefs::from_dpb(&dpb, |e| e.reference).unwrap();
    assert_eq!(refs, FrameRefs::empty());

    // 正好 16 项可以，17 项失败
    let mut dpb = Dpb::<u8>::default();
    dpb.set_limits(32, 0);
    for i in 0..16u8 {
        store(&mut dpb, short_term(u32::from(i), i32::from(i), 0), Some(i));
    }
    let refs = FrameRefs::from_dpb(&dpb, |e| e.reference).unwrap();
    assert_eq!(refs.used_for_reference_flags, u32::MAX);
    assert_eq!(refs.ref_frame_list[15].0, 15);
    store(&mut dpb, short_term(16, 16, 0), Some(16));
    assert_eq!(
        FrameRefs::from_dpb(&dpb, |e| e.reference),
        Err(DxvaError::TooManyDpbEntries { entries: 17 })
    );

    // 帧号放不进 16 位、纹理下标超范围
    let mut dpb = Dpb::<u8>::default();
    dpb.set_limits(32, 0);
    store(&mut dpb, short_term(70_000, 0, 0), Some(1));
    assert!(matches!(
        FrameRefs::from_dpb(&dpb, |e| e.reference),
        Err(DxvaError::OutOfRange {
            field: "frame_num",
            ..
        })
    ));
    let mut dpb = Dpb::<u8>::default();
    dpb.set_limits(32, 0);
    let mut long = short_term(1, 0, 0);
    long.set_reference(Reference::LongTerm, false);
    long.long_term_pic_num = 70_000;
    store(&mut dpb, long, Some(1));
    assert!(matches!(
        FrameRefs::from_dpb(&dpb, |e| e.reference),
        Err(DxvaError::OutOfRange {
            field: "long_term_pic_num",
            ..
        })
    ));
    let mut dpb = Dpb::<u8>::default();
    dpb.set_limits(32, 0);
    store(&mut dpb, short_term(1, 0, 0), Some(200));
    assert_eq!(
        FrameRefs::from_dpb(&dpb, |e| e.reference),
        Err(DxvaError::SurfaceIndex { index: 200 })
    );
}

// ---------------------------------------------------------------------------------------------
// 缩放矩阵（顺序）：手写比特写出带缩放矩阵的 SPS、PPS
// ---------------------------------------------------------------------------------------------

struct BitWriter {
    bytes: Vec<u8>,
    nbits: usize,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            nbits: 0,
        }
    }
    fn bit(&mut self, b: u32) {
        if self.nbits & 7 == 0 {
            self.bytes.push(0);
        }
        if b != 0 {
            *self.bytes.last_mut().unwrap() |= 0x80 >> (self.nbits % 8);
        }
        self.nbits += 1;
    }
    fn u(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            self.bit((v >> i) & 1);
        }
    }
    fn ue(&mut self, v: u32) {
        let x = v + 1;
        let len = 32 - x.leading_zeros();
        self.u(0, len - 1);
        self.u(x, len);
    }
    fn se(&mut self, v: i32) {
        self.ue(if v > 0 {
            2 * v as u32 - 1
        } else {
            (-2 * v) as u32
        });
    }
    /// 一张缩放表（规范 7.3.2.1.1.1）：每个元素写和前一个的差（第一个和 8 比）。
    fn scaling_list(&mut self, values: &[u8]) {
        let mut last = 8i32;
        for &v in values {
            let delta = (i32::from(v) - last + 128).rem_euclid(256) - 128;
            self.se(delta);
            last = i32::from(v);
        }
    }
    /// “用默认表”：第一个 delta 让 nextScale 变成 0。
    fn scaling_list_use_default(&mut self) {
        self.se(-8);
    }
    /// 停止位加补零，再加 NAL 头和防竞争字节。
    fn into_nal(mut self, header: u8) -> Vec<u8> {
        self.bit(1);
        while self.nbits & 7 != 0 {
            self.bit(0);
        }
        let mut out = vec![header];
        let mut zeros = 0;
        for b in self.bytes {
            if zeros >= 2 && b <= 3 {
                out.push(3);
                zeros = 0;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            out.push(b);
        }
        out
    }
}

/// 规范表 7-3、7-4 的默认表（码流顺序）。
const DEFAULT_4X4_INTER: [u8; 16] = [
    10, 14, 14, 20, 20, 20, 24, 24, 24, 24, 27, 27, 27, 30, 30, 34,
];
const DEFAULT_8X8_INTER: [u8; 64] = [
    9, 13, 13, 15, 13, 15, 17, 17, 17, 17, 19, 19, 19, 19, 19, 21, 21, 21, 21, 21, 21, 22, 22, 22,
    22, 22, 22, 22, 24, 24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27, 27,
    27, 28, 28, 28, 28, 28, 30, 30, 30, 30, 32, 32, 32, 33, 33, 35,
];

fn ramp<const N: usize>(first: u8, step: i16) -> [u8; N] {
    let mut out = [0u8; N];
    for (j, v) in out.iter_mut().enumerate() {
        *v = u8::try_from(i16::from(first) + step * j as i16).unwrap();
    }
    out
}

/// SPS：High 档次，4:2:0，带缩放矩阵：
/// 4x4：表 0 自定义（1..16 递增）、表 1、2 不带（回退规则 A：取前一张）、表 3 “用默认表”、表 4、5 不带（取前一张）；
/// 8x8：表 6 自定义（100 起每个 +1，递增）、表 7 不带（回退规则 A：默认帧间表）。
fn scaling_sps() -> Vec<u8> {
    let mut w = BitWriter::new();
    w.u(100, 8); // profile_idc = High
    w.u(0, 8);
    w.u(40, 8); // level 4.0
    w.ue(0); // sps id
    w.ue(1); // chroma_format_idc = 4:2:0
    w.ue(0);
    w.ue(0);
    w.bit(0); // qpprime_y_zero_transform_bypass_flag
    w.bit(1); // seq_scaling_matrix_present_flag
    w.bit(1);
    w.scaling_list(&ramp::<16>(1, 1)); // 表 0
    w.bit(0); // 表 1
    w.bit(0); // 表 2
    w.bit(1);
    w.scaling_list_use_default(); // 表 3
    w.bit(0); // 表 4
    w.bit(0); // 表 5
    w.bit(1);
    w.scaling_list(&ramp::<64>(100, 1)); // 表 6（8x8 帧内亮度）
    w.bit(0); // 表 7（8x8 帧间亮度）
    w.ue(0); // log2_max_frame_num_minus4
    w.ue(2); // pic_order_cnt_type = 2
    w.ue(1); // max_num_ref_frames
    w.bit(0); // gaps
    w.ue(3); // 宽 4 个宏块
    w.ue(3); // 高 4 个地图单位
    w.bit(1); // frame_mbs_only
    w.bit(1); // direct_8x8_inference
    w.bit(0); // cropping
    w.bit(0); // vui
    w.into_nal(0x67)
}

/// PPS：`with_matrix` 时带缩放矩阵（回退规则 B，SPS 带了矩阵）：
/// 4x4：表 1 自定义（从 200 起每个 -1，递减），其余不带；8x8：表 6 自定义（从 50 起每个 +2），表 7 不带。
fn scaling_pps(with_matrix: bool) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.ue(0); // pps id
    w.ue(0); // sps id
    w.bit(1); // CABAC
    w.bit(0);
    w.ue(0); // 一个 slice group
    w.ue(0);
    w.ue(0);
    w.bit(0);
    w.u(0, 2);
    w.se(0);
    w.se(0);
    w.se(-2); // chroma_qp_index_offset
    w.bit(1); // deblocking_filter_control_present
    w.bit(0);
    w.bit(0);
    w.bit(1); // transform_8x8_mode
    if with_matrix {
        w.bit(1); // pic_scaling_matrix_present
        w.bit(0); // 表 0
        w.bit(1);
        w.scaling_list(&ramp::<16>(200, -1)); // 表 1
        for _ in 2..6 {
            w.bit(0);
        }
        w.bit(1);
        w.scaling_list(&ramp::<64>(50, 2)); // 表 6
        w.bit(0); // 表 7
    } else {
        w.bit(0);
    }
    w.se(-3); // second_chroma_qp_index_offset
    w.into_nal(0x68)
}

fn parse_scaling(with_pps_matrix: bool) -> (Rc<Sps>, Rc<Pps>) {
    let mut parser = Parser::default();
    let sps_nal = scaling_sps();
    let buf = cros_nalu(&sps_nal);
    let sps = parser
        .parse_sps(&Nalu::next(&mut Cursor::new(&buf[..])).unwrap())
        .unwrap()
        .clone();
    let pps_nal = scaling_pps(with_pps_matrix);
    let buf = cros_nalu(&pps_nal);
    let id = parser
        .parse_pps(&Nalu::next(&mut Cursor::new(&buf[..])).unwrap())
        .unwrap()
        .pic_parameter_set_id;
    let pps = parser.get_pps(id).unwrap().clone();
    (sps, pps)
}

#[test]
fn qmatrix_from_sps_keeps_bitstream_order() {
    let (sps, pps) = parse_scaling(false);
    assert!(sps.seq_scaling_matrix_present_flag);
    assert!(!pps.pic_scaling_matrix_present_flag);
    let q = build_qmatrix(&sps, &pps);
    let l4 = q.scaling_lists_4x4;
    // 码流里写的是 1、2、3…16，DXVA 要的也是这个顺序，不是光栅序（光栅序里第 1、2 个应当是 1、2，第 5 个是 4）
    let up: [u8; 16] = ramp(1, 1);
    assert_eq!(l4[0], up, "表 0：自定义");
    assert_eq!(l4[1], up, "表 1：回退规则 A，取前一张");
    assert_eq!(l4[2], up, "表 2：回退规则 A，取前一张");
    assert_eq!(l4[3], DEFAULT_4X4_INTER, "表 3：用默认表（帧间）");
    assert_eq!(l4[4], DEFAULT_4X4_INTER, "表 4：回退，取前一张");
    assert_eq!(l4[5], DEFAULT_4X4_INTER, "表 5：回退，取前一张");
    let l8 = q.scaling_lists_8x8;
    let up8: [u8; 64] = ramp(100, 1);
    assert_eq!(l8[0], up8, "8x8 帧内：自定义");
    assert_eq!(l8[1], DEFAULT_8X8_INTER, "8x8 帧间：回退规则 A，默认帧间表");
    // 序列化：先 6 张 4x4，再 2 张 8x8
    let b = q.to_bytes();
    assert_eq!(&b[..16], &up);
    assert_eq!(&b[96..160], &up8);
    assert_eq!(&b[160..224], &DEFAULT_8X8_INTER);
}

#[test]
fn qmatrix_from_pps_overrides_sps() {
    let (sps, pps) = parse_scaling(true);
    assert!(pps.pic_scaling_matrix_present_flag);
    assert!(pps.transform_8x8_mode_flag);
    let q = build_qmatrix(&sps, &pps);
    let sps_up: [u8; 16] = ramp(1, 1);
    let down: [u8; 16] = ramp(200, -1);
    let l4 = q.scaling_lists_4x4;
    // 回退规则 B：表 0 取 SPS 的表 0；表 1 自定义（递减，不能被排成光栅序）；表 2 取前一张；表 3 取 SPS 的表 3；表 4、5 取前一张
    assert_eq!(l4[0], sps_up, "表 0：回退规则 B，取 SPS 的表 0");
    assert_eq!(l4[1], down, "表 1：自定义，递减");
    assert_eq!(l4[2], down, "表 2：回退，取前一张");
    assert_eq!(l4[3], DEFAULT_4X4_INTER, "表 3：回退规则 B，取 SPS 的表 3");
    assert_eq!(l4[4], DEFAULT_4X4_INTER);
    assert_eq!(l4[5], DEFAULT_4X4_INTER);
    let l8 = q.scaling_lists_8x8;
    let pps8: [u8; 64] = ramp(50, 2);
    assert_eq!(l8[0], pps8, "8x8 帧内：PPS 自定义");
    assert_eq!(
        l8[1], DEFAULT_8X8_INTER,
        "8x8 帧间：回退规则 B，取 SPS 的表 7（它又是回退规则 A 的默认表）"
    );
}

#[test]
fn pic_params_from_scaling_stream_parameters() {
    // 这对 SPS/PPS 也过一遍图像参数：色度 QP 偏移是负数，transform_8x8，poc 类型 2
    let (sps, pps) = parse_scaling(true);
    let hdr = first_idr();
    let pic = PictureData::new_from_slice(&hdr.slice, &sps, 0, None);
    let pp = build_pic_params(&sps, &pps, &hdr.slice.header, &pic, 0, &FrameRefs::empty()).unwrap();
    assert_eq!({ pp.chroma_qp_index_offset }, -2);
    assert_eq!({ pp.second_chroma_qp_index_offset }, -3);
    assert_eq!({ pp.pic_order_cnt_type }, 2);
    assert!(pp.flag(0x2000), "transform_8x8_mode_flag");
    assert_eq!({ pp.w_frame_width_in_mbs_minus1 }, 3);
    assert_eq!({ pp.w_frame_height_in_mbs_minus1 }, 3);
    assert!(pp.flag(0x4000), "level 4.0 ≥ 3.1");
}

// ---------------------------------------------------------------------------------------------
// 码流缓冲（slice 数据 + 起始码 + 控制项）
// ---------------------------------------------------------------------------------------------

fn slice(location: u32, bytes: u32, chopping: u16) -> DxvaSliceH264Short {
    DxvaSliceH264Short {
        bs_nal_unit_data_location: location,
        slice_bytes_in_buffer: bytes,
        w_bad_slice_chopping: chopping,
    }
}

#[test]
fn assembler_puts_a_whole_frame_in_one_buffer() {
    let mut a = BitstreamAssembler::new(1000).unwrap();
    a.append_slice(&[0x65, 1, 2, 3]).unwrap();
    a.append_slice(&[0x65, 9, 8]).unwrap();
    let batches = a.finish();
    assert_eq!(batches.len(), 1);
    let b = &batches[0];
    assert_eq!(b.bitstream, [0, 0, 1, 0x65, 1, 2, 3, 0, 0, 1, 0x65, 9, 8]);
    // 第一个 slice：偏移 0、7 字节（3 起始码 + 4）；第二个：偏移 7、6 字节
    assert_eq!(b.slices, [slice(0, 7, 0), slice(7, 6, 0)]);
    assert_eq!(
        b.slice_control_bytes(),
        [0, 0, 0, 0, 7, 0, 0, 0, 0, 0, 7, 0, 0, 0, 6, 0, 0, 0, 0, 0]
    );
}

#[test]
fn assembler_chops_a_slice_at_buffer_boundaries() {
    // 缓冲 10 字节，一个 25 字节的 slice：起始码 3 + 7 | 10 | 8
    let nal: Vec<u8> = (1..=25).collect();
    let mut a = BitstreamAssembler::new(10).unwrap();
    a.append_slice(&nal).unwrap();
    let batches = a.finish();
    assert_eq!(batches.len(), 3);
    assert_eq!(batches[0].bitstream[..3], [0, 0, 1]);
    assert_eq!(batches[0].bitstream[3..], nal[..7]);
    assert_eq!(
        batches[0].slices,
        [slice(0, 10, 1)],
        "开头：不含结尾，chopping = 1"
    );
    assert_eq!(batches[1].bitstream, nal[7..17]);
    assert_eq!(batches[1].slices, [slice(0, 10, 3)], "中间：chopping = 3");
    assert_eq!(batches[2].bitstream, nal[17..]);
    assert_eq!(
        batches[2].slices,
        [slice(0, 8, 2)],
        "结尾：不含开头，chopping = 2"
    );
    // 各块拼回去 = 起始码 + 原数据
    let joined: Vec<u8> = batches.iter().flat_map(|b| b.bitstream.clone()).collect();
    assert_eq!(&joined[..3], &[0, 0, 1]);
    assert_eq!(&joined[3..], &nal[..]);
}

#[test]
fn assembler_starts_new_buffer_when_start_code_would_not_fit() {
    // 缓冲 10：第一个 slice 4 字节占 7，剩 3，放不下“起始码加至少 1 字节”，第二个 slice 另起一个缓冲
    let mut a = BitstreamAssembler::new(10).unwrap();
    a.append_slice(&[1, 2, 3, 4]).unwrap();
    a.append_slice(&[5, 6]).unwrap();
    let batches = a.finish();
    assert_eq!(batches.len(), 2);
    assert_eq!(batches[0].bitstream, [0, 0, 1, 1, 2, 3, 4]);
    assert_eq!(batches[0].slices, [slice(0, 7, 0)]);
    assert_eq!(batches[1].bitstream, [0, 0, 1, 5, 6]);
    assert_eq!(batches[1].slices, [slice(0, 5, 0)], "新缓冲里偏移从 0 起");
}

#[test]
fn assembler_handles_exactly_full_buffers() {
    // 缓冲 7：slice 正好填满；下一个 slice 要另起缓冲
    let mut a = BitstreamAssembler::new(7).unwrap();
    a.append_slice(&[1, 2, 3, 4]).unwrap();
    a.append_slice(&[5]).unwrap();
    let batches = a.finish();
    assert_eq!(batches.len(), 2);
    assert_eq!(batches[0].slices, [slice(0, 7, 0)]);
    assert_eq!(batches[1].slices, [slice(0, 4, 0)]);

    // 缓冲 4（最小）：起始码加 1 字节；3 字节的 slice 被切成 1 + 2
    let mut a = BitstreamAssembler::new(4).unwrap();
    a.append_slice(&[7, 8, 9]).unwrap();
    let batches = a.finish();
    assert_eq!(batches.len(), 2);
    assert_eq!(batches[0].bitstream, [0, 0, 1, 7]);
    assert_eq!(batches[0].slices, [slice(0, 4, 1)]);
    assert_eq!(batches[1].bitstream, [8, 9]);
    assert_eq!(batches[1].slices, [slice(0, 2, 2)]);
}

#[test]
fn assembler_rejects_bad_input() {
    for capacity in [0, 1, 3] {
        assert_eq!(
            BitstreamAssembler::new(capacity).unwrap_err(),
            DxvaError::BufferTooSmall { capacity }
        );
    }
    let mut a = BitstreamAssembler::new(100).unwrap();
    assert_eq!(a.append_slice(&[]), Err(DxvaError::EmptySlice));
    // 没加任何 slice：没有要提交的缓冲
    assert!(a.finish().is_empty());
}

/// 真实码流的一帧：切成 slice NAL、装进缓冲，拼回去应当等于“每个 slice 前面加 00 00 01”。
#[test]
fn assembler_on_a_real_frame() {
    let stream = include_bytes!("../../testdata/h264/64x64-I-P-B-P-high.h264");
    let slices: Vec<&[u8]> = annexb::nal_units(stream)
        .into_iter()
        .filter(|n| matches!(annexb::nal_type(n), 1 | 5))
        .collect();
    assert_eq!(slices.len(), 3);
    let mut a = BitstreamAssembler::new(64 * 1024).unwrap();
    for s in &slices {
        a.append_slice(s).unwrap();
    }
    let batches = a.finish();
    assert_eq!(batches.len(), 1);
    let want: Vec<u8> = slices
        .iter()
        .flat_map(|s| [0u8, 0, 1].into_iter().chain(s.iter().copied()))
        .collect();
    assert_eq!(batches[0].bitstream, want);
    // 每条控制项指向各自起始码的位置
    let mut at = 0u32;
    for (s, info) in slices.iter().zip(&batches[0].slices) {
        let len = s.len() as u32 + 3;
        assert_eq!(*info, slice(at, len, 0));
        at += len;
    }
}

/// 补零：补到整数倍、补的字节算进最后一个控制项；已对齐不补；缓冲放不下就少补；没有 slice 不补。
#[test]
fn padding_fills_to_the_alignment_and_extends_the_last_slice() {
    let mut a = BitstreamAssembler::new(1000).unwrap();
    a.append_slice(&[0x65; 10]).unwrap();
    a.append_slice(&[0x41; 20]).unwrap();
    let mut batch = a.finish().remove(0);
    assert_eq!(batch.bitstream.len(), 36);
    batch.pad_to_alignment(16, 1000);
    assert_eq!(batch.bitstream.len(), 48);
    assert!(batch.bitstream[36..].iter().all(|&b| b == 0));
    let last = *batch.slices.last().unwrap();
    assert_eq!({ last.bs_nal_unit_data_location }, 13);
    assert_eq!({ last.slice_bytes_in_buffer }, 23 + 12);
    // 已经对齐：不再补
    batch.pad_to_alignment(16, 1000);
    assert_eq!(batch.bitstream.len(), 48);
    // 缓冲只剩 5 字节：补 5 字节就停
    let mut a = BitstreamAssembler::new(1000).unwrap();
    a.append_slice(&[0x65; 10]).unwrap();
    let mut b = a.finish().remove(0);
    b.pad_to_alignment(128, 18);
    assert_eq!(b.bitstream.len(), 18);
    // 没有 slice：不动
    let mut empty = SliceBatch::default();
    empty.bitstream.push(1);
    empty.pad_to_alignment(128, 1000);
    assert_eq!(empty.bitstream.len(), 1);
    // 容量已满：不补
    let mut full = SliceBatch::default();
    full.slices.push(DxvaSliceH264Short {
        bs_nal_unit_data_location: 0,
        slice_bytes_in_buffer: 3,
        w_bad_slice_chopping: 0,
    });
    full.bitstream.extend_from_slice(&[0, 0, 1]);
    full.pad_to_alignment(128, 3);
    assert_eq!(full.bitstream.len(), 3);
}
