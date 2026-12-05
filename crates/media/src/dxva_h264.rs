// Copyright 2016 The Chromium Authors（media/gpu/windows/d3d_h264_accelerator.cc，字段对应关系）
// Copyright 2023 The Chromium Authors（media/gpu/windows/d3d_video_decoder_wrapper.cc，slice 数据装入码流缓冲）
// Copyright 2022 The ChromiumOS Authors（cros-codecs 0.0.6，输入的解析结果类型）
// Use of this source code is governed by a BSD-style license that can be found in the LICENSE file
// （原文见仓库根的 THIRD_PARTY_NOTICES.md“Chromium（Windows 硬件解码的 DXVA 数据结构）”一节）。
//
//! Windows 硬件解码的 DXVA H.264 数据结构（纯数据层，不用 COM，所有平台都编，Linux 上测）。
//!
//! 步骤 1（见 `docs/research/P-win-d3d11-decoder.md` 第 5 节）：把 cros-codecs 解析出来的
//! SPS / PPS / 片头 / 图像 / DPB 填进 DXVA 的三种结构，再把每个 slice 的字节按显卡要的样子装进码流缓冲。
//! 后面的 D3D11 后端（`d3d11dec.rs`）只管把这里算好的字节交给 `SubmitDecoderBuffers`。
//!
//! # 来源
//!
//! 填结构的方法移植自 Chromium（BSD-3-Clause），对照的版本是
//! `b620a4358dba923494ff8ab332778726579c28ab`（2026-11-28）：
//!
//! - `media/gpu/windows/d3d_h264_accelerator.cc`（Copyright 2016 The Chromium Authors）：
//!   `FillPicParamsWithConstants`、`PicParamsFromSPS`、`PicParamsFromPPS`、`PicParamsFromSliceHeader`、
//!   `PicParamsFromPic`、`SubmitFrameMetadata`（参考帧表）、`SubmitSlice`（缩放矩阵）。
//! - `media/gpu/windows/d3d_video_decoder_wrapper.cc`（Copyright 2023 The Chromium Authors）：
//!   `AppendBitstreamAndSliceDataWithStartCode`（slice 数据加起始码、缓冲不够时切开、`wBadSliceChopping`）。
//!
//! 输入类型来自 cros-codecs 0.0.6（`codec::h264`，Copyright 2022 The ChromiumOS Authors，BSD-3-Clause）。
//! 本文件是 Rust 重写，不是逐行翻译；和 Chromium 不同的地方在函数注释里标了“与 Chromium 不同”并说明理由。
//!
//! # 结构布局的依据
//!
//! DXVA 结构（`dxva.h`）都在 `#pragma pack(1)` 之下，字段之间没有对齐空隙。`sizeof`、`offsetof` 和位域的位置不是猜的，
//! 是用 mingw-w64 的头文件 `/usr/x86_64-w64-mingw32/include/dxva.h`（Ubuntu 软件包 `mingw-w64-x86-64-dev` 11.0.1-3build1）
//! 和编译器 `x86_64-w64-mingw32-gcc`（13-win32，PE 目标，位域按 MSVC 规则）量出来的：
//! 写一个 C 程序，把 `sizeof`/`offsetof` 放进 `const unsigned long long`，位域用 `static const DXVA_PicParams_H264 x = { .field = 1 }`
//! 的初始化，编成 `.o` 后从 `.rdata` 里读字节。数字写在本文件测试里（`layout_*`、`bit_*`）。
//!
//! # 显卡驱动要的顺序
//!
//! - 缩放矩阵：DXVA 要的是**码流里的顺序**（之字形扫描后的顺序），不是光栅序。cros-codecs 和 Chromium 的解析器存的都是码流顺序，
//!   所以原样复制；VA-API 才要转成光栅序（Chromium `h264_vaapi_video_decoder_delegate.cc` 里按 `kZigzagScan4x4` 散开）。
//! - 参考帧表的下标是输出纹理数组里的切片号（由后端分配），不是 DPB 里的位置。

use std::fmt;

use cros_codecs::codec::h264::dpb::{Dpb, DpbEntry};
use cros_codecs::codec::h264::parser::{Level, Pps, SliceHeader, Sps};
use cros_codecs::codec::h264::picture::{PictureData, Reference};

/// DXVA 参考帧表的长度（`RefFrameList[16]`）。
pub const REF_FRAME_MAX: usize = 16;
/// `DXVA_PicEntry_H264` 里“这一项没用”的值（`bPicEntry == 0xFF`）。
const PIC_ENTRY_UNUSED: u8 = 0xFF;
/// 输出纹理下标（`Index7Bits`）的上限：127 会和“没用”的 `0xFF`（下标 127 加长期参考标志）撞车，所以只允许 0..=126。
/// 与 Chromium 不同：Chromium 没查这个，但它的纹理数组远小于 127，实际碰不到。
const SURFACE_INDEX_MAX: u8 = 126;

