// Copyright 2023 The ChromiumOS Authors（cros-codecs 0.0.6 `src/decoder/stateless/h264.rs`，解码流程）
// Copyright 2016 The Chromium Authors（media/gpu/h264_decoder.cc，帧号缺口、输出规则的对照）
// Use of this source code is governed by a BSD-style license that can be found in the LICENSE file
// （原文见仓库根的 THIRD_PARTY_NOTICES.md）。
//
//! H.264 解码状态机（同步、逐行、先出先得），后端用 Windows D3D11/DXVA 硬解（步骤 3）或测试用的假后端。
//!
//! 步骤 2（见 `docs/research/P-win-d3d11-decoder.md` 第 5 节）。解析器和 DPB 用 cros-codecs 0.0.6 的 `codec::h264`
//! （Windows 上编不了它的 `decoder::stateless`，所以流程自己写，改编自 `decoder/stateless/h264.rs`，BSD-3-Clause）。
//!
//! # 和 cros-codecs、Chromium 不一样的地方（这是移植的目的）
//!
//! **解完马上输出，不攒帧。** 我们的编码器不出 B 帧，输出顺序等于解码顺序。Chromium 的
//! `H264Decoder::UpdateMaxNumReorderFrames`（`media/gpu/h264_decoder.cc`）在 SPS 没有 VUI 的 `bitstream_restriction`
//! 时把重排帧数推成 DPB 大小，于是要攒好几帧才输出；cros-codecs 同理（`Sps::max_num_order_frames`）。我们不这样推：
//!
//! - SPS 带 VUI 的 `bitstream_restriction`：用它的 `max_num_reorder_frames`（见 [`reorder_frames`]，只用来记日志）；
//! - 没有：按 0。依据是三种情况都不会重排：`pic_order_cnt_type == 2`（规范保证输出顺序等于解码顺序）、
//!   Baseline（没有 B 帧）、我们自己的码流（编码器不出 B 帧）。
//! - 实际有 B 帧或输出顺序要重排时**不攒帧去凑**：遇到 B slice 返回 [`DecodeError::UnexpectedBSlice`]，
//!   遇到输出序号倒退（POC 比上一个输出的小）返回 [`DecodeError::ReorderNeeded`]，都是“请换解码器”，由上层回退。
//!
//! WebRTC 在码流层做同一件事：`SpsVuiRewriter`（`webrtc/common_video/h264/sps_vui_rewriter.cc`）发现 SPS 没有
//! `bitstream_restriction` 或 `max_num_reorder_frames != 0` 时改写 SPS，补上 `max_num_reorder_frames = 0`、
//! `max_dec_frame_buffering = max_num_ref_frames`，好让解码器不攒帧。我们在解码器里直接按 0 处理，不改码流；
//! 以后要在发送端给 SPS 补 VUI（让别的解码器也不攒帧）时，参照那个文件，不在本步骤里做。
//!
//! DPB 里只放参考帧（非参考帧一输出就没用了），所以 DPB 的大小就是 `max_num_ref_frames`（至少 1）。
//!
//! # 状态机（CLAUDE.md：每个状态有出口和时限，每个异常有结论和日志）
//!
//! | 状态 | 进入 | 出口 | 时限 |
//! |---|---|---|---|
//! | `AwaitingKeyframe` | 开始；任何要关键帧的错误之后 | 收到并开始解一个 IDR 帧 → `Decoding` | 每 [`KEYFRAME_REREQUEST_PERIOD`] 重新请求一次关键帧（记日志），一直等；不换解码器（网络差时大关键帧可能要好几秒，换解码器没用） |
//! | `Decoding` | IDR 帧开始解 | 出错：要关键帧的 → `AwaitingKeyframe`；换解码器的 → `Failed` | 无（每个调用都有结论：输出、或错误） |
//! | `Failed` | 不可恢复的错误（不支持的特性、B 帧、后端失败…） | [`H264Decoder::reset`] → `AwaitingKeyframe` | 无：不再接受输入，每次调用都返回同一个错误 |
//!
//! 一次调用 [`H264Decoder::decode`] 的输入是**完整的一帧**（Annex B，可带 SPS/PPS，可有多个 slice），
//! 调用返回时这一帧已经解完、已经在 [`Outcome::frames`] 里。
//!
//! # 没做的（遇到就报“不支持”，由上层回退到系统解码器）
//!
//! 隔行（场图、MBAFF）、FMO、4:2:2/4:4:4、位深大于 8、`pic_order_cnt_type == 1`、B/SP/SI slice、数据分区、SVC 扩展。
//! 帧号缺口一律当丢包（请求关键帧），不补“不存在的帧”，`gaps_in_frame_num_value_allowed_flag` 是几都一样。参考表重排（`ref_pic_list_modification`）
//! 不在这里算：DXVA 短格式的 slice 由驱动自己读片头建表。

use std::io::Cursor;
use std::rc::Rc;
use std::time::{Duration, Instant};

use cros_codecs::codec::h264::dpb::{Dpb, DpbEntry, MmcoError};
use cros_codecs::codec::h264::parser::{
    MaxLongTermFrameIdx, Nalu, NaluType, Parser, Pps, Slice, SliceHeader, Sps,
};
use cros_codecs::codec::h264::picture::{IsIdr, PictureData, Reference};
use log::{debug, error, info, warn};

/// 等关键帧时，每隔这么久重新请求一次（请求可能丢了，或发送端还没来得及出）。等待本身没有上限，也不会因此换解码器：
/// 网络差时一个大关键帧可以要好几秒，换解码器帮不上忙，该做的只是别忘了再要。
pub const KEYFRAME_REREQUEST_PERIOD: Duration = Duration::from_secs(2);
/// 后端连续这么多次没有空闲的输出缓冲（[`DecodeError::NoSurface`]），说明调用方没有及时还帧，升级为不可恢复。
pub const NO_SURFACE_LIMIT: u32 = 8;

