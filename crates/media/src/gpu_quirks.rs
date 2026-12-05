//! 显卡身份、驱动问题清单（黑名单）和各家显卡的 H.264 编码怪癖。和系统无关，Linux 上有完整单元测试；
//! Windows 的 Media Foundation 胶水（`mf.rs`）和采集的显卡转换（`crates/platform/src/wingpu.rs`）拿显卡的身份来查，
//! 命中的规则变成一组“工作区标志”（[`Workarounds`]），代码按标志绕开有问题的路径，并把原因写进日志。
//!
//! 移植自 Chromium（BSD-3-Clause，见 `THIRD_PARTY_NOTICES.md`）。**移植的版本：`b620a4358dba923494ff8ab332778726579c28ab`
//! （2026-11-28）**；以后要对照 Chrome 对驱动问题清单和厂商怪癖的修改，从这个提交往后比。
//! [`TABLE`] 每个条目的 `id` 就是 `gpu_driver_bug_list.json` 里的 `id`，`bugs` 是它的 `cr_bugs`。
//! 来源文件：
//! - 厂商识别、各厂商最小分辨率、`MF_VIDEO_MAX_MB_PER_SEC` 换算、最大分辨率：
//!   `media/gpu/windows/mf_video_encoder_util.cc`（`GetDriverVendor`、`GetMinResolution`、
//!   `GetMaxFramerateAndResolutionsFromMFT`、`CalculateMaxFramerateFromMacroBlocksPerSecond`）和
//!   `mf_video_encoder_util.h`（`kLegacy2K/4KMaxFramerateAndResolution`、`kDefaultMinResolution`）；
//! - 尺寸是否允许：`media/gpu/windows/media_foundation_video_encode_accelerator_win.cc` 的 `IsFrameSizeAllowed`；
//! - 厂商分支：同一个文件的 `ActivateAsyncEncoder`（受约束 Baseline 跳过 NVIDIA，crbug 1088650）、
//!   `SetEncoderModes`（场景属性：Intel 屏幕内容设远程桌面、高通设 `CameraRecord`，crbug 336592435、343757695）；
//! - 驱动问题清单：`gpu/config/gpu_driver_bug_list.json` 里和 Windows 视频编码、解码、Media Foundation、
//!   D3D11 视频处理、NV12 零拷贝有关的条目（下面 [`TABLE`]）；
//! - 版本比较的规则：`gpu/config/gpu_control_list.cc` 的 `Version::Contains`、`Version::Compare`、
//!   `ProcessVersionString`（含 Intel、NVIDIA 驱动版本的两种换算）；
//! - 驱动版本的读法：`gpu/config/gpu_info_collector_win.cc` 的 `DriverVersionToString`
//!   （`IDXGIAdapter::CheckInterfaceSupport` 给的 UMD 版本，高 16 位在前）。
//!
//! 和 Chromium 不同的地方（都有理由）：
//! - Chromium 对“当前活动的那块显卡”查表；这里对**编码器所在的那块显卡**查，双显卡笔记本上更准；
//! - 清单里**只留我们有代码会用到的工作区**。Chromium 的条目里还有动态纹理、NV12 上传、`UpdateSubresource1`、
//!   叠加层、解码进数组纹理、VP9/HEVC/AV1、D3D12 编码、受保护内容等，我们的链路没有这些用法，抄进来也没有代码读，
//!   见 [`NOT_PORTED`]；
//! - Intel 的条目（`vendor_id == 0x8086`）命中时**只记日志、不生效**（见 [`is_held`]）：Intel Quick Sync 这条路是实测过的，
//!   产品负责人没决定之前，不让从 Chromium 抄来的规则改变它的行为；
//! - 打不开的原因都用中文写进日志，不静默降级（CLAUDE.md）。

use std::cmp::Ordering;

/// PCI 厂商号：Intel。
pub const VENDOR_INTEL: u32 = 0x8086;
/// PCI 厂商号：NVIDIA。
pub const VENDOR_NVIDIA: u32 = 0x10de;
/// PCI 厂商号：AMD。
pub const VENDOR_AMD: u32 = 0x1002;
/// 厂商号：高通（ASCII "QCOM" 按小端读）。
pub const VENDOR_QUALCOMM: u32 = 0x4d4f_4351;

/// 显卡厂商（编码器所属）。对应 Chromium 的 `DriverVendor`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    /// NVIDIA（NVENC）。
    Nvidia,
    /// Intel（Quick Sync）。
    Intel,
    /// AMD（AMF）。
    Amd,
    /// 高通（Adreno）。
    Qualcomm,
    /// 其他或者读不到。
    Other,
}

impl Vendor {
    /// 按 PCI 厂商号（DXGI 的 `VendorId`）认。
    #[must_use]
    pub const fn from_pci(id: u32) -> Self {
        match id {
            VENDOR_NVIDIA => Self::Nvidia,
            VENDOR_INTEL => Self::Intel,
            VENDOR_AMD => Self::Amd,
            VENDOR_QUALCOMM => Self::Qualcomm,
            _ => Self::Other,
        }
    }

    /// 按 MFT 激活对象上 `MFT_ENUM_HARDWARE_VENDOR_ID_Attribute` 的文字认（形如 `VEN_10DE`）。
    /// 照 Chromium 的 `GetDriverVendor`：长度不是 8 就是“其他”，比较不分大小写。
    #[must_use]
    pub fn from_mft_vendor_id(text: &str) -> Self {
        if text.chars().count() != 8 {
            return Self::Other;
        }
        let is = |want: &str| text.eq_ignore_ascii_case(want);
        if is("VEN_10DE") {
            Self::Nvidia
        } else if is("VEN_1002") {
            Self::Amd
        } else if is("VEN_8086") {
            Self::Intel
        } else if is("VEN_QCOM") {
            Self::Qualcomm
        } else {
            Self::Other
        }
    }

    /// PCI 厂商号（"其他"为 0）。
    #[must_use]
    pub const fn pci_id(self) -> u32 {
        match self {
            Self::Nvidia => VENDOR_NVIDIA,
            Self::Intel => VENDOR_INTEL,
            Self::Amd => VENDOR_AMD,
            Self::Qualcomm => VENDOR_QUALCOMM,
            Self::Other => 0,
        }
    }

    /// 日志里的名字。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Nvidia => "NVIDIA",
            Self::Intel => "Intel",
            Self::Amd => "AMD",
            Self::Qualcomm => "高通",
            Self::Other => "其他厂商",
        }
    }
}

/// 一块显卡的身份：查驱动问题清单、写日志用。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GpuIdentity {
    /// PCI 厂商号（DXGI `VendorId`）。
    pub vendor_id: u32,
    /// PCI 设备号（DXGI `DeviceId`）。
    pub device_id: u32,
    /// 驱动版本（四段，Windows 上是 UMD 版本，见 [`driver_version_from_umd`]）；读不到时为 `None`。
    pub driver_version: Option<[u32; 4]>,
    /// 系统版本：主、次、编译号、补丁号（`RtlGetVersion`）；读不到时为 `None`。
    pub os_version: Option<[u32; 4]>,
    /// 显卡描述（DXGI `Description`），日志用，不参与匹配。
    pub description: String,
}

impl GpuIdentity {
    /// 厂商。
    #[must_use]
    pub const fn vendor(&self) -> Vendor {
        Vendor::from_pci(self.vendor_id)
    }

    /// 驱动版本写成 `a.b.c.d`；读不到写“未知”。
    #[must_use]
    pub fn driver_text(&self) -> String {
        version_text(self.driver_version)
    }

    /// 系统版本写成 `a.b.c.d`；读不到写“未知”。
    #[must_use]
    pub fn os_text(&self) -> String {
        version_text(self.os_version)
    }

    /// 一行说明：描述、厂商号、设备号、驱动、系统（写进日志）。
    #[must_use]
    pub fn describe(&self) -> String {
        format!(
            "{}（{}，PCI {:04x}:{:04x}，驱动 {}，系统 {}）",
            if self.description.is_empty() {
                "未知显卡"
            } else {
                &self.description
            },
            self.vendor().name(),
            self.vendor_id,
            self.device_id,
            self.driver_text(),
            self.os_text()
        )
    }
}

fn version_text(v: Option<[u32; 4]>) -> String {
    v.map_or_else(
        || "未知".to_owned(),
        |[a, b, c, d]| format!("{a}.{b}.{c}.{d}"),
    )
}

/// `IDXGIAdapter::CheckInterfaceSupport(IDXGIDevice)` 给的 64 位 UMD 版本 → 四段驱动版本。
/// 照 Chromium `DriverVersionToString`：`LARGE_INTEGER` 的高 32 位拆成前两段，低 32 位拆成后两段，每段 16 位。
#[must_use]
pub fn driver_version_from_umd(raw: i64) -> [u32; 4] {
    let bits = u64::from_ne_bytes(raw.to_ne_bytes());
    let part = |shift: u32| u32::try_from((bits >> shift) & 0xffff).unwrap_or(0);
    [part(48), part(32), part(16), part(0)]
}

/// 显卡 LUID（`LowPart` 在低 32 位、`HighPart` 在高 32 位，和采集那边一样）写成 `MFT_ENUM_ADAPTER_LUID` 的二进制属性值：
/// 8 个字节，就是 Windows `LUID` 结构在内存里的样子（先 `LowPart`、后 `HighPart`，小端）。
#[must_use]
pub const fn luid_to_blob(luid: u64) -> [u8; 8] {
    luid.to_le_bytes()
}