/// 填 DXVA 结构时的失败。每一种都写明原因和该怎么办（调用方应回退软解并请求关键帧）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DxvaError {
    /// 码流用了 FMO（多个 slice group）。DXVA 短格式不支持。
    SliceGroups { num_slice_groups_minus1: u32 },
    /// DPB 里的图多于 DXVA 参考帧表能放的 16 个：码流或我们的 DPB 管理有问题。
    TooManyDpbEntries { entries: usize },
    /// 某个值装不进 DXVA 结构里对应的字段（位数或范围不够）。
    OutOfRange { field: &'static str, value: i64 },
    /// 输出纹理下标超过 [`SURFACE_INDEX_MAX`]。
    SurfaceIndex { index: u8 },
    /// 空的 slice 数据。
    EmptySlice,
    /// 码流缓冲太小，放不下起始码加至少 1 个字节。
    BufferTooSmall { capacity: usize },
}

impl fmt::Display for DxvaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DxvaError::SliceGroups {
                num_slice_groups_minus1,
            } => write!(
                f,
                "码流用了多个 slice group（FMO，num_slice_groups_minus1={num_slice_groups_minus1}），\
                 显卡硬解不支持；改用软件解码，并请发送端按基线之外的档次编码"
            ),
            DxvaError::TooManyDpbEntries { entries } => write!(
                f,
                "解码图像缓冲里有 {entries} 张图，超过 DXVA 参考帧表的 {REF_FRAME_MAX} 张；\
                 码流不合规或参考帧管理出错，请求关键帧重新开始"
            ),
            DxvaError::OutOfRange { field, value } => write!(
                f,
                "{field} 的值 {value} 装不进 DXVA 结构的对应字段；码流参数超出显卡硬解的范围，改用软件解码"
            ),
            DxvaError::SurfaceIndex { index } => write!(
                f,
                "输出纹理下标 {index} 超过 {SURFACE_INDEX_MAX}（DXVA 只有 7 位，127 留给“没用”）；输出纹理池开得太大"
            ),
            DxvaError::EmptySlice => write!(f, "slice 数据是空的，无法交给显卡解码"),
            DxvaError::BufferTooSmall { capacity } => write!(
                f,
                "显卡给的码流缓冲只有 {capacity} 字节，放不下起始码和数据；改用软件解码"
            ),
        }
    }
}

impl std::error::Error for DxvaError {}

