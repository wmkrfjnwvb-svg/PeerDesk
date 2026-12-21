//! 读 H.264 码流里的 SPS（序列参数集），判断码流接收端解不解得了。和系统无关。
//!
//! 为什么要查：硬件编码器收到“要 Baseline”的请求，不一定老实照办。有的 MFT 对不认的档次不报错，而是悄悄出别的档次
//! 或别的格式（调研文档 `docs/research/R-hw-codec-chrome.md` 的 G5，没有 NVIDIA、AMD 的数据，[推断]）。
//! 控制端黑屏或花屏时被控端什么也不知道，所以在发出第一个关键帧之前核对实际出的码流。
//!
//! # 接收端能解什么：测出来的，不是读文档
//!
//! 最弱的接收端是 OpenH264 软件解码器（所有平台都可能回落到它，`soft.rs`，`openh264` 库 0.9.10）。它**不是**只认
//! 受约束的 Baseline（OpenH264 的 README 和 Chromium 的假设都不是我们的事实）。测量（2026-12，产品负责人的会话）：
//! 用 x264 编 150 帧 1280×720，用我们的 `openh264` 0.9.10 解码，和 ffmpeg 的解码结果逐字节比：
//! - 受约束的 Baseline、Main、High（CABAC、8×8 变换）、High 加 4 个参考帧和加权预测、High 加帧内刷新：
//!   150 帧全部一致，0 处不同；
//! - 只有**带 B 帧的 High** 失败：140 个错误。
//!
//! （测量程序在 `/tmp/claude-0/-home-user-peerdesk/a4149fae-328b-5bde-8281-bf0aeca8fdf1/scratchpad/oh264`，不在仓库里。
//! OpenH264 源码 `au_parser.cpp:943` 也认 `profile_idc` 66、77、88、100，解码器里有 CABAC 和 8×8 变换。）
//!
//! 所以这里的规则：
//! - 接受 `profile_idc` 66（Baseline）、77（Main）、100（High）；Extended（88）、High 10 及以上没测过，不接受；
//! - High 档次要 4:2:0（`chroma_format_idc` 为 1）、8 位；
//! - `frame_mbs_only_flag` 为 0（隔行）没测过，不接受；
//! - 画面不能超过 OpenH264 的上限：每帧 36864 个宏块（5.2 级的 `MaxFS`）。直接数宏块，比看 `level_idc` 可靠
//!   （编码器的级别号可以写得比实际保守或乐观）；
//! - **B 帧**：没有从 SPS 里查的办法（要看片头的 `slice_type`），靠编码器设置不出 B 帧
//!   （`AVEncMPVDefaultBPictureCount` 为 0，加低延迟模式）。**如果以后看到 B 片，必须当作硬件失败**；这一项
//!   现在**没有检查**。
//!
//! Windows 的系统 H.264 解码器（`mf.rs` 的 `MfDecoder`）对“和 Main 兼容”的码流用显卡（DXVA 的 `H264_VLD` 覆盖
//! Main、High；Baseline 要带 `constraint_set1_flag`），不带 set1 的 Baseline 悄悄用 CPU 解（`lib.rs` 的 `sps_profile`
//! 测试）：能解，只是慢，所以只警告。
//! macOS 的 VideoToolbox、Linux 的 VA-API、Android 的 MediaCodec：Baseline、Main、High 都能解。

use crate::annexb;

/// OpenH264 解码器每帧最多这么多宏块（5.2 级的 `MaxFS`，36864）。
pub const MAX_MACROBLOCKS: u64 = 36_864;

/// 从比特流里按位读的读取器（H.264 的 `u(n)`、`ue(v)`、`se(v)`）。读到头返回 `None`。
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> Option<u32> {
        let byte = self.data.get(self.pos / 8)?;
        let shift = 7 - (self.pos % 8);
        self.pos += 1;
        Some(u32::from((byte >> shift) & 1))
    }

    fn flag(&mut self) -> Option<bool> {
        self.bit().map(|b| b == 1)
    }

    /// 无符号指数哥伦布码。超过 32 位的当作读不懂。
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0u32;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let mut rest = 0u32;
        for _ in 0..zeros {
            rest = (rest << 1) | self.bit()?;
        }
        Some((1u32 << zeros) - 1 + rest)
    }

    /// 有符号指数哥伦布码。
    fn se(&mut self) -> Option<i64> {
        let k = i64::from(self.ue()?);
        Some(if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) })
    }
}