/// 读 `MFT_ENUM_ADAPTER_LUID` 的二进制属性值。照 Chromium：属性大小不是 `LUID` 的 8 个字节就当没有
/// （`out_size != sizeof(LUID)`）；`MFTEnumEx` 在多显卡时不填它，微软文档写这个属性是 LUID 块，不是 64 位整数
/// （`GetUINT64` 读不到）。
#[must_use]
pub fn luid_from_blob(bytes: &[u8]) -> Option<u64> {
    <[u8; 8]>::try_from(bytes).ok().map(u64::from_le_bytes)
}

// ---------------------------------------------------------------------------------------------
// 工作区标志
// ---------------------------------------------------------------------------------------------

/// 一组工作区标志：命中的驱动问题清单条目合在一起。每个标志都有代码读它（见各标志的说明）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Workarounds(u32);

impl Workarounds {
    /// 没有任何标志。
    pub const NONE: Self = Self(0);
    /// 不用这块显卡的硬件 H.264 编码器（Chromium `disable_accelerated_h264_encode`）。读：`mf.rs` 打开编码器前。
    pub const NO_HARDWARE_ENCODE: Self = Self(1);
    /// 不用“质量模式 + 逐帧 QP”，用恒定码率（Chromium `disable_h264_accelerator_sw_brc`：软件码控）。读：`mf.rs` 设码控。
    pub const NO_QP_MODE: Self = Self(1 << 1);
    /// 不在显卡上直接交画面（共享 NV12 纹理），读回内存再交（Chromium `disable_dxgi_zero_copy_video`）。
    /// 读：`mf.rs` 的 `gpu_input`。
    pub const NO_TEXTURE_INPUT: Self = Self(1 << 2);
    /// 采集端的 D3D11 视频处理器不做缩放（Chromium `disable_vp_scaling`）：要缩放时改在 CPU 上转。
    /// 读：`wingpu.rs` 的 `GpuConverter::new`。
    pub const NO_VIDEO_PROCESSOR_SCALING: Self = Self(1 << 3);
    /// 采集端不用 D3D11 视频处理器转 BGRA→NV12（Chromium `disable_media_foundation_d3d_video_processing`）：
    /// 改在 CPU 上转。读：`wingpu.rs` 的 `GpuConverter::new`。
    pub const NO_GPU_COLOR_CONVERT: Self = Self(1 << 4);
    /// 解码不给系统解码器 D3D11 设备（Chromium `disable_d3d11_video_decoder`）：在 CPU 上解。读：`mf.rs` 的 `MfDecoder::open`。
    pub const NO_D3D11_DECODE: Self = Self(1 << 5);

    /// 合并两组标志。
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// 有没有 `other` 里的全部标志。
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// 一个标志都没有。
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// 标志的名字（日志用）。
    #[must_use]
    pub fn names(self) -> Vec<&'static str> {
        const ALL: [(Workarounds, &str); 6] = [
            (Workarounds::NO_HARDWARE_ENCODE, "不用硬件编码"),
            (Workarounds::NO_QP_MODE, "不用逐帧 QP（改恒定码率）"),
            (Workarounds::NO_TEXTURE_INPUT, "不在显卡上直接交画面"),
            (
                Workarounds::NO_VIDEO_PROCESSOR_SCALING,
                "采集端不用视频处理器缩放",
            ),
            (
                Workarounds::NO_GPU_COLOR_CONVERT,
                "采集端不用视频处理器转色",
            ),
            (Workarounds::NO_D3D11_DECODE, "解码不用 D3D11"),
        ];
        ALL.iter()
            .filter(|(flag, _)| self.contains(*flag))
            .map(|(_, name)| *name)
            .collect()
    }
}

// ---------------------------------------------------------------------------------------------
// 版本规则（Chromium `GpuControlList::Version`）
// ---------------------------------------------------------------------------------------------

/// 比较运算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// 等于（只比规则写出的那几段）。
    Eq,
    /// 小于。
    Lt,
    /// 小于等于。
    Le,
    /// 大于。
    Gt,
    /// 大于等于。
    Ge,
    /// 在 `v1`、`v2` 之间（两端都含）。
    Between,
}

/// 版本的写法。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schema {
    /// 普通的 `a.b.c.d`，从第一段起比。
    Plain,
    /// Intel 驱动：系统给的是 `a.b.c.d`，规则里写的是 `c.d`（前两段不比），两边都要有四段。
    IntelDriver,
    /// NVIDIA 驱动：系统给的是 `XX.XX.XXXA.BBCC`，规则里写的是 `ABB.CC`（例如 `456.38`）。
    NvidiaDriver,
}

/// 一条版本规则。`v2` 只在 [`Op::Between`] 时用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionRule {
    /// 写法。
    pub schema: Schema,
    /// 运算。
    pub op: Op,
    /// 规则里的版本（点分数字）。
    pub v1: &'static str,
    /// [`Op::Between`] 的上界。
    pub v2: &'static str,
}

/// 照 Chromium `ProcessVersionString`（分隔符 `.`）：拆成数字；遇到不是数字的段就在那里截断；全是 0 或者空就当不合法。
fn process_version(text: &str) -> Option<Vec<u32>> {
    let mut out = Vec::new();
    let mut all_zero = true;
    for part in text.split('.') {
        let Ok(n) = part.trim().parse::<u32>() else {
            break;
        };
        if n != 0 {
            all_zero = false;
        }
        out.push(n);
    }
    (!out.is_empty() && !all_zero).then_some(out)
}

/// 照 Chromium `Version::Compare`（数字比较）：只比规则有的那几段，系统给的版本不够长就算相等。
fn compare(version: &[u32], reference: &[u32]) -> Ordering {
    for (i, want) in reference.iter().enumerate() {
        let Some(have) = version.get(i) else {
            return Ordering::Equal;
        };
        let relation = have.cmp(want);
        if relation != Ordering::Equal {
            return relation;
        }
    }
    Ordering::Equal
}

/// NVIDIA 驱动：系统给的 `XX.XX.XXXA.BBCC` 换成 `[ABB, CC]`（照 Chromium 的字符串处理，含前导 0 的几种情况）。
fn nvidia_driver(version: &[u32]) -> Option<Vec<u32>> {
    let [_, _, third, fourth] = version else {
        return None;
    };
    let third = third.to_string();
    let a = third.chars().last()?;
    let fourth = fourth.to_string();
    let (bb, cc) = match fourth.len() {
        0..=2 => ("00".to_owned(), fourth),
        3 => {
            let (head, tail) = fourth.split_at_checked(1)?;
            (format!("0{head}"), tail.to_owned())
        }
        _ => {
            let (head, tail) = fourth.split_at_checked(2)?;
            (head.to_owned(), tail.to_owned())
        }
    };
    Some(vec![format!("{a}{bb}").parse().ok()?, cc.parse().ok()?])
}

