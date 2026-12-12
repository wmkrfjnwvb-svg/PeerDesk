//! 从 H.264 码流里读出每一帧的片 QP（与系统无关，有单元测试）。
//!
//! 为什么要它：硬件编码器（Media Foundation、VideoToolbox、VA-API）的码控在编码器里面，接口不告诉我们这一帧用了多大的 QP，
//! 以前只能按帧的字节数猜画质（见 `docs/research/H-hw-encoder-quality.md`）。但 QP 就写在码流里：
//! 片头的 `slice_qp_delta` 加上 PPS 的 `pic_init_qp_minus26`（H.264 标准 7.4.3：`SliceQPY = 26 + pic_init_qp_minus26 + slice_qp_delta`）。
//! WebRTC 对不报 QP 的硬件编码器也是这么做的（`modules/video_coding/utility/qp_parser.cc`，
//! `video_stream_encoder.cc` 里 `qp_parsing_allowed_`）。
//!
//! 读到的是**片的起始 QP**：编码器可以在片里逐宏块再调（`mb_qp_delta`），所以它是这一帧画质的近似，不是平均值。
//! 码控按帧定 QP 的编码器（多数硬件编码器的低延迟模式）两者基本一致。
//!
//! 同时数出填充数据（NAL 类型 12）的字节数：恒定码率（CBR）的编码器在画面简单、码率用不完时用它凑数，
//! 这些字节占流量、不带画面信息。
//!
//! 只认我们用得到的码流：逐行扫描或场编码的 I、P 片，不带加权预测。认不出的（B 片、加权预测、片组）返回 `None`，不猜。

use crate::annexb::{nal_type, nal_units, NAL_IDR, NAL_PPS, NAL_SPS};

/// NAL 单元类型：非关键帧的片。
const NAL_SLICE: u8 = 1;
/// NAL 单元类型：填充数据。
const NAL_FILLER: u8 = 12;

/// 一帧码流里读到的东西。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameQp {
    /// 各片起始 QP 的平均（四舍五入）；没有片或读不出时为 `None`。
    pub qp: Option<u8>,
    /// 读出了 QP 的片数。
    pub slices: u32,
    /// 填充数据（NAL 类型 12）的字节数。
    pub filler_bytes: usize,
}

/// 按位读（已经去掉防竞争字节的 NAL 载荷）。
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let shift = 7 - (self.pos % 8);
        self.pos += 1;
        Some(u32::from((byte >> shift) & 1))
    }

    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | self.bit()?;
        }
        Some(v)
    }

    fn flag(&mut self) -> Option<bool> {
        Some(self.bit()? == 1)
    }

    /// 无符号指数哥伦布码。超过 31 个前导零的不是合法取值，按读不出处理。
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0u32;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.bits(zeros)?)
    }

    /// 有符号指数哥伦布码。
    fn se(&mut self) -> Option<i32> {
        let k = self.ue()?;
        let half = i32::try_from(k.div_ceil(2)).ok()?;
        Some(if k % 2 == 1 { half } else { -half })
    }
}

/// 去掉防竞争字节（`00 00 03` 里的 `03`），不含 NAL 头那一个字节。
fn payload(nal: &[u8]) -> Vec<u8> {
    let body = nal.get(1..).unwrap_or_default();
    let mut out = Vec::with_capacity(body.len());
    let mut zeros = 0u32;
    for &b in body {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// SPS 里片头要用到的几项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sps {
    separate_colour_plane: bool,
    log2_max_frame_num: u32,
    poc_type: u32,
    log2_max_poc_lsb: u32,
    delta_pic_order_always_zero: bool,
    frame_mbs_only: bool,
}

/// PPS 里片头要用到的几项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pps {
    cabac: bool,
    bottom_field_pic_order: bool,
    weighted_pred: bool,
    pic_init_qp: i32,
    redundant_pic_cnt: bool,
}

/// 这些档次的 SPS 多一段色度格式、位深和量化矩阵（标准 7.3.2.1.1）。
const HIGH_PROFILES: [u32; 13] = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];