/// 把一个整数装进更窄的字段，装不下就报 [`DxvaError::OutOfRange`]（不截断）。
fn narrow<S, D>(field: &'static str, value: S) -> Result<D, DxvaError>
where
    S: Copy + TryInto<i64>,
    D: TryFrom<S>,
{
    D::try_from(value).map_err(|_| DxvaError::OutOfRange {
        field,
        value: value.try_into().unwrap_or(i64::MAX),
    })
}

/// `DXVA_PicEntry_H264`：1 字节，低 7 位是输出纹理下标（`Index7Bits`），最高位是 `AssociatedFlag`。
/// 在当前图里 `AssociatedFlag` 表示底场，在参考帧表里表示长期参考。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C, packed)]
pub struct DxvaPicEntryH264(pub u8);

impl DxvaPicEntryH264 {
    /// 没用的项（`bPicEntry = 0xFF`）。
    pub const UNUSED: Self = Self(PIC_ENTRY_UNUSED);

    /// 下标 `index`（0..=126）加标志。
    pub fn new(index: u8, associated: bool) -> Result<Self, DxvaError> {
        if index > SURFACE_INDEX_MAX {
            return Err(DxvaError::SurfaceIndex { index });
        }
        Ok(Self(index | (u8::from(associated) << 7)))
    }

    /// 输出纹理下标（`Index7Bits`）。
    #[must_use]
    pub const fn index7(self) -> u8 {
        self.0 & 0x7f
    }

    /// `AssociatedFlag`。
    #[must_use]
    pub const fn associated(self) -> bool {
        self.0 & 0x80 != 0
    }

    fn set_associated(&mut self, on: bool) {
        self.0 = (self.0 & 0x7f) | (u8::from(on) << 7);
    }
}

/// `DXVA_PicParams_H264` 里 `wBitFields` 的各个位（顺序和位置见 `dxva.h`，已用 mingw-w64 量过）。
pub mod bits {
    pub const FIELD_PIC_FLAG: u16 = 1 << 0;
    pub const MBAFF_FRAME_FLAG: u16 = 1 << 1;
    pub const RESIDUAL_COLOUR_TRANSFORM_FLAG: u16 = 1 << 2;
    pub const SP_FOR_SWITCH_FLAG: u16 = 1 << 3;
    /// `chroma_format_idc`：2 位，第 4、5 位。
    pub const CHROMA_FORMAT_IDC_SHIFT: u16 = 4;
    pub const REF_PIC_FLAG: u16 = 1 << 6;
    pub const CONSTRAINED_INTRA_PRED_FLAG: u16 = 1 << 7;
    pub const WEIGHTED_PRED_FLAG: u16 = 1 << 8;
    /// `weighted_bipred_idc`：2 位，第 9、10 位。
    pub const WEIGHTED_BIPRED_IDC_SHIFT: u16 = 9;
    pub const MBS_CONSECUTIVE_FLAG: u16 = 1 << 11;
    pub const FRAME_MBS_ONLY_FLAG: u16 = 1 << 12;
    pub const TRANSFORM_8X8_MODE_FLAG: u16 = 1 << 13;
    pub const MIN_LUMA_BIPRED_SIZE_8X8_FLAG: u16 = 1 << 14;
    pub const INTRA_PIC_FLAG: u16 = 1 << 15;
}

/// `DXVA_PicParams_H264`（1040 字节，整个结构 pack(1)）。字段名按 `dxva.h` 改成蛇形，位域在 `w_bit_fields` 里（见 [`bits`]）。
/// 因为是 packed，读字段要按值复制（不要取引用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C, packed)]
pub struct DxvaPicParamsH264 {
    pub w_frame_width_in_mbs_minus1: u16,
    pub w_frame_height_in_mbs_minus1: u16,
    pub curr_pic: DxvaPicEntryH264,
    pub num_ref_frames: u8,
    pub w_bit_fields: u16,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub reserved16_bits: u16,
    pub status_report_feedback_number: u32,
    pub ref_frame_list: [DxvaPicEntryH264; REF_FRAME_MAX],
    pub curr_field_order_cnt: [i32; 2],
    pub field_order_cnt_list: [[i32; 2]; REF_FRAME_MAX],
    pub pic_init_qs_minus26: i8,
    pub chroma_qp_index_offset: i8,
    pub second_chroma_qp_index_offset: i8,
    pub continuation_flag: u8,
    pub pic_init_qp_minus26: i8,
    pub num_ref_idx_l0_active_minus1: u8,
    pub num_ref_idx_l1_active_minus1: u8,
    pub reserved8_bits_a: u8,
    pub frame_num_list: [u16; REF_FRAME_MAX],
    pub used_for_reference_flags: u32,
    pub non_existing_frame_flags: u16,
    pub frame_num: u16,
    pub log2_max_frame_num_minus4: u8,
    pub pic_order_cnt_type: u8,
    pub log2_max_pic_order_cnt_lsb_minus4: u8,
    pub delta_pic_order_always_zero_flag: u8,
    pub direct_8x8_inference_flag: u8,
    pub entropy_coding_mode_flag: u8,
    pub pic_order_present_flag: u8,
    pub num_slice_groups_minus1: u8,
    pub slice_group_map_type: u8,
    pub deblocking_filter_control_present_flag: u8,
    pub redundant_pic_cnt_present_flag: u8,
    pub reserved8_bits_b: u8,
    pub slice_group_change_rate_minus1: u16,
    pub slice_group_map: [u8; 810],
}

impl Default for DxvaPicParamsH264 {
    /// 全 0（等同 C 里的 `DXVA_PicParams_H264 x = {}`）。
    fn default() -> Self {
        Self {
            w_frame_width_in_mbs_minus1: 0,
            w_frame_height_in_mbs_minus1: 0,
            curr_pic: DxvaPicEntryH264(0),
            num_ref_frames: 0,
            w_bit_fields: 0,
            bit_depth_luma_minus8: 0,
            bit_depth_chroma_minus8: 0,
            reserved16_bits: 0,
            status_report_feedback_number: 0,
            ref_frame_list: [DxvaPicEntryH264(0); REF_FRAME_MAX],
            curr_field_order_cnt: [0; 2],
            field_order_cnt_list: [[0; 2]; REF_FRAME_MAX],
            pic_init_qs_minus26: 0,
            chroma_qp_index_offset: 0,
            second_chroma_qp_index_offset: 0,
            continuation_flag: 0,
            pic_init_qp_minus26: 0,
            num_ref_idx_l0_active_minus1: 0,
            num_ref_idx_l1_active_minus1: 0,
            reserved8_bits_a: 0,
            frame_num_list: [0; REF_FRAME_MAX],
            used_for_reference_flags: 0,
            non_existing_frame_flags: 0,
            frame_num: 0,
            log2_max_frame_num_minus4: 0,
            pic_order_cnt_type: 0,
            log2_max_pic_order_cnt_lsb_minus4: 0,
            delta_pic_order_always_zero_flag: 0,
            direct_8x8_inference_flag: 0,
            entropy_coding_mode_flag: 0,
            pic_order_present_flag: 0,
            num_slice_groups_minus1: 0,
            slice_group_map_type: 0,
            deblocking_filter_control_present_flag: 0,
            redundant_pic_cnt_present_flag: 0,
            reserved8_bits_b: 0,
            slice_group_change_rate_minus1: 0,
            slice_group_map: [0; 810],
        }
    }
}

/// `sizeof(DXVA_PicParams_H264)`。
pub const PIC_PARAMS_SIZE: usize = 1040;

impl DxvaPicParamsH264 {
    /// `wBitFields` 里某个标志位。
    #[must_use]
    pub fn flag(&self, mask: u16) -> bool {
        let w = self.w_bit_fields;
        w & mask != 0
    }

    fn set_flag(&mut self, mask: u16, on: bool) {
        if on {
            self.w_bit_fields |= mask;
        } else {
            self.w_bit_fields &= !mask;
        }
    }

    /// 写 2 位的字段（`chroma_format_idc`、`weighted_bipred_idc`），超过 3 报错而不是截断。
    fn set_two_bits(&mut self, name: &'static str, shift: u16, value: u8) -> Result<(), DxvaError> {
        if value > 3 {
            return Err(DxvaError::OutOfRange {
                field: name,
                value: i64::from(value),
            });
        }
        self.w_bit_fields = (self.w_bit_fields & !(3 << shift)) | (u16::from(value) << shift);
        Ok(())
    }

    /// `chroma_format_idc`（`wBitFields` 第 4、5 位）。
    #[must_use]
    pub fn chroma_format_idc(&self) -> u8 {
        let w = self.w_bit_fields;
        u8::try_from((w >> bits::CHROMA_FORMAT_IDC_SHIFT) & 3).unwrap_or(0)
    }

    /// `weighted_bipred_idc`（`wBitFields` 第 9、10 位）。
    #[must_use]
    pub fn weighted_bipred_idc(&self) -> u8 {
        let w = self.w_bit_fields;
        u8::try_from((w >> bits::WEIGHTED_BIPRED_IDC_SHIFT) & 3).unwrap_or(0)
    }

    /// 按 `dxva.h` 的字节布局序列化（小端，没有空隙），交给 `GetDecoderBuffer` 拿到的缓冲。
    /// 不用 `unsafe` 的指针转换：逐字段写，布局由测试对着 mingw-w64 量出的偏移核对。
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(PIC_PARAMS_SIZE);
        out.extend_from_slice(&{ self.w_frame_width_in_mbs_minus1 }.to_le_bytes());
        out.extend_from_slice(&{ self.w_frame_height_in_mbs_minus1 }.to_le_bytes());
        out.push(self.curr_pic.0);
        out.push(self.num_ref_frames);
        out.extend_from_slice(&{ self.w_bit_fields }.to_le_bytes());
        out.push(self.bit_depth_luma_minus8);
        out.push(self.bit_depth_chroma_minus8);
        out.extend_from_slice(&{ self.reserved16_bits }.to_le_bytes());
        out.extend_from_slice(&{ self.status_report_feedback_number }.to_le_bytes());
        let ref_frame_list = self.ref_frame_list;
        out.extend(ref_frame_list.iter().map(|e| e.0));
        let curr_field_order_cnt = self.curr_field_order_cnt;
        for v in curr_field_order_cnt {
            out.extend_from_slice(&v.to_le_bytes());
        }
        let field_order_cnt_list = self.field_order_cnt_list;
        for pair in field_order_cnt_list {
            for v in pair {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out.extend_from_slice(&self.pic_init_qs_minus26.to_le_bytes());
        out.extend_from_slice(&self.chroma_qp_index_offset.to_le_bytes());
        out.extend_from_slice(&self.second_chroma_qp_index_offset.to_le_bytes());
        out.push(self.continuation_flag);
        out.extend_from_slice(&self.pic_init_qp_minus26.to_le_bytes());
        out.push(self.num_ref_idx_l0_active_minus1);
        out.push(self.num_ref_idx_l1_active_minus1);
        out.push(self.reserved8_bits_a);
        let frame_num_list = self.frame_num_list;
        for v in frame_num_list {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&{ self.used_for_reference_flags }.to_le_bytes());
        out.extend_from_slice(&{ self.non_existing_frame_flags }.to_le_bytes());
        out.extend_from_slice(&{ self.frame_num }.to_le_bytes());
        out.push(self.log2_max_frame_num_minus4);
        out.push(self.pic_order_cnt_type);
        out.push(self.log2_max_pic_order_cnt_lsb_minus4);
        out.push(self.delta_pic_order_always_zero_flag);
        out.push(self.direct_8x8_inference_flag);
        out.push(self.entropy_coding_mode_flag);
        out.push(self.pic_order_present_flag);
        out.push(self.num_slice_groups_minus1);
        out.push(self.slice_group_map_type);
        out.push(self.deblocking_filter_control_present_flag);
        out.push(self.redundant_pic_cnt_present_flag);
        out.push(self.reserved8_bits_b);
        out.extend_from_slice(&{ self.slice_group_change_rate_minus1 }.to_le_bytes());
        let slice_group_map = self.slice_group_map;
        out.extend_from_slice(&slice_group_map);
        out
    }
}

/// `DXVA_Qmatrix_H264`（224 字节）：6 张 4x4 表加 2 张 8x8 表（亮度帧内、亮度帧间），都是码流里的顺序。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C, packed)]
pub struct DxvaQmatrixH264 {
    pub scaling_lists_4x4: [[u8; 16]; 6],
    pub scaling_lists_8x8: [[u8; 64]; 2],
}

/// `sizeof(DXVA_Qmatrix_H264)`。
pub const QMATRIX_SIZE: usize = 224;

impl DxvaQmatrixH264 {
    /// 序列化（先 6 张 4x4，再 2 张 8x8）。
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(QMATRIX_SIZE);
        let l4 = self.scaling_lists_4x4;
        for list in l4 {
            out.extend_from_slice(&list);
        }
        let l8 = self.scaling_lists_8x8;
        for list in l8 {
            out.extend_from_slice(&list);
        }
        out
    }
}

/// `DXVA_Slice_H264_Short`（10 字节）：每个 slice 一条，告诉显卡这个 slice 在码流缓冲里的位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C, packed)]
pub struct DxvaSliceH264Short {
    /// `BSNALunitDataLocation`：在码流缓冲里的字节偏移（指向起始码）。
    pub bs_nal_unit_data_location: u32,
    /// `SliceBytesInBuffer`：这个 slice 在这个缓冲里占的字节数（含起始码）。
    pub slice_bytes_in_buffer: u32,
    /// `wBadSliceChopping`：0 完整；slice 被缓冲边界切开时，开头那块 1、中间 3、结尾 2。
    pub w_bad_slice_chopping: u16,
}

/// `sizeof(DXVA_Slice_H264_Short)`。
pub const SLICE_SHORT_SIZE: usize = 10;

impl DxvaSliceH264Short {
    /// 序列化。
    #[must_use]
    pub fn to_bytes(&self) -> [u8; SLICE_SHORT_SIZE] {
        let a = { self.bs_nal_unit_data_location }.to_le_bytes();
        let b = { self.slice_bytes_in_buffer }.to_le_bytes();
        let c = { self.w_bad_slice_chopping }.to_le_bytes();
        [a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3], c[0], c[1]]
    }
}