impl VersionRule {
    /// 系统给的版本 `version` 满足这条规则吗。和 Chromium 一样：版本不合法（全 0）算不满足。
    #[must_use]
    pub fn contains(&self, version: &[u32]) -> bool {
        if version.iter().all(|n| *n == 0) {
            return false;
        }
        let Some(mut want1) = process_version(self.v1) else {
            return false;
        };
        let mut want2 = if self.op == Op::Between {
            let Some(v) = process_version(self.v2) else {
                return false;
            };
            v
        } else {
            Vec::new()
        };
        let mut have = version.to_vec();
        match self.schema {
            Schema::Plain => {}
            Schema::IntelDriver => {
                if have.len() != 4
                    || want1.len() != 4
                    || (self.op == Op::Between && want2.len() != 4)
                {
                    return false;
                }
                have.drain(..2);
                want1.drain(..2);
                if self.op == Op::Between {
                    want2.drain(..2);
                }
            }
            Schema::NvidiaDriver => {
                let Some(adjusted) = nvidia_driver(&have) else {
                    return false;
                };
                have = adjusted;
            }
        }
        let relation = compare(&have, &want1);
        match self.op {
            Op::Eq => relation == Ordering::Equal,
            Op::Lt => relation == Ordering::Less,
            Op::Le => relation != Ordering::Greater,
            Op::Gt => relation == Ordering::Greater,
            Op::Ge => relation != Ordering::Less,
            Op::Between => {
                relation != Ordering::Less && compare(&have, &want2) != Ordering::Greater
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 条目
// ---------------------------------------------------------------------------------------------

/// 条目的匹配条件。`vendor_id` 为 0 表示不限厂商。
#[derive(Debug, Clone, Copy)]
pub struct Condition {
    /// 系统版本规则。
    pub os: Option<VersionRule>,
    /// PCI 厂商号，0 不限。
    pub vendor_id: u32,
    /// PCI 设备号，空表示这个厂商的全部。
    pub device_ids: &'static [u32],
    /// 驱动版本规则。
    pub driver: Option<VersionRule>,
}

impl Condition {
    /// 这块显卡满足条件吗。和 Chromium 一样：系统版本读不到算不满足；驱动版本读不到**不排除**
    /// （`DriverInfo::Contains`：驱动版本为空就不按它筛）。
    #[must_use]
    pub fn matches(&self, gpu: &GpuIdentity) -> bool {
        if let Some(rule) = &self.os {
            match &gpu.os_version {
                Some(v) if rule.contains(v) => {}
                Some(_) | None => return false,
            }
        }
        if self.vendor_id != 0
            && (gpu.vendor_id != self.vendor_id
                || (!self.device_ids.is_empty() && !self.device_ids.contains(&gpu.device_id)))
        {
            return false;
        }
        if let (Some(rule), Some(v)) = (&self.driver, &gpu.driver_version) {
            if !rule.contains(v) {
                return false;
            }
        }
        true
    }
}

/// 驱动问题清单的一条（对应 Chromium `gpu_driver_bug_list.json` 的一个条目）。
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    /// Chromium 里的条目号（`id`）。
    pub id: u16,
    /// Chromium 的 bug 号（`cr_bugs`）。原因要登录 issues.chromium.org 才能读，这里只记号码和条目的描述。
    pub bugs: &'static [u32],
    /// Chromium 条目的描述（原文）。
    pub description: &'static str,
    /// 匹配条件。
    pub when: Condition,
    /// 例外：满足其中任何一个就不算命中。
    pub exceptions: &'static [Condition],
    /// 命中后置上的标志。
    pub flags: Workarounds,
}

impl Entry {
    /// 这块显卡命中这一条吗（满足条件，且不满足任何例外）。
    #[must_use]
    pub fn matches(&self, gpu: &GpuIdentity) -> bool {
        self.when.matches(gpu) && !self.exceptions.iter().any(|e| e.matches(gpu))
    }
}

/// 清单里这一条是不是对 Intel 显卡的（条件写明厂商是 Intel）。
///
/// 这样的条目命中时只记日志、不置标志（见模块说明）：Intel Quick Sync 这条路是实测过的，产品负责人没决定之前
/// 不让抄来的规则改变它的行为。
#[must_use]
pub const fn is_held(entry: &Entry) -> bool {
    entry.when.vendor_id == VENDOR_INTEL
}

/// 查表的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Verdict {
    /// 生效的标志。
    pub flags: Workarounds,
    /// 生效的条目号（每条一行日志：号、bug、描述）。
    pub applied: Vec<u16>,
    /// 命中但按 Intel 的约定暂不生效的条目号。
    pub held: Vec<u16>,
}

impl Verdict {
    /// 写成日志里的几行：每条命中的规则一行，说明为什么、哪个 Chromium 条目、哪些 bug。
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        for id in &self.applied {
            if let Some(e) = entry(*id) {
                out.push(format!(
                    "驱动问题清单（Chromium 条目 #{}，bug {}）生效：{}（{}）",
                    e.id,
                    bug_text(e.bugs),
                    e.description,
                    e.flags.names().join("、")
                ));
            }
        }
        for id in &self.held {
            if let Some(e) = entry(*id) {
                out.push(format!(
                    "驱动问题清单（Chromium 条目 #{}，bug {}）命中但暂不生效（Intel 这条路是实测过的，等产品负责人决定）：{}（{}）",
                    e.id,
                    bug_text(e.bugs),
                    e.description,
                    e.flags.names().join("、")
                ));
            }
        }
        out
    }
}

fn bug_text(bugs: &[u32]) -> String {
    if bugs.is_empty() {
        "无".to_owned()
    } else {
        bugs.iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join("、")
    }
}

/// 按条目号取。
#[must_use]
pub fn entry(id: u16) -> Option<&'static Entry> {
    TABLE.iter().find(|e| e.id == id)
}

/// 查清单：这块显卡命中哪些条目、得到哪些标志。
#[must_use]
pub fn evaluate(gpu: &GpuIdentity) -> Verdict {
    let mut verdict = Verdict::default();
    for e in TABLE {
        if !e.matches(gpu) {
            continue;
        }
        if is_held(e) {
            verdict.held.push(e.id);
        } else {
            verdict.flags = verdict.flags.union(e.flags);
            verdict.applied.push(e.id);
        }
    }
    verdict
}

/// 驱动问题清单。数据从 Chromium 的 `gpu/config/gpu_driver_bug_list.json` 原样转来（条目号、bug 号、描述、条件），
/// 工作区换成我们有代码读的标志（见 [`Workarounds`]）。
pub const TABLE: &[Entry] = &[
    Entry {
        id: 185,
        bugs: &[635319],
        description: "Zero-copy NV12 video displays incorrect colors on NVIDIA drivers.",
        when: Condition { os: None, vendor_id: 0x10de, device_ids: &[], driver: Some(VersionRule { schema: Schema::Plain, op: Op::Lt, v1: "21.21.13.7576", v2: "" }) },
        exceptions: &[],
        flags: Workarounds::NO_TEXTURE_INPUT,
    },
    Entry {
        id: 219,
        bugs: &[623029, 1025427],
        description: "Zero-copy DXGI video hangs or displays incorrect colors on older AMD drivers",
        when: Condition { os: None, vendor_id: 0x1002, device_ids: &[], driver: Some(VersionRule { schema: Schema::Plain, op: Op::Lt, v1: "23.20.826.5120", v2: "" }) },
        exceptions: &[],
        flags: Workarounds::NO_TEXTURE_INPUT,
    },
    Entry {
        id: 309,
        bugs: &[993233],
        description: "Don't use video processor scaling on non-Intel, non-NVIDIA GPUs and older AMD GPUs",
        when: Condition { os: None, vendor_id: 0x0000, device_ids: &[], driver: None },
        exceptions: &[
            Condition { os: None, vendor_id: 0x8086, device_ids: &[], driver: None },
            Condition { os: None, vendor_id: 0x10de, device_ids: &[], driver: None },
            Condition { os: None, vendor_id: 0x1002, device_ids: &[], driver: Some(VersionRule { schema: Schema::Plain, op: Op::Ge, v1: "31.0.14001.45012", v2: "" }) },
        ],
        flags: Workarounds::NO_VIDEO_PROCESSOR_SCALING,
    },
    Entry {
        id: 321,
        bugs: &[623029, 1025427],
        description: "Zero-copy DXGI video hangs or displays incorrect colors on older AMD drivers",
        when: Condition { os: None, vendor_id: 0x1002, device_ids: &[0x9870, 0x9874, 0x98e4], driver: Some(VersionRule { schema: Schema::Plain, op: Op::Lt, v1: "26.20.15000.37", v2: "" }) },
        exceptions: &[],
        flags: Workarounds::NO_TEXTURE_INPUT,
    },
    Entry {
        id: 328,
        bugs: &[1041166],
        description: "Disable D3D11VideoDecoder due to crashes on NVIDIA on older drivers",
        when: Condition { os: None, vendor_id: 0x10de, device_ids: &[], driver: Some(VersionRule { schema: Schema::NvidiaDriver, op: Op::Lt, v1: "451.48", v2: "" }) },
        exceptions: &[],
        flags: Workarounds::NO_D3D11_DECODE,
    },
    Entry {
        id: 337,
        bugs: &[1058583, 1263058],
        description: "Disable hardware MFT H.264 encoder on older NVIDIA drivers",
        when: Condition { os: None, vendor_id: 0x10de, device_ids: &[], driver: Some(VersionRule { schema: Schema::Plain, op: Op::Le, v1: "24.21.13.9858", v2: "" }) },
        exceptions: &[],
        flags: Workarounds::NO_HARDWARE_ENCODE,
    },
    Entry {
        id: 339,
        bugs: &[971952],
        description: "Binding video decoder textures triggers crash on Intel driver 20.19.15.*",
        when: Condition { os: Some(VersionRule { schema: Schema::Plain, op: Op::Eq, v1: "10", v2: "" }), vendor_id: 0x8086, device_ids: &[], driver: Some(VersionRule { schema: Schema::Plain, op: Op::Between, v1: "20.19.15.4285", v2: "20.19.15.4380" }) },
        exceptions: &[],
        flags: Workarounds::NO_TEXTURE_INPUT,
    },
    Entry {
        id: 340,
        bugs: &[971952],
        description: "Binding video decoder textures triggers crash on Intel driver 10.18.15.*",
        when: Condition { os: Some(VersionRule { schema: Schema::Plain, op: Op::Eq, v1: "10", v2: "" }), vendor_id: 0x8086, device_ids: &[], driver: Some(VersionRule { schema: Schema::Plain, op: Op::Between, v1: "10.18.15.4256", v2: "10.18.15.4293" }) },
        exceptions: &[],
        flags: Workarounds::NO_TEXTURE_INPUT,
    },
    Entry {
        id: 352,
        bugs: &[1038006],
        description: "Intel device 0x1066 can't use d3d11 video decoder",
        when: Condition { os: None, vendor_id: 0x8086, device_ids: &[0x0166], driver: None },
        exceptions: &[],
        flags: Workarounds::NO_D3D11_DECODE,
    },
    Entry {
        id: 353,
        bugs: &[1038006],
        description: "Intel device 0x8a56 with specific drivers can't use d3d11 video decoder",
        when: Condition { os: None, vendor_id: 0x8086, device_ids: &[0x8a56], driver: Some(VersionRule { schema: Schema::Plain, op: Op::Between, v1: "26", v2: "27" }) },
        exceptions: &[],
        flags: Workarounds::NO_D3D11_DECODE,
    },
    Entry {
        id: 354,
        bugs: &[1126834],
        description: "AMD device 98e4 with specific drivers can't use d3d11 video decoder",
        when: Condition { os: None, vendor_id: 0x1002, device_ids: &[0x98e4], driver: Some(VersionRule { schema: Schema::Plain, op: Op::Between, v1: "24", v2: "27" }) },
        exceptions: &[],
        flags: Workarounds::NO_D3D11_DECODE,
    },
    Entry {
        id: 448,
        bugs: &[390581539],
        description: "Disable software bitrate control for H.264 encoding on Qualcomm GPUs on Windows.",
        when: Condition { os: None, vendor_id: 0x4d4f4351, device_ids: &[], driver: None },
        exceptions: &[],
        flags: Workarounds::NO_QP_MODE,
    },
    Entry {
        id: 449,
        bugs: &[417752242],
        description: "Disable software bitrate control for H.264 encoding on AMD GPUs on Windows.",
        when: Condition { os: None, vendor_id: 0x1002, device_ids: &[], driver: None },
        exceptions: &[],
        flags: Workarounds::NO_QP_MODE,
    },
    Entry {
        id: 465,
        bugs: &[394698156],
        description: "Older (2020) intel iris driver seems to have an elevated crash rate when using HW accelerated video decode.",
        when: Condition { os: None, vendor_id: 0x8086, device_ids: &[0x9a49, 0x9a78], driver: Some(VersionRule { schema: Schema::Plain, op: Op::Eq, v1: "27.20.100.8439", v2: "" }) },
        exceptions: &[],
        flags: Workarounds::NO_D3D11_DECODE,
    },
    Entry {
        id: 481,
        bugs: &[443107135],
        description: "Disable Media Foundation D3D video processing on Qualcomm GPUs.",
        when: Condition { os: None, vendor_id: 0x4d4f4351, device_ids: &[], driver: None },
        exceptions: &[],
        flags: Workarounds::NO_GPU_COLOR_CONVERT,
    },
];

