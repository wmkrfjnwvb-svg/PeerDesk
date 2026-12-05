//! 读 H.264 码流里的 SPS（序列参数集）头几个字节：档次、约束标志、级别，判断码流接收端解不解得了。和系统无关。
//!
//! 为什么要查：硬件编码器收到“要 Baseline”的请求，不一定老实照办。有的 MFT 对不认的档次不报错，而是悄悄出 Main 或
//! High（带 CABAC）的码流（调研文档 `docs/research/R-hw-codec-chrome.md` 的 G5，没有 NVIDIA、AMD 的数据，[推断]）。
//! Chromium 对这类问题的办法是按厂商跳过有问题的编码器（见 [`crate::gpu_quirks::skip_for_constrained_baseline`]），
//! 我们再加一道运行时检查：看实际出的码流。
//!
//! 接收端的要求（按最弱的那条算）：
//! - **OpenH264 软件解码器**（所有平台都可能回落到它，`soft.rs`）：只认受约束的 Baseline、最高 5.2 级
//!   （OpenH264 README，`docs/research/Q-redesign/industry-hires-quality.md` 第 151 行）。**这是最弱的一条**；
//! - Windows 的系统 H.264 解码器（Media Foundation，`mf.rs` 的 `MfDecoder`）：只对“和 Main 兼容”的码流用显卡（DXVA），
//!   Baseline 要带 `constraint_set1_flag`，否则悄悄用 CPU 解（`lib.rs` 的 `sps_profile` 测试）；
//! - macOS 的 VideoToolbox、Linux 的 VA-API、Android 的 MediaCodec：Baseline、Main、High 都能解，不是约束。
//!
//! 所以：解不了的（出了 Main、High，或者级别超过 5.2）算硬件编码器失败；能解但 Windows 上会走 CPU 的
//! （Baseline 没带 `constraint_set1_flag`）只警告。

use crate::annexb;

/// SPS 开头的几个字段（H.264 7.3.2.1.1：`profile_idc`、`constraint_set0..5_flag` 加 2 位保留、`level_idc`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpsInfo {
    /// 档次：66 Baseline、77 Main、88 Extended、100 High……
    pub profile_idc: u8,
    /// 约束标志那一个字节：最高位是 `constraint_set0_flag`，往下依次是 1 到 5，最低两位保留。
    pub constraint_flags: u8,
    /// 级别乘 10（例如 52 是 5.2 级）；`level_idc` 为 11 且 `constraint_set3_flag` 为 1 是 1b 级。
    pub level_idc: u8,
}