/// 去掉防竞争字节（`00 00 03` 里的 `03`）。
fn unescape(rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rbsp.len());
    let mut zeros = 0u32;
    for &b in rbsp {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// 这些档次的 SPS 在 `seq_parameter_set_id` 之后有色度格式、位深和缩放矩阵（H.264 7.3.2.1.1）。
const fn has_chroma_info(profile_idc: u8) -> bool {
    matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    )
}

/// SPS 里的格式字段（头三个字节之后）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpsFormat {
    /// 色度格式：1 是 4:2:0。
    pub chroma_format_idc: u32,
    /// 亮度位深。
    pub bit_depth_luma: u32,
    /// 色度位深。
    pub bit_depth_chroma: u32,
    /// 只有逐行（帧）编码；0 是隔行。
    pub frame_mbs_only: bool,
    /// 每帧的宏块数（宽的宏块数乘高的宏块数，隔行时高乘 2）。
    pub macroblocks: u64,
}

/// 读 `seq_parameter_set_id` 之后的字段，到 `frame_mbs_only_flag` 为止。
fn parse_format(profile_idc: u8, rbsp: &[u8]) -> Option<SpsFormat> {
    let mut r = Bits { data: rbsp, pos: 0 };
    r.ue()?; // seq_parameter_set_id
    let (mut chroma, mut luma_depth, mut chroma_depth) = (1, 8, 8);
    if has_chroma_info(profile_idc) {
        chroma = r.ue()?;
        if chroma == 3 {
            r.bit()?; // separate_colour_plane_flag
        }
        luma_depth = r.ue()?.checked_add(8)?;
        chroma_depth = r.ue()?.checked_add(8)?;
        r.bit()?; // qpprime_y_zero_transform_bypass_flag
        if r.flag()? {
            // seq_scaling_matrix_present_flag：缩放列表，只为跳过
            let lists = if chroma == 3 { 12 } else { 8 };
            for i in 0..lists {
                if r.flag()? {
                    // 缩放列表（H.264 7.3.2.1.1.1）：`nextScale` 变 0 就提前结束，所以要真的算
                    let size = if i < 6 { 16 } else { 64 };
                    let (mut last, mut next) = (8i64, 8i64);
                    for _ in 0..size {
                        if next != 0 {
                            next = (last + r.se()? + 256).rem_euclid(256);
                        }
                        if next != 0 {
                            last = next;
                        }
                    }
                }
            }
        }
    }
    r.ue()?; // log2_max_frame_num_minus4
    match r.ue()? {
        0 => {
            r.ue()?; // log2_max_pic_order_cnt_lsb_minus4
        }
        1 => {
            r.bit()?; // delta_pic_order_always_zero_flag
            r.se()?;
            r.se()?;
            for _ in 0..r.ue()? {
                r.se()?;
            }
        }
        _ => {}
    }
    r.ue()?; // max_num_ref_frames
    r.bit()?; // gaps_in_frame_num_value_allowed_flag
    let width_mbs = u64::from(r.ue()?) + 1;
    let height_units = u64::from(r.ue()?) + 1;
    let frame_mbs_only = r.flag()?;
    let rows = if frame_mbs_only {
        height_units
    } else {
        height_units * 2
    };
    Some(SpsFormat {
        chroma_format_idc: chroma,
        bit_depth_luma: luma_depth,
        bit_depth_chroma: chroma_depth,
        frame_mbs_only,
        macroblocks: width_mbs * rows,
    })
}

/// SPS 里和接收端能不能解有关的字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpsInfo {
    /// 档次：66 Baseline、77 Main、88 Extended、100 High……
    pub profile_idc: u8,
    /// 约束标志那一个字节：最高位是 `constraint_set0_flag`，往下依次是 1 到 5，最低两位保留。
    pub constraint_flags: u8,
    /// 级别乘 10（例如 52 是 5.2 级）；`level_idc` 为 11 且 `constraint_set3_flag` 为 1 是 1b 级。
    pub level_idc: u8,
    /// 格式字段；SPS 被截断、读不下去时为 `None`。
    pub format: Option<SpsFormat>,
}