/// 清单里看过、没有抄的 Windows 视频相关条目：我们的链路没有对应的用法，抄进来也没有代码读（条目号，原因）。
/// 以后要用到这些路径（例如在显卡上解码直接显示、用动态纹理上传）时，从 Chromium 的清单补。
pub const NOT_PORTED: &[(u16, &str)] = &[
    (70, "关 D3D11：Windows 10 以下的老 NVIDIA 驱动（≤ 8.17.12.6973），我们不支持那样的系统"),
    (86, "关 D3D11：同上，Matrox"),
    (87, "关 D3D11：同上，老 AMD 驱动"),
    (92, "关 D3D11：同上，老 Intel 驱动"),
    (303, "NV12 动态纹理（Intel）：我们不用动态纹理"),
    (324, "NV12 动态纹理（AMD）：同上"),
    (372, "显示端检查 YCbCr 色彩空间（Intel）：采集和编码不涉及"),
    (424, "AMD 老驱动不能在 SVC 下改码率：我们不用时间层"),
    (427, "Intel Kaby Lake G 上 AMD 老驱动编码中途改尺寸会崩：我们换尺寸时重开编码器，不在同一个实例里改"),
    (429, "Intel 老驱动 UpdateSubresource1：我们不调"),
    (450, "Intel 解码进数组纹理有花屏：Chromium 自己的解码器才用数组纹理，我们用系统解码器读回"),
    (453, "NVIDIA NV12 上传失败：我们不往 NV12 纹理上传像素"),
    (454, "同 453"),
    (457, "D3D12 H.264 编码（NVIDIA）：我们只用 Media Foundation"),
    (459, "D3D12 H.264 编码（Intel）：同上"),
    (461, "D3D12 视频编码（AMD）：同上"),
    (462, "D3D12 视频编码（高通）：同上"),
    (468, "D3D12 视频编码（Intel）：同上"),
    (469, "D3D12 视频编码（Intel 老驱动）：同上"),
    (470, "D3D12 视频编码（Windows 版本太老）：同上"),
    (507, "AMD D3D11 解码共享句柄顶部几行花屏：Chromium 自己的解码器才用共享句柄，我们用系统解码器读回"),
    (
        515,
        "Intel 用初始数据建纹理不可靠：这份 Chromium 拷贝里没有这一条（调研文档引过），我们也不用初始数据建纹理",
    ),
];

// ---------------------------------------------------------------------------------------------
// 厂商分支（media_foundation_video_encode_accelerator_win.cc、mf_video_encoder_util.cc）
// ---------------------------------------------------------------------------------------------

/// 给编码器设的场景属性（`CODECAPI_AVScenarioInfo`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scenario {
    /// 远程桌面（`eAVScenarioInfo_DisplayRemoting`）。
    DisplayRemoting,
    /// 摄像头录制（`eAVScenarioInfo_CameraRecord`）：高通用，避开 `DisplayRemoting` 下丢帧和时间戳的问题。
    CameraRecord,
    /// 不设。
    Unset,
}

impl Scenario {
    /// 日志里的名字。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::DisplayRemoting => "远程桌面",
            Self::CameraRecord => "摄像头录制",
            Self::Unset => "不设",
        }
    }
}

/// 各厂商设什么场景（`SetEncoderModes`）：
/// - Intel 且内容是屏幕：`DisplayRemoting`（Chromium 的 TODO：别的厂商没确认过，crbug 336592435）；
/// - 高通：`CameraRecord`（“DCHECK issues with frame-dropping and timestamps due to the AVScenarioInfo”，crbug 343757695）；
/// - 其他厂商：不设。
///
/// 我们的内容永远是屏幕。`over` 是 `PEERDESK_MF_SCENARIO`（`display`、`camera`、`none`）：测量时对照用，别的值忽略。
///
/// **和这个文件之前的做法不同**：以前所有厂商都设 `DisplayRemoting`（照 Sunshine）。Intel 不变；NVIDIA、AMD、其他厂商
/// 现在不设（照 Chromium），高通改设 `CameraRecord`。这几家没有实测数据，要用 `over` 对照。
#[must_use]
pub fn scenario_for(vendor: Vendor, over: Option<&str>) -> Scenario {
    match over {
        Some("display") => return Scenario::DisplayRemoting,
        Some("camera") => return Scenario::CameraRecord,
        Some("none") => return Scenario::Unset,
        Some(_) | None => {}
    }
    match vendor {
        Vendor::Intel => Scenario::DisplayRemoting,
        Vendor::Qualcomm => Scenario::CameraRecord,
        Vendor::Nvidia | Vendor::Amd | Vendor::Other => Scenario::Unset,
    }
}

/// 输出的 H.264 档次。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H264Profile {
    /// `eAVEncH264VProfile_Base`（66）。
    Base,
    /// `eAVEncH264VProfile_ConstrainedBase`（256）。
    ConstrainedBase,
}

/// 各厂商请求哪个 Baseline。Chromium：要受约束的 Baseline 就请求 `ConstrainedBase`（`GetH264VProfile`）。
/// **Intel 例外，仍用 `Base`**：Intel Quick Sync 用 `Base` 是实测过的，改成 `ConstrainedBase` 会改变它的行为，
/// 等产品负责人决定（见报告）。
#[must_use]
pub const fn h264_profile_for(vendor: Vendor) -> H264Profile {
    match vendor {
        Vendor::Intel => H264Profile::Base,
        Vendor::Nvidia | Vendor::Amd | Vendor::Qualcomm | Vendor::Other => {
            H264Profile::ConstrainedBase
        }
    }
}

/// 这家的编码器要不要因为“我们要受约束的 Baseline”而整个跳过。返回原因。
///
/// Chromium `ActivateAsyncEncoder`：“Skip NVIDIA GPU due to https://crbug.com/1088650 for constrained baseline profile
/// H.264 encoding”。bug 内容读不到（要登录），没有 NVIDIA 数据能证明现在还有这个问题；`allow` 为真
/// （`PEERDESK_HW_NVIDIA_BASELINE=1`）时不跳过、照常打开，由码流里的 SPS 检查（[`crate::sps`]）判断出的是不是 Baseline。
#[must_use]
pub fn skip_for_constrained_baseline(vendor: Vendor, allow: bool) -> Option<&'static str> {
    (vendor == Vendor::Nvidia && !allow).then_some(
        "NVIDIA 的编码器编受约束的 Baseline 有问题（Chromium crbug 1088650，原因要登录才能读），按 Chromium 的做法跳过；\
         接收端的软件解码器（OpenH264）只认受约束的 Baseline。要在真机上试：设 PEERDESK_HW_NVIDIA_BASELINE=1",
    )
}

/// 按厂商列出“Chromium 有、对这家适用、但因为会改变已实测的行为而没有生效”的规则（打开编码器时写进日志）。
#[must_use]
pub fn held_vendor_rules(vendor: Vendor) -> &'static [&'static str] {
    match vendor {
        Vendor::Intel => &[
            "显式设置时间层数 1（CODECAPI_AVEncVideoTemporalLayerCount；Chromium：Intel 驱动要显式设，哪怕是 1）",
            "受约束的 Baseline 用 eAVEncH264VProfile_ConstrainedBase（我们 Intel 上用的是 Base，已实测）",
        ],
        Vendor::Nvidia | Vendor::Amd | Vendor::Qualcomm | Vendor::Other => &[],
    }
}