/// 每张参考帧一项的表（`SubmitFrameMetadata` 的结果）：下标、长期标志、POC、帧号，外加两个位掩码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameRefs {
    pub ref_frame_list: [DxvaPicEntryH264; REF_FRAME_MAX],
    pub field_order_cnt_list: [[i32; 2]; REF_FRAME_MAX],
    pub frame_num_list: [u16; REF_FRAME_MAX],
    /// 每张参考帧占 2 位（3 = 整帧用作参考）。
    pub used_for_reference_flags: u32,
    /// 每张参考帧占 1 位：是不是“补 frame_num 缺口”造出来的空白图。
    pub non_existing_frame_flags: u16,
}

impl FrameRefs {
    /// 没有参考帧（关键帧）。
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            ref_frame_list: [DxvaPicEntryH264::UNUSED; REF_FRAME_MAX],
            field_order_cnt_list: [[0; 2]; REF_FRAME_MAX],
            frame_num_list: [0; REF_FRAME_MAX],
            used_for_reference_flags: 0,
            non_existing_frame_flags: 0,
        }
    }

    /// 按 DPB 里的顺序建参考帧表（对应 Chromium `SubmitFrameMetadata`）。
    ///
    /// - 表里的位置就是 DPB 里的位置（不用做参考的图、没有纹理的图跳过，但它占的位置不让出来），和 Chromium 一样；
    /// - `index_of` 给出这一项解码结果所在的输出纹理下标；返回 `None` 表示它没有纹理（对应 Chromium 里“补缺口造出来的、
    ///   不是 D3D 的图”），跳过；
    /// - 长期参考的帧号项放 `long_term_pic_num`，短期的放 `frame_num`。
    ///
    /// DPB 超过 16 项直接失败（和 Chromium 一样，不去猜该丢哪张）。
    ///
    /// # Errors
    /// DPB 超过 16 项；纹理下标超范围；帧号放不进 16 位。
    pub fn from_dpb<T: Clone>(
        dpb: &Dpb<T>,
        index_of: impl Fn(&DpbEntry<T>) -> Option<u8>,
    ) -> Result<Self, DxvaError> {
        let entries = dpb.entries();
        if entries.len() > REF_FRAME_MAX {
            return Err(DxvaError::TooManyDpbEntries {
                entries: entries.len(),
            });
        }
        let mut refs = Self::empty();
        let slots = refs
            .ref_frame_list
            .iter_mut()
            .zip(refs.field_order_cnt_list.iter_mut())
            .zip(refs.frame_num_list.iter_mut());
        for (i, (entry, ((slot, order_cnt), frame_num))) in (0u32..).zip(entries.iter().zip(slots))
        {
            let pic = entry.pic.borrow();
            let Some(index) = index_of(entry) else {
                continue;
            };
            if !pic.is_ref() {
                continue;
            }
            let long_term = *pic.reference() == Reference::LongTerm;
            *slot = DxvaPicEntryH264::new(index, long_term)?;
            *order_cnt = [pic.top_field_order_cnt, pic.bottom_field_order_cnt];
            *frame_num = if long_term {
                narrow("long_term_pic_num", pic.long_term_pic_num)?
            } else {
                narrow("frame_num", pic.frame_num)?
            };
            refs.used_for_reference_flags |= 3u32 << (2 * i);
            refs.non_existing_frame_flags |= u16::from(pic.nonexisting) << i;
        }
        Ok(refs)
    }
}