/// 后端（显卡）出的错。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendError {
    /// 输出缓冲池里没有空闲的了；等调用方还帧以后，用同一份输入再调一次。
    NoSurface,
    /// 这块显卡、这个会话用不了（创建会话失败、设备丢了……），带原因：换解码器。
    Failed(String),
    /// 只是这一帧没解成（`DecoderBeginFrame` 忙到超时、提交缓冲失败），显卡本身可能没问题，带原因：
    /// 这一帧的参考关系断了，丢掉参考帧、请求关键帧、留着这个解码器；连续出得太多由调用方升级成换解码器。
    Transient(String),
}

/// 解码后端：知道怎么把一帧交给显卡。D3D11 后端在步骤 3 实现（用步骤 1 的 `dxva_h264`）。
///
/// 一帧的调用顺序：`new_picture` → `start_picture` → 每个 slice 一次 `decode_slice` → `submit_picture`。
/// 中途出错就调 `abandon_picture`（后端要在这里结束 `DecoderBeginFrame`、还缓冲）。
pub trait H264Backend {
    /// 解完的一帧（显卡缓冲的句柄）。DPB 和调用方各拿一份克隆，全放掉后后端才能回收缓冲。
    type Frame: Clone;
    /// 正在解的一帧。
    type Picture;

    /// 新的序列（第一个 IDR，或分辨率、参考帧数变了的 IDR）：按 SPS 重建解码会话和输出缓冲池。
    ///
    /// # Errors
    /// 显卡不支持这个码流，或创建失败。
    fn new_sequence(&mut self, sps: &Sps) -> Result<(), BackendError>;

    /// 取一块空闲的输出缓冲，开始一帧。没有空闲的返回 [`BackendError::NoSurface`]。
    ///
    /// # Errors
    /// 没有空闲缓冲，或后端失败。
    fn new_picture(&mut self, timestamp: u64) -> Result<Self::Picture, BackendError>;

    /// 一帧开始：填每帧一次的参数（图像参数、缩放矩阵、参考帧表）。`dpb` 里是这一帧用得上的参考帧。
    ///
    /// # Errors
    /// 后端失败。
    fn start_picture(
        &mut self,
        picture: &mut Self::Picture,
        pic: &PictureData,
        sps: &Sps,
        pps: &Pps,
        dpb: &Dpb<Self::Frame>,
        hdr: &SliceHeader,
    ) -> Result<(), BackendError>;

    /// 一个 slice。`nal` 是整个 NAL 单元（从 NAL 头字节起，不带起始码，防竞争字节还在）。
    /// `ref_pic_list0` 是 P slice 的参考表 0（已按默认规则排好，没有算 `ref_pic_list_modification`）。
    ///
    /// # Errors
    /// 后端失败。
    fn decode_slice(
        &mut self,
        picture: &mut Self::Picture,
        nal: &[u8],
        hdr: &SliceHeader,
        sps: &Sps,
        pps: &Pps,
        ref_pic_list0: &[&DpbEntry<Self::Frame>],
    ) -> Result<(), BackendError>;

    /// 所有 slice 都交完：提交给显卡，返回这一帧的句柄。
    ///
    /// # Errors
    /// 后端失败。
    fn submit_picture(&mut self, picture: Self::Picture) -> Result<Self::Frame, BackendError>;

    /// 这一帧不要了（解到一半出错）。默认直接丢掉；D3D11 后端要在这里 `DecoderEndFrame`。
    fn abandon_picture(&mut self, picture: Self::Picture) {
        drop(picture);
    }
}

/// 要关键帧的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyframeReason {
    /// 还没收到过关键帧（开头，或出错后在等）。
    NoKeyframeYet,
    /// 帧号不连续：中间的参考帧丢了。
    FrameNumGap { expected: u32, got: u32 },
    /// P slice 找不到参考帧。
    MissingReference,
    /// SPS 或 PPS 没收到或解析失败。
    MissingParameterSet(String),
    /// NAL 单元或 slice 头解析失败。
    BadBitstream(String),
    /// 一帧的第一个 slice 不是从第 0 个宏块开始：前面的 slice 丢了。
    FirstSliceMissing { first_mb_in_slice: u32 },
    /// 非 IDR 帧用了不同的序列参数（分辨率、参考帧数变了），只有 IDR 才能换序列。
    SequenceChange,
    /// 参考帧标记（MMCO）失败。
    MarkingFailed(String),
    /// 后端没能解出这一帧（显卡忙超时、提交失败），它不会出现在参考帧里，后面的帧接不上。
    BackendFrameFailed(String),
    /// DPB 放不下（参考帧数超出 SPS 声明的）。
    DpbOverflow,
}

/// 上层该做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// 向发送端请求关键帧，解码器自己会丢弃输入直到关键帧到来。
    RequestKeyframe,
    /// 什么都不用做：这一帧被丢了，关键帧已经请求过（过 [`KEYFRAME_REREQUEST_PERIOD`] 还没来会再次返回 `RequestKeyframe`）。
    Wait,
    /// 先还输出缓冲，再用没处理完的那部分输入（[`Outcome::consumed`] 之后）重调一次。
    Retry,
    /// 只表示“这个解码器处理不了这个码流”（不支持的特性、编码器配错、显卡失败）：换成系统解码器或软解，并请求关键帧。
    FallBack,
}

/// 解码出错。每一种都说明原因和上层该做什么（[`DecodeError::action`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    KeyframeNeeded(KeyframeReason),
    NoSurface,
    /// 码流用了我们不支持的特性（隔行、FMO、4:4:4……）。
    Unsupported(String),
    /// 出现了 B slice：我们的编码器不出 B 帧，说明编码器配置错了。
    UnexpectedBSlice,
    /// 输出顺序和解码顺序不一致（POC 倒退）：需要重排，我们不攒帧。
    ReorderNeeded {
        poc: i32,
        previous: i32,
    },
    /// 还在等关键帧，这一帧丢了；关键帧已经请求过，不必再请求。
    WaitingForKeyframe {
        dropped: u32,
    },
    /// 输出缓冲一直不够用。
    SurfaceStarvation {
        retries: u32,
    },
    /// 后端（显卡）失败。
    Backend(String),
}

