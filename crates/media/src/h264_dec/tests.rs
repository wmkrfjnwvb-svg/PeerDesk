#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap
)]
//! H.264 解码状态机的测试。
//!
//! 后端是个假的（只记录收到了什么调用），所以测的是状态机本身：什么时候输出、什么时候要关键帧、
//! 参考表里放的是哪几帧、POC 怎么算。预期值的来源：
//! - 码流：真实的 x264 码流（`testdata/h264/`），和本文件里按 H.264 规范 7.3.2.1.1、7.3.2.2、7.3.3 语法
//!   逐比特手写的 SPS/PPS/片头（Main/High，不带 VUI；slice 数据是假的，状态机不读它）。
//! - 预期值：按规范 8.2.1（POC）、8.2.4（默认参考表）、8.2.5（参考帧标记）手算，注释里写了算法过程。
//!   不是被测代码自己算出来的。

use std::rc::Rc;

use super::*;
use crate::annexb;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------------------------
// 手写码流
// ---------------------------------------------------------------------------------------------

/// `frame_num` 固定 4 位（`log2_max_frame_num_minus4 = 0`），最大 16。
const FN_BITS: u32 = 4;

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

/// 序列和图像参数集的参数（默认：High、64×64、POC 类型 0、1 个参考帧、逐行 4:2:0、8 位、没有 VUI）。
#[derive(Clone)]
struct Cfg {
    profile: u8,
    poc_type: u32,
    /// `log2_max_pic_order_cnt_lsb_minus4`（`lsb` 位数是它加 4）。
    log2_poc_minus4: u32,
    max_refs: u32,
    gaps: bool,
    w_mbs: u32,
    h_mbs: u32,
    /// `frame_crop_bottom_offset`（4:2:0 逐行时每单位 2 行）；0 表示不裁剪。
    crop_bottom: u32,
    /// 带 VUI 的 `bitstream_restriction`，值是 `max_num_reorder_frames`。
    vui_reorder: Option<u32>,
    frame_mbs_only: bool,
    chroma_format: u32,
    bit_depth_minus8: u32,
    num_ref_default_minus1: u32,
    slice_groups_minus1: u32,
}

impl Default for Cfg {
    fn default() -> Self {
        Self {
            profile: 100,
            poc_type: 0,
            log2_poc_minus4: 2,
            max_refs: 1,
            gaps: false,
            w_mbs: 4,
            h_mbs: 4,
            crop_bottom: 0,
            vui_reorder: None,
            frame_mbs_only: true,
            chroma_format: 1,
            bit_depth_minus8: 0,
            num_ref_default_minus1: 0,
            slice_groups_minus1: 0,
        }
    }
}

/// SPS（规范 7.3.2.1.1）。
fn sps(c: &Cfg) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.u(u32::from(c.profile), 8);
    w.u(0, 8); // constraint_set 标志和保留位
    w.u(40, 8); // level 4.0
    w.ue(0); // seq_parameter_set_id
    if matches!(c.profile, 100 | 110 | 122 | 244) {
        w.ue(c.chroma_format);
        if c.chroma_format == 3 {
            w.u(0, 1); // separate_colour_plane_flag
        }
        w.ue(c.bit_depth_minus8);
        w.ue(c.bit_depth_minus8);
        w.u(0, 1); // qpprime_y_zero_transform_bypass_flag
        w.u(0, 1); // seq_scaling_matrix_present_flag
    }
    w.ue(0); // log2_max_frame_num_minus4
    w.ue(c.poc_type);
    match c.poc_type {
        0 => w.ue(c.log2_poc_minus4),
        1 => {
            w.u(0, 1); // delta_pic_order_always_zero_flag
            w.se(0); // offset_for_non_ref_pic
            w.se(0); // offset_for_top_to_bottom_field
            w.ue(0); // num_ref_frames_in_pic_order_cnt_cycle
        }
        _ => {}
    }
    w.ue(c.max_refs);
    w.u(u32::from(c.gaps), 1);
    w.ue(c.w_mbs - 1);
    let map_units = if c.frame_mbs_only {
        c.h_mbs
    } else {
        c.h_mbs / 2
    };
    w.ue(map_units - 1);
    w.u(u32::from(c.frame_mbs_only), 1);
    if !c.frame_mbs_only {
        w.u(0, 1); // mb_adaptive_frame_field_flag
    }
    w.u(1, 1); // direct_8x8_inference_flag
    if c.crop_bottom > 0 {
        w.u(1, 1);
        w.ue(0);
        w.ue(0);
        w.ue(0);
        w.ue(c.crop_bottom);
    } else {
        w.u(0, 1);
    }
    match c.vui_reorder {
        None => w.u(0, 1), // vui_parameters_present_flag
        Some(reorder) => {
            w.u(1, 1);
            // 规范 E.1.1：aspect_ratio、overscan、video_signal_type、chroma_loc、timing、nal_hrd、vcl_hrd、
            // （没有 hrd 就没有 low_delay_hrd_flag）、pic_struct_present，然后是 bitstream_restriction_flag
            for _ in 0..7 {
                w.u(0, 1);
            }
            w.u(0, 1); // pic_struct_present_flag
            w.u(1, 1); // bitstream_restriction_flag
            w.u(1, 1); // motion_vectors_over_pic_boundaries_flag
            w.ue(0); // max_bytes_per_pic_denom
            w.ue(0); // max_bits_per_mb_denom
            w.ue(16); // log2_max_mv_length_horizontal
            w.ue(16); // log2_max_mv_length_vertical
            w.ue(reorder); // max_num_reorder_frames
            w.ue(reorder.max(c.max_refs)); // max_dec_frame_buffering
        }
    }
    w.into_nal(0x67)
}

/// PPS（规范 7.3.2.2）。
fn pps(c: &Cfg) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.ue(0); // pic_parameter_set_id
    w.ue(0); // seq_parameter_set_id
    w.u(0, 1); // entropy_coding_mode_flag（CAVLC）
    w.u(0, 1); // bottom_field_pic_order_in_frame_present_flag
    w.ue(c.slice_groups_minus1);
    if c.slice_groups_minus1 > 0 {
        w.ue(0); // slice_group_map_type 0
        for _ in 0..=c.slice_groups_minus1 {
            w.ue(0); // run_length_minus1
        }
    }
    w.ue(c.num_ref_default_minus1);
    w.ue(0);
    w.u(0, 1); // weighted_pred_flag
    w.u(0, 2); // weighted_bipred_idc
    w.se(0);
    w.se(0);
    w.se(0);
    w.u(0, 1); // deblocking_filter_control_present_flag
    w.u(0, 1); // constrained_intra_pred_flag
    w.u(0, 1); // redundant_pic_cnt_present_flag
    w.into_nal(0x68)
}

/// 一个 slice 的参数。
#[derive(Clone)]
struct Sl {
    idr: bool,
    ref_idc: u8,
    /// `slice_type`：0 P、1 B、2 I、3 SP。
    kind: u32,
    frame_num: u32,
    poc_lsb: u32,
    first_mb: u32,
    /// `Some`：自适应标记，每项是（操作号，参数）；`None`：滑动窗口。
    mmco: Option<Vec<(u32, Vec<u32>)>>,
    long_term_ref: bool,
}

fn idr() -> Sl {
    Sl {
        idr: true,
        ref_idc: 3,
        kind: 2,
        frame_num: 0,
        poc_lsb: 0,
        first_mb: 0,
        mmco: None,
        long_term_ref: false,
    }
}

fn p(frame_num: u32, poc_lsb: u32) -> Sl {
    Sl {
        idr: false,
        ref_idc: 2,
        kind: 0,
        frame_num,
        poc_lsb,
        first_mb: 0,
        mmco: None,
        long_term_ref: false,
    }
}