/// 每帧一次的常量（`FillPicParamsWithConstants`）。
fn fill_constants(pp: &mut DxvaPicParamsH264) {
    // DXVA 规范：“除非所用的受限档次明确支持 0，否则必须是 1。”
    pp.set_flag(bits::MBS_CONSECUTIVE_FLAG, true);
    // 最新的 DXVA 解码指南：软件解码器（我们）遵循指南时设 3。
    pp.reserved16_bits = 3;
    // 表示后面的字段我们都填了。
    pp.continuation_flag = 1;
    // 只有 ConfigDecoderSpecific 的第 13 位置位时才可以非 0。
    pp.reserved8_bits_a = 0;
    // 不用，必须是 0。
    pp.reserved8_bits_b = 0;
    // 必须是 1。
    pp.status_report_feedback_number = 1;
    // slice_group_map_type、slice_group_change_rate 没有文档，保持 0；SliceGroupMap 只在 FMO 时用，我们不支持。
}

/// 来自 SPS 的字段（`PicParamsFromSPS`）。`field_pic` 是片头的 `field_pic_flag`。
fn pic_params_from_sps(
    pp: &mut DxvaPicParamsH264,
    sps: &Sps,
    field_pic: bool,
) -> Result<(), DxvaError> {
    // H.264 规范现在叫 max_num_ref_frames，DXVA 结构沿用旧名 num_ref_frames。
    pp.num_ref_frames = sps.max_num_ref_frames;
    pp.w_frame_width_in_mbs_minus1 = sps.pic_width_in_mbs_minus1;
    // 与 Chromium 不同：Chromium 直接填 pic_height_in_map_units_minus1，只有 frame_mbs_only_flag=1 时才等于帧高（宏块数减 1）。
    // 规范（式 7-16、7-17）：帧高 = 地图单位数 × (2 - frame_mbs_only_flag)。逐行码流两者一样；隔行码流按规范算才对。
    let map_units = u32::from(sps.pic_height_in_map_units_minus1) + 1;
    let height_mbs = map_units * if sps.frame_mbs_only_flag { 1 } else { 2 };
    pp.w_frame_height_in_mbs_minus1 = narrow("帧高（宏块数）", height_mbs - 1)?;
    pp.set_flag(
        bits::RESIDUAL_COLOUR_TRANSFORM_FLAG,
        sps.separate_colour_plane_flag,
    );
    pp.set_two_bits(
        "chroma_format_idc",
        bits::CHROMA_FORMAT_IDC_SHIFT,
        sps.chroma_format_idc,
    )?;
    pp.set_flag(bits::FRAME_MBS_ONLY_FLAG, sps.frame_mbs_only_flag);
    pp.bit_depth_luma_minus8 = sps.bit_depth_luma_minus8;
    pp.bit_depth_chroma_minus8 = sps.bit_depth_chroma_minus8;
    pp.log2_max_frame_num_minus4 = sps.log2_max_frame_num_minus4;
    pp.pic_order_cnt_type = sps.pic_order_cnt_type;
    pp.log2_max_pic_order_cnt_lsb_minus4 = sps.log2_max_pic_order_cnt_lsb_minus4;
    pp.delta_pic_order_always_zero_flag = u8::from(sps.delta_pic_order_always_zero_flag);
    pp.direct_8x8_inference_flag = u8::from(sps.direct_8x8_inference_flag);
    // 与 Chromium 不同：Chromium 写的是 `mb_adaptive_frame_field_flag && field_pic`，规范（7.4.2.1.1 式 7-25）是
    // MbaffFrameFlag = mb_adaptive_frame_field_flag && !field_pic_flag（场图里没有宏块对自适应）。
    // 逐行码流两种写法都是 0；隔行的 MBAFF 帧按 Chromium 写会给 0，是错的。我们的编码器不出隔行，上层也会拒绝，
    // 这里按规范写，免得以后有人照抄。
    pp.set_flag(
        bits::MBAFF_FRAME_FLAG,
        sps.mb_adaptive_frame_field_flag && !field_pic,
    );
    pp.set_flag(bits::FIELD_PIC_FLAG, field_pic);
    // level_idc >= 31（3.1 级）：Level 的比较按数值（L1B=9 小于 L3_1=31）。
    pp.set_flag(
        bits::MIN_LUMA_BIPRED_SIZE_8X8_FLAG,
        sps.level_idc >= Level::L3_1,
    );
    Ok(())
}