impl DecodeError {
    /// 上层该做什么。
    #[must_use]
    pub const fn action(&self) -> Action {
        match self {
            DecodeError::KeyframeNeeded(_) => Action::RequestKeyframe,
            DecodeError::NoSurface => Action::Retry,
            DecodeError::WaitingForKeyframe { .. } => Action::Wait,
            DecodeError::Unsupported(_)
            | DecodeError::UnexpectedBSlice
            | DecodeError::ReorderNeeded { .. }
            | DecodeError::SurfaceStarvation { .. }
            | DecodeError::Backend(_) => Action::FallBack,
        }
    }
}

impl std::fmt::Display for KeyframeReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyframeReason::NoKeyframeYet => write!(f, "还没收到关键帧"),
            KeyframeReason::FrameNumGap { expected, got } => {
                write!(f, "帧号不连续（应为 {expected}，收到 {got}），中间有参考帧丢了")
            }
            KeyframeReason::MissingReference => write!(f, "P 帧找不到参考帧"),
            KeyframeReason::MissingParameterSet(why) => write!(f, "缺少 SPS 或 PPS：{why}"),
            KeyframeReason::BadBitstream(why) => write!(f, "码流解析失败：{why}"),
            KeyframeReason::FirstSliceMissing { first_mb_in_slice } => write!(
                f,
                "一帧的第一个 slice 从第 {first_mb_in_slice} 个宏块开始（应为 0），前面的 slice 丢了"
            ),
            KeyframeReason::SequenceChange => {
                write!(f, "非关键帧的序列参数和当前的不同（分辨率或参考帧数变了）")
            }
            KeyframeReason::MarkingFailed(why) => write!(f, "参考帧标记失败：{why}"),
            KeyframeReason::BackendFrameFailed(why) => {
                write!(f, "显卡这一帧没解成（{why}），后面的帧接不上")
            }
            KeyframeReason::DpbOverflow => {
                write!(f, "参考帧数超过 SPS 声明的数量，解码图像缓冲放不下")
            }
        }
    }
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::KeyframeNeeded(why) => write!(f, "{why}；请求发送端出关键帧"),
            DecodeError::NoSurface => {
                write!(f, "显卡输出缓冲暂时用完了；还回已显示的帧后再试同一帧")
            }
            DecodeError::Unsupported(why) => {
                write!(f, "显卡硬解不支持这个码流：{why}；改用系统解码器或软件解码")
            }
            DecodeError::UnexpectedBSlice => write!(
                f,
                "出现了 B 帧：我们的编码器不出 B 帧，说明编码器配置错了；不攒帧去凑，改用系统解码器或软件解码"
            ),
            DecodeError::ReorderNeeded { poc, previous } => write!(
                f,
                "输出顺序倒退（POC {poc} 小于上一帧的 {previous}），需要重排；不攒帧，改用系统解码器或软件解码"
            ),
            DecodeError::WaitingForKeyframe { dropped } => write!(
                f,
                "还在等关键帧，已丢弃 {dropped} 帧；关键帧已经请求过，不用重复请求"
            ),
            DecodeError::SurfaceStarvation { retries } => write!(
                f,
                "显卡输出缓冲连续 {retries} 次不够用，调用方没有还帧；改用系统解码器或软件解码"
            ),
            DecodeError::Backend(why) => {
                write!(f, "显卡解码失败：{why}；改用系统解码器或软件解码，并请求关键帧")
            }
        }
    }
}

impl std::error::Error for DecodeError {}

/// 解出的一帧。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded<F> {
    /// 后端的帧句柄。
    pub frame: F,
    /// 调用 [`H264Decoder::decode`] 时给的时间戳。
    pub timestamp: u64,
    /// 图像序号（POC）。
    pub poc: i32,
    /// 是不是 IDR 帧。
    pub idr: bool,
    /// 编码尺寸（宏块的整数倍）。
    pub coded: (u32, u32),
    /// 显示尺寸（去掉裁剪）。
    pub display: (u32, u32),
}

/// 一次 [`H264Decoder::decode`] 的结果：先出的帧，加上出错时的错误（出错之前已经解完的帧不丢）。
#[derive(Debug)]
pub struct Outcome<F> {
    /// 已经解完的帧（出错之前的也在里面，每帧只会出现一次）。
    pub frames: Vec<Decoded<F>>,
    /// 输入已经处理完的字节数（和 cros-codecs 的 `decode` 返回已消费字节数一样）。成功或出了要丢弃的错误时是整个输入；
    /// 出 [`DecodeError::NoSurface`] 时是没处理的那一帧的开头，调用方还帧以后用 `&data[consumed..]` 重调，
    /// 已经输出的帧不会再解一遍。
    pub consumed: usize,
    pub error: Option<DecodeError>,
}

/// SPS 带了 VUI 的 `bitstream_restriction` 时它的 `max_num_reorder_frames`，没有时按 0（理由见模块说明）。
/// 解码器不用它来攒帧，只在新序列开始时记日志；B slice 和 POC 倒退才是真正的保护（见 [`DecodeError`]）。
#[must_use]
pub fn reorder_frames(sps: &Sps) -> u32 {
    if sps.vui_parameters_present_flag && sps.vui_parameters.bitstream_restriction_flag {
        sps.vui_parameters.max_num_reorder_frames
    } else {
        0
    }
}

/// 一个序列的参数中会让后端重建会话的那些。
#[derive(Debug, Clone, PartialEq, Eq)]
struct SequenceInfo {
    coded: (u32, u32),
    crop: (u32, u32, u32, u32),
    profile_idc: u8,
    max_num_ref_frames: u8,
}