/// 跳过一张量化矩阵（标准 7.3.2.1.1.1）。
fn skip_scaling_list(r: &mut Bits<'_>, size: u32) -> Option<()> {
    let (mut last, mut next) = (8i32, 8i32);
    for _ in 0..size {
        if next != 0 {
            next = (last + r.se()? + 256).rem_euclid(256);
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

fn parse_sps(nal: &[u8]) -> Option<Sps> {
    let data = payload(nal);
    let mut r = Bits {
        data: &data,
        pos: 0,
    };
    let profile = r.bits(8)?;
    let _constraints_and_level = r.bits(16)?;
    let _id = r.ue()?;
    let mut separate_colour_plane = false;
    if HIGH_PROFILES.contains(&profile) {
        let chroma = r.ue()?;
        if chroma == 3 {
            separate_colour_plane = r.flag()?;
        }
        let _bit_depth_luma = r.ue()?;
        let _bit_depth_chroma = r.ue()?;
        let _bypass = r.flag()?;
        if r.flag()? {
            let lists = if chroma == 3 { 12 } else { 8 };
            for i in 0..lists {
                if r.flag()? {
                    skip_scaling_list(&mut r, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    let log2_max_frame_num = r.ue()?.checked_add(4)?;
    let poc_type = r.ue()?;
    let (mut log2_max_poc_lsb, mut delta_pic_order_always_zero) = (0, false);
    if poc_type == 0 {
        log2_max_poc_lsb = r.ue()?.checked_add(4)?;
    } else if poc_type == 1 {
        delta_pic_order_always_zero = r.flag()?;
        let _offset_non_ref = r.se()?;
        let _offset_top_bottom = r.se()?;
        for _ in 0..r.ue()?.min(255) {
            let _offset = r.se()?;
        }
    }
    let _max_ref_frames = r.ue()?;
    let _gaps = r.flag()?;
    let _width = r.ue()?;
    let _height = r.ue()?;
    let frame_mbs_only = r.flag()?;
    // 位数超过 32 的不是合法码流（标准里两项都不超过 16）
    (log2_max_frame_num <= 32 && log2_max_poc_lsb <= 32).then_some(Sps {
        separate_colour_plane,
        log2_max_frame_num,
        poc_type,
        log2_max_poc_lsb,
        delta_pic_order_always_zero,
        frame_mbs_only,
    })
}

/// 实验编码器每次重建后都要从实际 SPS 和 PPS 确认档次和熵编码模式。
pub(crate) fn is_main_cabac(data: &[u8]) -> bool {
    use crate::annexb::{nal_type, nal_units, NAL_PPS, NAL_SPS};
    let units = nal_units(data);
    let main = units
        .iter()
        .find(|u| nal_type(u) == NAL_SPS)
        .and_then(|u| u.get(1))
        == Some(&77);
    main && units
        .iter()
        .find(|u| nal_type(u) == NAL_PPS)
        .and_then(|u| parse_pps(u))
        .is_some_and(|pps| pps.cabac)
}

fn parse_pps(nal: &[u8]) -> Option<Pps> {
    let data = payload(nal);
    let mut r = Bits {
        data: &data,
        pos: 0,
    };
    let _pps_id = r.ue()?;
    let _sps_id = r.ue()?;
    let cabac = r.flag()?;
    let bottom_field_pic_order = r.flag()?;
    // 片组（FMO）：后面的语法复杂，硬件编码器也不用，不认
    if r.ue()? != 0 {
        return None;
    }
    let _refs_l0 = r.ue()?;
    let _refs_l1 = r.ue()?;
    let weighted_pred = r.flag()?;
    let _weighted_bipred = r.bits(2)?;
    let pic_init_qp = 26 + r.se()?;
    let _pic_init_qs = r.se()?;
    let _chroma_offset = r.se()?;
    let _deblocking = r.flag()?;
    let _constrained_intra = r.flag()?;
    let redundant_pic_cnt = r.flag()?;
    Some(Pps {
        cabac,
        bottom_field_pic_order,
        weighted_pred,
        pic_init_qp,
        redundant_pic_cnt,
    })
}

/// 片头读到 `slice_qp_delta`，返回这个片的起始 QP（标准 7.3.3）。
fn slice_qp(nal: &[u8], sps: &Sps, pps: &Pps) -> Option<u8> {
    let idr = nal_type(nal) == NAL_IDR;
    let ref_idc = nal.first().map_or(0, |b| (b >> 5) & 3);
    let data = payload(nal);
    let mut r = Bits {
        data: &data,
        pos: 0,
    };
    let _first_mb = r.ue()?;
    // 0、5 是 P 片，2、7 是 I 片；B、SP、SI 片不认
    let intra = match r.ue()? % 5 {
        0 => false,
        2 => true,
        _ => return None,
    };
    let _pps_id = r.ue()?;
    if sps.separate_colour_plane {
        let _plane = r.bits(2)?;
    }
    let _frame_num = r.bits(sps.log2_max_frame_num)?;
    let mut field = false;
    if !sps.frame_mbs_only {
        field = r.flag()?;
        if field {
            let _bottom = r.flag()?;
        }
    }
    if idr {
        let _idr_pic_id = r.ue()?;
    }
    if sps.poc_type == 0 {
        let _poc_lsb = r.bits(sps.log2_max_poc_lsb)?;
        if pps.bottom_field_pic_order && !field {
            let _delta_bottom = r.se()?;
        }
    } else if sps.poc_type == 1 && !sps.delta_pic_order_always_zero {
        let _delta0 = r.se()?;
        if pps.bottom_field_pic_order && !field {
            let _delta1 = r.se()?;
        }
    }
    if pps.redundant_pic_cnt {
        let _redundant = r.ue()?;
    }
    if !intra {
        // 参考帧个数的覆盖
        if r.flag()? {
            let _active = r.ue()?;
        }
        // 参考帧列表的调整
        if r.flag()? {
            loop {
                match r.ue()? {
                    0..=2 => {
                        let _value = r.ue()?;
                    }
                    3 => break,
                    _ => return None,
                }
            }
        }
        // 加权预测表要用色度格式和参考帧个数，硬件编码器的屏幕内容模式不开它：不认
        if pps.weighted_pred {
            return None;
        }
    }
    if ref_idc != 0 {
        if idr {
            let _no_output_and_long_term = r.bits(2)?;
        } else if r.flag()? {
            // 参考帧标记操作（长期参考帧用它）
            loop {
                let op = r.ue()?;
                match op {
                    0 => break,
                    1 | 2 | 4..=6 => {
                        if op != 5 {
                            let _a = r.ue()?;
                        }
                    }
                    3 => {
                        let _a = r.ue()?;
                        let _b = r.ue()?;
                    }
                    _ => return None,
                }
            }
        }
    }
    if pps.cabac && !intra {
        let _cabac_init = r.ue()?;
    }
    let qp = pps.pic_init_qp.checked_add(r.se()?)?;
    u8::try_from(qp).ok().filter(|q| *q <= 51)
}

/// 逐帧读片 QP。SPS、PPS 只在关键帧里有，所以要记着（一条流只有一组参数集，我们的编码器都是这样）。
#[derive(Debug, Clone, Default)]
pub struct SliceQp {
    sps: Option<Sps>,
    pps: Option<Pps>,
}

impl SliceQp {
    /// 创建。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 读一帧（Annex B 码流，不带我们的帧头）。
    pub fn frame(&mut self, annexb: &[u8]) -> FrameQp {
        let mut out = FrameQp::default();
        let mut sum = 0u32;
        for nal in nal_units(annexb) {
            match nal_type(nal) {
                NAL_SPS => self.sps = parse_sps(nal),
                NAL_PPS => self.pps = parse_pps(nal),
                NAL_FILLER => out.filler_bytes += nal.len(),
                NAL_SLICE | NAL_IDR => {
                    if let (Some(sps), Some(pps)) = (&self.sps, &self.pps) {
                        if let Some(qp) = slice_qp(nal, sps, pps) {
                            sum += u32::from(qp);
                            out.slices += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        out.qp = (sum + out.slices / 2)
            .checked_div(out.slices)
            .and_then(|qp| u8::try_from(qp).ok());
        out
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    /// 拼一帧假的码流给别的测试用（假的硬件编码器）：片 QP 是 `qp`，一共大约 `bytes` 字节，其中 `filler` 字节是填充数据。
    /// 关键帧带参数集。片数据是凑数的，解不出画面，只有片头是对的。
    pub(crate) fn frame(qp: u8, key: bool, bytes: usize, filler: usize) -> Vec<u8> {
        let delta = i32::from(qp) - 26;
        let mut out = Vec::new();
        if key {
            out.extend(sps_baseline());
            out.extend(pps(false, 26, false, false));
            out.extend(
                W::default()
                    .ue(0)
                    .ue(7)
                    .ue(0)
                    .u(4, 0)
                    .ue(0)
                    .u(2, 0)
                    .se(delta)
                    .nal(0x65),
            );
        } else {
            out.extend(
                W::default()
                    .ue(0)
                    .ue(5)
                    .ue(0)
                    .u(4, 1)
                    .u(1, 0)
                    .u(1, 0)
                    .u(1, 0)
                    .se(delta)
                    .nal(0x41),
            );
        }
        let pad = bytes.saturating_sub(filler).saturating_sub(out.len());
        out.extend(std::iter::repeat_n(0x55, pad));
        if filler > 0 {
            out.extend([0, 0, 1, 12]);
            out.extend(std::iter::repeat_n(0xff, filler - 1));
        }
        out
    }

    #[test]
    fn test_frames_read_back_as_built() {
        let mut q = SliceQp::new();
        let key = frame(40, true, 1000, 0);
        assert_eq!(key.len(), 1000);
        assert_eq!(q.frame(&key).qp, Some(40));
        let read = q.frame(&frame(17, false, 1000, 600));
        assert_eq!((read.qp, read.filler_bytes), (Some(17), 600));
        // 防竞争字节：写的时候插进去，读的时候去掉
        let nal = W::default().u(8, 0).u(8, 0).u(8, 1).nal(0x41);
        assert_eq!(nal, [0, 0, 0, 1, 0x41, 0, 0, 3, 1, 0x80]);
        assert_eq!(payload(&nal[4..]), [0, 0, 1, 0x80]);
    }

    /// 按位写，测试里拼码流用。
    #[derive(Default)]
    struct W {
        bits: Vec<bool>,
    }

    impl W {
        fn u(mut self, n: u32, v: u32) -> Self {
            for i in (0..n).rev() {
                self.bits.push((v >> i) & 1 == 1);
            }
            self
        }
        fn ue(self, v: u32) -> Self {
            let k = v + 1;
            let len = 32 - k.leading_zeros();
            self.u(len - 1, 0).u(len, k)
        }
        fn se(self, v: i32) -> Self {
            let k = if v > 0 {
                u32::try_from(v).unwrap() * 2 - 1
            } else {
                u32::try_from(-v).unwrap() * 2
            };
            self.ue(k)
        }
        /// 加上 NAL 头和起始码；末尾补停止位，并插入防竞争字节。
        fn nal(mut self, header: u8) -> Vec<u8> {
            self.bits.push(true);
            while !self.bits.len().is_multiple_of(8) {
                self.bits.push(false);
            }
            let mut out = vec![0, 0, 0, 1, header];
            let mut zeros = 0;
            for chunk in self.bits.chunks(8) {
                let b = chunk
                    .iter()
                    .fold(0u8, |acc, bit| (acc << 1) | u8::from(*bit));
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

    /// Baseline 的 SPS：frame_num 4 位，POC 类型 2（片头里没有 POC），逐行。
    fn sps_baseline() -> Vec<u8> {
        W::default()
            .u(8, 66)
            .u(16, 0)
            .ue(0)
            .ue(0)
            .ue(2)
            .ue(1)
            .u(1, 0)
            .ue(19)
            .ue(10)
            .u(1, 1)
            .nal(0x67)
    }

    fn pps(cabac: bool, init_qp: i32, weighted: bool, extra: bool) -> Vec<u8> {
        W::default()
            .ue(0)
            .ue(0)
            .u(1, u32::from(cabac))
            .u(1, u32::from(extra))
            .ue(0)
            .ue(0)
            .ue(0)
            .u(1, u32::from(weighted))
            .u(2, 0)
            .se(init_qp - 26)
            .se(0)
            .se(0)
            .u(1, 1)
            .u(1, 0)
            .u(1, u32::from(extra))
            .nal(0x68)
    }

    #[test]
    fn reads_idr_and_p_slices_of_a_baseline_stream() {
        let mut q = SliceQp::new();
        // IDR：I 片（类型 7），frame_num 0，idr_pic_id 0，标记两位，QP 26 + 0 + (-4)
        let idr = W::default()
            .ue(0)
            .ue(7)
            .ue(0)
            .u(4, 0)
            .ue(0)
            .u(2, 0)
            .se(-4)
            .nal(0x65);
        let mut key = sps_baseline();
        key.extend(pps(false, 26, false, false));
        key.extend(idr);
        assert_eq!(
            q.frame(&key),
            FrameQp {
                qp: Some(22),
                slices: 1,
                filler_bytes: 0
            }
        );
        // P 片：不覆盖参考帧个数，不调整列表，不做标记操作，QP 26 + 9
        let p = W::default()
            .ue(0)
            .ue(5)
            .ue(0)
            .u(4, 1)
            .u(1, 0)
            .u(1, 0)
            .u(1, 0)
            .se(9)
            .nal(0x41);
        assert_eq!(q.frame(&p).qp, Some(35));
        // 不作参考的 P 片（没有标记那一段）；两个片取平均；后面跟着 5 字节填充数据
        let p2 = W::default()
            .ue(0)
            .ue(0)
            .ue(0)
            .u(4, 2)
            .u(1, 0)
            .u(1, 0)
            .se(4)
            .nal(0x01);
        let mut two = p.clone();
        two.extend(p2);
        two.extend([0, 0, 1, 12, 0xff, 0xff, 0xff, 0x80]);
        assert_eq!(
            q.frame(&two),
            FrameQp {
                qp: Some(33),
                slices: 2,
                filler_bytes: 5
            }
        );
    }

    #[test]
    fn reads_slices_with_list_changes_marking_cabac_and_redundant_count() {
        let mut q = SliceQp::new();
        let mut key = sps_baseline();
        // CABAC、带 bottom_field_pic_order 和 redundant_pic_cnt 的 PPS，起始 QP 30
        key.extend(pps(true, 30, false, true));
        assert_eq!(q.frame(&key).qp, None, "只有参数集，没有片");
        // P 片：redundant_pic_cnt，覆盖参考帧个数，列表调整（0、1、2 各一次，3 结束），
        // 标记操作 1、2、3、4、5、6 各一次再 0 结束，cabac_init_idc，QP 30 − 6
        let p = W::default()
            .ue(0)
            .ue(0)
            .ue(0)
            .u(4, 3)
            .ue(0)
            .u(1, 1)
            .ue(0)
            .u(1, 1)
            .ue(0)
            .ue(5)
            .ue(1)
            .ue(0)
            .ue(2)
            .ue(0)
            .ue(3)
            .u(1, 1)
            .ue(1)
            .ue(0)
            .ue(2)
            .ue(0)
            .ue(3)
            .ue(0)
            .ue(0)
            .ue(4)
            .ue(1)
            .ue(5)
            .ue(6)
            .ue(0)
            .ue(0)
            .ue(1)
            .se(-6)
            .nal(0x61);
        assert_eq!(q.frame(&p).qp, Some(24));
    }

    /// High 档次的 SPS：带量化矩阵、POC 类型 `poc`、可以场编码。
    fn sps_high(chroma: u32, poc: u32, always_zero: bool) -> Vec<u8> {
        let mut w = W::default().u(8, 100).u(16, 0).ue(0).ue(chroma);
        if chroma == 3 {
            w = w.u(1, 1);
        }
        w = w.ue(0).ue(0).u(1, 0).u(1, 1);
        // 第一张矩阵给出（先是非零的差值，再用 −8 让 next 变 0，后面不再读），其余不给
        w = w.u(1, 1).se(1).se(-9);
        for _ in 1..(if chroma == 3 { 12 } else { 8 }) {
            w = w.u(1, 0);
        }
        w = w.ue(1).ue(poc);
        if poc == 0 {
            w = w.ue(2);
        } else {
            w = w
                .u(1, u32::from(always_zero))
                .se(0)
                .se(0)
                .ue(2)
                .se(1)
                .se(-1);
        }
        w.ue(1).u(1, 0).ue(19).ue(10).u(1, 0).nal(0x67)
    }

    #[test]
    fn reads_high_profile_field_streams_with_each_poc_type() {
        // POC 类型 0，帧图像（field_pic_flag 0）：poc_lsb 6 位，再一个 delta_pic_order_cnt_bottom
        let mut q = SliceQp::new();
        let mut key = sps_high(1, 0, false);
        key.extend(pps(false, 20, false, true));
        let idr = W::default()
            .ue(0)
            .ue(2)
            .ue(0)
            .u(5, 0)
            .u(1, 0)
            .ue(0)
            .u(6, 0)
            .se(0)
            .ue(0)
            .u(2, 0)
            .se(3)
            .nal(0x65);
        key.extend(idr);
        assert_eq!(q.frame(&key).qp, Some(23));
        // POC 类型 1、色彩平面分开、场图像（底场）：colour_plane_id，两个场标志，delta_pic_order_cnt[0]
        let mut q = SliceQp::new();
        let mut key = sps_high(3, 1, false);
        key.extend(pps(false, 20, false, false));
        let field = W::default()
            .ue(0)
            .ue(2)
            .ue(0)
            .u(2, 0)
            .u(5, 0)
            .u(1, 1)
            .u(1, 1)
            .se(0)
            .se(1)
            .nal(0x01);
        key.extend(field);
        assert_eq!(q.frame(&key).qp, Some(21));
        // POC 类型 1、帧图像、PPS 带 bottom_field_pic_order：delta_pic_order_cnt 两项都有
        let mut q = SliceQp::new();
        let mut key = sps_high(1, 1, false);
        key.extend(pps(false, 20, false, true));
        let frame = W::default()
            .ue(0)
            .ue(2)
            .ue(0)
            .u(5, 0)
            .u(1, 0)
            .se(0)
            .se(0)
            .ue(0)
            .se(2)
            .nal(0x01);
        key.extend(frame);
        assert_eq!(q.frame(&key).qp, Some(22));
        // delta_pic_order_always_zero：片头里没有 delta
        let mut q = SliceQp::new();
        let mut key = sps_high(1, 1, true);
        key.extend(pps(false, 20, false, false));
        key.extend(
            W::default()
                .ue(0)
                .ue(2)
                .ue(0)
                .u(5, 0)
                .u(1, 0)
                .se(-2)
                .nal(0x01),
        );
        assert_eq!(q.frame(&key).qp, Some(18));
    }

    #[test]
    fn gives_no_qp_for_streams_it_does_not_understand() {
        let p = W::default()
            .ue(0)
            .ue(5)
            .ue(0)
            .u(4, 1)
            .u(1, 0)
            .u(1, 0)
            .u(1, 0)
            .se(0)
            .nal(0x41);
        // 还没见过参数集
        assert_eq!(SliceQp::new().frame(&p), FrameQp::default());
        let with = |pps_nal: Vec<u8>, slice: Vec<u8>| {
            let mut q = SliceQp::new();
            let mut data = sps_baseline();
            data.extend(pps_nal);
            data.extend(slice);
            q.frame(&data).qp
        };
        assert_eq!(with(pps(false, 26, false, false), p.clone()), Some(26));
        // 加权预测的 P 片
        assert_eq!(with(pps(false, 26, true, false), p.clone()), None);
        // B 片
        let b = W::default().ue(0).ue(1).ue(0).u(4, 1).nal(0x41);
        assert_eq!(with(pps(false, 26, false, false), b), None);
        // 片组（FMO）的 PPS
        let fmo = W::default().ue(0).ue(0).u(1, 0).u(1, 0).ue(1).nal(0x68);
        assert_eq!(with(fmo, p.clone()), None);
        // 列表调整、标记操作里出现不认识的操作号
        let bad_list = W::default()
            .ue(0)
            .ue(5)
            .ue(0)
            .u(4, 1)
            .u(1, 0)
            .u(1, 1)
            .ue(4)
            .nal(0x41);
        assert_eq!(with(pps(false, 26, false, false), bad_list), None);
        let bad_mark = W::default()
            .ue(0)
            .ue(5)
            .ue(0)
            .u(4, 1)
            .u(1, 0)
            .u(1, 0)
            .u(1, 1)
            .ue(7)
            .nal(0x41);
        assert_eq!(with(pps(false, 26, false, false), bad_mark), None);
        // QP 超出 0–51
        let high = W::default()
            .ue(0)
            .ue(5)
            .ue(0)
            .u(4, 1)
            .u(1, 0)
            .u(1, 0)
            .u(1, 0)
            .se(30)
            .nal(0x41);
        assert_eq!(with(pps(false, 26, false, false), high), None);
        // 截断的片头、截断的参数集、空的 NAL
        assert_eq!(
            with(pps(false, 26, false, false), vec![0, 0, 1, 0x41, 0x80]),
            None
        );
        assert_eq!(with(vec![0, 0, 1, 0x68, 0x80], p.clone()), None);
        let mut q = SliceQp::new();
        assert_eq!(q.frame(&[0, 0, 1, 0x67, 66]).qp, None);
        assert_eq!(q.frame(&[0, 0, 1, 0x09, 0xf0]).qp, None);
        // 指数哥伦布码的前导零超过 31 个；frame_num 位数不合法的 SPS
        assert_eq!(
            with(
                pps(false, 26, false, false),
                vec![0, 0, 1, 0x41, 0, 0, 3, 0, 0, 3, 0, 1]
            ),
            None
        );
        let wide = W::default()
            .u(8, 66)
            .u(16, 0)
            .ue(0)
            .ue(40)
            .ue(2)
            .ue(1)
            .u(1, 0)
            .ue(1)
            .ue(1)
            .u(1, 1)
            .nal(0x67);
        let mut q = SliceQp::new();
        let mut data = wide;
        data.extend(pps(false, 26, false, false));
        data.extend(p);
        assert_eq!(q.frame(&data).qp, None);
    }

    /// 和真的编码器对一遍：openh264 按我们给的 QP 编，码流里读出来的要一样。
    #[cfg(feature = "soft")]
    #[test]
    fn matches_the_qp_openh264_was_told_to_use() {
        use peerdesk_core::screen::Screen;
        use peerdesk_core::video::{FrameHeader, VideoEncoder};
        let mut enc =
            crate::H264Encoder::new(30).with_hardware(|_, _, _, _| Err("测试不用硬件".into()));
        let mut q = SliceQp::new();
        let mut seen = Vec::new();
        for (i, asked) in [30u8, 36, 24, 18, 40].into_iter().enumerate() {
            let mut screen = Screen::new(320, 240, 0x0040_8060);
            screen.fill(
                10,
                10,
                100 + 20 * u16::try_from(i).unwrap(),
                60,
                0x00ff_ffff,
            );
            enc.coarse_next(asked);
            let frame = enc
                .encode(u32::try_from(i).unwrap(), &screen, true, 100_000)
                .unwrap()
                .unwrap();
            let (_, data) = FrameHeader::parse(&frame.payload).unwrap();
            let got = q.frame(data);
            assert_eq!(got.filler_bytes, 0);
            assert_eq!(
                got.qp, frame.qp,
                "第 {i} 帧：码流里的 QP 和编码器报的不一样"
            );
            seen.push(got.qp.unwrap());
        }
        // 第一帧按后端的默认 QP 编（见 PRIME_ABOVE），之后是我们要的
        assert_eq!(seen[1..], [36, 24, 18, 40]);
    }
}