/// 各厂商 H.264 编码器接受的最小分辨率（宽, 高）。Chromium `GetMinResolution`：没有接口能查，
/// 它在多款显卡上实测、同一厂商内一致，写死在代码里。
#[must_use]
pub const fn min_encode_size(vendor: Vendor) -> (u32, u32) {
    match vendor {
        // AMD Radeon（Ryzen 7 Pro 4750U）、Ryzen 9 9950X 核显、RX 6600
        Vendor::Amd => (128, 128),
        // Intel UHD 750、Arc A380、Arc（Ultra5 125H）、Iris Xe MAX
        Vendor::Intel => (18, 18),
        // NVIDIA RTX 3050、3070、4080
        Vendor::Nvidia => (146, 50),
        // 高通 Adreno 690、X1-85
        Vendor::Qualcomm => (96, 96),
        // Chromium `kDefaultMinResolution`
        Vendor::Other => (32, 32),
    }
}

/// Chromium `kLegacy2KMaxFramerateAndResolution`、`kLegacy4KMaxFramerateAndResolution`：H.264 按 5.2 级限制，
/// 最多 2K 172 帧、4K 64 帧（有的 NVIDIA 报 8K 30 帧，有的 Intel 只到 5.2 级，所以不信更大的）。
const H264_LIMITS: [(u32, u32, u32); 2] = [(172, 1920, 1080), (64, 3840, 2160)];
/// Chromium `kDefaultMaxFramerateAndResolution`：编码器没报吞吐、或者报得太低时的上限（30 帧 1080p）。
const DEFAULT_LIMIT: (u32, u32, u32) = (30, 1920, 1080);
/// 一个宏块 16×16。
const MB: u32 = 16;

/// `MF_VIDEO_MAX_MB_PER_SEC` 只有低 28 位有效（Chromium：“Only lower 28 bits are supported”）。
#[must_use]
pub const fn mask_max_mb_per_sec(raw: u32) -> u32 {
    raw & 0x0fff_ffff
}

/// 一帧 `w`×`h` 有几个宏块。
fn macroblocks(w: u32, h: u32) -> u64 {
    u64::from(w.div_ceil(MB)) * u64::from(h.div_ceil(MB))
}

/// 按编码器报的每秒宏块数，算 H.264 允许的（最大分辨率）列表。照 Chromium：每个限制档的最大帧率是
/// `floor(每秒宏块数 × 256 / 分辨率面积)` 夹在 [1, 档的上限]，算出来不到 30 帧的档不收；一个都没有就用默认的 1080p。
fn allowed_resolutions(max_mb_per_sec: u32) -> Vec<(u32, u32)> {
    let mbps = u64::from(mask_max_mb_per_sec(max_mb_per_sec));
    let mut out: Vec<(u32, u32)> = H264_LIMITS
        .iter()
        .filter_map(|&(cap, w, h)| {
            let area = u64::from(w) * u64::from(h);
            let fps = (mbps * u64::from(MB * MB) / area).clamp(1, u64::from(cap));
            (fps >= 30).then_some((w, h))
        })
        .collect();
    if out.is_empty() {
        out.push((DEFAULT_LIMIT.1, DEFAULT_LIMIT.2));
    }
    out
}

/// 尺寸检查通过后的附带说明。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SizeCheck {
    /// 要写进日志的警告（没有拒绝，但值得知道）：
    /// - 编码器报的吞吐跟不上这个帧率（我们加的检查，Chromium 的 TODO 里还没做）：降帧率是传输层的事
    ///   （降级顺序是画质 → 帧率 → 分辨率），所以只警告；
    /// - Intel 上超过最大尺寸（见 [`check_encode_size`]）。
    pub warning: Option<String>,
}