impl SequenceInfo {
    fn of(sps: &Sps) -> Self {
        Self {
            coded: (sps.width(), sps.height()),
            crop: (
                sps.frame_crop_left_offset,
                sps.frame_crop_right_offset,
                sps.frame_crop_top_offset,
                sps.frame_crop_bottom_offset,
            ),
            profile_idc: sps.profile_idc,
            max_num_ref_frames: sps.max_num_ref_frames,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    /// `asked`：上一次请求关键帧的时刻（还没请求过是 `None`）。
    AwaitingKeyframe {
        dropped: u32,
        asked: Option<Instant>,
    },
    Decoding,
    Failed(DecodeError),
}

/// 上一张参考帧的信息（算 POC 用，规范 8.2.1.1）。
#[derive(Debug, Default)]
struct PrevRef {
    frame_num: u32,
    has_mmco_5: bool,
    top_field_order_cnt: i32,
    pic_order_cnt_msb: i32,
    pic_order_cnt_lsb: i32,
}

/// 上一张图的信息（算 POC 类型 2 用，规范 8.2.1.3）。
#[derive(Debug, Default)]
struct PrevPic {
    frame_num: u32,
    frame_num_offset: u32,
    has_mmco_5: bool,
}

/// 判断两个 slice 是不是同一帧的依据（规范 7.4.1.2.4）。
#[derive(Debug, PartialEq, Eq)]
struct PicKey {
    frame_num: u16,
    pps_id: u8,
    reference: bool,
    idr: bool,
    idr_pic_id: u16,
    poc_lsb: u16,
    delta_poc_bottom: i32,
}

impl PicKey {
    fn of(slice: &Slice) -> Self {
        let h = &slice.header;
        Self {
            frame_num: h.frame_num,
            pps_id: h.pic_parameter_set_id,
            reference: slice.nalu.header.ref_idc != 0,
            idr: slice.nalu.header.idr_pic_flag,
            idr_pic_id: h.idr_pic_id,
            poc_lsb: h.pic_order_cnt_lsb,
            delta_poc_bottom: h.delta_pic_order_cnt_bottom,
        }
    }
}

/// 正在解的一帧（一次调用之内）。
struct Current<P> {
    pic: PictureData,
    pps: Rc<Pps>,
    backend_pic: P,
    /// P slice 的参考表 0 在 DPB 里的位置。
    ref_list0: Vec<usize>,
    key: PicKey,
    timestamp: u64,
    /// 这一帧第一个 slice 在输入里的位置（NoSurface 后从这里重来）。
    start: usize,
}

/// H.264 解码器。`B` 是后端。
pub struct H264Decoder<B: H264Backend> {
    backend: B,
    parser: Parser,
    dpb: Dpb<B::Frame>,
    state: State,
    sequence: Option<SequenceInfo>,
    prev_ref: PrevRef,
    prev_pic: PrevPic,
    max_long_term_frame_idx: MaxLongTermFrameIdx,
    last_output_poc: Option<i32>,
    no_surface_streak: u32,
    /// 本次调用的开始时刻（只用来判断要不要重新请求关键帧）。
    now: Instant,
    /// 当前正在处理的 slice NAL 在输入里的位置。
    slice_start: usize,
    /// 出 NoSurface 时从输入的哪里重来。
    retry_from: usize,
}

impl<B: H264Backend> std::fmt::Debug for H264Decoder<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("H264Decoder")
            .field("state", &self.state)
            .field("dpb_len", &self.dpb.len())
            .finish_non_exhaustive()
    }
}

/// `x` 转 `i32`（超范围按饱和，POC 的量级远小于 `i32`，只是不 panic）。
fn to_i32(x: u32) -> i32 {
    i32::try_from(x).unwrap_or(i32::MAX)
}