/// 一个 slice 的片头（规范 7.3.3）加几个假的 slice 数据字节。
fn slice(c: &Cfg, s: &Sl) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.ue(s.first_mb);
    w.ue(s.kind);
    w.ue(0); // pic_parameter_set_id
    w.u(s.frame_num, FN_BITS);
    if !c.frame_mbs_only {
        w.u(0, 1); // field_pic_flag
    }
    if s.idr {
        w.ue(0); // idr_pic_id
    }
    if c.poc_type == 0 {
        w.u(s.poc_lsb, c.log2_poc_minus4 + 4);
    }
    if s.kind == 1 {
        w.u(1, 1); // direct_spatial_mv_pred_flag
    }
    if matches!(s.kind, 0 | 1 | 3) {
        w.u(0, 1); // num_ref_idx_active_override_flag
        w.u(0, 1); // ref_pic_list_modification_flag_l0
        if s.kind == 1 {
            w.u(0, 1); // ref_pic_list_modification_flag_l1
        }
    }
    if s.ref_idc != 0 {
        if s.idr {
            w.u(0, 1); // no_output_of_prior_pics_flag
            w.u(u32::from(s.long_term_ref), 1);
        } else if let Some(ops) = &s.mmco {
            w.u(1, 1); // adaptive_ref_pic_marking_mode_flag
            for (op, args) in ops {
                w.ue(*op);
                for a in args {
                    w.ue(*a);
                }
            }
            w.ue(0);
        } else {
            w.u(0, 1);
        }
    }
    w.se(0); // slice_qp_delta
    if s.kind == 3 {
        w.u(0, 1); // sp_for_switch_flag
        w.se(0); // slice_qs_delta
    }
    w.u(0xA5, 8); // 假的 slice 数据
    let header = (s.ref_idc << 5) | if s.idr { 5 } else { 1 };
    w.into_nal(header)
}

/// 把几个 NAL 接成 Annex B（每个前面加四字节起始码）。
fn annex(nals: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for n in nals {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(n);
    }
    out
}

/// 一帧：只有一个 slice。
fn frame(c: &Cfg, s: &Sl) -> Vec<u8> {
    annex(&[&slice(c, s)])
}

/// 带 SPS 和 PPS 的 IDR 帧。
fn idr_frame(c: &Cfg) -> Vec<u8> {
    annex(&[&sps(c), &pps(c), &slice(c, &idr())])
}

// ---------------------------------------------------------------------------------------------
// 假后端
// ---------------------------------------------------------------------------------------------

struct FakePic {
    id: u32,
    _guard: Rc<()>,
}

#[derive(Debug, PartialEq, Eq)]
struct SliceRec {
    nal: Vec<u8>,
    first_mb: u32,
    /// 参考表 0 里的帧（后端的帧编号）。
    refs: Vec<u32>,
}

#[derive(Default)]
struct Fake {
    next_id: u32,
    guard: Rc<()>,
    sequences: Vec<(u32, u32)>,
    /// 每一帧开始时的（POC，是不是 IDR，DPB 里的条数）。
    started: Vec<(i32, bool, usize)>,
    slices: Vec<SliceRec>,
    submitted: u32,
    no_surface: u32,
    /// 先成功这么多次再开始缺缓冲。
    no_surface_skip: u32,
    fail_sequence: bool,
    fail_start: bool,
    fail_slice: bool,
    fail_submit: bool,
    /// 提交时先这么多次只是这一帧没解成（`Transient`）。
    transient_submit: u32,
}

impl Fake {
    /// 还在手里没交出去也没放弃的图像数（泄漏检查）。
    fn outstanding(&self) -> usize {
        Rc::strong_count(&self.guard) - 1
    }
}

impl H264Backend for Fake {
    type Frame = u32;
    type Picture = FakePic;

    fn new_sequence(&mut self, sps: &Sps) -> Result<(), BackendError> {
        if self.fail_sequence {
            return Err(BackendError::Failed("会话创建失败".to_owned()));
        }
        self.sequences.push((sps.width(), sps.height()));
        Ok(())
    }

    fn new_picture(&mut self, _timestamp: u64) -> Result<FakePic, BackendError> {
        if self.no_surface_skip > 0 {
            self.no_surface_skip -= 1;
        } else if self.no_surface > 0 {
            self.no_surface -= 1;
            return Err(BackendError::NoSurface);
        }
        Ok(FakePic {
            id: self.next_id,
            _guard: Rc::clone(&self.guard),
        })
    }

    fn start_picture(
        &mut self,
        _picture: &mut FakePic,
        pic: &PictureData,
        _sps: &Sps,
        _pps: &Pps,
        dpb: &Dpb<u32>,
        _hdr: &SliceHeader,
    ) -> Result<(), BackendError> {
        if self.fail_start {
            return Err(BackendError::Failed("开始失败".to_owned()));
        }
        self.started.push((
            pic.pic_order_cnt,
            matches!(pic.is_idr, IsIdr::Yes { .. }),
            dpb.len(),
        ));
        Ok(())
    }

    fn decode_slice(
        &mut self,
        _picture: &mut FakePic,
        nal: &[u8],
        hdr: &SliceHeader,
        _sps: &Sps,
        _pps: &Pps,
        ref_pic_list0: &[&DpbEntry<u32>],
    ) -> Result<(), BackendError> {
        if self.fail_slice {
            return Err(BackendError::Failed("slice 失败".to_owned()));
        }
        self.slices.push(SliceRec {
            nal: nal.to_vec(),
            first_mb: hdr.first_mb_in_slice,
            refs: ref_pic_list0.iter().map(|e| e.reference.unwrap()).collect(),
        });
        Ok(())
    }

    fn submit_picture(&mut self, picture: FakePic) -> Result<u32, BackendError> {
        if self.fail_submit {
            return Err(BackendError::Failed("提交失败".to_owned()));
        }
        if self.transient_submit > 0 {
            self.transient_submit -= 1;
            return Err(BackendError::Transient("显卡忙超时".to_owned()));
        }
        self.submitted += 1;
        self.next_id = picture.id + 1;
        Ok(picture.id)
    }
    // abandon_picture 用 trait 的默认实现（只丢掉），记数靠 `Drop` 之后 `outstanding` 回到 0。
}

type Dec = H264Decoder<Fake>;

fn new_dec() -> Dec {
    H264Decoder::new(Fake::default())
}

/// 解一帧；每次都检查图像没有泄漏。
fn go(d: &mut Dec, ts: u64, data: &[u8]) -> Outcome<u32> {
    let out = d.decode(ts, data);
    assert_eq!(d.backend().outstanding(), 0, "图像泄漏");
    out
}

/// 解一帧，要求成功，返回输出的 POC 列表。
fn ok_pocs(d: &mut Dec, ts: u64, data: &[u8]) -> Vec<i32> {
    let out = go(d, ts, data);
    assert_eq!(out.error, None);
    out.frames.iter().map(|f| f.poc).collect()
}