/// 来自 PPS 的字段（`PicParamsFromPPS`）。FMO（多个 slice group）直接失败。
fn pic_params_from_pps(pp: &mut DxvaPicParamsH264, pps: &Pps) -> Result<(), DxvaError> {
    pp.set_flag(
        bits::CONSTRAINED_INTRA_PRED_FLAG,
        pps.constrained_intra_pred_flag,
    );
    pp.set_flag(bits::WEIGHTED_PRED_FLAG, pps.weighted_pred_flag);
    pp.set_two_bits(
        "weighted_bipred_idc",
        bits::WEIGHTED_BIPRED_IDC_SHIFT,
        pps.weighted_bipred_idc,
    )?;
    pp.set_flag(bits::TRANSFORM_8X8_MODE_FLAG, pps.transform_8x8_mode_flag);
    pp.pic_init_qs_minus26 = pps.pic_init_qs_minus26;
    pp.chroma_qp_index_offset = pps.chroma_qp_index_offset;
    pp.second_chroma_qp_index_offset = pps.second_chroma_qp_index_offset;
    pp.pic_init_qp_minus26 = pps.pic_init_qp_minus26;
    // 取 PPS 的默认值（slice 覆盖时 DXVA 短格式由驱动自己从片头读，这里不用管）。
    pp.num_ref_idx_l0_active_minus1 = pps.num_ref_idx_l0_default_active_minus1;
    pp.num_ref_idx_l1_active_minus1 = pps.num_ref_idx_l1_default_active_minus1;
    pp.entropy_coding_mode_flag = u8::from(pps.entropy_coding_mode_flag);
    pp.pic_order_present_flag = u8::from(pps.bottom_field_pic_order_in_frame_present_flag);
    pp.deblocking_filter_control_present_flag =
        u8::from(pps.deblocking_filter_control_present_flag);
    pp.redundant_pic_cnt_present_flag = u8::from(pps.redundant_pic_cnt_present_flag);
    if pps.num_slice_groups_minus1 != 0 {
        return Err(DxvaError::SliceGroups {
            num_slice_groups_minus1: pps.num_slice_groups_minus1,
        });
    }
    pp.num_slice_groups_minus1 = 0;
    Ok(())
}