impl<B: H264Backend> H264Decoder<B> {
    /// 新解码器，等第一个关键帧。
    #[must_use]
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            parser: Parser::default(),
            dpb: Dpb::default(),
            state: State::AwaitingKeyframe {
                dropped: 0,
                asked: None,
            },
            sequence: None,
            prev_ref: PrevRef::default(),
            prev_pic: PrevPic::default(),
            max_long_term_frame_idx: MaxLongTermFrameIdx::NoLongTermFrameIndices,
            last_output_poc: None,
            no_surface_streak: 0,
            now: Instant::now(),
            slice_start: 0,
            retry_from: 0,
        }
    }

    /// 后端（测试和统计用）。
    #[must_use]
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// 后端（可改）。
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// 在等关键帧吗（上层据此决定要不要继续催发送端）。
    #[must_use]
    pub fn awaiting_keyframe(&self) -> bool {
        matches!(self.state, State::AwaitingKeyframe { .. })
    }

    /// 已经不可恢复（`Failed` 状态）吗。
    #[must_use]
    pub fn failed(&self) -> bool {
        matches!(self.state, State::Failed(_))
    }

    /// DPB 的大小（也是同时要用作参考的输出缓冲数；加上正在解的一帧和调用方还没还的帧，就是缓冲池的下限）。
    #[must_use]
    pub fn dpb_size(&self) -> usize {
        self.dpb.max_num_pics()
    }

    /// 清掉所有状态（包括 `Failed`），回到等关键帧。上层换了后端或要重新开始时调用。
    pub fn reset(&mut self) {
        info!("H.264 解码器重置，等待关键帧");
        self.drop_references();
        self.sequence = None;
        self.parser = Parser::default();
        self.no_surface_streak = 0;
        self.state = State::AwaitingKeyframe {
            dropped: 0,
            asked: None,
        };
    }

    /// 解一帧。`data` 是完整的一帧（Annex B）。返回这一帧输出的图像（解完马上就在里面），出错时 `error` 有值。
    ///
    /// 出 [`DecodeError::NoSurface`] 时，`&data[outcome.consumed..]` 就是没处理的部分，还帧后用它重调；
    /// 已经输出的帧不会再解第二遍。
    pub fn decode(&mut self, timestamp: u64, data: &[u8]) -> Outcome<B::Frame> {
        self.decode_at(Instant::now(), timestamp, data)
    }

    /// 同 [`H264Decoder::decode`]，时刻由调用方给（测试用）。
    pub fn decode_at(&mut self, now: Instant, timestamp: u64, data: &[u8]) -> Outcome<B::Frame> {
        self.now = now;
        self.slice_start = 0;
        self.retry_from = 0;
        let mut frames = Vec::new();
        let mut consumed = data.len();
        let error = match self.run(timestamp, data, &mut frames) {
            Ok(()) => {
                self.no_surface_streak = 0;
                None
            }
            Err(e) => {
                if e == DecodeError::NoSurface {
                    consumed = self.retry_from;
                }
                Some(self.conclude(e))
            }
        };
        Outcome {
            frames,
            consumed,
            error,
        }
    }

    /// 出错的结论：改状态、写日志，返回（可能升级过的）错误。
    fn conclude(&mut self, err: DecodeError) -> DecodeError {
        match err {
            DecodeError::KeyframeNeeded(reason) => {
                if reason != KeyframeReason::NoKeyframeYet {
                    warn!("H.264 解码：{reason}，丢掉参考帧，等关键帧");
                    self.drop_references();
                    // 这个错误本身就是一次关键帧请求
                    self.state = State::AwaitingKeyframe {
                        dropped: 0,
                        asked: Some(self.now),
                    };
                }
                DecodeError::KeyframeNeeded(reason)
            }
            DecodeError::NoSurface => {
                self.no_surface_streak += 1;
                if self.no_surface_streak > NO_SURFACE_LIMIT {
                    self.fail(DecodeError::SurfaceStarvation {
                        retries: self.no_surface_streak,
                    })
                } else {
                    debug!(
                        "H.264 解码：输出缓冲暂时用完（第 {} 次）",
                        self.no_surface_streak
                    );
                    DecodeError::NoSurface
                }
            }
            DecodeError::WaitingForKeyframe { .. } => err,
            DecodeError::Unsupported(_)
            | DecodeError::UnexpectedBSlice
            | DecodeError::ReorderNeeded { .. }
            | DecodeError::SurfaceStarvation { .. }
            | DecodeError::Backend(_) => self.fail(err),
        }
    }

    fn fail(&mut self, err: DecodeError) -> DecodeError {
        error!("H.264 解码失败，不再接受输入：{err}");
        self.drop_references();
        self.state = State::Failed(err.clone());
        err
    }

    fn drop_references(&mut self) {
        self.dpb.clear();
        self.prev_ref = PrevRef::default();
        self.prev_pic = PrevPic::default();
        self.max_long_term_frame_idx = MaxLongTermFrameIdx::NoLongTermFrameIndices;
        self.last_output_poc = None;
    }

    fn run(
        &mut self,
        timestamp: u64,
        data: &[u8],
        frames: &mut Vec<Decoded<B::Frame>>,
    ) -> Result<(), DecodeError> {
        if let State::Failed(err) = &self.state {
            return Err(err.clone());
        }
        let mut current: Option<Current<B::Picture>> = None;
        let result = self.run_nals(timestamp, data, &mut current, frames);
        match (result, current.take()) {
            (Ok(()), Some(cur)) => self.finish_picture(cur, frames),
            (Ok(()), None) => Ok(()),
            (Err(e), Some(cur)) => {
                self.retry_from = cur.start;
                self.backend.abandon_picture(cur.backend_pic);
                Err(e)
            }
            (Err(e), None) => Err(e),
        }
    }

    fn run_nals(
        &mut self,
        timestamp: u64,
        data: &[u8],
        current: &mut Option<Current<B::Picture>>,
        frames: &mut Vec<Decoded<B::Frame>>,
    ) -> Result<(), DecodeError> {
        let bad = |why: String| DecodeError::KeyframeNeeded(KeyframeReason::BadBitstream(why));
        if data.is_empty() {
            return Err(bad("输入是空的（一次调用要给完整的一帧）".to_owned()));
        }
        let mut rest = data;
        let mut seen = 0usize;
        while !rest.is_empty() {
            let pos = data.len() - rest.len();
            let nalu = match Nalu::next(&mut Cursor::new(rest)) {
                Ok(nalu) => nalu,
                // 前面已经解过 NAL，剩下的只是补零等：这一帧到此为止
                Err(_) if seen > 0 && rest.iter().all(|&b| b == 0) => break,
                // SVC/MVC 扩展层的 NAL（类型 20）：解析器拒绝，这是“不支持”，不是码流坏了
                Err(why) if why.contains("unsupported") => {
                    return Err(DecodeError::Unsupported(format!("NAL 单元：{why}")));
                }
                Err(why) => return Err(bad(why)),
            };
            seen += 1;
            let used = nalu.offset + nalu.size;
            rest = rest.get(used..).unwrap_or_default();
            let kind = nalu.header.type_;
            match kind {
                NaluType::Sps => {
                    let _ = self.parser.parse_sps(&nalu).map_err(|why| {
                        DecodeError::KeyframeNeeded(KeyframeReason::MissingParameterSet(why))
                    })?;
                }
                NaluType::Pps => {
                    // cros-codecs 的解析器自己拒绝 FMO（多个 slice group），这里把它说成“不支持”，不是“没收到”
                    let _ = self.parser.parse_pps(&nalu).map_err(|why| {
                        if why.contains("unsupported") {
                            DecodeError::Unsupported(format!("FMO（多个 slice group）：{why}"))
                        } else {
                            DecodeError::KeyframeNeeded(KeyframeReason::MissingParameterSet(why))
                        }
                    })?;
                }
                NaluType::Slice | NaluType::SliceIdr => {
                    self.slice_start = pos;
                    self.retry_from = pos;
                    self.process_slice(timestamp, nalu, current, frames)?;
                }
                NaluType::SliceDpa
                | NaluType::SliceDpb
                | NaluType::SliceDpc
                | NaluType::SliceExt => {
                    return Err(DecodeError::Unsupported(format!(
                        "NAL 类型 {kind:?}（数据分区或扩展层）"
                    )));
                }
                NaluType::Unknown
                | NaluType::Sei
                | NaluType::AuDelimiter
                | NaluType::SeqEnd
                | NaluType::StreamEnd
                | NaluType::FillerData
                | NaluType::SpsExt
                | NaluType::PrefixUnit
                | NaluType::SubsetSps
                | NaluType::DepthSps
                | NaluType::SliceAux
                | NaluType::SliceDepth => debug!("H.264 解码：忽略 NAL 类型 {kind:?}"),
            }
        }
        Ok(())
    }

    fn process_slice(
        &mut self,
        timestamp: u64,
        nalu: Nalu<'_>,
        current: &mut Option<Current<B::Picture>>,
        frames: &mut Vec<Decoded<B::Frame>>,
    ) -> Result<(), DecodeError> {
        let idr = nalu.header.idr_pic_flag;
        // 出口 1：等关键帧时，非 IDR 一律丢掉，数着；每过一个周期重新请求一次，不换解码器。
        let now = self.now;
        if let State::AwaitingKeyframe { dropped, asked } = &mut self.state {
            if !idr {
                *dropped += 1;
                let dropped = *dropped;
                let due = asked
                    .is_none_or(|t| now.saturating_duration_since(t) >= KEYFRAME_REREQUEST_PERIOD);
                if due {
                    warn!("H.264 解码：还没等到关键帧，已丢弃 {dropped} 帧，请求关键帧");
                    *asked = Some(now);
                    return Err(DecodeError::KeyframeNeeded(KeyframeReason::NoKeyframeYet));
                }
                return Err(DecodeError::WaitingForKeyframe { dropped });
            }
        }
        let slice = self.parser.parse_slice_header(nalu).map_err(|why| {
            DecodeError::KeyframeNeeded(KeyframeReason::BadBitstream(format!("slice 头：{why}")))
        })?;
        let hdr = &slice.header;
        if hdr.slice_type.is_b() {
            return Err(DecodeError::UnexpectedBSlice);
        }
        if !(hdr.slice_type.is_p() || hdr.slice_type.is_i()) {
            return Err(DecodeError::Unsupported(format!(
                "slice 类型 {:?}（SP、SI）",
                hdr.slice_type
            )));
        }
        let pps = self
            .parser
            .get_pps(hdr.pic_parameter_set_id)
            .cloned()
            .ok_or_else(|| missing_pps(hdr.pic_parameter_set_id))?;
        check_supported(&pps.sps)?;

        // 新的一帧开始了：先把上一帧收尾
        let key = PicKey::of(&slice);
        if current
            .as_ref()
            .is_some_and(|c| c.key != key || hdr.first_mb_in_slice == 0)
        {
            if let Some(prev) = current.take() {
                self.finish_picture(prev, frames)?;
            }
            // 上一帧收尾完了；这一帧如果缺缓冲，从这个 slice 重来，不是从上一帧
            self.retry_from = self.slice_start;
        }
        let started = match current.take() {
            Some(cur) => cur,
            None => self.begin_picture(timestamp, &slice, &pps, key)?,
        };
        let cur = current.insert(started);
        if hdr.slice_type.is_p() {
            check_references(cur.ref_list0.len())?;
        }
        let entries = self.dpb.entries();
        let ref_list: Vec<&DpbEntry<B::Frame>> = cur
            .ref_list0
            .iter()
            .take(usize::from(hdr.num_ref_idx_l0_active_minus1) + 1)
            .filter_map(|&i| entries.get(i))
            .collect();
        self.backend
            .decode_slice(
                &mut cur.backend_pic,
                slice.nalu.as_ref(),
                hdr,
                &pps.sps,
                &pps,
                &ref_list,
            )
            .map_err(|e| self.backend_error(&e))
    }

    fn backend_error(&self, e: &BackendError) -> DecodeError {
        match e {
            BackendError::NoSurface => DecodeError::NoSurface,
            BackendError::Failed(why) => DecodeError::Backend(why.clone()),
            BackendError::Transient(why) => {
                DecodeError::KeyframeNeeded(KeyframeReason::BackendFrameFailed(why.clone()))
            }
        }
    }

    /// 开始一帧：换序列（只在 IDR）、检查帧号、算 POC、建参考表、向后端要缓冲。
    fn begin_picture(
        &mut self,
        timestamp: u64,
        slice: &Slice<'_>,
        pps: &Rc<Pps>,
        key: PicKey,
    ) -> Result<Current<B::Picture>, DecodeError> {
        let sps: &Rc<Sps> = &pps.sps;
        let hdr = &slice.header;
        let idr = slice.nalu.header.idr_pic_flag;
        if hdr.first_mb_in_slice != 0 {
            return Err(DecodeError::KeyframeNeeded(
                KeyframeReason::FirstSliceMissing {
                    first_mb_in_slice: hdr.first_mb_in_slice,
                },
            ));
        }

        // 序列：只有 IDR 能换
        let info = SequenceInfo::of(sps);
        if self.sequence.as_ref() != Some(&info) {
            if !idr {
                return Err(DecodeError::KeyframeNeeded(KeyframeReason::SequenceChange));
            }
            self.drop_references();
            self.backend
                .new_sequence(sps)
                .map_err(|e| self.backend_error(&e))?;
            let dpb_size = usize::from(sps.max_num_ref_frames).max(1);
            // 重排帧数恒为 0：解完就输出（见模块说明）
            self.dpb.set_limits(dpb_size, 0);
            let vui_reorder = reorder_frames(sps);
            info!(
                "H.264 新序列：{}x{}，profile {}，参考帧 {}，VUI 重排帧数 {}，DPB {dpb_size}",
                info.coded.0, info.coded.1, info.profile_idc, info.max_num_ref_frames, vui_reorder
            );
            self.sequence = Some(info);
        }

        // 帧号缺口（规范 8.2.5.2）：中间丢了参考帧
        if idr {
            self.prev_ref.frame_num = 0;
        }
        let frame_num = u32::from(hdr.frame_num);
        let max_frame_num = sps.max_frame_num();
        let expected = (self.prev_ref.frame_num + 1) % max_frame_num;
        if frame_num != self.prev_ref.frame_num && frame_num != expected {
            // 不管 gaps_in_frame_num_value_allowed_flag 是几，缺口都当丢包处理（请求关键帧），不换解码器：
            // 缺口多半是网络丢了一帧；个别编码器把标志置 1，也不能因为一个丢包就换掉解码器。我们不补“不存在的帧”。
            if sps.gaps_in_frame_num_value_allowed_flag {
                warn!(
                    "H.264 解码：帧号缺口（应为 {expected}，收到 {frame_num}），多半是丢了一帧；SPS 的 gaps_in_frame_num_value_allowed_flag=1 不改变处理方式"
                );
            }
            return Err(DecodeError::KeyframeNeeded(KeyframeReason::FrameNumGap {
                expected,
                got: frame_num,
            }));
        }

        let mut pic = PictureData::new_from_slice(slice, sps, timestamp, None);
        self.compute_pic_order_count(&mut pic, sps);
        if idr {
            self.last_output_poc = None;
        }
        if let Some(previous) = self.last_output_poc {
            if pic.pic_order_cnt <= previous {
                return Err(DecodeError::ReorderNeeded {
                    poc: pic.pic_order_cnt,
                    previous,
                });
            }
        }
        if idr {
            // 之前的帧都已经输出了（解完就出），IDR 清空所有参考帧（C.4.4）
            self.dpb.clear();
        }
        self.dpb.update_pic_nums(frame_num, max_frame_num, &pic);
        let ref_list0 = if hdr.slice_type.is_p() {
            self.dpb.build_ref_pic_lists(&pic).ref_pic_list_p0
        } else {
            Vec::new()
        };

        let mut backend_pic = self
            .backend
            .new_picture(timestamp)
            .map_err(|e| self.backend_error(&e))?;
        if let Err(e) = self
            .backend
            .start_picture(&mut backend_pic, &pic, sps, pps, &self.dpb, hdr)
        {
            self.backend.abandon_picture(backend_pic);
            return Err(self.backend_error(&e));
        }
        if matches!(self.state, State::AwaitingKeyframe { .. }) {
            info!("H.264 解码：收到关键帧，恢复解码");
            self.state = State::Decoding;
        }
        debug!("H.264 解码：开始一帧，POC {}", pic.pic_order_cnt);
        Ok(Current {
            pic,
            pps: Rc::clone(pps),
            backend_pic,
            ref_list0,
            key,
            timestamp,
            start: self.slice_start,
        })
    }

    /// 一帧收尾：提交、输出、标记参考帧、放进 DPB。
    fn finish_picture(
        &mut self,
        cur: Current<B::Picture>,
        frames: &mut Vec<Decoded<B::Frame>>,
    ) -> Result<(), DecodeError> {
        let Current {
            mut pic,
            pps,
            backend_pic,
            timestamp,
            start,
            ..
        } = cur;
        self.retry_from = start;
        let frame = self
            .backend
            .submit_picture(backend_pic)
            .map_err(|e| self.backend_error(&e))?;
        // 输出：解完马上给调用方，不进任何队列
        frames.push(Decoded {
            frame: frame.clone(),
            timestamp,
            poc: pic.pic_order_cnt,
            idr: matches!(pic.is_idr, IsIdr::Yes { .. }),
            coded: (pic.coded_resolution.width, pic.coded_resolution.height),
            display: (pic.display_resolution.width, pic.display_resolution.height),
        });

        if pic.is_ref() {
            self.reference_pic_marking(&mut pic, &pps.sps)?;
            self.prev_ref = PrevRef {
                frame_num: pic.frame_num,
                has_mmco_5: pic.has_mmco_5,
                top_field_order_cnt: pic.top_field_order_cnt,
                pic_order_cnt_msb: pic.pic_order_cnt_msb,
                pic_order_cnt_lsb: pic.pic_order_cnt_lsb,
            };
        }
        self.prev_pic = PrevPic {
            frame_num: pic.frame_num,
            frame_num_offset: pic.frame_num_offset,
            has_mmco_5: pic.has_mmco_5,
        };
        // MMCO 5 之后 POC 重新计数（规范 8.2.1：tempPicOrderCnt），上一个输出的序号也跟着重算
        self.last_output_poc = Some(pic.pic_order_cnt);
        if pic.has_mmco_5 {
            self.dpb.clear();
        }

        // 只有参考帧要留在 DPB 里；非参考帧输出了就没用了
        if pic.is_ref() {
            // DPB 满了先把已经不用的清掉（C.4.5.3）；输出已经给过了，丢掉返回值
            drop(self.dpb.bump_as_needed(&pic));
            self.dpb
                .store_picture(pic.into_rc(), Some(frame))
                .map_err(|_| DecodeError::KeyframeNeeded(KeyframeReason::DpbOverflow))?;
        }
        Ok(())
    }

    /// 参考帧标记（规范 8.2.5）。
    fn reference_pic_marking(
        &mut self,
        pic: &mut PictureData,
        sps: &Sps,
    ) -> Result<(), DecodeError> {
        if matches!(pic.is_idr, IsIdr::Yes { .. }) {
            self.dpb.mark_all_as_unused_for_ref();
            if pic.ref_pic_marking.long_term_reference_flag {
                pic.set_reference(Reference::LongTerm, false);
                pic.long_term_frame_idx = 0;
                self.max_long_term_frame_idx = MaxLongTermFrameIdx::Idx(0);
            } else {
                pic.set_reference(Reference::ShortTerm, false);
                self.max_long_term_frame_idx = MaxLongTermFrameIdx::NoLongTermFrameIndices;
            }
            return Ok(());
        }
        if pic.ref_pic_marking.adaptive_ref_pic_marking_mode_flag {
            self.memory_management_ops(pic).map_err(|e| {
                DecodeError::KeyframeNeeded(KeyframeReason::MarkingFailed(e.to_string()))
            })
        } else {
            self.dpb.sliding_window_marking(pic, sps);
            Ok(())
        }
    }

    fn memory_management_ops(&mut self, pic: &mut PictureData) -> Result<(), MmcoError> {
        let markings = pic.ref_pic_marking.clone();
        for marking in &markings.inner {
            match marking.memory_management_control_operation {
                1 => self.dpb.mmco_op_1(pic, marking)?,
                2 => self.dpb.mmco_op_2(pic, marking)?,
                3 => self.dpb.mmco_op_3(pic, marking)?,
                4 => self.max_long_term_frame_idx = self.dpb.mmco_op_4(marking),
                5 => self.max_long_term_frame_idx = self.dpb.mmco_op_5(pic),
                6 => self.dpb.mmco_op_6(pic, marking),
                other => return Err(MmcoError::UnknownMmco(other)),
            }
        }
        Ok(())
    }

    /// 图像序号（POC），规范 8.2.1。逐行码流，类型 0 和 2（类型 1 在 [`check_supported`] 里已经拒绝）。
    ///
    /// 与 cros-codecs 不同：类型 0 里判断 `lsb` 回绕时，cros-codecs 的第一个条件用的是上一张参考帧的 lsb
    /// （`prev_ref_pic_info.pic_order_cnt_lsb`），规范（式 8-3）用的是处理完 MMCO 5 之后的 `prevPicOrderCntLsb`，
    /// 两者只在上一张参考帧带 MMCO 5 时不同；这里按规范。
    fn compute_pic_order_count(&mut self, pic: &mut PictureData, sps: &Sps) {
        let idr = matches!(pic.is_idr, IsIdr::Yes { .. });
        if pic.pic_order_cnt_type == 0 {
            let (prev_msb, prev_lsb) = if idr {
                (0, 0)
            } else if self.prev_ref.has_mmco_5 {
                (0, self.prev_ref.top_field_order_cnt)
            } else {
                (
                    self.prev_ref.pic_order_cnt_msb,
                    self.prev_ref.pic_order_cnt_lsb,
                )
            };
            let max_lsb: i32 = 1 << (u32::from(sps.log2_max_pic_order_cnt_lsb_minus4) + 4);
            let lsb = pic.pic_order_cnt_lsb;
            let msb = if lsb < prev_lsb && prev_lsb - lsb >= max_lsb / 2 {
                prev_msb.saturating_add(max_lsb)
            } else if lsb > prev_lsb && lsb - prev_lsb > max_lsb / 2 {
                prev_msb.saturating_sub(max_lsb)
            } else {
                prev_msb
            };
            pic.pic_order_cnt_msb = msb;
            pic.top_field_order_cnt = msb.saturating_add(lsb);
            pic.bottom_field_order_cnt = pic
                .top_field_order_cnt
                .saturating_add(pic.delta_pic_order_cnt_bottom);
        } else {
            // 类型 2：输出顺序就是解码顺序
            let prev_offset = if self.prev_pic.has_mmco_5 {
                0
            } else {
                self.prev_pic.frame_num_offset
            };
            pic.frame_num_offset = if idr {
                0
            } else if self.prev_pic.frame_num > pic.frame_num {
                prev_offset.saturating_add(sps.max_frame_num())
            } else {
                prev_offset
            };
            let poc = if idr {
                0
            } else {
                let n = to_i32(pic.frame_num_offset.saturating_add(pic.frame_num));
                let twice = n.saturating_mul(2);
                if pic.nal_ref_idc == 0 {
                    twice - 1
                } else {
                    twice
                }
            };
            pic.top_field_order_cnt = poc;
            pic.bottom_field_order_cnt = poc;
        }
        pic.pic_order_cnt = pic.top_field_order_cnt.min(pic.bottom_field_order_cnt);
    }
}