fn keyframe_reason(out: &Outcome<u32>) -> KeyframeReason {
    match out.error.clone() {
        Some(DecodeError::KeyframeNeeded(r)) => r,
        other => panic!("应当要关键帧，实际是 {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------------
// 解完马上输出
// ---------------------------------------------------------------------------------------------

/// 没有 VUI 的 High 码流（只有 I 和 P）：每次调用返回的就是这一帧，不攒。
#[test]
fn high_profile_without_vui_outputs_on_the_same_call() {
    let c = Cfg {
        max_refs: 4,
        ..Cfg::default()
    };
    let mut d = new_dec();
    // POC 类型 0，lsb 每帧加 2（规范：帧的 POC 间隔为 2）
    let out = go(&mut d, 1000, &idr_frame(&c));
    assert_eq!(out.error, None);
    assert_eq!(out.frames.len(), 1);
    let f = &out.frames[0];
    assert_eq!((f.timestamp, f.poc, f.idr), (1000, 0, true));
    assert_eq!((f.coded, f.display), ((64, 64), (64, 64)));
    for n in 1..=8u32 {
        let out = go(&mut d, 1000 + u64::from(n), &frame(&c, &p(n % 16, 2 * n)));
        assert_eq!(out.error, None, "第 {n} 帧");
        assert_eq!(out.frames.len(), 1, "第 {n} 帧应当马上输出");
        let f = &out.frames[0];
        assert_eq!(f.poc, i32::try_from(2 * n).unwrap());
        assert_eq!(f.timestamp, 1000 + u64::from(n));
        assert!(!f.idr);
        // 输出的帧是刚解完的这一帧（后端的帧编号按提交顺序）
        assert_eq!(f.frame, n);
    }
    assert_eq!(d.backend().submitted, 9);
    assert!(!d.awaiting_keyframe() && !d.failed());
}

/// Main 档次（不带 VUI）同样不攒帧；Baseline 加 POC 类型 2 也一样。
#[test]
fn main_and_baseline_output_immediately() {
    for (profile, poc_type) in [(77u8, 0u32), (66, 2), (88, 2), (100, 2)] {
        let c = Cfg {
            profile,
            poc_type,
            ..Cfg::default()
        };
        let mut d = new_dec();
        assert_eq!(
            ok_pocs(&mut d, 0, &idr_frame(&c)),
            vec![0],
            "profile {profile}"
        );
        for n in 1..=3u32 {
            let pocs = ok_pocs(&mut d, 0, &frame(&c, &p(n, 2 * n)));
            assert_eq!(
                pocs,
                vec![2 * i32::try_from(n).unwrap()],
                "profile {profile} 第 {n} 帧"
            );
        }
    }
}

/// VUI 里写了 `max_num_reorder_frames = 2`（P 帧码流）：我们不攒帧去凑，照样马上输出；
/// `reorder_frames` 读到的是 VUI 的值，没有 VUI 时是 0。
#[test]
fn vui_reorder_value_is_read_but_never_buffers() {
    let with_vui = Cfg {
        vui_reorder: Some(2),
        max_refs: 2,
        ..Cfg::default()
    };
    let without = Cfg::default();
    let parse = |c: &Cfg| {
        let data = annex(&[&sps(c)]);
        let n = Nalu::next(&mut Cursor::new(&data[..])).unwrap();
        let mut parser = Parser::default();
        parser.parse_sps(&n).unwrap().clone()
    };
    assert_eq!(reorder_frames(&parse(&with_vui)), 2);
    assert_eq!(reorder_frames(&parse(&without)), 0);
    // VUI 存在但没有 bitstream_restriction 的情况在下面的 POC 类型 2 测试里（SPS 的 VUI 标志为 0）

    let mut d = new_dec();
    assert_eq!(ok_pocs(&mut d, 0, &idr_frame(&with_vui)), vec![0]);
    assert_eq!(ok_pocs(&mut d, 0, &frame(&with_vui, &p(1, 2))), vec![2]);
    assert_eq!(ok_pocs(&mut d, 0, &frame(&with_vui, &p(2, 4))), vec![4]);
}

/// 真实 x264 码流（Constrained Baseline，没有 VUI）：I、P、P 每次调用都立刻出一帧。
#[test]
fn real_baseline_stream_outputs_every_call() {
    let frames = split_frames(include_bytes!("../../testdata/h264/64x64-I-P-B-P.h264"));
    assert_eq!(frames.len(), 3);
    let mut d = new_dec();
    let mut last = i32::MIN;
    for (i, f) in frames.iter().enumerate() {
        let out = go(&mut d, i as u64, f);
        assert_eq!(out.error, None, "第 {i} 帧");
        assert_eq!(out.frames.len(), 1, "第 {i} 帧");
        assert_eq!(out.frames[0].idr, i == 0);
        assert!(out.frames[0].poc > last, "输出序号要增大");
        assert_eq!(out.frames[0].coded, (64, 64));
        last = out.frames[0].poc;
    }
    assert_eq!(d.backend().sequences, vec![(64, 64)]);
}

/// 真实 x264 High 码流有 B 帧：I、P 照常输出，B 帧报“编码器配置错了”，不攒帧；之后一直是同一个错误，
/// 直到 `reset`。
#[test]
fn real_stream_with_b_frame_is_rejected_with_reason() {
    let frames = split_frames(include_bytes!(
        "../../testdata/h264/64x64-I-P-B-P-high.h264"
    ));
    assert_eq!(frames.len(), 3);
    let mut d = new_dec();
    for f in &frames[..2] {
        let out = go(&mut d, 0, f);
        assert_eq!((out.error, out.frames.len()), (None, 1));
    }
    let out = go(&mut d, 0, &frames[2]);
    assert!(out.frames.is_empty(), "B 帧不输出，也不攒");
    let err = out.error.unwrap();
    assert_eq!(err, DecodeError::UnexpectedBSlice);
    assert_eq!(err.action(), Action::FallBack);
    assert!(err.to_string().contains("编码器配置错了"));
    assert!(d.failed());
    // 之后不再接受输入，每次都是同一个错误；没有图像泄漏
    let again = go(&mut d, 0, &frames[0]);
    assert_eq!(again.error, Some(DecodeError::UnexpectedBSlice));
    assert!(again.frames.is_empty());
    // reset 之后从关键帧重新开始
    d.reset();
    assert!(d.awaiting_keyframe());
    let out = go(&mut d, 0, &frames[0]);
    assert_eq!((out.error, out.frames.len()), (None, 1));
}

/// 手写的 B slice 也一样（不在 x264 的流里时也要拒绝）。
#[test]
fn hand_made_b_slice_is_rejected() {
    let c = Cfg::default();
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    let b = Sl {
        kind: 1,
        ref_idc: 0,
        ..p(1, 2)
    };
    let out = go(&mut d, 0, &frame(&c, &b));
    assert_eq!(out.error, Some(DecodeError::UnexpectedBSlice));
    assert!(out.frames.is_empty());
}

/// POC 倒退（输出顺序和解码顺序不一致）：不攒帧，报要重排。
#[test]
fn poc_going_backwards_is_reorder_needed() {
    let c = Cfg {
        max_refs: 2,
        ..Cfg::default()
    };
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    assert_eq!(ok_pocs(&mut d, 0, &frame(&c, &p(1, 8))), vec![8]);
    let out = go(&mut d, 0, &frame(&c, &p(2, 4)));
    let err = out.error.unwrap();
    assert_eq!(
        err,
        DecodeError::ReorderNeeded {
            poc: 4,
            previous: 8
        }
    );
    assert_eq!(err.action(), Action::FallBack);
    assert!(out.frames.is_empty());
    assert!(d.failed());
    // 相同的 POC 也不行（两帧同一个序号，输出顺序没法定）
    d.reset();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    let out = go(&mut d, 0, &frame(&c, &p(1, 0)));
    assert!(matches!(out.error, Some(DecodeError::ReorderNeeded { .. })));
}

// ---------------------------------------------------------------------------------------------
// POC
// ---------------------------------------------------------------------------------------------

/// 类型 0：`lsb` 用 4 位（最大 16），序列 0、6、12、2。
/// 规范 8.2.1.1：第 4 帧 lsb=2 小于上一张参考帧的 12，差 10 ≥ 16/2，所以 msb 加 16，POC = 16 + 2 = 18。
#[test]
fn poc_type0_lsb_wraps_into_msb() {
    let c = Cfg {
        log2_poc_minus4: 0,
        max_refs: 2,
        ..Cfg::default()
    };
    let mut d = new_dec();
    let mut pocs = ok_pocs(&mut d, 0, &idr_frame(&c));
    pocs.extend(ok_pocs(&mut d, 0, &frame(&c, &p(1, 6))));
    pocs.extend(ok_pocs(&mut d, 0, &frame(&c, &p(2, 12))));
    pocs.extend(ok_pocs(&mut d, 0, &frame(&c, &p(3, 2))));
    assert_eq!(pocs, vec![0, 6, 12, 18]);
}

/// 类型 2：`frame_num` 4 位，17 帧。POC = 2 × (FrameNumOffset + frame_num)；
/// 第 17 帧 frame_num 回到 0，FrameNumOffset = 16，POC = 32。
#[test]
fn poc_type2_follows_frame_num_and_wraps() {
    let c = Cfg {
        profile: 77,
        poc_type: 2,
        ..Cfg::default()
    };
    let mut d = new_dec();
    let mut pocs = ok_pocs(&mut d, 0, &idr_frame(&c));
    for n in 1..=16u32 {
        pocs.extend(ok_pocs(&mut d, 0, &frame(&c, &p(n % 16, 0))));
    }
    let want: Vec<i32> = (0..=16).map(|n| 2 * n).collect();
    assert_eq!(pocs, want);
}

/// 类型 2 里的非参考帧：POC = 2 × n − 1；它不推进 `frame_num`，下一张参考帧用同一个 `frame_num`。
/// IDR（0）、参考 fn1（2）、非参考 fn2（3）、参考 fn2（4）。
#[test]
fn poc_type2_non_reference_frames() {
    let c = Cfg {
        profile: 77,
        poc_type: 2,
        ..Cfg::default()
    };
    let mut d = new_dec();
    let mut pocs = ok_pocs(&mut d, 0, &idr_frame(&c));
    pocs.extend(ok_pocs(&mut d, 0, &frame(&c, &p(1, 0))));
    let non_ref = Sl {
        ref_idc: 0,
        ..p(2, 0)
    };
    pocs.extend(ok_pocs(&mut d, 0, &frame(&c, &non_ref)));
    pocs.extend(ok_pocs(&mut d, 0, &frame(&c, &p(2, 0))));
    assert_eq!(pocs, vec![0, 2, 3, 4]);
    // 非参考帧没有进 DPB：最后一帧开始时 DPB 里只有 IDR 和 fn1（max_refs = 1，滑动窗口之后只剩 fn1）
    assert_eq!(d.backend().started.last().unwrap().2, 1);
}

// ---------------------------------------------------------------------------------------------
// 参考表、DPB 和参考帧标记
// ---------------------------------------------------------------------------------------------

fn refs_of_slices(d: &Dec) -> Vec<Vec<u32>> {
    d.backend().slices.iter().map(|s| s.refs.clone()).collect()
}

/// 滑动窗口：最多 2 个参考帧，每个 slice 激活 4 个参考（PPS 里写的），表里只会有 DPB 里有的。
/// 后端帧编号 = 提交顺序。P1：[0]；P2：[1, 0]；P3：IDR 被挤出，[2, 1]；P4：[3, 2]。
#[test]
fn sliding_window_keeps_the_most_recent_references() {
    let c = Cfg {
        max_refs: 2,
        num_ref_default_minus1: 3,
        ..Cfg::default()
    };
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    for n in 1..=4u32 {
        ok_pocs(&mut d, 0, &frame(&c, &p(n, 2 * n)));
    }
    assert_eq!(
        refs_of_slices(&d),
        vec![vec![], vec![0], vec![1, 0], vec![2, 1], vec![3, 2]]
    );
    assert_eq!(d.dpb_size(), 2);
    // DPB 里的条数不超过它的大小
    assert!(d.backend().started.iter().all(|s| s.2 <= 2));
}

/// MMCO 1：第 2 帧（fn1）删掉前一张（差值 0 → picNumX = 1 − 1 = 0，就是 IDR）。
/// 第 3 帧的参考表里只有 fn1 一张；不删的话是 [1, 0]。
#[test]
fn mmco1_removes_a_short_term_reference() {
    let c = Cfg {
        max_refs: 4,
        num_ref_default_minus1: 3,
        ..Cfg::default()
    };
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    let s1 = Sl {
        mmco: Some(vec![(1, vec![0])]),
        ..p(1, 2)
    };
    ok_pocs(&mut d, 0, &frame(&c, &s1));
    ok_pocs(&mut d, 0, &frame(&c, &p(2, 4)));
    assert_eq!(refs_of_slices(&d), vec![vec![], vec![0], vec![1]]);
}

/// MMCO 4 + 6：fn1 先把最大长期索引设为 0（plus1 = 1），再把自己标成长期索引 0。
/// 第 3 帧（fn2）的参考表：短期按 picNum 降序 [IDR(0)]，后面接长期 [fn1(1)] → [0, 1]。
/// MMCO 3：fn2 把 fn1 之前的……这里用 fn2 的 MMCO 2 删掉长期那张（long_term_pic_num = 0），
/// 第 4 帧（fn3）的参考表：短期降序 [fn2(2), IDR(0)]，没有长期 → [2, 0]。
#[test]
fn mmco_long_term_operations() {
    let c = Cfg {
        max_refs: 4,
        num_ref_default_minus1: 3,
        ..Cfg::default()
    };
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    let s1 = Sl {
        mmco: Some(vec![(4, vec![1]), (6, vec![0])]),
        ..p(1, 2)
    };
    ok_pocs(&mut d, 0, &frame(&c, &s1));
    let s2 = Sl {
        mmco: Some(vec![(2, vec![0])]),
        ..p(2, 4)
    };
    ok_pocs(&mut d, 0, &frame(&c, &s2));
    ok_pocs(&mut d, 0, &frame(&c, &p(3, 6)));
    assert_eq!(
        refs_of_slices(&d),
        vec![vec![], vec![0], vec![0, 1], vec![2, 0]]
    );
}

/// MMCO 3：把短期的前一张转成长期。fn1 先设长期索引上限，fn2 里 MMCO 3（差值 0 → picNumX = 2 − 1 = 1，
/// 就是 fn1）转成长期索引 0。第 4 帧（fn3）：短期 [fn2(2), IDR(0)]，长期 [fn1(1)] → [2, 0, 1]。
#[test]
fn mmco3_converts_short_term_to_long_term() {
    let c = Cfg {
        max_refs: 4,
        num_ref_default_minus1: 3,
        ..Cfg::default()
    };
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    ok_pocs(&mut d, 0, &frame(&c, &p(1, 2)));
    let s2 = Sl {
        mmco: Some(vec![(4, vec![1]), (3, vec![0, 0])]),
        ..p(2, 4)
    };
    ok_pocs(&mut d, 0, &frame(&c, &s2));
    ok_pocs(&mut d, 0, &frame(&c, &p(3, 6)));
    assert_eq!(refs_of_slices(&d).last().unwrap(), &vec![2, 0, 1]);
}

/// IDR 带 long_term_reference_flag：IDR 是长期参考，第 2 帧照样能引用它。
#[test]
fn idr_long_term_reference_flag() {
    // 参考帧数 2：长期的 IDR 占一个，滑动窗口只能挤短期的，所以只有 1 个参考帧时下一张 P 放不下（规范要求
    // 编码器这时用 MMCO），2 个才行
    let c = Cfg {
        max_refs: 2,
        ..Cfg::default()
    };
    let mut d = new_dec();
    let data = annex(&[
        &sps(&c),
        &pps(&c),
        &slice(
            &c,
            &Sl {
                long_term_ref: true,
                ..idr()
            },
        ),
    ]);
    ok_pocs(&mut d, 0, &data);
    ok_pocs(&mut d, 0, &frame(&c, &p(1, 2)));
    assert_eq!(refs_of_slices(&d).last().unwrap(), &vec![0]);
}

/// MMCO 5：第 3 帧（fn2，POC 4）带 MMCO 5：DPB 里的参考全部作废，它自己的 `frame_num` 当作 0、POC 减去 4。
/// 下一帧 fn1、lsb 2：参考表只有它（后端帧 2）；POC：上一张参考帧带 MMCO 5，
/// 所以 prevPicOrderCntMsb = 0、prevPicOrderCntLsb = 它的 TopFieldOrderCnt（0），lsb 2 → POC 2，
/// 比 MMCO 5 那张重新计数后的 0 大，不算倒退。
#[test]
fn mmco5_resets_references_frame_num_and_poc() {
    let c = Cfg {
        max_refs: 4,
        num_ref_default_minus1: 3,
        ..Cfg::default()
    };
    let mut d = new_dec();
    let mut pocs = ok_pocs(&mut d, 0, &idr_frame(&c));
    pocs.extend(ok_pocs(&mut d, 0, &frame(&c, &p(1, 2))));
    let s2 = Sl {
        mmco: Some(vec![(5, vec![])]),
        ..p(2, 4)
    };
    pocs.extend(ok_pocs(&mut d, 0, &frame(&c, &s2)));
    pocs.extend(ok_pocs(&mut d, 0, &frame(&c, &p(1, 2))));
    // 输出的 POC 是解码时的（MMCO 5 那帧输出时还是 4，之后才重新计数）
    assert_eq!(pocs, vec![0, 2, 4, 2]);
    assert_eq!(refs_of_slices(&d).last().unwrap(), &vec![2]);
}

/// MMCO 指向不存在的帧：这一帧已经输出了，错误是“要关键帧”（标记失败），参考帧丢掉。
#[test]
fn bad_mmco_asks_for_a_keyframe_after_outputting_the_frame() {
    let c = Cfg {
        max_refs: 4,
        ..Cfg::default()
    };
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    let bad = Sl {
        mmco: Some(vec![(1, vec![9])]),
        ..p(1, 2)
    };
    let out = go(&mut d, 0, &frame(&c, &bad));
    assert_eq!(out.frames.len(), 1, "已经解完的这一帧不丢");
    assert!(matches!(
        keyframe_reason(&out),
        KeyframeReason::MarkingFailed(_)
    ));
    assert!(d.awaiting_keyframe());
}

/// 自适应标记什么都不删，DPB（大小 = 参考帧数 1）放不下第二张：明确报错并要关键帧。
#[test]
fn dpb_overflow_asks_for_a_keyframe() {
    let c = Cfg::default();
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    let s = Sl {
        mmco: Some(vec![]),
        ..p(1, 2)
    };
    let out = go(&mut d, 0, &frame(&c, &s));
    assert_eq!(out.frames.len(), 1);
    assert_eq!(keyframe_reason(&out), KeyframeReason::DpbOverflow);
    assert!(d.awaiting_keyframe());
}

/// 防御用的错误函数：说得出原因。
#[test]
fn missing_pps_names_the_id() {
    let err = missing_pps(3);
    assert!(matches!(
        err,
        DecodeError::KeyframeNeeded(KeyframeReason::MissingParameterSet(ref why)) if why.contains('3')
    ));
}

/// 只有参数集、没有 slice：没有输出，也不是错误（下一次调用带 slice 就行）。
#[test]
fn parameter_sets_alone_are_fine() {
    let c = Cfg::default();
    let mut d = new_dec();
    let out = go(&mut d, 0, &annex(&[&sps(&c), &pps(&c)]));
    assert_eq!((out.error, out.frames.len()), (None, 0));
    assert!(d.awaiting_keyframe());
    assert_eq!(ok_pocs(&mut d, 0, &frame(&c, &idr())), vec![0]);
}

/// IDR 的 lsb 不是 0（14，最大 16）：prevPicOrderCntMsb = 0、prevLsb = 0，14 − 0 > 8，msb = −16，POC = −2（规范 8.2.1.1）。
/// 下一帧 lsb 0：0 < 14 且差 14 ≥ 8，msb 回到 0，POC = 0。
#[test]
fn idr_with_nonzero_lsb_has_negative_poc() {
    let c = Cfg {
        log2_poc_minus4: 0,
        ..Cfg::default()
    };
    let mut d = new_dec();
    let first = annex(&[
        &sps(&c),
        &pps(&c),
        &slice(
            &c,
            &Sl {
                poc_lsb: 14,
                ..idr()
            },
        ),
    ]);
    let mut pocs = ok_pocs(&mut d, 0, &first);
    pocs.extend(ok_pocs(&mut d, 0, &frame(&c, &p(1, 0))));
    assert_eq!(pocs, vec![-2, 0]);
}

/// 类型 2 加 MMCO 5：MMCO 5 那张当作 `frame_num` 0、FrameNumOffset 0（规范 8.2.1.3），
/// 下一帧 fn1 → POC 2，仍然比 MMCO 5 那张重新计数后的 0 大。输出的 POC：0、2、4（解码时的值）、2。
#[test]
fn poc_type2_after_mmco5() {
    let c = Cfg {
        profile: 77,
        poc_type: 2,
        max_refs: 4,
        ..Cfg::default()
    };
    let mut d = new_dec();
    let mut pocs = ok_pocs(&mut d, 0, &idr_frame(&c));
    pocs.extend(ok_pocs(&mut d, 0, &frame(&c, &p(1, 0))));
    let s2 = Sl {
        mmco: Some(vec![(5, vec![])]),
        ..p(2, 0)
    };
    pocs.extend(ok_pocs(&mut d, 0, &frame(&c, &s2)));
    pocs.extend(ok_pocs(&mut d, 0, &frame(&c, &p(1, 0))));
    assert_eq!(pocs, vec![0, 2, 4, 2]);
}

/// 不认识的 MMCO 操作号（7）：解析器要么拒绝（码流坏了，要关键帧），要么我们拒绝（标记失败）；
/// 无论哪种都要关键帧，不会悄悄当没有。
#[test]
fn unknown_mmco_op_is_an_error() {
    let c = Cfg {
        max_refs: 4,
        ..Cfg::default()
    };
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    let s = Sl {
        mmco: Some(vec![(7, vec![])]),
        ..p(1, 2)
    };
    let out = go(&mut d, 0, &frame(&c, &s));
    assert!(matches!(
        keyframe_reason(&out),
        KeyframeReason::BadBitstream(_) | KeyframeReason::MarkingFailed(_)
    ));
}

/// P slice 没有参考帧（参考表为空）。
#[test]
fn empty_reference_list_is_missing_reference() {
    let err = check_references(0).unwrap_err();
    assert_eq!(
        err,
        DecodeError::KeyframeNeeded(KeyframeReason::MissingReference)
    );
    assert!(check_references(1).is_ok());
}

// ---------------------------------------------------------------------------------------------
// 等关键帧、丢帧、恢复
// ---------------------------------------------------------------------------------------------

/// 一开始收到的不是 IDR：丢掉并请求关键帧（第一次马上请求）；之后每丢一帧返回 `Wait`（已经请求过，不重复），
/// 每过 `KEYFRAME_REREQUEST_PERIOD` 再请求一次；一直等下去，不报失败，不换解码器；IDR 一到就恢复。
#[test]
fn waiting_for_a_keyframe_rerequests_but_never_gives_up() {
    let c = Cfg::default();
    let mut d = new_dec();
    let t0 = Instant::now();
    assert!(d.awaiting_keyframe());
    let first = d.decode_at(t0, 0, &frame(&c, &p(1, 2)));
    assert_eq!(keyframe_reason(&first), KeyframeReason::NoKeyframeYet);
    assert_eq!(first.error.unwrap().action(), Action::RequestKeyframe);
    // 周期之内：只是丢掉，叫上层等着
    for n in 2..=50u32 {
        let at = t0 + Duration::from_millis(u64::from(n) * 30);
        let out = d.decode_at(at, 0, &frame(&c, &p(n % 16, 2 * (n % 8))));
        let err = out.error.unwrap();
        assert_eq!(err, DecodeError::WaitingForKeyframe { dropped: n });
        assert_eq!(err.action(), Action::Wait);
        assert!(out.frames.is_empty());
    }
    // 过了一个周期：再请求一次，而且只请求这一次
    let at = t0 + KEYFRAME_REREQUEST_PERIOD;
    let out = d.decode_at(at, 0, &frame(&c, &p(1, 2)));
    assert_eq!(keyframe_reason(&out), KeyframeReason::NoKeyframeYet);
    let out = d.decode_at(at + Duration::from_millis(33), 0, &frame(&c, &p(2, 4)));
    assert!(matches!(
        out.error,
        Some(DecodeError::WaitingForKeyframe { .. })
    ));
    // 再等 60 秒（每 0.5 秒一帧）：每个周期恰好一次请求，一直不失败
    let mut requests = 0;
    for k in 1..=120u64 {
        let out = d.decode_at(at + Duration::from_millis(500 * k), 0, &frame(&c, &p(1, 2)));
        if out.error.unwrap().action() == Action::RequestKeyframe {
            requests += 1;
        }
    }
    assert_eq!(requests, 30, "60 秒、每 2 秒一次");
    assert!(d.awaiting_keyframe() && !d.failed());
    assert_eq!(ok_pocs(&mut d, 0, &idr_frame(&c)), vec![0]);
    assert!(!d.awaiting_keyframe());
}

/// 出错而进入等待时，那个错误本身就是一次请求：之后的丢帧不会马上又请求一次。
#[test]
fn error_that_requested_a_keyframe_is_not_requested_twice() {
    let c = Cfg {
        max_refs: 4,
        ..Cfg::default()
    };
    let mut d = new_dec();
    let t0 = Instant::now();
    d.decode_at(t0, 0, &idr_frame(&c));
    let out = d.decode_at(t0, 0, &frame(&c, &p(3, 6)));
    assert!(matches!(
        keyframe_reason(&out),
        KeyframeReason::FrameNumGap { .. }
    ));
    let out = d.decode_at(t0 + Duration::from_millis(33), 0, &frame(&c, &p(4, 8)));
    assert_eq!(
        out.error,
        Some(DecodeError::WaitingForKeyframe { dropped: 1 })
    );
    let out = d.decode_at(t0 + KEYFRAME_REREQUEST_PERIOD, 0, &frame(&c, &p(5, 10)));
    assert_eq!(keyframe_reason(&out), KeyframeReason::NoKeyframeYet);
}

/// 帧号不连续（中间丢了一个参考帧）：要关键帧、参考帧全丢；之后的 P 帧丢掉；IDR 来了恢复，
/// 恢复后的参考表里没有旧的帧。
#[test]
fn frame_num_gap_recovers_at_the_next_idr() {
    let c = Cfg {
        max_refs: 4,
        num_ref_default_minus1: 3,
        ..Cfg::default()
    };
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    ok_pocs(&mut d, 0, &frame(&c, &p(1, 2)));
    // fn2 丢了，直接来 fn3
    let out = go(&mut d, 0, &frame(&c, &p(3, 6)));
    assert_eq!(
        keyframe_reason(&out),
        KeyframeReason::FrameNumGap {
            expected: 2,
            got: 3
        }
    );
    assert!(out.frames.is_empty());
    assert!(d.awaiting_keyframe());
    // 等待期间 P 帧被丢掉
    let out = go(&mut d, 0, &frame(&c, &p(4, 8)));
    assert_eq!(
        out.error,
        Some(DecodeError::WaitingForKeyframe { dropped: 1 })
    );
    // IDR 恢复
    assert_eq!(ok_pocs(&mut d, 0, &frame(&c, &idr())), vec![0]);
    assert!(!d.awaiting_keyframe());
    ok_pocs(&mut d, 0, &frame(&c, &p(1, 2)));
    // 参考表里只有恢复之后的 IDR（后端帧 2），旧帧 0、1 不在
    assert_eq!(refs_of_slices(&d).last().unwrap(), &vec![2]);
}

/// 后端只是这一帧没解成（显卡忙超时）：和丢了帧一样，丢参考帧、请求关键帧、留着解码器；IDR 来了恢复。
/// 和 `Failed` 不同：不进 `Failed`，不要求换解码器。
#[test]
fn a_transient_backend_failure_asks_for_a_keyframe_and_keeps_the_decoder() {
    let c = Cfg::default();
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    d.backend_mut().transient_submit = 1;
    let out = go(&mut d, 0, &frame(&c, &p(1, 2)));
    assert_eq!(
        keyframe_reason(&out),
        KeyframeReason::BackendFrameFailed("显卡忙超时".to_owned())
    );
    assert_eq!(
        out.error.as_ref().unwrap().action(),
        Action::RequestKeyframe
    );
    assert!(out.error.unwrap().to_string().contains("显卡忙超时"));
    assert!(d.awaiting_keyframe() && !d.failed());
    assert_eq!(
        go(&mut d, 0, &frame(&c, &p(2, 4))).error,
        Some(DecodeError::WaitingForKeyframe { dropped: 1 })
    );
    assert_eq!(ok_pocs(&mut d, 0, &frame(&c, &idr())), vec![0]);
    assert!(!d.awaiting_keyframe());
}

/// SPS 写了 `gaps_in_frame_num_value_allowed_flag = 1` 也一样：帧号缺口多半是网络丢了一帧，
/// 请求关键帧，绝不能因此换解码器（`FallBack`）。
#[test]
fn frame_num_gap_is_a_lost_frame_even_if_the_sps_allows_gaps() {
    let c = Cfg {
        gaps: true,
        ..Cfg::default()
    };
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    let out = go(&mut d, 0, &frame(&c, &p(3, 6)));
    assert_eq!(
        keyframe_reason(&out),
        KeyframeReason::FrameNumGap {
            expected: 1,
            got: 3
        }
    );
    assert_eq!(out.error.unwrap().action(), Action::RequestKeyframe);
    assert!(!d.failed() && d.awaiting_keyframe());
    assert_eq!(ok_pocs(&mut d, 0, &frame(&c, &idr())), vec![0]);
}

/// 一帧的第一个 slice 不是从宏块 0 开始：前面的 slice 丢了。
#[test]
fn first_slice_missing() {
    let c = Cfg::default();
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    let late = Sl {
        first_mb: 5,
        ..p(1, 2)
    };
    let out = go(&mut d, 0, &frame(&c, &late));
    assert_eq!(
        keyframe_reason(&out),
        KeyframeReason::FirstSliceMissing {
            first_mb_in_slice: 5
        }
    );
    assert!(d.awaiting_keyframe());
}

// ---------------------------------------------------------------------------------------------
// 序列、多个 slice、多帧
// ---------------------------------------------------------------------------------------------

/// IDR 带新分辨率：后端重建会话（`new_sequence` 两次），输出的尺寸跟着变。
#[test]
fn idr_with_new_resolution_starts_a_new_sequence() {
    let a = Cfg::default();
    let b = Cfg {
        w_mbs: 8,
        ..Cfg::default()
    };
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&a));
    ok_pocs(&mut d, 0, &frame(&a, &p(1, 2)));
    let out = go(&mut d, 0, &idr_frame(&b));
    assert_eq!(out.error, None);
    assert_eq!(out.frames[0].coded, (128, 64));
    assert_eq!(d.backend().sequences, vec![(64, 64), (128, 64)]);
    // 新序列的参考表里没有旧序列的帧
    ok_pocs(&mut d, 0, &frame(&b, &p(1, 2)));
    assert_eq!(refs_of_slices(&d).last().unwrap(), &vec![2]);
    // 同样的 IDR 再来一次不重建会话
    ok_pocs(&mut d, 0, &idr_frame(&b));
    assert_eq!(d.backend().sequences.len(), 2);
}

/// 非 IDR 帧带着不同的序列参数：只有 IDR 才能换序列，要关键帧；之后 IDR 换上新序列。
#[test]
fn sequence_change_without_idr_asks_for_a_keyframe() {
    let a = Cfg::default();
    let b = Cfg {
        max_refs: 3,
        ..Cfg::default()
    };
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&a));
    let data = annex(&[&sps(&b), &pps(&b), &slice(&b, &p(1, 2))]);
    let out = go(&mut d, 0, &data);
    assert_eq!(keyframe_reason(&out), KeyframeReason::SequenceChange);
    assert!(d.awaiting_keyframe());
    assert_eq!(ok_pocs(&mut d, 0, &frame(&b, &idr())), vec![0]);
    assert_eq!(d.backend().sequences.len(), 2);
    assert_eq!(d.dpb_size(), 3);
}