/// 来自这一帧第一个 slice 头的字段（`PicParamsFromSliceHeader`）。
///
/// 注意（和 Chromium 一样）：`IntraPicFlag` 只看第一个 slice 是不是 I slice；
/// 一帧里 I、P slice 混着出现时，它不代表整帧。我们的编码器每帧 slice 类型一致。
fn pic_params_from_slice_header(pp: &mut DxvaPicParamsH264, hdr: &SliceHeader) {
    pp.set_flag(bits::SP_FOR_SWITCH_FLAG, hdr.sp_for_switch_flag);
    pp.set_flag(bits::FIELD_PIC_FLAG, hdr.field_pic_flag);
    pp.curr_pic.set_associated(hdr.bottom_field_flag);
    pp.set_flag(bits::INTRA_PIC_FLAG, hdr.slice_type.is_i());
}

/// 来自当前图的字段（`PicParamsFromPic`）：输出纹理下标、是否参考、帧号、POC。
fn pic_params_from_pic(
    pp: &mut DxvaPicParamsH264,
    pic: &PictureData,
    surface_index: u8,
) -> Result<(), DxvaError> {
    let associated = pp.curr_pic.associated();
    pp.curr_pic = DxvaPicEntryH264::new(surface_index, associated)?;
    pp.set_flag(bits::REF_PIC_FLAG, pic.is_ref());
    pp.frame_num = narrow("frame_num", pic.frame_num)?;
    let field_pic = pp.flag(bits::FIELD_PIC_FLAG);
    pp.curr_field_order_cnt = if field_pic && associated {
        [0, pic.bottom_field_order_cnt]
    } else if field_pic {
        [pic.top_field_order_cnt, 0]
    } else {
        [pic.top_field_order_cnt, pic.bottom_field_order_cnt]
    };
    Ok(())
}

/// 建一帧的 `DXVA_PicParams_H264`（对应 Chromium `SubmitSlice` 里第一个 slice 时填的那一份）。
///
/// - `slice`：这一帧第一个 slice 的片头；
/// - `pic`：当前图（`frame_num`、POC、是否参考已经由解码状态机算好）；
/// - `surface_index`：当前图的输出纹理下标；
/// - `refs`：参考帧表（[`FrameRefs::from_dpb`]）。
///
/// # Errors
/// FMO；字段装不进 DXVA 结构；下标超范围。
pub fn build_pic_params(
    sps: &Sps,
    pps: &Pps,
    slice: &SliceHeader,
    pic: &PictureData,
    surface_index: u8,
    refs: &FrameRefs,
) -> Result<DxvaPicParamsH264, DxvaError> {
    let mut pp = DxvaPicParamsH264::default();
    fill_constants(&mut pp);
    pic_params_from_sps(&mut pp, sps, slice.field_pic_flag)?;
    pic_params_from_pps(&mut pp, pps)?;
    pic_params_from_slice_header(&mut pp, slice);
    pic_params_from_pic(&mut pp, pic, surface_index)?;
    pp.ref_frame_list = refs.ref_frame_list;
    pp.field_order_cnt_list = refs.field_order_cnt_list;
    pp.frame_num_list = refs.frame_num_list;
    pp.used_for_reference_flags = refs.used_for_reference_flags;
    pp.non_existing_frame_flags = refs.non_existing_frame_flags;
    Ok(pp)
}

/// 建缩放矩阵：PPS 带了缩放矩阵就用 PPS 的，否则用 SPS 的（Chromium `SubmitSlice`）。
/// 4x4 取全部 6 张；8x8 只取前 2 张（亮度帧内、帧间；4:4:4 的另外 4 张 DXVA 结构放不下，我们不支持 4:4:4）。
///
/// 顺序是码流里的顺序，原样复制，**不要**转成光栅序（见文件头）。
///
/// 注意（和 Chromium 一样）：PPS 带缩放矩阵但 `transform_8x8_mode_flag` 为假时，cros-codecs 不解析 PPS 的 8x8 表，
/// 这时 8x8 表是全 0；这种图不用 8x8 变换，显卡不会读这两张表。
#[must_use]
pub fn build_qmatrix(sps: &Sps, pps: &Pps) -> DxvaQmatrixH264 {
    let (l4, l8) = if pps.pic_scaling_matrix_present_flag {
        (&pps.scaling_lists_4x4, &pps.scaling_lists_8x8)
    } else {
        (&sps.scaling_lists_4x4, &sps.scaling_lists_8x8)
    };
    let mut q = DxvaQmatrixH264 {
        scaling_lists_4x4: [[0; 16]; 6],
        scaling_lists_8x8: [[0; 64]; 2],
    };
    q.scaling_lists_4x4 = *l4;
    for (dst, src) in q.scaling_lists_8x8.iter_mut().zip(l8.iter()) {
        *dst = *src;
    }
    q
}

/// 一次提交给显卡的码流缓冲：连续的字节，加上里面每个 slice（或 slice 的一段）的控制项。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SliceBatch {
    /// 码流缓冲的内容（每个 slice 前面有 `00 00 01`）。
    pub bitstream: Vec<u8>,
    /// 和 `bitstream` 配套的 `DXVA_Slice_H264_Short` 数组。
    pub slices: Vec<DxvaSliceH264Short>,
}