/// 解析器已经成功解出片头，PPS 一定在；这个错只是防御（分支不可能到达，单独成函数，测试里直接调）。
fn missing_pps(id: u8) -> DecodeError {
    DecodeError::KeyframeNeeded(KeyframeReason::MissingParameterSet(format!(
        "PPS {id} 没收到"
    )))
}

/// P slice 要有参考帧。
fn check_references(ref_list0_len: usize) -> Result<(), DecodeError> {
    if ref_list0_len == 0 {
        Err(DecodeError::KeyframeNeeded(
            KeyframeReason::MissingReference,
        ))
    } else {
        Ok(())
    }
}

/// 码流用了显卡硬解（DXVA 短格式、我们的 DPB 实现）不支持的特性就报错。
fn check_supported(sps: &Sps) -> Result<(), DecodeError> {
    let unsupported = |why: &str| Err(DecodeError::Unsupported(why.to_owned()));
    // DXVA 的 H.264 解码配置（VLD、无胶片颗粒）：Baseline、Main、Extended、High 的 8 位 4:2:0
    if !matches!(sps.profile_idc, 66 | 77 | 88 | 100) {
        return unsupported(&format!(
            "档次 profile_idc={}（只支持 Baseline、Main、Extended、High）",
            sps.profile_idc
        ));
    }
    if !sps.frame_mbs_only_flag {
        return unsupported("隔行（场图或 MBAFF）");
    }
    if sps.separate_colour_plane_flag || sps.chroma_format_idc != 1 {
        return unsupported("不是 4:2:0（4:0:0、4:2:2、4:4:4）");
    }
    if sps.bit_depth_luma_minus8 != 0 || sps.bit_depth_chroma_minus8 != 0 {
        return unsupported("位深大于 8");
    }
    if sps.pic_order_cnt_type == 1 {
        return unsupported("pic_order_cnt_type=1（我们见过的编码器都不用）");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