/// 一帧两个 slice（宏块 0 和 8 起）：后端收到两次 `decode_slice`，输出一帧；`nal` 是完整的 NAL（带 NAL 头）。
#[test]
fn two_slices_make_one_frame() {
    let c = Cfg::default();
    let first = slice(&c, &idr());
    let second = slice(
        &c,
        &Sl {
            first_mb: 8,
            ..idr()
        },
    );
    let data = annex(&[&sps(&c), &pps(&c), &first, &second]);
    let mut d = new_dec();
    let out = go(&mut d, 7, &data);
    assert_eq!(out.error, None);
    assert_eq!(out.frames.len(), 1);
    assert_eq!(d.backend().started.len(), 1);
    let rec = &d.backend().slices;
    assert_eq!(rec.len(), 2);
    assert_eq!((rec[0].first_mb, &rec[0].nal), (0, &first));
    assert_eq!((rec[1].first_mb, &rec[1].nal), (8, &second));
}

/// 一次调用里放了两帧：两帧都输出，按解码顺序。
#[test]
fn two_frames_in_one_call_come_out_in_order() {
    let c = Cfg {
        max_refs: 2,
        ..Cfg::default()
    };
    let mut data = idr_frame(&c);
    data.extend(frame(&c, &p(1, 2)));
    let mut d = new_dec();
    let out = go(&mut d, 5, &data);
    assert_eq!(out.error, None);
    let pocs: Vec<i32> = out.frames.iter().map(|f| f.poc).collect();
    assert_eq!(pocs, vec![0, 2]);
    assert_eq!(out.frames[1].frame, 1);
}