impl SliceBatch {
    /// 码流末尾补零到 `align` 的整数倍（最多补到 `capacity`），补的字节算进最后一个控制项的 `SliceBytesInBuffer`。
    ///
    /// FFmpeg 的做法（`libavcodec/dxva2_h264.c` `commit_bitstream_and_slice_buffer`：补到 128 字节，并断言码流缓冲的
    /// `DataSize & 127 == 0`）；Chromium 不补（`DataSize` 就是写入的字节数）。我们默认不补，`PEERDESK_D3D11_PAD128=1` 时补，
    /// 办公室遇到花屏时用来对比，理由和取舍见 `docs/research/P-win-d3d11-decoder.md` 的“码流缓冲要不要补零”一节。
    /// 与 FFmpeg 不同：已经对齐时不再多补一整块（FFmpeg 那里 `128 - 0 = 128`）。
    pub fn pad_to_alignment(&mut self, align: usize, capacity: usize) {
        let len = self.bitstream.len();
        let rem = len % align.max(1);
        if rem == 0 {
            return;
        }
        let pad = (align - rem).min(capacity.saturating_sub(len));
        let Some(last) = self.slices.last_mut() else {
            return;
        };
        if pad == 0 {
            return;
        }
        self.bitstream.resize(len + pad, 0);
        // 补的字节落在最后一个 slice（或它的最后一段）之后，算进它的长度
        let bytes = { last.slice_bytes_in_buffer };
        last.slice_bytes_in_buffer = bytes.saturating_add(u32::try_from(pad).unwrap_or(0));
    }

    /// 控制项序列化后的字节（交给 slice 控制缓冲）。
    #[must_use]
    pub fn slice_control_bytes(&self) -> Vec<u8> {
        self.slices.iter().flat_map(|s| s.to_bytes()).collect()
    }
}

/// 把一帧的各个 slice 装进码流缓冲（对应 Chromium `AppendBitstreamAndSliceDataWithStartCode`）。
///
/// 显卡给的码流缓冲大小有限（`capacity`）。一般一帧的全部 slice 放得进一个缓冲；放不下时在缓冲边界切开：
/// 一个 slice 被切成几段，每段一条控制项，`wBadSliceChopping` 标明是开头（1）、中间（3）还是结尾（2）。
/// 装满的缓冲收进 [`BitstreamAssembler::finish`] 的结果里，由后端依次提交。
#[derive(Debug)]
pub struct BitstreamAssembler {
    capacity: usize,
    current: SliceBatch,
    full: Vec<SliceBatch>,
}

/// slice 前面加的起始码。
const START_CODE: [u8; 3] = [0, 0, 1];

impl BitstreamAssembler {
    /// `capacity`：显卡给的缓冲大小（字节）。
    ///
    /// # Errors
    /// 缓冲放不下起始码加 1 个字节。
    pub fn new(capacity: usize) -> Result<Self, DxvaError> {
        if capacity <= START_CODE.len() {
            return Err(DxvaError::BufferTooSmall { capacity });
        }
        Ok(Self {
            capacity,
            current: SliceBatch::default(),
            full: Vec::new(),
        })
    }

    fn available(&self) -> usize {
        self.capacity.saturating_sub(self.current.bitstream.len())
    }

    fn flush(&mut self) {
        let done = std::mem::take(&mut self.current);
        self.full.push(done);
    }

    /// 加一个 slice。`nal` 是整个 NAL 单元（从 NAL 头字节开始，不带起始码）。
    ///
    /// # Errors
    /// `nal` 是空的；字节偏移放不进 32 位。
    pub fn append_slice(&mut self, nal: &[u8]) -> Result<(), DxvaError> {
        if nal.is_empty() {
            return Err(DxvaError::EmptySlice);
        }
        let mut done = 0usize;
        while done < nal.len() {
            let contains_start = done == 0;
            // 起始码放不下（或者放下后一个字节也剩不下）就先把当前缓冲交出去、换新的。
            // 上一段把缓冲写满了（available == 0）时也一样。
            if (contains_start && self.available() <= START_CODE.len()) || self.available() == 0 {
                self.flush();
            }
            let location = self.current.bitstream.len();
            if contains_start {
                self.current.bitstream.extend_from_slice(&START_CODE);
            }
            let room = self.available();
            let take = room.min(nal.len() - done);
            let chunk = nal.get(done..done + take).unwrap_or_default();
            self.current.bitstream.extend_from_slice(chunk);
            done += take;
            let contains_end = done == nal.len();
            let in_buffer = self.current.bitstream.len() - location;
            self.current.slices.push(DxvaSliceH264Short {
                bs_nal_unit_data_location: narrow("码流缓冲偏移", location)?,
                slice_bytes_in_buffer: narrow("slice 字节数", in_buffer)?,
                w_bad_slice_chopping: (if contains_start { 0 } else { 2 })
                    | (if contains_end { 0 } else { 1 }),
            });
        }
        Ok(())
    }

    /// 结束这一帧：返回所有要提交的缓冲（最后一个没满的也在里面；一个 slice 都没加就是空的）。
    #[must_use]
    pub fn finish(mut self) -> Vec<SliceBatch> {
        if !self.current.bitstream.is_empty() {
            self.flush();
        }
        self.full
    }
}

#[cfg(test)]
mod tests;