/// 检查编码器能不能编 `w`×`h`、`fps`：宽高要偶数、不小于厂商的最小分辨率、不超过按吞吐算出的最大分辨率
/// （横竖都可以，照 Chromium `IsFrameSizeAllowed`）。
///
/// `max_mb_per_sec` 是编码器报的 `MF_VIDEO_MAX_MB_PER_SEC`（还没读到时传 `None`，只查偶数和最小分辨率）。
/// 和 Chromium 不同的两处：
/// - 编码器没报（0）时**不查最大分辨率**：Chromium 在这种情况下退回只允许 1080p，但那会把没报这个属性的编码器上
///   已经跑通的更大尺寸（例如 Intel 上的 2240×1400）拒掉；我们打开后还有试编一帧兜底；
/// - **Intel 超过最大尺寸只警告、不拒绝**：Intel Quick Sync 是实测过的，没有它报的吞吐数据，不让抄来的规则
///   改变它的行为，等产品负责人决定。
///
/// # Errors
/// 编码器编不了：中文原因，调用方改用软件编码并写进日志。
pub fn check_encode_size(
    vendor: Vendor,
    (w, h): (u32, u32),
    fps: u32,
    max_mb_per_sec: Option<u32>,
) -> Result<SizeCheck, String> {
    if w % 2 == 1 || h % 2 == 1 {
        return Err(format!(
            "{w}×{h} 的宽或高是奇数：Media Foundation 的硬件编码器编不好奇数尺寸（Chromium crbug 1275453）"
        ));
    }
    let (min_w, min_h) = min_encode_size(vendor);
    let fits_min = (w >= min_w && h >= min_h) || (h >= min_w && w >= min_h);
    if !fits_min {
        return Err(format!(
            "{w}×{h} 小于 {} 的硬件编码器的最小尺寸 {min_w}×{min_h}（Chromium 在多款显卡上实测的值）",
            vendor.name()
        ));
    }
    let Some(raw) = max_mb_per_sec.map(mask_max_mb_per_sec).filter(|v| *v > 0) else {
        return Ok(SizeCheck::default());
    };
    let fits_max = allowed_resolutions(raw)
        .iter()
        .any(|&(mw, mh)| (w <= mw && h <= mh) || (h <= mw && w <= mh));
    if !fits_max {
        let why = format!(
            "{w}×{h} 超过编码器按吞吐（每秒 {raw} 个宏块）能编的最大尺寸（H.264 最多按 5.2 级算：1080p 172 帧、4K 64 帧，算出来不到 30 帧的档不收）"
        );
        return if vendor == Vendor::Intel {
            Ok(SizeCheck {
                warning: Some(format!(
                    "{why}；Chromium 会拒绝，Intel 上这条规则暂不生效（Intel 这条路是实测过的，等产品负责人决定）"
                )),
            })
        } else {
            Err(why)
        };
    }
    let need = macroblocks(w, h).saturating_mul(u64::from(fps));
    let warning = (need > u64::from(raw)).then(|| {
        format!(
            "{w}×{h}、{fps} 帧每秒要每秒 {need} 个宏块，编码器只报了 {raw}：可能跟不上，要靠传输层降帧率"
        )
    });
    Ok(SizeCheck { warning })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn gpu(vendor_id: u32, device_id: u32, driver: Option<[u32; 4]>) -> GpuIdentity {
        GpuIdentity {
            vendor_id,
            device_id,
            driver_version: driver,
            os_version: Some([10, 0, 22631, 0]),
            description: "测试显卡".to_owned(),
        }
    }

    fn rule(schema: Schema, op: Op, v1: &'static str, v2: &'static str) -> VersionRule {
        VersionRule { schema, op, v1, v2 }
    }

    #[test]
    fn vendor_from_pci_and_mft_text() {
        assert_eq!(Vendor::from_pci(0x10de), Vendor::Nvidia);
        assert_eq!(Vendor::from_pci(0x8086), Vendor::Intel);
        assert_eq!(Vendor::from_pci(0x1002), Vendor::Amd);
        assert_eq!(Vendor::from_pci(0x4d4f_4351), Vendor::Qualcomm);
        assert_eq!(Vendor::from_pci(0x1414), Vendor::Other);
        assert_eq!(Vendor::from_mft_vendor_id("VEN_10DE"), Vendor::Nvidia);
        assert_eq!(Vendor::from_mft_vendor_id("ven_1002"), Vendor::Amd);
        assert_eq!(Vendor::from_mft_vendor_id("VEN_8086"), Vendor::Intel);
        assert_eq!(Vendor::from_mft_vendor_id("VEN_QCOM"), Vendor::Qualcomm);
        assert_eq!(Vendor::from_mft_vendor_id("VEN_1414"), Vendor::Other);
        // 长度不是 8（Chromium：“Normal vendor ids have length 8”）
        assert_eq!(Vendor::from_mft_vendor_id("VEN_10DE "), Vendor::Other);
        assert_eq!(Vendor::from_mft_vendor_id(""), Vendor::Other);
        for v in [
            Vendor::Nvidia,
            Vendor::Intel,
            Vendor::Amd,
            Vendor::Qualcomm,
            Vendor::Other,
        ] {
            assert!(!v.name().is_empty());
        }
    }

    #[test]
    fn luid_blob_round_trip_is_the_luid_struct_layout() {
        // LUID { LowPart: 0x0001_86a3, HighPart: 0 }
        let luid = 0x0000_0000_0001_86a3_u64;
        assert_eq!(luid_to_blob(luid), [0xa3, 0x86, 0x01, 0x00, 0, 0, 0, 0]);
        assert_eq!(luid_from_blob(&luid_to_blob(luid)), Some(luid));
        // HighPart 在后四个字节（含符号位为 1 的）
        let both = (u64::from(0xffff_fff0_u32) << 32) | 0x1234;
        assert_eq!(
            luid_to_blob(both),
            [0x34, 0x12, 0, 0, 0xf0, 0xff, 0xff, 0xff]
        );
        assert_eq!(luid_from_blob(&luid_to_blob(both)), Some(both));
        // 大小不对（空、8 个字节的整数以外）：当没有
        assert_eq!(luid_from_blob(&[]), None);
        assert_eq!(luid_from_blob(&[1, 2, 3, 4]), None);
        assert_eq!(luid_from_blob(&[0; 9]), None);
    }

    #[test]
    fn vendor_pci_ids_round_trip() {
        for v in [
            Vendor::Nvidia,
            Vendor::Intel,
            Vendor::Amd,
            Vendor::Qualcomm,
            Vendor::Other,
        ] {
            assert_eq!(Vendor::from_pci(v.pci_id()), v);
        }
    }

    #[test]
    fn umd_version_splits_into_four_words() {
        // 31.0.101.5333：高 32 位 = 31<<16 | 0，低 32 位 = 101<<16 | 5333
        let raw = (i64::from(31u32 << 16) << 32) | i64::from((101u32 << 16) | 5333);
        assert_eq!(driver_version_from_umd(raw), [31, 0, 101, 5333]);
        assert_eq!(driver_version_from_umd(0), [0, 0, 0, 0]);
        // 最高位是 1 的（负数）也不出错
        assert_eq!(driver_version_from_umd(-1), [0xffff; 4]);
    }

    #[test]
    fn identity_text() {
        let g = gpu(0x10de, 0x2184, Some([32, 0, 15, 7658]));
        assert_eq!(g.vendor(), Vendor::Nvidia);
        assert_eq!(g.driver_text(), "32.0.15.7658");
        assert_eq!(g.os_text(), "10.0.22631.0");
        let text = g.describe();
        assert!(
            text.contains("NVIDIA") && text.contains("10de:2184") && text.contains("32.0.15.7658")
        );
        let unknown = GpuIdentity::default();
        assert_eq!(unknown.driver_text(), "未知");
        assert!(unknown.describe().contains("未知显卡"));
    }

    #[test]
    fn workaround_flags() {
        let both = Workarounds::NO_QP_MODE.union(Workarounds::NO_D3D11_DECODE);
        assert!(both.contains(Workarounds::NO_QP_MODE));
        assert!(both.contains(Workarounds::NO_D3D11_DECODE));
        assert!(!both.contains(Workarounds::NO_HARDWARE_ENCODE));
        assert!(!both.contains(Workarounds::NO_QP_MODE.union(Workarounds::NO_TEXTURE_INPUT)));
        assert!(Workarounds::NONE.is_empty() && !both.is_empty());
        assert_eq!(both.names().len(), 2);
        let all = [
            Workarounds::NO_HARDWARE_ENCODE,
            Workarounds::NO_QP_MODE,
            Workarounds::NO_TEXTURE_INPUT,
            Workarounds::NO_VIDEO_PROCESSOR_SCALING,
            Workarounds::NO_GPU_COLOR_CONVERT,
            Workarounds::NO_D3D11_DECODE,
        ];
        let merged = all.iter().fold(Workarounds::NONE, |a, b| a.union(*b));
        assert_eq!(merged.names().len(), all.len(), "每个标志都有名字");
    }

    // 下面几组照 Chromium `gpu_control_list_version_unittest.cc` 的写法：规则只比写出的那几段。

    #[test]
    fn plain_version_rules() {
        let r = |op, v1, v2| rule(Schema::Plain, op, v1, v2);
        let v = [24, 21, 13, 9858];
        assert!(r(Op::Le, "24.21.13.9858", "").contains(&v));
        assert!(!r(Op::Lt, "24.21.13.9858", "").contains(&v));
        assert!(r(Op::Lt, "24.21.13.9859", "").contains(&v));
        assert!(r(Op::Ge, "24.21.13.9858", "").contains(&v));
        assert!(!r(Op::Gt, "24.21.13.9858", "").contains(&v));
        assert!(r(Op::Eq, "24.21", "").contains(&v), "只比写出的两段");
        assert!(!r(Op::Eq, "24.22", "").contains(&v));
        assert!(
            r(Op::Between, "24.0", "24.21.13.9858").contains(&v),
            "两端都含"
        );
        assert!(r(Op::Between, "24.21.13.9858", "25.0").contains(&v));
        assert!(!r(Op::Between, "24.21.13.9859", "25.0").contains(&v));
        assert!(!r(Op::Between, "23.0", "24.21.13.9857").contains(&v));
        // 系统给的版本比规则短：短的那几段相等就算相等
        assert!(r(Op::Eq, "26.20.100.7000", "").contains(&[26, 20]));
        assert!(r(Op::Le, "26.20.100.7000", "").contains(&[26, 20]));
        // 数字比较，不是文字比较
        assert!(r(Op::Gt, "9.0", "").contains(&[10, 0]));
    }

    #[test]
    fn invalid_versions_never_match() {
        let r = rule(Schema::Plain, Op::Le, "99.0", "");
        assert!(!r.contains(&[0, 0, 0, 0]), "全 0 的版本不合法");
        assert!(!r.contains(&[]));
        // 规则本身写坏了（全 0、空、between 缺上界）：不命中
        assert!(!rule(Schema::Plain, Op::Le, "0.0", "").contains(&[1, 0]));
        assert!(!rule(Schema::Plain, Op::Le, "", "").contains(&[1, 0]));
        assert!(!rule(Schema::Plain, Op::Between, "1.0", "").contains(&[1, 0]));
        // 非数字的段从那里截断
        assert!(rule(Schema::Plain, Op::Eq, "26.x.3", "").contains(&[26, 5]));
    }

    #[test]
    fn intel_schema_compares_last_two_words() {
        let r = |op, v1, v2| rule(Schema::IntelDriver, op, v1, v2);
        // 清单里写 0.0.99.9999：只比后两段
        assert!(r(Op::Le, "0.0.99.9999", "").contains(&[10, 18, 15, 4000]));
        assert!(!r(Op::Le, "0.0.99.9999", "").contains(&[31, 0, 101, 5333]));
        assert!(r(Op::Gt, "0.0.100.0", "").contains(&[27, 20, 100, 8681]));
        assert!(r(Op::Between, "0.0.100.9000", "0.0.101.1000",).contains(&[31, 0, 101, 500]));
        // 两边都得是四段
        assert!(!r(Op::Le, "99.9999", "").contains(&[31, 0, 101, 5333]));
        assert!(!r(Op::Le, "0.0.99.9999", "").contains(&[31, 0, 101]));
        assert!(!r(Op::Between, "0.0.1.0", "9.9999").contains(&[31, 0, 101, 5333]));
    }

    #[test]
    fn nvidia_schema_converts_xx_xx_xxxa_bbcc() {
        let r = |op, v1| rule(Schema::NvidiaDriver, op, v1, "");
        // 32.0.15.7658 是 576.58
        assert!(r(Op::Eq, "576.58").contains(&[32, 0, 15, 7658]));
        assert!(r(Op::Lt, "577.00").contains(&[32, 0, 15, 7658]));
        assert!(!r(Op::Lt, "456.38").contains(&[32, 0, 15, 7658]));
        // 26.21.14.4140 是 441.40
        assert!(r(Op::Eq, "441.40").contains(&[26, 21, 14, 4140]));
        // 前导 0：最后一段 3 位（0458 → 4.58）和 2 位（0058 → 0.58）
        assert!(r(Op::Eq, "504.58").contains(&[30, 0, 15, 458]));
        assert!(r(Op::Eq, "500.58").contains(&[30, 0, 15, 58]));
        // 四段才行
        assert!(!r(Op::Lt, "999.00").contains(&[32, 0, 15]));
    }

    #[test]
    fn nvidia_schema_conversion_cases() {
        assert_eq!(nvidia_driver(&[32, 0, 15, 7658]), Some(vec![576, 58]));
        assert_eq!(nvidia_driver(&[30, 0, 15, 458]), Some(vec![504, 58]));
        assert_eq!(nvidia_driver(&[30, 0, 15, 58]), Some(vec![500, 58]));
        assert_eq!(nvidia_driver(&[30, 0, 15]), None);
    }

    fn cond(vendor_id: u32, device_ids: &'static [u32], driver: Option<VersionRule>) -> Condition {
        Condition {
            os: None,
            vendor_id,
            device_ids,
            driver,
        }
    }

    #[test]
    fn condition_matching_follows_chromium() {
        let any = cond(0, &[], None);
        assert!(any.matches(&GpuIdentity::default()));
        // 厂商
        let nv = cond(VENDOR_NVIDIA, &[], None);
        assert!(nv.matches(&gpu(VENDOR_NVIDIA, 1, None)));
        assert!(!nv.matches(&gpu(VENDOR_AMD, 1, None)));
        // 设备号：写了就得在里面
        let dev = cond(VENDOR_AMD, &[0x98e4, 0x9870], None);
        assert!(dev.matches(&gpu(VENDOR_AMD, 0x98e4, None)));
        assert!(!dev.matches(&gpu(VENDOR_AMD, 0x1234, None)));
        assert!(!dev.matches(&gpu(VENDOR_NVIDIA, 0x98e4, None)));
        // 驱动：读不到版本时不排除（Chromium 的 DriverInfo::Contains）
        let old = cond(
            VENDOR_NVIDIA,
            &[],
            Some(rule(Schema::Plain, Op::Lt, "21.21.13.7576", "")),
        );
        assert!(old.matches(&gpu(VENDOR_NVIDIA, 1, None)));
        assert!(old.matches(&gpu(VENDOR_NVIDIA, 1, Some([21, 21, 13, 7000]))));
        assert!(!old.matches(&gpu(VENDOR_NVIDIA, 1, Some([21, 21, 13, 7576]))));
        // 系统版本：读不到算不满足
        let win10 = Condition {
            os: Some(rule(Schema::Plain, Op::Eq, "10", "")),
            ..any
        };
        assert!(win10.matches(&gpu(0, 0, None)));
        let mut no_os = gpu(0, 0, None);
        no_os.os_version = None;
        assert!(!win10.matches(&no_os));
        let mut win7 = gpu(0, 0, None);
        win7.os_version = Some([6, 1, 7601, 0]);
        assert!(!win10.matches(&win7));
    }

    fn flags_for(vendor_id: u32, device_id: u32, driver: [u32; 4]) -> Verdict {
        evaluate(&gpu(vendor_id, device_id, Some(driver)))
    }

    #[test]
    fn nvidia_old_driver_disables_hardware_encode() {
        // 清单 #337：NVIDIA，驱动 ≤ 24.21.13.9858
        let v = flags_for(VENDOR_NVIDIA, 0x2184, [24, 21, 13, 9858]);
        assert!(v.flags.contains(Workarounds::NO_HARDWARE_ENCODE));
        assert!(v.applied.contains(&337));
        let v = flags_for(VENDOR_NVIDIA, 0x2184, [24, 21, 13, 9859]);
        assert!(!v.flags.contains(Workarounds::NO_HARDWARE_ENCODE));
        // 新驱动（32.0.15.7658）：不关编码
        let v = flags_for(VENDOR_NVIDIA, 0x2184, [32, 0, 15, 7658]);
        assert!(!v.flags.contains(Workarounds::NO_HARDWARE_ENCODE));
    }

    #[test]
    fn zero_copy_entries() {
        // #185：NVIDIA < 21.21.13.7576
        assert!(flags_for(VENDOR_NVIDIA, 1, [21, 21, 13, 7575])
            .flags
            .contains(Workarounds::NO_TEXTURE_INPUT));
        assert!(!flags_for(VENDOR_NVIDIA, 1, [21, 21, 13, 7576])
            .flags
            .contains(Workarounds::NO_TEXTURE_INPUT));
        // #219：AMD < 23.20.826.5120
        assert!(flags_for(VENDOR_AMD, 1, [23, 20, 826, 5119])
            .flags
            .contains(Workarounds::NO_TEXTURE_INPUT));
        assert!(!flags_for(VENDOR_AMD, 1, [31, 0, 21029, 6002])
            .flags
            .contains(Workarounds::NO_TEXTURE_INPUT));
        // #321：AMD 的这几个 APU（设备号）驱动 < 26.20.15000.37，即使它比 #219 的版本新
        assert!(flags_for(VENDOR_AMD, 0x98e4, [26, 20, 15000, 36])
            .flags
            .contains(Workarounds::NO_TEXTURE_INPUT));
        assert!(!flags_for(VENDOR_AMD, 0x1234, [26, 20, 15000, 36])
            .flags
            .contains(Workarounds::NO_TEXTURE_INPUT));
    }

    #[test]
    fn qp_mode_is_off_for_amd_and_qualcomm_on_every_driver() {
        // #448、#449：AMD、高通，所有驱动
        for (vendor, id) in [(VENDOR_AMD, 449), (VENDOR_QUALCOMM, 448)] {
            let v = flags_for(vendor, 0x1234, [31, 0, 21029, 6002]);
            assert!(v.flags.contains(Workarounds::NO_QP_MODE));
            assert!(v.applied.contains(&id));
        }
        assert!(!flags_for(VENDOR_NVIDIA, 1, [32, 0, 15, 7658])
            .flags
            .contains(Workarounds::NO_QP_MODE));
    }

    #[test]
    fn video_processor_rules() {
        // #481：高通不用视频处理器转色
        assert!(flags_for(VENDOR_QUALCOMM, 1, [1, 0, 0, 1])
            .flags
            .contains(Workarounds::NO_GPU_COLOR_CONVERT));
        // #309：不是 Intel、NVIDIA，也不是 31.0.14001.45012 以后的 AMD → 不用视频处理器缩放
        let scaling = |vendor, driver| {
            flags_for(vendor, 1, driver)
                .flags
                .contains(Workarounds::NO_VIDEO_PROCESSOR_SCALING)
        };
        assert!(scaling(VENDOR_QUALCOMM, [1, 0, 0, 1]));
        assert!(scaling(VENDOR_AMD, [31, 0, 14001, 45011]));
        assert!(!scaling(VENDOR_AMD, [31, 0, 14001, 45012]));
        assert!(!scaling(VENDOR_NVIDIA, [32, 0, 15, 7658]));
        assert!(!scaling(VENDOR_INTEL, [31, 0, 101, 5333]));
        assert!(scaling(0x1414, [1, 0, 0, 1]), "别的厂商也算");
    }

    #[test]
    fn d3d11_decode_entries() {
        // #328：NVIDIA nvidia_driver < 451.48（26.21.14.5148 是 451.48，26.21.14.5147 是 451.47）
        let nv = |d| {
            flags_for(VENDOR_NVIDIA, 1, d)
                .flags
                .contains(Workarounds::NO_D3D11_DECODE)
        };
        assert!(nv([26, 21, 14, 5147]));
        assert!(!nv([26, 21, 14, 5148]));
        assert!(!nv([32, 0, 15, 7658]));
        // #354：AMD 设备 0x98e4，驱动 24–27（只比第一段）
        let amd = |dev, d| {
            flags_for(VENDOR_AMD, dev, d)
                .flags
                .contains(Workarounds::NO_D3D11_DECODE)
        };
        assert!(amd(0x98e4, [26, 20, 15000, 1]));
        assert!(!amd(0x98e4, [31, 0, 21029, 6002]));
        assert!(!amd(0x1234, [26, 20, 15000, 1]));
    }

    #[test]
    fn intel_entries_are_held_not_applied() {
        // #465：Intel Iris 0x9a49，驱动 27.20.100.8439 → 命中，但只记日志
        let v = flags_for(VENDOR_INTEL, 0x9a49, [27, 20, 100, 8439]);
        assert!(v.flags.is_empty(), "Intel 的规则不生效");
        assert!(v.applied.is_empty());
        assert_eq!(v.held, vec![465]);
        let lines = v.lines();
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].contains("#465")
                && lines[0].contains("暂不生效")
                && lines[0].contains("394698156")
        );
        // #353：Intel 0x8a56，驱动 26–27
        assert_eq!(
            flags_for(VENDOR_INTEL, 0x8a56, [26, 20, 100, 1]).held,
            vec![353]
        );
        // #352：设备 0x0166
        assert_eq!(
            flags_for(VENDOR_INTEL, 0x0166, [31, 0, 101, 5333]).held,
            vec![352]
        );
        // #339：Windows 10、Intel 20.19.15.4285–4380 的零拷贝
        let v = flags_for(VENDOR_INTEL, 0x1912, [20, 19, 15, 4300]);
        assert_eq!(v.held, vec![339]);
        assert!(v.flags.is_empty());
        // 实测过的 Intel 新驱动：什么都不命中
        let v = flags_for(VENDOR_INTEL, 0x4680, [31, 0, 101, 5333]);
        assert_eq!(v, Verdict::default());
        assert!(v.lines().is_empty());
        // Windows 11（22631）上 #339（只限 Windows 10 = 主版本 10）：主版本也是 10，照样命中；Windows 7 不命中
        let mut win7 = gpu(VENDOR_INTEL, 0x1912, Some([20, 19, 15, 4300]));
        win7.os_version = Some([6, 1, 7601, 0]);
        assert!(evaluate(&win7).held.is_empty());
    }

    #[test]
    fn applied_lines_name_chromium_entry_and_bugs() {
        let v = flags_for(VENDOR_NVIDIA, 1, [24, 21, 13, 9000]);
        let lines = v.lines();
        assert!(lines.iter().any(|l| l.contains("#337")
            && l.contains("1058583")
            && l.contains("不用硬件编码")
            && l.contains("生效")));
        // 没有 bug 号的条目写“无”
        assert_eq!(bug_text(&[]), "无");
        assert_eq!(bug_text(&[1, 2]), "1、2");
    }

    #[test]
    fn table_is_well_formed() {
        let mut seen = std::collections::HashSet::new();
        for e in TABLE {
            assert!(seen.insert(e.id), "条目号重复：{}", e.id);
            assert!(
                !e.description.is_empty() && !e.flags.is_empty(),
                "#{}",
                e.id
            );
            assert!(entry(e.id).is_some());
            // 规则里的版本都能解析、能按写法比较
            let conds = std::iter::once(&e.when).chain(e.exceptions.iter());
            for c in conds {
                for r in c.os.iter().chain(c.driver.iter()) {
                    assert!(process_version(r.v1).is_some(), "#{} v1 {}", e.id, r.v1);
                    if r.op == Op::Between {
                        assert!(process_version(r.v2).is_some(), "#{} v2 {}", e.id, r.v2);
                    }
                    if r.schema == Schema::IntelDriver {
                        assert_eq!(process_version(r.v1).map(|v| v.len()), Some(4), "#{}", e.id);
                    }
                }
            }
            // 没有条目被同时列在“没抄”里
            assert!(!NOT_PORTED.iter().any(|(id, _)| *id == e.id), "#{}", e.id);
        }
        assert!(entry(1).is_none());
        // 每个标志都至少有一条清单条目会置它，没有白定义的标志
        let all = TABLE
            .iter()
            .fold(Workarounds::NONE, |a, e| a.union(e.flags));
        assert_eq!(all.names().len(), 6);
        assert!(NOT_PORTED.iter().all(|(_, why)| !why.is_empty()));
    }

    #[test]
    fn only_intel_vendor_entries_are_held() {
        for e in TABLE {
            assert_eq!(is_held(e), e.when.vendor_id == VENDOR_INTEL, "#{}", e.id);
        }
        // #309 的例外里有 Intel，但它本身不是 Intel 的条目：不被搁置
        assert!(!is_held(entry(309).unwrap()));
    }

    #[test]
    fn scenario_follows_chromium_per_vendor() {
        assert_eq!(scenario_for(Vendor::Intel, None), Scenario::DisplayRemoting);
        assert_eq!(scenario_for(Vendor::Qualcomm, None), Scenario::CameraRecord);
        for v in [Vendor::Nvidia, Vendor::Amd, Vendor::Other] {
            assert_eq!(scenario_for(v, None), Scenario::Unset);
        }
        // 对照用的覆盖
        assert_eq!(
            scenario_for(Vendor::Nvidia, Some("display")),
            Scenario::DisplayRemoting
        );
        assert_eq!(
            scenario_for(Vendor::Intel, Some("camera")),
            Scenario::CameraRecord
        );
        assert_eq!(scenario_for(Vendor::Intel, Some("none")), Scenario::Unset);
        assert_eq!(
            scenario_for(Vendor::Intel, Some("乱写")),
            Scenario::DisplayRemoting
        );
        for s in [
            Scenario::DisplayRemoting,
            Scenario::CameraRecord,
            Scenario::Unset,
        ] {
            assert!(!s.name().is_empty());
        }
    }

    #[test]
    fn profile_and_nvidia_skip() {
        assert_eq!(h264_profile_for(Vendor::Intel), H264Profile::Base);
        for v in [Vendor::Nvidia, Vendor::Amd, Vendor::Qualcomm, Vendor::Other] {
            assert_eq!(h264_profile_for(v), H264Profile::ConstrainedBase);
        }
        let why = skip_for_constrained_baseline(Vendor::Nvidia, false).unwrap();
        assert!(why.contains("1088650") && why.contains("PEERDESK_HW_NVIDIA_BASELINE"));
        assert!(skip_for_constrained_baseline(Vendor::Nvidia, true).is_none());
        for v in [Vendor::Intel, Vendor::Amd, Vendor::Qualcomm, Vendor::Other] {
            assert!(skip_for_constrained_baseline(v, false).is_none());
        }
        assert_eq!(held_vendor_rules(Vendor::Intel).len(), 2);
        assert!(held_vendor_rules(Vendor::Nvidia).is_empty());
        assert!(held_vendor_rules(Vendor::Amd).is_empty());
        assert!(held_vendor_rules(Vendor::Qualcomm).is_empty());
        assert!(held_vendor_rules(Vendor::Other).is_empty());
    }

    #[test]
    fn min_sizes_match_chromium() {
        assert_eq!(min_encode_size(Vendor::Nvidia), (146, 50));
        assert_eq!(min_encode_size(Vendor::Amd), (128, 128));
        assert_eq!(min_encode_size(Vendor::Intel), (18, 18));
        assert_eq!(min_encode_size(Vendor::Qualcomm), (96, 96));
        assert_eq!(min_encode_size(Vendor::Other), (32, 32));
    }

    #[test]
    fn size_check_odd_and_min() {
        let ok = |v, size| check_encode_size(v, size, 30, None);
        assert!(ok(Vendor::Intel, (2240, 1400)).is_ok());
        assert!(ok(Vendor::Intel, (18, 18)).is_ok());
        assert!(ok(Vendor::Intel, (16, 16)).is_err());
        assert!(ok(Vendor::Intel, (1281, 720)).unwrap_err().contains("奇数"));
        assert!(ok(Vendor::Intel, (1280, 721)).unwrap_err().contains("奇数"));
        // NVIDIA 146×50：窗口共享的小窗口打不开
        assert!(ok(Vendor::Nvidia, (146, 50)).is_ok());
        let why = ok(Vendor::Nvidia, (144, 100)).unwrap_err();
        assert!(why.contains("NVIDIA") && why.contains("146×50"));
        assert!(ok(Vendor::Nvidia, (200, 48)).is_err());
        // 竖屏：宽高对调也算（Chromium 的 Transpose）
        assert!(ok(Vendor::Nvidia, (50, 146)).is_ok());
        assert!(ok(Vendor::Amd, (126, 200)).is_err());
        assert!(ok(Vendor::Amd, (128, 128)).is_ok());
        assert!(ok(Vendor::Amd, (126, 128)).is_err());
        assert!(ok(Vendor::Qualcomm, (96, 96)).is_ok());
        assert!(ok(Vendor::Other, (30, 40)).is_err());
    }

    #[test]
    fn size_check_max_follows_throughput() {
        let check = |size, mbps| check_encode_size(Vendor::Nvidia, size, 30, Some(mbps));
        // 5.1 级（983040 宏块/秒）：2K 算得 983040×256/2073600 = 121 帧 ≥ 30，4K 30 帧也够（刚好 30.3 → 30）
        assert!(check((3840, 2160), 983_040).is_ok());
        assert!(check((2240, 1400), 983_040).is_ok());
        // 吞吐只够 1080p（245760 宏块/秒：2K 30 帧，4K 7 帧）：4K 拒绝
        assert!(check((1920, 1080), 245_760).is_ok());
        let why = check((3840, 2160), 245_760).unwrap_err();
        assert!(why.contains("245760") && why.contains("最大尺寸"));
        // 竖屏
        assert!(check((1080, 1920), 245_760).is_ok());
        // 吞吐低到 1080p 也不够 30 帧：退回默认的 1080p（Chromium）
        assert!(check((1920, 1080), 1000).is_ok());
        assert!(check((2560, 1440), 1000).is_err());
        // 吞吐 50 万：1080p 61 帧，4K 15 帧不够 30 → 只到 1080p，2240×1400 拒绝
        assert!(check((2240, 1400), 500_000).is_err());
        // 超过 4K 的不收（H.264 按 5.2 级）
        assert!(check((5120, 2880), 0x0fff_ffff).is_err());
        // 编码器没报吞吐（None 或 0）：不查最大尺寸，免得把没报这个属性的编码器上能跑的大尺寸拒掉
        assert!(check_encode_size(Vendor::Nvidia, (5120, 2880), 30, None).is_ok());
        assert!(check_encode_size(Vendor::Nvidia, (5120, 2880), 30, Some(0)).is_ok());
        // 只有低 28 位有效
        assert_eq!(mask_max_mb_per_sec(0xf000_0001), 1);
        assert!(check_encode_size(Vendor::Nvidia, (1920, 1080), 30, Some(0xf000_0000)).is_ok());
    }

    #[test]
    fn intel_over_max_size_only_warns() {
        // 同样的 2240×1400、吞吐 50 万：NVIDIA 拒绝，Intel 只警告
        let intel = check_encode_size(Vendor::Intel, (2240, 1400), 30, Some(500_000)).unwrap();
        let text = intel.warning.unwrap();
        assert!(text.contains("暂不生效") && text.contains("500000"));
        assert!(check_encode_size(Vendor::Amd, (2240, 1400), 30, Some(500_000)).is_err());
        // 没超的 Intel：没有警告
        let fine = check_encode_size(Vendor::Intel, (2240, 1400), 30, Some(983_040)).unwrap();
        assert_eq!(fine.warning, None);
    }

    #[test]
    fn size_check_warns_when_framerate_exceeds_throughput() {
        // 1920×1080 = 120×68 = 8160 宏块；60 帧要 489600，120 帧要 979200
        let ok = check_encode_size(Vendor::Nvidia, (1920, 1080), 60, Some(700_000)).unwrap();
        assert_eq!(ok.warning, None);
        let slow = check_encode_size(Vendor::Nvidia, (1920, 1080), 120, Some(700_000)).unwrap();
        let text = slow.warning.unwrap();
        assert!(text.contains("979200") && text.contains("700000"));
        // 吞吐不够帧率只警告，不拒绝（降帧率是传输层的事）
        assert!(check_encode_size(Vendor::Nvidia, (1920, 1080), 240, Some(700_000)).is_ok());
    }
}