/// 裁剪：显示尺寸去掉裁剪（底部 4 个单位 × 2 行 = 8 行），编码尺寸不变。
#[test]
fn display_size_follows_cropping() {
    let c = Cfg {
        crop_bottom: 4,
        ..Cfg::default()
    };
    let mut d = new_dec();
    let out = go(&mut d, 0, &idr_frame(&c));
    assert_eq!(out.frames[0].coded, (64, 64));
    assert_eq!(out.frames[0].display, (64, 56));
}

// ---------------------------------------------------------------------------------------------
// 后端出错
// ---------------------------------------------------------------------------------------------

/// 输出缓冲暂时用完：同一份输入重试就好，成功后计数清零；连续太多次升级为不可恢复。
#[test]
fn no_surface_retries_then_escalates() {
    let c = Cfg::default();
    let data = idr_frame(&c);
    let mut d = new_dec();
    // SPS 和 PPS 已经处理过（它们不算这一帧，重来时不用再给）；重试从这一帧的 slice 开始
    let params = annex(&[&sps(&c), &pps(&c)]).len();
    d.backend_mut().no_surface = 2;
    for _ in 0..2 {
        let out = go(&mut d, 0, &data);
        let err = out.error.unwrap();
        assert_eq!(err, DecodeError::NoSurface);
        assert_eq!(err.action(), Action::Retry);
        assert_eq!(out.consumed, params);
        assert!(!d.failed());
    }
    assert_eq!(ok_pocs(&mut d, 0, &data[params..]), vec![0]);
    assert_eq!(d.backend().submitted, 1, "重试之前没有提交过半帧");

    // 一直没有缓冲：第 NO_SURFACE_LIMIT + 1 次升级
    d.backend_mut().no_surface = u32::MAX;
    for _ in 0..NO_SURFACE_LIMIT {
        let out = go(&mut d, 0, &frame(&c, &p(1, 2)));
        assert_eq!(out.error, Some(DecodeError::NoSurface));
    }
    let out = go(&mut d, 0, &frame(&c, &p(1, 2)));
    let err = out.error.unwrap();
    assert_eq!(
        err,
        DecodeError::SurfaceStarvation {
            retries: NO_SURFACE_LIMIT + 1
        }
    );
    assert_eq!(err.action(), Action::FallBack);
    assert!(d.failed());
}