impl SpsInfo {
    /// 从一个 SPS NAL（含头一个字节，不含起始码）读。不是 SPS 或太短时为 `None`。
    #[must_use]
    pub fn parse(nal: &[u8]) -> Option<Self> {
        if annexb::nal_type(nal) != annexb::NAL_SPS {
            return None;
        }
        // 这三个字节里不会出现防竞争字节（0x000003）：档次号不是 0，不会有两个连续的 0
        let [_, profile_idc, constraint_flags, level_idc, ..] = nal else {
            return None;
        };
        Some(Self {
            profile_idc: *profile_idc,
            constraint_flags: *constraint_flags,
            level_idc: *level_idc,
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

    /// 一行说明：档次、约束标志、级别。
    #[must_use]
    pub fn describe(&self) -> String {
        format!(
            "{}（profile_idc {}，约束标志 {:#04x}，级别 {}.{}）",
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
    /// 能解，但有的接收端会变慢（原因）：只警告。
    Slow(String),
    /// 最弱的接收端（OpenH264）解不了（原因）：算硬件编码器失败。
    Unusable(String),
}

/// OpenH264 解码器的最高级别（5.2 级）。
const MAX_LEVEL_IDC: u8 = 52;

/// 按上面“接收端的要求”检查一个 SPS。
#[must_use]
pub fn check_for_receivers(sps: &SpsInfo) -> ProfileCheck {
    // 码流里的工具不超过 Baseline：档次是 Baseline，或者 Main、Extended 但声明了 `constraint_set0_flag`
    // （“码流同时符合 Baseline”）
    let baseline_tools = match sps.profile_idc {
        66 => true,
        77 | 88 => sps.constraint_set(0),
        _ => false,
    };
    if !baseline_tools {
        return ProfileCheck::Unusable(format!(
            "出的是 {}，接收端的软件解码器（OpenH264）只认受约束的 Baseline",
            sps.describe()
        ));
    }
    if sps.level_idc > MAX_LEVEL_IDC {
        return ProfileCheck::Unusable(format!(
            "级别 {}.{} 超过接收端软件解码器（OpenH264）的上限 5.2 级",
            sps.level_idc / 10,
            sps.level_idc % 10
        ));
    }
    if sps.profile_idc == 66 && !sps.constraint_set(1) {
        return ProfileCheck::Slow(format!(
            "出的是 {}，没带 constraint_set1_flag（不是受约束的 Baseline）：接收端是 Windows 时，系统解码器会改用 CPU 解",
            sps.describe()
        ));
    }
    ProfileCheck::Fine
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
    use super::*;

    /// 拼一个 Annex B 的 SPS：起始码 + 头字节 0x67 + 档次、约束标志、级别 + 一点后续字节。
    fn stream(profile: u8, flags: u8, level: u8) -> Vec<u8> {
        vec![
            0, 0, 0, 1, 0x67, profile, flags, level, 0xda, 0x01, 0x40, 0, 0, 0, 1, 0x68, 0xce,
        ]
    }

    #[test]
    fn parses_profile_flags_and_level() {
        let sps = find_sps(&stream(66, 0xc0, 31)).unwrap();
        assert_eq!(sps.profile_idc, 66);
        assert!(sps.constraint_set(0) && sps.constraint_set(1) && !sps.constraint_set(2));
        assert_eq!(sps.level_idc, 31);
        assert!(!sps.constraint_set(6), "只有 0 到 5");
        assert_eq!(sps.profile_name(), "受约束的 Baseline");
        let text = sps.describe();
        assert!(text.contains("3.1") && text.contains("66") && text.contains("0xc0"));
    }

    #[test]
    fn finds_sps_after_other_nals_and_short_start_code() {
        // 先是 AUD，再是三字节起始码的 SPS，再是 PPS
        let mut data = vec![0, 0, 0, 1, 0x09, 0xf0];
        data.extend_from_slice(&[0, 0, 1, 0x67, 77, 0x40, 40, 0xaa]);
        data.extend_from_slice(&[0, 0, 1, 0x68, 0xce, 0x38]);
        let sps = find_sps(&data).unwrap();
        assert_eq!(sps.profile_idc, 77);
        assert_eq!(sps.profile_name(), "Main");
    }

    #[test]
    fn no_sps_or_truncated_sps() {
        assert_eq!(find_sps(&[]), None);
        // 只有 IDR 片，没有 SPS
        assert_eq!(find_sps(&[0, 0, 0, 1, 0x65, 0x88, 0x84]), None);
        // SPS 被截断（档次之后就没了）
        assert_eq!(find_sps(&[0, 0, 0, 1, 0x67, 66]), None);
        assert_eq!(SpsInfo::parse(&[]), None);
        // 不是 SPS 的 NAL
        assert_eq!(SpsInfo::parse(&[0x68, 66, 0xc0, 31]), None);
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

    fn check(profile: u8, flags: u8, level: u8) -> ProfileCheck {
        check_for_receivers(&find_sps(&stream(profile, flags, level)).unwrap())
    }

    #[test]
    fn constrained_baseline_is_fine() {
        // OpenH264、Intel Quick Sync 一类的输出：66，constraint_set0 和 set1 都带
        assert_eq!(check(66, 0xc0, 42), ProfileCheck::Fine);
        assert_eq!(check(66, 0x40, 52), ProfileCheck::Fine, "5.2 级刚好");
    }

    #[test]
    fn baseline_without_set1_is_slow_but_usable() {
        let ProfileCheck::Slow(why) = check(66, 0x00, 40) else {
            panic!("应该是 Slow");
        };
        assert!(why.contains("constraint_set1_flag") && why.contains("CPU"));
    }

    #[test]
    fn main_and_high_are_unusable() {
        for (idc, flags) in [
            (77, 0x40),
            (77, 0x00),
            (88, 0x00),
            (100, 0x00),
            (110, 0x00),
            (244, 0x00),
        ] {
            let ProfileCheck::Unusable(why) = check(idc, flags, 40) else {
                panic!("{idc} 应该解不了");
            };
            assert!(why.contains("OpenH264") && why.contains("受约束的 Baseline"));
        }
        // 档次是 Main 但声明了“同时符合 Baseline”（constraint_set0）：工具不超过 Baseline，能解
        assert_eq!(check(77, 0x80, 40), ProfileCheck::Fine);
        assert_eq!(check(88, 0x80, 40), ProfileCheck::Fine);
    }

    #[test]
    fn level_above_5_2_is_unusable() {
        let ProfileCheck::Unusable(why) = check(66, 0xc0, 60) else {
            panic!("6.0 级应该解不了");
        };
        assert!(why.contains("6.0") && why.contains("5.2"));
        assert!(matches!(check(66, 0xc0, 53), ProfileCheck::Unusable(_)));
    }
}