impl SpsInfo {
    /// 从一个 SPS NAL（含头一个字节，不含起始码）读。不是 SPS 或太短时为 `None`。
    #[must_use]
    pub fn parse(nal: &[u8]) -> Option<Self> {
        if annexb::nal_type(nal) != annexb::NAL_SPS {
            return None;
        }
        // 这三个字节里不会出现防竞争字节（0x000003）：档次号不是 0，不会有两个连续的 0
        let [_, profile_idc, constraint_flags, level_idc, rest @ ..] = nal else {
            return None;
        };
        Some(Self {
            profile_idc: *profile_idc,
            constraint_flags: *constraint_flags,
            level_idc: *level_idc,
            format: parse_format(*profile_idc, &unescape(rest)),
        })
    }

    /// 第 `n`（0 到 5）个约束标志。
    #[must_use]
    pub const fn constraint_set(&self, n: u8) -> bool {
        n <= 5 && self.constraint_flags & (0x80 >> n) != 0
    }

    /// 档次的名字，写日志用。
    #[must_use]
    pub fn profile_name(&self) -> String {
        match self.profile_idc {
            66 if self.constraint_set(1) => "受约束的 Baseline".to_owned(),
            66 => "Baseline".to_owned(),
            77 => "Main".to_owned(),
            88 => "Extended".to_owned(),
            100 => "High".to_owned(),
            110 => "High 10".to_owned(),
            122 => "High 4:2:2".to_owned(),
            244 => "High 4:4:4".to_owned(),
            other => format!("档次 {other}"),
        }
    }

    /// 一行说明：档次、约束标志、级别、格式。
    #[must_use]
    pub fn describe(&self) -> String {
        let format = self.format.map_or_else(
            || "格式字段读不出".to_owned(),
            |f| {
                format!(
                    "色度格式 {}，位深 {}/{}，{}，每帧 {} 个宏块",
                    f.chroma_format_idc,
                    f.bit_depth_luma,
                    f.bit_depth_chroma,
                    if f.frame_mbs_only { "逐行" } else { "隔行" },
                    f.macroblocks
                )
            },
        );
        format!(
            "{}（profile_idc {}，约束标志 {:#04x}，级别 {}.{}，{format}）",
            self.profile_name(),
            self.profile_idc,
            self.constraint_flags,
            self.level_idc / 10,
            self.level_idc % 10
        )
    }
}

/// 在 Annex B 码流里找第一个 SPS 读出来。
#[must_use]
pub fn find_sps(data: &[u8]) -> Option<SpsInfo> {
    annexb::nal_units(data).into_iter().find_map(SpsInfo::parse)
}

/// 接收端能不能解这个码流。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileCheck {
    /// 所有接收端都能解，Windows 的系统解码器也能用显卡。
    Fine,
    /// 能解，但有的接收端会变慢，或者有字段读不出没法核对（原因）：只警告。
    Slow(String),
    /// 最弱的接收端（OpenH264）解不了（原因）：算硬件编码器失败。
    Unusable(String),
}