/// 一次调用两帧，第 2 帧没有输出缓冲：第 1 帧已经输出，`consumed` 指到第 2 帧开头；
/// 还帧后用剩下的重调，每帧恰好输出一次，不重复解码、不重复提交。
#[test]
fn no_surface_on_the_second_frame_does_not_decode_the_first_again() {
    let c = Cfg {
        max_refs: 2,
        ..Cfg::default()
    };
    let first = idr_frame(&c);
    let second = frame(&c, &p(1, 2));
    let mut data = first.clone();
    data.extend_from_slice(&second);
    let mut d = new_dec();
    d.backend_mut().no_surface_skip = 1;
    d.backend_mut().no_surface = 1;
    let out = go(&mut d, 10, &data);
    assert_eq!(out.error, Some(DecodeError::NoSurface));
    assert_eq!(
        out.frames.iter().map(|f| f.poc).collect::<Vec<_>>(),
        vec![0]
    );
    assert_eq!(out.consumed, first.len());
    // 重试：只带没处理的部分
    let again = go(&mut d, 11, &data[out.consumed..]);
    assert_eq!(again.error, None);
    assert_eq!(again.consumed, second.len());
    assert_eq!(
        again
            .frames
            .iter()
            .map(|f| (f.poc, f.timestamp))
            .collect::<Vec<_>>(),
        vec![(2, 11)]
    );
    // 每帧恰好一次：提交 2 次、开始 2 次、slice 各 1 次，参考表里是第 1 帧
    assert_eq!(d.backend().submitted, 2);
    assert_eq!(d.backend().started.len(), 2);
    assert_eq!(refs_of_slices(&d), vec![vec![], vec![0]]);
    assert_eq!(d.backend().slices.len(), 2);
}

/// 新序列的 IDR 缺缓冲：NoSurface 发生在新序列建立之后，重试不会再建一次会话。
#[test]
fn no_surface_after_new_sequence_does_not_rebuild_the_session() {
    let a = Cfg::default();
    let b = Cfg {
        w_mbs: 8,
        ..Cfg::default()
    };
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&a));
    d.backend_mut().no_surface = 1;
    let data = idr_frame(&b);
    let params = annex(&[&sps(&b), &pps(&b)]).len();
    let out = go(&mut d, 0, &data);
    assert_eq!(
        (out.error.clone(), out.consumed),
        (Some(DecodeError::NoSurface), params)
    );
    let again = go(&mut d, 0, &data[out.consumed..]);
    assert_eq!(again.error, None);
    assert_eq!(again.frames.len(), 1);
    assert_eq!(d.backend().sequences, vec![(64, 64), (128, 64)]);
}

/// 后端各步失败：每次都是“换解码器”，带原因，且没有泄漏图像（`go` 里检查）。
#[test]
fn backend_failures_are_reported_with_reason() {
    let c = Cfg::default();
    type Setter = fn(&mut Fake);
    let cases: [(&str, Setter); 4] = [
        ("会话创建失败", |f| f.fail_sequence = true),
        ("开始失败", |f| f.fail_start = true),
        ("slice 失败", |f| f.fail_slice = true),
        ("提交失败", |f| f.fail_submit = true),
    ];
    for (why, set) in cases {
        let mut d = new_dec();
        set(d.backend_mut());
        let out = go(&mut d, 0, &idr_frame(&c));
        let err = out.error.unwrap();
        assert_eq!(err, DecodeError::Backend(why.to_owned()), "{why}");
        assert_eq!(err.action(), Action::FallBack);
        assert!(err.to_string().contains(why));
        assert!(out.frames.is_empty());
        assert!(d.failed());
    }
}

// ---------------------------------------------------------------------------------------------
// 码流问题和不支持的特性
// ---------------------------------------------------------------------------------------------

#[test]
fn bad_input_is_reported() {
    let c = Cfg::default();
    let mut d = new_dec();
    // 空输入、没有起始码、只有补零：都是码流问题，不是“没事”
    for data in [&[][..], &[1, 2, 3, 4][..], &[0, 0, 0, 0, 0][..]] {
        let out = go(&mut d, 0, data);
        assert!(
            matches!(keyframe_reason(&out), KeyframeReason::BadBitstream(_)),
            "{data:?}"
        );
    }
    // 没有 SPS 就来 PPS
    let out = go(&mut d, 0, &annex(&[&pps(&c)]));
    assert!(matches!(
        keyframe_reason(&out),
        KeyframeReason::MissingParameterSet(_)
    ));
    // 坏的 SPS（截断）
    let mut bad_sps = sps(&c);
    bad_sps.truncate(3);
    let out = go(&mut d, 0, &annex(&[&bad_sps]));
    assert!(matches!(
        keyframe_reason(&out),
        KeyframeReason::MissingParameterSet(_)
    ));
    // 没有参数集的 IDR slice：片头解析不出来
    let out = go(&mut d, 0, &frame(&c, &idr()));
    assert!(matches!(
        keyframe_reason(&out),
        KeyframeReason::BadBitstream(_)
    ));
    // 截断的片头
    let mut d = new_dec();
    let mut cut = slice(&c, &idr());
    cut.truncate(2);
    let out = go(&mut d, 0, &annex(&[&sps(&c), &pps(&c), &cut]));
    assert!(matches!(
        keyframe_reason(&out),
        KeyframeReason::BadBitstream(_)
    ));
    // 起始码后面什么都没有（NAL 头也没有）
    let out = go(&mut d, 0, &[0, 0, 0, 1]);
    assert!(matches!(
        keyframe_reason(&out),
        KeyframeReason::BadBitstream(_)
    ));
}