/// 按上面“接收端能解什么”检查一个 SPS。
#[must_use]
pub fn check_for_receivers(sps: &SpsInfo) -> ProfileCheck {
    if !matches!(sps.profile_idc, 66 | 77 | 100) {
        return ProfileCheck::Unusable(format!(
            "出的是 {}，接收端的软件解码器（OpenH264）只测过 Baseline、Main、High（profile_idc 66、77、100）",
            sps.describe()
        ));
    }
    let Some(format) = sps.format else {
        return ProfileCheck::Slow(format!(
            "出的是 {}：SPS 后面的字段读不出，没法核对色度格式、位深、隔行和画面大小",
            sps.describe()
        ));
    };
    if format.chroma_format_idc != 1 || format.bit_depth_luma != 8 || format.bit_depth_chroma != 8 {
        return ProfileCheck::Unusable(format!(
            "出的是 {}，接收端只测过 4:2:0、8 位",
            sps.describe()
        ));
    }
    if !format.frame_mbs_only {
        return ProfileCheck::Unusable(format!(
            "出的是 {}，隔行编码（frame_mbs_only_flag 为 0）接收端没测过",
            sps.describe()
        ));
    }
    if format.macroblocks > MAX_MACROBLOCKS {
        return ProfileCheck::Unusable(format!(
            "画面每帧 {} 个宏块，超过接收端软件解码器（OpenH264）的上限 {MAX_MACROBLOCKS}",
            format.macroblocks
        ));
    }
    // DXVA 的 H.264 解码（`H264_VLD`）覆盖 Main、High；Baseline 只有“和 Main 兼容”的（带 constraint_set1_flag）
    // 才走显卡，否则系统解码器悄悄用 CPU 解。所以只有不带 set1 的 Baseline 算“慢”。
    if sps.profile_idc == 66 && !sps.constraint_set(1) {
        return ProfileCheck::Slow(format!(
            "出的是 {}，Baseline 没带 constraint_set1_flag（不和 Main 兼容）：能解，但接收端是 Windows 时，系统解码器会改用 CPU 解",
            sps.describe()
        ));
    }
    ProfileCheck::Fine
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
    use super::*;

    /// 写比特流（测试用）。
    #[derive(Default)]
    struct W {
        bits: Vec<bool>,
    }

    impl W {
        fn u(&mut self, n: u32, v: u32) {
            for i in (0..n).rev() {
                self.bits.push((v >> i) & 1 == 1);
            }
        }
        fn ue(&mut self, v: u32) {
            let x = v + 1;
            let len = 32 - x.leading_zeros();
            self.u(len - 1, 0);
            self.u(len, x);
        }
        fn se(&mut self, v: i32) {
            let m = v.unsigned_abs();
            self.ue(if v > 0 { 2 * m - 1 } else { 2 * m });
        }
        fn bytes(&self) -> Vec<u8> {
            let mut bits = self.bits.clone();
            bits.push(true); // rbsp_stop_one_bit
            while !bits.len().is_multiple_of(8) {
                bits.push(false);
            }
            bits.chunks(8)
                .map(|c| c.iter().fold(0u8, |a, b| (a << 1) | u8::from(*b)))
                .collect()
        }
    }

    /// 一个 SPS 的参数。
    struct P {
        profile: u8,
        flags: u8,
        level: u8,
        chroma: u32,
        depth: u32,
        scaling: bool,
        poc_type: u32,
        w_mbs: u32,
        h_units: u32,
        frame_mbs_only: bool,
    }

    impl P {
        fn new(profile: u8, flags: u8, level: u8) -> Self {
            Self {
                profile,
                flags,
                level,
                chroma: 1,
                depth: 8,
                scaling: false,
                poc_type: 0,
                w_mbs: 80,
                h_units: 45,
                frame_mbs_only: true,
            }
        }
        /// 带起始码的 Annex B SPS，后面跟一个 PPS。
        fn annexb(&self) -> Vec<u8> {
            let mut w = W::default();
            w.ue(0);
            if has_chroma_info(self.profile) {
                w.ue(self.chroma);
                if self.chroma == 3 {
                    w.u(1, 0);
                }
                w.ue(self.depth - 8);
                w.ue(self.depth - 8);
                w.u(1, 0);
                w.u(1, u32::from(self.scaling));
                if self.scaling {
                    // 第一个列表：全 8 的列表，delta 为 0；第二个列表：第二个值让 nextScale 变 0，提前结束
                    w.u(1, 1);
                    for _ in 0..16 {
                        w.se(0);
                    }
                    w.u(1, 1);
                    w.se(-8);
                    for _ in 2..8 {
                        w.u(1, 0);
                    }
                }
            }
            w.ue(0);
            w.ue(self.poc_type);
            match self.poc_type {
                0 => w.ue(0),
                1 => {
                    w.u(1, 0);
                    w.se(-3);
                    w.se(2);
                    w.ue(2);
                    w.se(1);
                    w.se(-1);
                }
                _ => {}
            }
            w.ue(1);
            w.u(1, 0);
            w.ue(self.w_mbs - 1);
            w.ue(self.h_units - 1);
            w.u(1, u32::from(self.frame_mbs_only));
            if !self.frame_mbs_only {
                w.u(1, 0);
            }
            let mut out = vec![0, 0, 0, 1, 0x67, self.profile, self.flags, self.level];
            out.extend(w.bytes());
            out.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xce]);
            out
        }
    }

    fn check(p: &P) -> ProfileCheck {
        check_for_receivers(&find_sps(&p.annexb()).unwrap())
    }

    #[test]
    fn parses_profile_flags_level_and_format() {
        let sps = find_sps(&P::new(66, 0xc0, 31).annexb()).unwrap();
        assert_eq!(sps.profile_idc, 66);
        assert!(sps.constraint_set(0) && sps.constraint_set(1) && !sps.constraint_set(2));
        assert_eq!(sps.level_idc, 31);
        assert!(!sps.constraint_set(6), "只有 0 到 5");
        assert_eq!(sps.profile_name(), "受约束的 Baseline");
        let f = sps.format.unwrap();
        assert_eq!((f.chroma_format_idc, f.bit_depth_luma), (1, 8));
        assert!(f.frame_mbs_only);
        assert_eq!(f.macroblocks, 80 * 45);
        let text = sps.describe();
        assert!(
            text.contains("3.1")
                && text.contains("66")
                && text.contains("0xc0")
                && text.contains("3600")
        );
    }

    #[test]
    fn high_profile_fields_and_scaling_lists_are_skipped_correctly() {
        let mut p = P::new(100, 0, 40);
        assert_eq!(
            find_sps(&p.annexb()).unwrap().format.unwrap().macroblocks,
            3600
        );
        // 缩放矩阵里有“提前结束”的列表，后面的字段照样读对
        p.scaling = true;
        p.w_mbs = 120;
        p.h_units = 68;
        assert_eq!(
            find_sps(&p.annexb()).unwrap().format.unwrap().macroblocks,
            120 * 68
        );
        // 图像顺序类型 1 带一串偏移
        p.poc_type = 1;
        assert_eq!(
            find_sps(&p.annexb()).unwrap().format.unwrap().macroblocks,
            120 * 68
        );
    }

    #[test]
    fn emulation_prevention_bytes_are_removed() {
        assert_eq!(unescape(&[0, 0, 3, 1, 0, 0, 3]), vec![0, 0, 1, 0, 0]);
        assert_eq!(unescape(&[1, 3, 0, 3]), vec![1, 3, 0, 3]);
        // 宽 256 个宏块减 1 = 255：ue 编码里会出现连续的 0，真实码流里会被加上 03
        let mut p = P::new(66, 0xc0, 40);
        p.w_mbs = 1;
        p.h_units = 1;
        let mut data = p.annexb();
        // 在 SPS 里手工加一个防竞争字节不改变读出的值：把整段 SPS 体重新转义
        let body_start = 8;
        let body_end = data.len() - 6;
        let body = data[body_start..body_end].to_vec();
        let mut escaped = Vec::new();
        let mut zeros = 0;
        for b in body {
            if zeros >= 2 && b <= 3 {
                escaped.push(3);
                zeros = 0;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            escaped.push(b);
        }
        data.splice(body_start..body_end, escaped);
        assert_eq!(find_sps(&data).unwrap().format.unwrap().macroblocks, 1);
    }

    #[test]
    fn finds_sps_after_other_nals_and_short_start_code() {
        let mut data = vec![0, 0, 0, 1, 0x09, 0xf0];
        data.extend_from_slice(&P::new(77, 0x40, 40).annexb()[1..]);
        let sps = find_sps(&data).unwrap();
        assert_eq!(sps.profile_idc, 77);
        assert_eq!(sps.profile_name(), "Main");
    }

    #[test]
    fn no_sps_or_truncated_sps() {
        assert_eq!(find_sps(&[]), None);
        assert_eq!(find_sps(&[0, 0, 0, 1, 0x65, 0x88, 0x84]), None);
        assert_eq!(find_sps(&[0, 0, 0, 1, 0x67, 66]), None);
        assert_eq!(SpsInfo::parse(&[]), None);
        assert_eq!(SpsInfo::parse(&[0x68, 66, 0xc0, 31]), None);
        // 头三个字节有，后面的字段被截断：格式读不出
        let sps = find_sps(&[0, 0, 0, 1, 0x67, 66, 0xc0, 31]).unwrap();
        assert_eq!(sps.format, None);
        assert!(sps.describe().contains("读不出"));
        assert!(matches!(check_for_receivers(&sps), ProfileCheck::Slow(_)));
        // 档次不对的，不管字段读不读得出都不接受
        let bad = SpsInfo::parse(&[0x67, 88, 0, 40]).unwrap();
        assert!(matches!(
            check_for_receivers(&bad),
            ProfileCheck::Unusable(_)
        ));
    }

    #[test]
    fn profile_names() {
        let name = |idc| SpsInfo::parse(&[0x67, idc, 0, 40]).unwrap().profile_name();
        assert_eq!(name(66), "Baseline");
        assert_eq!(name(77), "Main");
        assert_eq!(name(88), "Extended");
        assert_eq!(name(100), "High");
        assert_eq!(name(110), "High 10");
        assert_eq!(name(122), "High 4:2:2");
        assert_eq!(name(244), "High 4:4:4");
        assert_eq!(name(7), "档次 7");
    }

    #[test]
    fn constrained_baseline_is_fine() {
        assert_eq!(check(&P::new(66, 0xc0, 42)), ProfileCheck::Fine);
        assert_eq!(check(&P::new(66, 0x40, 52)), ProfileCheck::Fine);
        // 级别号不看：画面不大就行
        assert_eq!(check(&P::new(66, 0xc0, 60)), ProfileCheck::Fine);
    }

    #[test]
    fn baseline_without_set1_is_slow_on_windows_main_and_high_are_fine() {
        let ProfileCheck::Slow(why) = check(&P::new(66, 0x00, 40)) else {
            panic!("不带 set1 的 Baseline 应该能解、只是 Windows 上慢");
        };
        assert!(why.contains("CPU") && why.contains("constraint_set1_flag"));
        for p in [P::new(77, 0x40, 40), P::new(77, 0, 40), P::new(100, 0, 40)] {
            assert_eq!(check(&p), ProfileCheck::Fine, "{}", p.profile);
        }
    }

    #[test]
    fn untested_profiles_are_unusable() {
        for idc in [88, 110, 122, 244] {
            let ProfileCheck::Unusable(why) = check(&P::new(idc, 0, 40)) else {
                panic!("{idc} 应该不接受");
            };
            assert!(why.contains("OpenH264"));
        }
    }

    #[test]
    fn format_limits() {
        let mut p = P::new(100, 0, 40);
        p.chroma = 3;
        assert!(matches!(check(&p), ProfileCheck::Unusable(w) if w.contains("4:2:0")));
        p.chroma = 2;
        assert!(matches!(check(&p), ProfileCheck::Unusable(_)));
        let mut p = P::new(100, 0, 40);
        p.depth = 10;
        assert!(matches!(check(&p), ProfileCheck::Unusable(w) if w.contains("8 位")));
        let mut p = P::new(66, 0xc0, 40);
        p.frame_mbs_only = false;
        assert!(matches!(check(&p), ProfileCheck::Unusable(w) if w.contains("隔行")));
    }

    #[test]
    fn macroblock_limit_is_checked_by_size_not_level() {
        // 5.2 级的上限 36864 个宏块：刚好 4096×2304（256×144）
        let mut p = P::new(66, 0xc0, 52);
        p.w_mbs = 256;
        p.h_units = 144;
        assert_eq!(check(&p), ProfileCheck::Fine);
        p.h_units = 145;
        let ProfileCheck::Unusable(why) = check(&p) else {
            panic!("超过上限");
        };
        assert!(why.contains("36864"));
        // 级别号写得再保守也不放过
        p.level = 10;
        assert!(matches!(check(&p), ProfileCheck::Unusable(_)));
    }
}