/// 不在我们处理范围内的 NAL（SEI、AUD、填充）被忽略；末尾补零不算错。
#[test]
fn irrelevant_nals_are_ignored() {
    let c = Cfg::default();
    let sei = [0x06u8, 0x05, 0x01, 0x00, 0x80];
    let aud = [0x09u8, 0xF0];
    let filler = [0x0Cu8, 0xFF, 0x80];
    let mut data = annex(&[&aud, &sps(&c), &pps(&c), &sei, &slice(&c, &idr()), &filler]);
    data.extend_from_slice(&[0, 0, 0]);
    let mut d = new_dec();
    assert_eq!(ok_pocs(&mut d, 0, &data), vec![0]);
}

/// 数据分区（NAL 类型 2）：不支持。
#[test]
fn data_partitioning_is_unsupported() {
    let c = Cfg::default();
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    let out = go(&mut d, 0, &annex(&[&[0x42u8, 0x80, 0x80]]));
    assert!(matches!(
        out.error,
        Some(DecodeError::Unsupported(ref why)) if why.contains("数据分区")
    ));
}

/// SVC/MVC 扩展层的 NAL（类型 20）：不支持，不是“码流坏了”。
#[test]
fn extension_nal_is_unsupported() {
    let c = Cfg::default();
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    let out = go(&mut d, 0, &annex(&[&[0x74u8, 0x80, 0x80]]));
    assert!(
        matches!(out.error, Some(DecodeError::Unsupported(_))),
        "{:?}",
        out.error
    );
}

/// SP slice：不支持（`slice_type` 3）。
#[test]
fn sp_slice_is_unsupported() {
    let c = Cfg::default();
    let mut d = new_dec();
    ok_pocs(&mut d, 0, &idr_frame(&c));
    let sp = Sl { kind: 3, ..p(1, 2) };
    let out = go(&mut d, 0, &frame(&c, &sp));
    assert!(matches!(
        out.error,
        Some(DecodeError::Unsupported(ref why)) if why.contains("SP")
    ));
}

/// 各种硬解不支持的码流：每个都明确说原因，让上层换解码器。
#[test]
fn unsupported_streams_say_why() {
    let cases: Vec<(&str, Cfg)> = vec![
        (
            "档次",
            Cfg {
                profile: 244,
                chroma_format: 3,
                ..Cfg::default()
            },
        ),
        (
            "隔行",
            Cfg {
                frame_mbs_only: false,
                ..Cfg::default()
            },
        ),
        (
            "4:2:0",
            Cfg {
                profile: 100,
                chroma_format: 2,
                ..Cfg::default()
            },
        ),
        (
            "位深",
            Cfg {
                profile: 100,
                bit_depth_minus8: 2,
                ..Cfg::default()
            },
        ),
        (
            "pic_order_cnt_type=1",
            Cfg {
                poc_type: 1,
                ..Cfg::default()
            },
        ),
        (
            "FMO",
            Cfg {
                profile: 77,
                slice_groups_minus1: 1,
                ..Cfg::default()
            },
        ),
    ];
    for (word, c) in cases {
        let mut d = new_dec();
        let out = go(&mut d, 0, &idr_frame(&c));
        let err = out.error.unwrap_or_else(|| panic!("{word} 应当报不支持"));
        assert!(
            matches!(err, DecodeError::Unsupported(ref why) if why.contains(word)),
            "{word}: {err:?}"
        );
        assert_eq!(err.action(), Action::FallBack);
        assert!(d.failed());
    }
}

// ---------------------------------------------------------------------------------------------
// 错误文字、状态查询
// ---------------------------------------------------------------------------------------------

#[test]
fn error_messages_say_why_and_what_to_do() {
    let reasons = [
        KeyframeReason::NoKeyframeYet,
        KeyframeReason::FrameNumGap {
            expected: 2,
            got: 5,
        },
        KeyframeReason::MissingReference,
        KeyframeReason::MissingParameterSet("PPS".to_owned()),
        KeyframeReason::BadBitstream("坏".to_owned()),
        KeyframeReason::FirstSliceMissing {
            first_mb_in_slice: 7,
        },
        KeyframeReason::SequenceChange,
        KeyframeReason::MarkingFailed("没有这张".to_owned()),
        KeyframeReason::DpbOverflow,
    ];
    for r in reasons {
        let text = DecodeError::KeyframeNeeded(r.clone()).to_string();
        assert!(text.contains("关键帧"), "{text}");
        assert!(text.len() > 20, "{text}");
        assert_eq!(
            DecodeError::KeyframeNeeded(r).action(),
            Action::RequestKeyframe
        );
    }
    let gap = KeyframeReason::FrameNumGap {
        expected: 2,
        got: 5,
    }
    .to_string();
    assert!(gap.contains('2') && gap.contains('5'));
    assert!(KeyframeReason::FirstSliceMissing {
        first_mb_in_slice: 7
    }
    .to_string()
    .contains('7'));
    assert!(DecodeError::NoSurface.to_string().contains("还回"));
    assert!(DecodeError::ReorderNeeded {
        poc: 3,
        previous: 9
    }
    .to_string()
    .contains("重排"));
    assert!(DecodeError::WaitingForKeyframe { dropped: 121 }
        .to_string()
        .contains("121"));
    assert!(DecodeError::SurfaceStarvation { retries: 9 }
        .to_string()
        .contains('9'));
    assert!(DecodeError::Unsupported("隔行".to_owned())
        .to_string()
        .contains("隔行"));
    assert!(DecodeError::UnexpectedBSlice.to_string().contains("B 帧"));
    let boxed: Box<dyn std::error::Error> = Box::new(DecodeError::NoSurface);
    assert!(!boxed.to_string().is_empty());
}

#[test]
fn debug_and_accessors() {
    let mut d = new_dec();
    assert!(d.awaiting_keyframe() && !d.failed());
    assert_eq!(d.dpb_size(), 0);
    let text = format!("{d:?}");
    assert!(text.contains("H264Decoder") && text.contains("AwaitingKeyframe"));
    assert_eq!(d.backend().submitted, 0);
    let c = Cfg {
        max_refs: 3,
        ..Cfg::default()
    };
    ok_pocs(&mut d, 0, &idr_frame(&c));
    assert_eq!(d.dpb_size(), 3);
    d.backend_mut().submitted = 100;
    assert_eq!(d.backend().submitted, 100);
    assert_eq!(BackendError::NoSurface, BackendError::NoSurface);
}

/// 把一个真实码流切成帧：每个 slice 结束一帧（这两个文件每帧一个 slice），SPS/PPS 跟着后面的 slice。
fn split_frames(stream: &[u8]) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    let mut cur = Vec::new();
    for nal in annexb::nal_units(stream) {
        cur.extend_from_slice(&[0, 0, 0, 1]);
        cur.extend_from_slice(nal);
        if matches!(annexb::nal_type(nal), 1 | 5) {
            frames.push(std::mem::take(&mut cur));
        }
    }
    assert!(cur.is_empty());
    frames
}

/// 用我们自己的编码器（OpenH264，屏幕内容模式）现编，再用状态机解：每一帧输出一帧，
/// 编码器的 P 帧参考表是单参考，POC 递增。这是和我们真实发送端同款的码流。
#[cfg(feature = "soft")]
#[test]
fn own_encoder_stream_outputs_every_call() {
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
    let mut d = new_dec();
    let mut last = i32::MIN;
    for frame in 0..8usize {
        let mut yuv = vec![128u8; w * h * 3 / 2];
        for (i, y) in yuv[..w * h].iter_mut().enumerate() {
            let (x, row) = (i % w, i / w);
            let inside = x >= 10 + frame * 12 && x < 50 + frame * 12 && (20..60).contains(&row);
            *y = if inside { 235 } else { (x * 2 % 200) as u8 };
        }
        let bits = enc
            .encode(&YUVBuffer::from_vec(yuv, w, h))
            .unwrap()
            .to_vec();
        let out = go(&mut d, frame as u64, &bits);
        assert_eq!(out.error, None, "第 {frame} 帧");
        assert_eq!(out.frames.len(), 1, "第 {frame} 帧要马上输出");
        let f = &out.frames[0];
        assert!(f.poc > last);
        last = f.poc;
        // 160×90：宏块对齐后 160×96，底部裁掉 6 行
        assert_eq!(f.coded, (160, 96));
        assert_eq!(f.display, (160, 90));
    }
}
