//! 线上协议：数据报包头、视频分片头、控制消息。
//!
//! 数据报布局：`包头(20 字节) | 载荷`。视频载荷再以 [`VideoHeader`] 开头。
//! M1 接入 QUIC 后，这些数据报承载在 QUIC 数据报里，控制消息承载在 QUIC 流里，格式不变。

use crate::crypto::Suite;
use crate::wire::{Reader, Writer};
use crate::{Error, Time};

/// 包头魔数。
pub const MAGIC: u8 = 0x50;
/// 协议版本（包头和握手里的版本号）。
///
/// 兼容规则（见 `docs/compat.md`）：新功能一律用 [`Caps`] 里的能力位协商，两端都支持才开启，
/// 版本号不变，新旧版本照常互通。只有无法兼容的改动才升版本号，这时被控端仍接受
/// [`MIN_VERSION`] 及以上的所有版本（包括比自己新的），只有低于它才拒绝（要求升级）。
pub const VERSION: u8 = 1;
/// 还能连的最老版本。低于它才拒绝连接、提示升级。
pub const MIN_VERSION: u8 = 1;
/// 包头长度。
pub const HEADER_LEN: usize = 20;
/// 视频分片头长度。
pub const VIDEO_HEADER_LEN: usize = 12;
/// 单个数据报的最大长度，避免 IP 分片。
pub const MAX_DATAGRAM: usize = 1200;
/// 区域名的最大长度。
pub const MAX_REGION_LEN: usize = 32;
/// 电脑名最长字节数（UTF-8）。更长的在字符边界截断。
pub const MAX_NAME_LEN: usize = 64;

/// 把电脑名截到 [`MAX_NAME_LEN`] 字节以内，不切断字符。
#[must_use]
pub fn clip_name(name: &str) -> String {
    clip(name, MAX_NAME_LEN)
}

/// 把 `text` 截到 `max` 字节以内，不切断字符。
fn clip(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    text.get(..end).unwrap_or_default().to_owned()
}
/// 远程电源答复里原因的最长字节数（UTF-8）。更长的在字符边界截断。
pub const MAX_POWER_REASON_LEN: usize = 240;
/// 一条 Hello 最多携带的套件数。
pub const MAX_SUITES: usize = 16;

/// 逻辑通道。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Channel {
    /// 键鼠输入。
    Input,
    /// 控制与反馈。
    Control,
    /// 光标形状与位置。
    Cursor,
    /// 视频。
    Video,
    /// 剪贴板。
    Clipboard,
    /// 文件。
    File,
    /// 声音（不可靠，每 10 ms 一个包；只在双方协商出声音能力、控制端打开声音时才有）。
    Audio,
}

impl Channel {
    /// 全部通道，按优先级从高到低。
    pub const ALL: [Channel; 7] = [
        Channel::Input,
        Channel::Control,
        Channel::Cursor,
        Channel::Video,
        Channel::Clipboard,
        Channel::File,
        Channel::Audio,
    ];

    /// 线上编号。
    #[must_use]
    pub const fn id(self) -> u8 {
        match self {
            Channel::Input => 0,
            Channel::Control => 1,
            Channel::Cursor => 2,
            Channel::Video => 3,
            Channel::Clipboard => 4,
            Channel::File => 5,
            Channel::Audio => 6,
        }
    }

    /// 由线上编号解析。
    pub const fn from_id(id: u8) -> Result<Self, Error> {
        match id {
            0 => Ok(Channel::Input),
            1 => Ok(Channel::Control),
            2 => Ok(Channel::Cursor),
            3 => Ok(Channel::Video),
            4 => Ok(Channel::Clipboard),
            5 => Ok(Channel::File),
            6 => Ok(Channel::Audio),
            other => Err(Error::UnknownChannel(other)),
        }
    }

    /// 调度优先级，0 最高。
    #[must_use]
    pub const fn priority(self) -> u8 {
        // 声音排在画面前面：输入 > 控制 > 光标 > 声音 > 画面 > 剪贴板 > 文件
        match self {
            Channel::Input => 0,
            Channel::Control => 1,
            Channel::Cursor => 2,
            Channel::Audio => 3,
            Channel::Video => 4,
            Channel::Clipboard => 5,
            Channel::File => 6,
        }
    }

    /// 是否要求可靠有序送达。
    #[must_use]
    pub const fn reliable(self) -> bool {
        match self {
            Channel::Control | Channel::Clipboard | Channel::File => true,
            Channel::Input | Channel::Cursor | Channel::Video | Channel::Audio => false,
        }
    }
}

/// 数据报包头。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// 通道。
    pub channel: Channel,
    /// 标志位，目前保留。
    pub flags: u8,
    /// 连接标识。会话不绑定 IP 和端口，换路径时保持不变。
    pub conn_id: u32,
    /// 包序号。
    pub seq: u32,
    /// 发送时间，用于延迟趋势估计。
    pub send_time: Time,
}

impl Header {
    /// 编码到写入器。
    pub fn encode(&self, w: &mut Writer) {
        w.u8(MAGIC)
            .u8(VERSION)
            .u8(self.channel.id())
            .u8(self.flags)
            .u32(self.conn_id)
            .u32(self.seq)
            .u64(self.send_time.micros());
    }

    /// 从读取器解码。
    pub fn decode(r: &mut Reader<'_>) -> Result<Self, Error> {
        let magic = r.u8()?;
        if magic != MAGIC {
            return Err(Error::BadMagic(magic));
        }
        let version = r.u8()?;
        if version != VERSION {
            return Err(Error::UnsupportedVersion(version));
        }
        let channel = Channel::from_id(r.u8()?)?;
        let flags = r.u8()?;
        let conn_id = r.u32()?;
        let seq = r.u32()?;
        let send_time = Time(r.u64()?);
        Ok(Self {
            channel,
            flags,
            conn_id,
            seq,
            send_time,
        })
    }
}

/// 把包头和载荷拼成一个数据报，超过 [`MAX_DATAGRAM`] 报错。
pub fn encode_datagram(header: &Header, payload: &[u8]) -> Result<Vec<u8>, Error> {
    let len = HEADER_LEN.saturating_add(payload.len());
    if len > MAX_DATAGRAM {
        return Err(Error::PayloadTooLarge {
            len,
            max: MAX_DATAGRAM,
        });
    }
    let mut w = Writer::with_capacity(len);
    header.encode(&mut w);
    w.bytes(payload);
    Ok(w.into_vec())
}

/// 拆出包头和载荷。
pub fn decode_datagram(buf: &[u8]) -> Result<(Header, &[u8]), Error> {
    if buf.len() > MAX_DATAGRAM {
        return Err(Error::PayloadTooLarge {
            len: buf.len(),
            max: MAX_DATAGRAM,
        });
    }
    let mut r = Reader::new(buf);
    let header = Header::decode(&mut r)?;
    Ok((header, r.rest()))
}

/// 视频分片头。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoHeader {
    /// 帧号。
    pub frame_id: u32,
    /// 帧内分片序号，从 0 开始。
    pub frag_index: u16,
    /// 帧内分片总数，至少为 1。
    pub frag_count: u16,
    /// 本帧参考的帧号；关键帧参考自己。
    pub ref_frame: u32,
}

impl VideoHeader {
    /// 校验分片序号与总数。
    pub const fn validate(&self) -> Result<(), Error> {
        if self.frag_count == 0 || self.frag_index >= self.frag_count {
            return Err(Error::InvalidFragment {
                index: self.frag_index,
                count: self.frag_count,
            });
        }
        Ok(())
    }

    /// 编码。
    pub fn encode(&self, w: &mut Writer) {
        w.u32(self.frame_id)
            .u16(self.frag_index)
            .u16(self.frag_count)
            .u32(self.ref_frame);
    }

    /// 解码并校验。
    pub fn decode(r: &mut Reader<'_>) -> Result<Self, Error> {
        let header = Self {
            frame_id: r.u32()?,
            frag_index: r.u16()?,
            frag_count: r.u16()?,
            ref_frame: r.u32()?,
        };
        header.validate()?;
        Ok(header)
    }
}

/// 编解码能力位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Caps(pub u32);

impl Caps {
    /// H.264。
    pub const H264: Caps = Caps(1);
    /// H.265。
    pub const H265: Caps = Caps(1 << 1);
    /// AV1。
    pub const AV1: Caps = Caps(1 << 2);
    /// 4:4:4 色度。
    /// 低延迟 B 组双方显式选择，并与 H264、INPUT_STAMP 一并协商时允许 P4R1 无损整幅。
    /// 预留能力，不加入 ALL。
    pub const YUV444: Caps = Caps(1 << 3);

    /// PDX1 条带与启动文字，仅同步像素接收端可声明。
    pub const OFFICE_RGB: Caps = Caps(1 << 4);
    /// 第二版跨帧保护，只有双方明确支持时使用。
    pub const OFFICE_REPAIR: Caps = Caps(1 << 5);

    /// 软件 H.264 的同源证据帧头，含位移与静止横带。仅按握手交集启用。
    pub const H264_SAME_SOURCE: Caps = Caps(1 << 6);

    /// 两端必须同时支持 H.264 和完整的同源帧头。旧端继续使用标准头。
    #[must_use]
    pub const fn h264_proof(self) -> Option<crate::temporal::ProofFormat> {
        if self.has(Self::H264.with(Self::H264_SAME_SOURCE)) {
            Some(crate::temporal::ProofFormat::StationaryBand)
        } else {
            None
        }
    }

    /// 帧上带输入序号（见 [`crate::reaction`]）：被控端随帧告诉控制端“这幅画面包含到第几个输入”，
    /// 控制端据此量“操作到画面”。对端没有这一位时被控端不发，控制端用旧算法（操作后的下一幅画面）。
    /// 用第 15 位：第 16–23 位用完了，24–26 是被控端的系统，27–31 在这个分支和其他分支上都占了（见 `PROBE_ID`）；
    /// 第 4–15 位原本留给编码格式，一直没用过，协商同样是取交集，老版本没有这一位。
    pub const INPUT_STAMP: Caps = Caps(1 << 15);
    /// 复制时注册文件格式，通过单独的文件会话按需粘贴。
    pub const CLIPBOARD_PULL: Caps = Caps(1 << 8);
    /// Hello 的密码类型提示。仅被控端允许两种口令时使用，旧控制端默认尝试临时密码。
    /// 不携带口令、摘要或派生密钥，必须通过原有的 SPAKE2 双向证明。
    pub const SECURITY_PASSWORD: Caps = Caps(1 << 7);
    /// 双方认证完成后交换有界任务阶段快照。
    pub const STAGE_TIMING: Caps = Caps(1 << 9);

    /// 文件传输不静默覆盖、逐个文件拒绝、可取消（见 [`crate::file`]）：同名文件时接收方答复 `Exists`、
    /// 发送方回 `Resolve`；名字放不下的只拒绝那一个（`Refuse`）；用户取消发 `Cancel`；
    /// 中止原因最长 1000 字节。对端没有这一位时，线上的字节和老版本完全一样，接收方自己保留两个文件。
    /// 用第 14 位：第 4–15 位原本留给编码格式，一直没用过；27–30 在其他分支上已经占了。
    pub const FILE_CONFLICT: Caps = Caps(1 << 14);

    /// 文件管理里的删除（进回收站）、重命名、移动（见 [`crate::browse::Request::Delete`] 等）。
    /// 用第 11 位：第 4–15 位原本留给编码格式，一直没用过，12–15 已被电源、终端、文件冲突、输入序号占用。
    /// 老被控端不认识这三个请求（读到不认识的类型就关掉流），所以控制端只在协商出这一位时才显示和发送这些操作。
    pub const FILE_OPS: Caps = Caps(1 << 11);

    /// 下载文件夹时能问被控端有哪些空文件夹（[`crate::browse::Request::EmptyDirs`]），让控制端在本机建出来。
    /// 用第 10 位：第 4–15 位原本留给编码格式，一直没用过，11–15 已被占用。老被控端不认识这个请求
    /// （读到不认识的类型就关掉流），所以控制端只在协商出这一位时才发；没有时空文件夹不会传过来。
    pub const FILE_DIRS: Caps = Caps(1 << 10);

    /// 远程终端（见 `docs/research/T-terminal-design.md`）。用第 13 位（第 14 位已被 `FILE_CONFLICT` 占用）。
    pub const TERMINAL: Caps = Caps(1 << 13);

    /// 被控端支持远程重启、关机（见 [`PowerAction`]）：控制端只在对方有这一位时才显示“重启对方电脑”“关闭对方电脑”，
    /// 也只在有这一位时才开 `StreamKind::Power` 流。这一位只表示“这台电脑能做”，不表示“现在允许”：
    /// 被控端的人关掉了“允许对方远程重启、关机”时，请求会收到带原因的拒绝（比藏起按钮诚实）。
    /// 用第 12 位：第 4–15 位原本留给编码格式，一直没用过；13、14、15 已被终端、文件冲突、输入序号占用，
    /// 16 起是功能位，24–26 是系统，27–31 在别的分支上已经占了。
    pub const POWER: Caps = Caps(1 << 12);

    // 第 16 位起是功能能力位。老版本不发这些位，协商后的交集里也就没有，对应功能自动关闭。
    /// 剪贴板同步。
    pub const CLIPBOARD: Caps = Caps(1 << 16);
    /// 声音。
    pub const AUDIO: Caps = Caps(1 << 17);
    /// 剪贴板里复制粘贴文件，正文只走文件会话。
    pub const CLIPBOARD_FILES: Caps = Caps(1 << 18);
    /// 视频纠错用 RS 码（老版本只认异或纠错）。
    pub const FEC_RS: Caps = Caps(1 << 19);
    /// 被控端每秒发状态（编码器、编码耗时等，控制端“详情”面板显示）。
    pub const HOST_STATS: Caps = Caps(1 << 20);
    /// 文件管理：浏览对方的目录、指定目录的上传下载（见 [`crate::browse`]）。
    pub const FILE_BROWSE: Caps = Caps(1 << 21);
    /// 控制端告诉被控端自己显示画面的区域有多大（像素），被控端按这个大小编码（见 [`crate::scale::fit`]）。
    pub const VIEW_SIZE: Caps = Caps(1 << 22);
    /// 发送端的网络控制器（见 [`crate::cc`]）：接收端在反馈里发到达报告、能收探测的填充包。
    pub const TRANSPORT_CC: Caps = Caps(1 << 23);
    /// 接收端按组测填充包的包串速率（包里带组号）、随反馈带回：给以后画面静止时的低成本探测用（链路在静止时
    /// 变差，发送端要能察觉，见 #26）。接收端先支持、先发出去，发送端开始探测时用户手上的版本已经能配合。
    /// 起步探测实测不如保守的起步码率，没用它（docs/research/L-framework.md T7）。
    pub const PROBE_TRAIN: Caps = Caps(1 << 24);
    /// 反馈里的探测结果带组号（见 [`crate::estimator::ProbeReport`]）：发送端能分清结果是哪一组探测的、不会和帧的
    /// 包串混，才做运行中探测（应用受限时降过码率之后核实、码率偏低时定期往上探）。对端没有这一位时反馈格式和
    /// 探测行为都照旧。
    /// 用第 31 位：24–26 是被控端的系统（见下，`PROBE_TRAIN` 和它撞了第 24 位，Mac 被控端的 Accept 里这一位是 0），
    /// 其他分支上 27 是音画同步、28 是模式、29 是清晰起步（见 [`Self::SHARP_START`]）、30 是剪贴板按需取。
    pub const PROBE_ID: Caps = Caps(1 << 31);

    /// 清晰起步（见 [`crate::media::MediaSender::set_sharp_start`]）：首帧附带清晰帧的预告，接收端决定先不显示、
    /// 等清晰帧，结论随反馈带回。要和 [`Self::TRANSPORT_CC`]、[`Self::H264`] 一起才有用；对端没有这一位就照旧起步。
    pub const SHARP_START: Caps = Caps(1 << 29);

    /// Hello only. Select an account ticket rather than a password. Never part of ALL.
    pub const ACCOUNT_TICKET: Caps = Caps(1 << 27);

    /// 桌面低延迟对照。使用预留给模式的第 28 位，只由接入开关的两端显式声明。
    /// 不放进 ALL，工具、旧版和未接入的实现都不自动请求或确认。
    pub const LATENCY_TRIAL: Caps = Caps(1 << 28);

    /// 仅控制端 Hello 使用第 25、26 位作互斥的 A/B 选择。这两位在 Accept
    /// 仍然只表示被控端系统。保留第 24 位的探测能力，不改变既有报文长度。
    #[must_use]
    pub const fn with_latency_trial(self, enabled: bool) -> Caps {
        let selector = if enabled { 1 << 26 } else { 1 << 25 };
        Caps((self.0 & !(3 << 25)) | Self::LATENCY_TRIAL.0 | selector)
    }

    /// 只解析控制端 Hello。缺少支持位或选择不唯一时沿用原来的默认策略。
    #[must_use]
    pub const fn hello_latency_trial(self) -> Option<bool> {
        if self.0 & Self::LATENCY_TRIAL.0 == 0 {
            return None;
        }
        match (self.0 >> 25) & 3 {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        }
    }

    // 第 24–26 位不是能力，是被控端在 Accept 里告诉控制端自己的系统（见 [`PeerOs`]），
    // 控制端据此把快捷键里的 Ctrl 换成 Cmd 等。老版本只看能力位，会忽略这几位。
    const OS_SHIFT: u32 = 24;
    const OS_MASK: u32 = 0b111 << Self::OS_SHIFT;

    /// 带上本机系统（被控端发 Accept 时用）。
    #[must_use]
    pub const fn with_os(self, os: PeerOs) -> Caps {
        Caps((self.0 & !Self::OS_MASK) | ((os as u32) << Self::OS_SHIFT))
    }

    /// 对端的系统；老版本不发时为 [`PeerOs::Unknown`]。
    #[must_use]
    pub const fn os(self) -> PeerOs {
        match (self.0 & Self::OS_MASK) >> Self::OS_SHIFT {
            1 => PeerOs::Windows,
            2 => PeerOs::Mac,
            3 => PeerOs::Linux,
            _ => PeerOs::Unknown,
        }
    }

    /// 本版本支持的全部能力。
    pub const ALL: Caps = Caps(
        Self::H264.0
            | Self::H264_SAME_SOURCE.0
            | Self::OFFICE_RGB.0
            | Self::OFFICE_REPAIR.0
            | Self::CLIPBOARD.0
            | Self::AUDIO.0
            | Self::CLIPBOARD_FILES.0
            | Self::CLIPBOARD_PULL.0
            | Self::SECURITY_PASSWORD.0
            | Self::FEC_RS.0
            | Self::HOST_STATS.0
            | Self::STAGE_TIMING.0
            | Self::FILE_BROWSE.0
            | Self::FILE_CONFLICT.0
            | Self::FILE_OPS.0
            | Self::FILE_DIRS.0
            | Self::VIEW_SIZE.0
            | Self::TRANSPORT_CC.0
            | Self::PROBE_TRAIN.0
            | Self::PROBE_ID.0
            | Self::SHARP_START.0
            | Self::INPUT_STAMP.0
            | Self::TERMINAL.0
            | Self::POWER.0,
    );

    /// 并集。
    #[must_use]
    pub const fn with(self, other: Caps) -> Caps {
        Caps(self.0 | other.0)
    }

    /// 交集。
    #[must_use]
    pub const fn common(self, other: Caps) -> Caps {
        Caps(self.0 & other.0)
    }

    /// 是否包含 `other` 的全部能力。
    #[must_use]
    pub const fn has(self, other: Caps) -> bool {
        self.0 & other.0 == other.0
    }

    /// 每个能力位的名字，按位从低到高。新增能力位时必须加进来（有测试核对没有漏、没有重叠）。
    pub const NAMED: [(&'static str, Caps); 29] = [
        ("H264", Caps::H264),
        ("H265", Caps::H265),
        ("AV1", Caps::AV1),
        ("YUV444", Caps::YUV444),
        ("OFFICE_RGB", Caps::OFFICE_RGB),
        ("OFFICE_REPAIR", Caps::OFFICE_REPAIR),
        ("H264_SAME_SOURCE", Caps::H264_SAME_SOURCE),
        ("SECURITY_PASSWORD", Caps::SECURITY_PASSWORD),
        ("CLIPBOARD_PULL", Caps::CLIPBOARD_PULL),
        ("STAGE_TIMING", Caps::STAGE_TIMING),
        ("FILE_DIRS", Caps::FILE_DIRS),
        ("FILE_OPS", Caps::FILE_OPS),
        ("POWER", Caps::POWER),
        ("TERMINAL", Caps::TERMINAL),
        ("FILE_CONFLICT", Caps::FILE_CONFLICT),
        ("INPUT_STAMP", Caps::INPUT_STAMP),
        ("CLIPBOARD", Caps::CLIPBOARD),
        ("AUDIO", Caps::AUDIO),
        ("CLIPBOARD_FILES", Caps::CLIPBOARD_FILES),
        ("FEC_RS", Caps::FEC_RS),
        ("HOST_STATS", Caps::HOST_STATS),
        ("FILE_BROWSE", Caps::FILE_BROWSE),
        ("VIEW_SIZE", Caps::VIEW_SIZE),
        ("TRANSPORT_CC", Caps::TRANSPORT_CC),
        ("PROBE_TRAIN", Caps::PROBE_TRAIN),
        ("ACCOUNT_TICKET", Caps::ACCOUNT_TICKET),
        ("LATENCY_TRIAL", Caps::LATENCY_TRIAL),
        ("SHARP_START", Caps::SHARP_START),
        ("PROBE_ID", Caps::PROBE_ID),
    ];

    /// 谈定的能力写成名字，给日志看。第 24–26 位谈定之后是被控端的系统，不是能力（`PROBE_TRAIN` 撞在
    /// 第 24 位上，所以从谈定的结果里读不出它），不列。
    #[must_use]
    pub fn names(self) -> Vec<&'static str> {
        Self::NAMED
            .iter()
            .filter(|(_, cap)| cap.0 & Self::OS_MASK == 0 && self.has(*cap))
            .map(|(name, _)| *name)
            .collect()
    }
}

/// 本机的系统（编译时确定）。
#[cfg(windows)]
const CURRENT_OS: PeerOs = PeerOs::Windows;
#[cfg(target_os = "macos")]
const CURRENT_OS: PeerOs = PeerOs::Mac;
#[cfg(target_os = "linux")]
const CURRENT_OS: PeerOs = PeerOs::Linux;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
const CURRENT_OS: PeerOs = PeerOs::Unknown;

/// 被控端的操作系统。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerOs {
    /// 不知道（老版本）。
    Unknown = 0,
    /// Windows。
    Windows = 1,
    /// macOS。
    Mac = 2,
    /// Linux。
    Linux = 3,
}

impl PeerOs {
    /// 本机的系统。
    #[must_use]
    pub const fn current() -> Self {
        CURRENT_OS
    }
}

/// 拒绝连接的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    /// 协议版本不兼容。
    Version,
    /// 没有共同的加密套件。
    NoCommonSuite,
    /// 被控端正忙。
    Busy,
    /// 未授权。
    Unauthorized,
    /// 认证失败次数过多，暂时锁定。
    Locked,
}

impl RejectReason {
    /// 全部原因。
    pub const ALL: [RejectReason; 5] = [
        RejectReason::Version,
        RejectReason::NoCommonSuite,
        RejectReason::Busy,
        RejectReason::Unauthorized,
        RejectReason::Locked,
    ];

    /// 线上编号。
    #[must_use]
    pub const fn id(self) -> u8 {
        match self {
            RejectReason::Version => 1,
            RejectReason::NoCommonSuite => 2,
            RejectReason::Busy => 3,
            RejectReason::Unauthorized => 4,
            RejectReason::Locked => 5,
        }
    }

    /// 由线上编号解析。
    pub const fn from_id(id: u8) -> Result<Self, Error> {
        match id {
            1 => Ok(RejectReason::Version),
            2 => Ok(RejectReason::NoCommonSuite),
            3 => Ok(RejectReason::Busy),
            4 => Ok(RejectReason::Unauthorized),
            5 => Ok(RejectReason::Locked),
            other => Err(Error::UnknownReason(other)),
        }
    }
}

/// 这次会话是干什么的（控制端在 Hello 里说，被控端在 Accept 里回显它认下的）。
///
/// 它不是 [`Caps`]：能力位说“我支持什么”，这里说“这次要什么”，一个信号只表示一件事。
/// 点“终端”或“文件”只需要一条连接，不需要画面：被控端据此不开屏幕采集、编码、声音、剪贴板，
/// 也不收键鼠输入（最小权限：只开终端的会话动不了鼠标）；中继流量也跟着省下（没有视频）。
///
/// 线上格式：Hello 末尾追加一个字节；只要画面和键鼠（[`Purpose::PICTURE`]，老版本的行为）时不写，
/// 字节和老版本完全一样。Accept 在被控端认下非默认用途时回显（前面补上电脑名），老被控端不会回显，
/// 控制端据此知道对方不认这个字段，画面还是会来（见 `peerdesk_net::controller::run_quiet`）。
/// 位里有不认识的（新版本加的用途）就忽略；一个认识的位都没有时按默认用途处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Purpose(pub u8);

impl Purpose {
    /// 画面和键鼠输入（远程控制）：今天的默认，也是老版本唯一的用途。
    pub const PICTURE: Purpose = Purpose(1);
    /// 终端。
    pub const TERMINAL: Purpose = Purpose(1 << 1);
    /// 文件管理和文件传输。
    pub const FILES: Purpose = Purpose(1 << 2);
    /// 仅被控端在 Accept 中标记只读画面。旧控制端忽略第 4 位，照常解码画面。
    pub const VIEW_ONLY: Purpose = Purpose(Self::PICTURE.0 | (1 << 4));
    /// 认识的位。
    const KNOWN: u8 = 0b111;

    /// 按线上的字节读：不认识的位丢掉，一个认识的位都没有时是默认用途。
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        if bits == Self::VIEW_ONLY.0 {
            return Self::VIEW_ONLY;
        }
        let known = bits & Self::KNOWN;
        if known == 0 {
            Self::PICTURE
        } else {
            Self(known)
        }
    }

    /// 是否包含 `other` 的全部位。
    #[must_use]
    pub const fn has(self, other: Purpose) -> bool {
        self.0 & other.0 == other.0
    }

    /// 要不要画面（被控端起采集、编码，接收键鼠输入）。
    #[must_use]
    pub const fn picture(self) -> bool {
        self.has(Self::PICTURE)
    }

    /// 能不能用来做 `need` 要做的事：画面会话什么都能做（文件、终端本来就在同一条连接上），
    /// 其他的要包含对应的位。
    #[must_use]
    pub const fn covers(self, need: Purpose) -> bool {
        if self.0 == Self::VIEW_ONLY.0 || need.0 == Self::VIEW_ONLY.0 {
            return self.0 == need.0;
        }
        self.picture() || self.has(need)
    }

    /// 两个用途合并。
    #[must_use]
    pub const fn union(self, other: Purpose) -> Self {
        Self(self.0 | other.0)
    }
}

impl Default for Purpose {
    fn default() -> Self {
        Self::PICTURE
    }
}

/// 控制端要求被控端做的电源操作（要求 [`Caps::POWER`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    /// 重启。
    Restart,
    /// 关机。
    Shutdown,
}

impl PowerAction {
    /// 线上编号。
    #[must_use]
    pub const fn id(self) -> u8 {
        match self {
            PowerAction::Restart => 1,
            PowerAction::Shutdown => 2,
        }
    }

    /// 从线上编号还原。
    pub const fn from_id(id: u8) -> Result<Self, Error> {
        match id {
            1 => Ok(PowerAction::Restart),
            2 => Ok(PowerAction::Shutdown),
            _ => Err(Error::InvalidArgument("未知的电源操作")),
        }
    }
}

/// 被控端对电源请求的答复（可以连发两条：先“接受”，等了几秒真去做时失败了再发“失败”）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PowerOutcome {
    /// 接受：几秒后执行。`returns` 表示重启之后 PeerDesk 会自己上线（装了无人值守服务、开机就启动），
    /// 控制端据此决定是等对方回来，还是告诉用户“重启后要有人登录”。关机时没有意义（填 `false`）。
    Accepted {
        /// 重启后 PeerDesk 是否会自己回来。
        returns: bool,
    },
    /// 拒绝：没有执行，也不会执行。原因是给人看的一句话（权限、没打开开关、对方不支持）。
    Refused {
        /// 原因。
        reason: String,
    },
    /// 已接受，但真去做时系统不让（没有权限、策略禁止、系统接口报错）。原因是给人看的一句话。
    Failed {
        /// 原因。
        reason: String,
    },
}

/// 控制消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// 控制端发起。
    Hello {
        /// 发起方的协议版本。
        version: u8,
        /// 发起方的设备标识。
        device_id: u64,
        /// 发起方的编解码能力。
        caps: Caps,
        /// 发起方所在区域。
        region: String,
        /// 发起方允许的加密套件，按偏好排列。
        suites: Vec<Suite>,
        /// 这次要什么（扩展字段，老版本不发，读出来是 [`Purpose::PICTURE`]）。
        purpose: Purpose,
    },
    /// 被控端接受。
    Accept {
        /// 选中的加密套件。
        suite: Suite,
        /// 会话标识。
        session_id: u32,
        /// 两端共同的编解码能力。
        caps: Caps,
        /// 被控端的电脑名（扩展字段，老版本不发；控制端用来在设备列表里显示）。空表示没有。
        name: String,
        /// 被控端认下的用途（扩展字段，老版本不回显，读出来是 [`Purpose::PICTURE`]）。
        purpose: Purpose,
    },
    /// 被控端拒绝。
    Reject {
        /// 原因。
        reason: RejectReason,
    },
    /// 探活。
    Ping {
        /// 回显用的随机数。
        nonce: u64,
    },
    /// 探活应答。
    Pong {
        /// 原样返回的随机数。
        nonce: u64,
    },
    /// 结束会话。
    Bye,
    /// 密码交换消息。被控端先发（表示需要密码），控制端回一条。
    AuthStart {
        /// SPAKE2 消息。
        msg: Vec<u8>,
    },
    /// 密码交换完成后的确认码。
    AuthProof {
        /// HMAC-SHA256 确认码。
        proof: [u8; 32],
    },
    /// 控制端要求重启或关闭被控端的电脑。只在 `StreamKind::Power` 流上发，且对方有 [`Caps::POWER`]。
    PowerRequest {
        /// 要做什么。
        action: PowerAction,
    },
    /// 被控端对 [`Control::PowerRequest`] 的答复。
    PowerReply {
        /// 答复。
        outcome: PowerOutcome,
    },
}

impl Control {
    /// 消息名，用于日志和错误信息。
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Control::Hello { .. } => "Hello",
            Control::Accept { .. } => "Accept",
            Control::Reject { .. } => "Reject",
            Control::Ping { .. } => "Ping",
            Control::Pong { .. } => "Pong",
            Control::Bye => "Bye",
            Control::AuthStart { .. } => "AuthStart",
            Control::AuthProof { .. } => "AuthProof",
            Control::PowerRequest { .. } => "PowerRequest",
            Control::PowerReply { .. } => "PowerReply",
        }
    }

    /// 编码。
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut w = Writer::new();
        match self {
            Control::Hello {
                version,
                device_id,
                caps,
                region,
                suites,
                purpose,
            } => {
                let count = u8::try_from(suites.len())
                    .ok()
                    .filter(|c| usize::from(*c) <= MAX_SUITES)
                    .ok_or(Error::TooManyItems {
                        len: suites.len(),
                        max: MAX_SUITES,
                    })?;
                w.u8(1).u8(*version).u64(*device_id).u32(caps.0);
                w.string(region, MAX_REGION_LEN)?;
                w.u8(count);
                for suite in suites {
                    w.u8(suite.id());
                }
                // 默认用途不写：字节和老版本完全一样
                if *purpose != Purpose::PICTURE {
                    w.u8(purpose.0);
                }
            }
            Control::Accept {
                suite,
                session_id,
                caps,
                name,
                purpose,
            } => {
                w.u8(2).u8(suite.id()).u32(*session_id).u32(caps.0);
                // 没有名字、用途是默认时都不写，字节和老版本完全一样；
                // 要回显用途时名字一定要写（哪怕是空的），用途跟在名字后面
                if !name.is_empty() || *purpose != Purpose::PICTURE {
                    w.string(&clip_name(name), MAX_NAME_LEN)?;
                }
                if *purpose != Purpose::PICTURE {
                    w.u8(purpose.0);
                }
            }
            Control::Reject { reason } => {
                w.u8(3).u8(reason.id());
            }
            Control::Ping { nonce } => {
                w.u8(4).u64(*nonce);
            }
            Control::Pong { nonce } => {
                w.u8(5).u64(*nonce);
            }
            Control::Bye => {
                w.u8(6);
            }
            Control::AuthStart { msg } => {
                let len = u8::try_from(msg.len())
                    .ok()
                    .filter(|l| usize::from(*l) <= crate::auth::MAX_PAKE_MSG)
                    .ok_or(Error::PayloadTooLarge {
                        len: msg.len(),
                        max: crate::auth::MAX_PAKE_MSG,
                    })?;
                w.u8(7).u8(len).bytes(msg);
            }
            Control::AuthProof { proof } => {
                w.u8(8).bytes(proof);
            }
            Control::PowerRequest { action } => {
                w.u8(9).u8(action.id());
            }
            Control::PowerReply { outcome } => {
                w.u8(10);
                match outcome {
                    PowerOutcome::Accepted { returns } => {
                        w.u8(1).u8(u8::from(*returns));
                    }
                    PowerOutcome::Refused { reason } => {
                        w.u8(2)
                            .string(&clip(reason, MAX_POWER_REASON_LEN), MAX_POWER_REASON_LEN)?;
                    }
                    PowerOutcome::Failed { reason } => {
                        w.u8(3)
                            .string(&clip(reason, MAX_POWER_REASON_LEN), MAX_POWER_REASON_LEN)?;
                    }
                }
            }
        }
        Ok(w.into_vec())
    }

    /// 解码。要求恰好用完全部字节。
    pub fn decode(buf: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(buf);
        let msg = match r.u8()? {
            1 => {
                let version = r.u8()?;
                let device_id = r.u64()?;
                let caps = Caps(r.u32()?);
                let region = r.string(MAX_REGION_LEN)?;
                let count = usize::from(r.u8()?);
                if count > MAX_SUITES {
                    return Err(Error::TooManyItems {
                        len: count,
                        max: MAX_SUITES,
                    });
                }
                let mut suites = Vec::with_capacity(count);
                for _ in 0..count {
                    suites.push(Suite::from_id(r.u8()?)?);
                }
                // 末尾的扩展字节：用途；没有（老版本）就是默认
                let purpose = r.u8().map_or(Purpose::PICTURE, Purpose::from_bits);
                Control::Hello {
                    version,
                    device_id,
                    caps,
                    region,
                    suites,
                    purpose,
                }
            }
            2 => {
                let suite = Suite::from_id(r.u8()?)?;
                let session_id = r.u32()?;
                let caps = Caps(r.u32()?);
                // 读不成名字（更新版本换了扩展格式、或对方发错）就当没有：名字只用来显示，
                // 不能因此让握手失败。名字读不成时后面的字节也对不上，用途按默认。
                let (name, purpose) = match r.string(MAX_NAME_LEN) {
                    Ok(name) => (name, r.u8().map_or(Purpose::PICTURE, Purpose::from_bits)),
                    Err(_) => (String::new(), Purpose::PICTURE),
                };
                Control::Accept {
                    suite,
                    session_id,
                    caps,
                    name,
                    purpose,
                }
            }
            3 => Control::Reject {
                reason: RejectReason::from_id(r.u8()?)?,
            },
            4 => Control::Ping { nonce: r.u64()? },
            5 => Control::Pong { nonce: r.u64()? },
            6 => Control::Bye,
            7 => {
                let len = usize::from(r.u8()?);
                if len > crate::auth::MAX_PAKE_MSG {
                    return Err(Error::PayloadTooLarge {
                        len,
                        max: crate::auth::MAX_PAKE_MSG,
                    });
                }
                Control::AuthStart {
                    msg: r.take(len)?.to_vec(),
                }
            }
            8 => {
                let mut proof = [0u8; 32];
                proof.copy_from_slice(r.take(32)?);
                Control::AuthProof { proof }
            }
            9 => Control::PowerRequest {
                action: PowerAction::from_id(r.u8()?)?,
            },
            10 => Control::PowerReply {
                outcome: match r.u8()? {
                    1 => PowerOutcome::Accepted {
                        returns: r.u8()? != 0,
                    },
                    2 => PowerOutcome::Refused {
                        reason: r.string(MAX_POWER_REASON_LEN)?,
                    },
                    3 => PowerOutcome::Failed {
                        reason: r.string(MAX_POWER_REASON_LEN)?,
                    },
                    _ => return Err(Error::InvalidArgument("未知的电源答复")),
                },
            },
            other => return Err(Error::UnknownMessage(other)),
        };
        // 握手消息可以带扩展字段：老版本读到自己认识的部分就够了，后面的忽略。
        // 其他消息要求恰好用完全部字节。
        if !matches!(msg, Control::Hello { .. } | Control::Accept { .. }) {
            r.finish()?;
        }
        Ok(msg)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn h264_same_source_requires_two_capable_endpoints() {
        let old = Caps(Caps::ALL.0 & !(1 << 6));
        assert_eq!(Caps::H264_SAME_SOURCE, Caps(1 << 6));
        assert!(Caps::H264_SAME_SOURCE.h264_proof().is_none());
        for os in [PeerOs::Mac, PeerOs::Linux, PeerOs::Windows] {
            let accepted = Caps::ALL.with_os(os);
            assert_eq!(
                accepted.h264_proof(),
                Some(crate::temporal::ProofFormat::StationaryBand)
            );
            assert!(old.common(accepted).h264_proof().is_none());
            assert!(accepted.common(old).h264_proof().is_none());
        }
    }

    #[test]
    fn every_capability_bit_is_distinct() {
        // 新增能力位时必须加进这个列表：两个分支各自选了同一位（第 14 位）的事故不能再发生。
        let mut seen = 0u32;
        for (name, c) in Caps::NAMED {
            assert_eq!(c.0.count_ones(), 1, "{name} 必须正好一位");
            assert_eq!(seen & c.0, 0, "{name} 和前面的能力位重叠");
            seen |= c.0;
            // 第 24–26 位是被控端的系统（见 `with_os`）；`PROBE_TRAIN` 历史上撞了第 24 位，是已知的例外。
            if name != "PROBE_TRAIN" {
                assert_eq!(c.0 & Caps::OS_MASK, 0, "{name} 落在系统字段里");
            }
        }
        // ALL 里的每一位都在上面的列表里，不多不少。
        assert_eq!(Caps::ALL.0 & !seen, 0, "ALL 里有没登记的位");
        assert_eq!(
            seen & !Caps::ALL.0
                & !(Caps::H265.0
                    | Caps::AV1.0
                    | Caps::YUV444.0
                    | Caps::ACCOUNT_TICKET.0
                    | Caps::LATENCY_TRIAL.0),
            0,
            "列表里有不在 ALL 的位"
        );
    }

    #[test]
    fn names_follow_the_bits_and_skip_the_peer_system() {
        assert!(Caps(0).names().is_empty());
        let agreed = Caps::FEC_RS.with(Caps::H264).with(Caps::PROBE_ID);
        // 谈定之后第 24–26 位写的是系统，不能读成 PROBE_TRAIN
        assert_eq!(
            agreed.with_os(PeerOs::Windows).names(),
            ["H264", "FEC_RS", "PROBE_ID"]
        );
    }

    use super::*;

    #[test]
    fn the_probe_id_bit_survives_the_os_bits() {
        // 第 24–26 位是被控端的系统；探测组号的能力位在第 31 位，带上哪个系统都不受影响
        for os in [PeerOs::Unknown, PeerOs::Windows, PeerOs::Mac, PeerOs::Linux] {
            let caps = Caps::ALL.with_os(os);
            assert!(caps.has(Caps::PROBE_ID));
            assert_eq!(caps.os(), os);
        }
        assert_eq!(Caps::PROBE_ID.0, 1 << 31);
        // 握手的能力位怎么流：被控端取自己和控制端 Hello 的交集（Hello 不带系统位），Accept 里带上自己的系统；
        // 控制端取自己和 Accept 的交集、保留被控端的系统。被控端是哪个系统，两边看到的 PROBE_ID 都对；
        // PROBE_TRAIN（第 24 位）只有被控端读得准——控制端那边这一位是系统位，Mac 是 0（所以控制端不许读它，
        // 见 peerdesk_net::controller）。
        for os in [PeerOs::Windows, PeerOs::Mac, PeerOs::Linux] {
            let host = Caps::ALL.common(Caps::ALL);
            assert!(host.has(Caps::PROBE_TRAIN) && host.has(Caps::PROBE_ID));
            let accept = host.with_os(os);
            let controller = Caps::ALL.common(accept).with_os(accept.os());
            assert!(controller.has(Caps::PROBE_ID), "{os:?}");
            assert_eq!(controller.os(), os);
            assert_eq!(
                controller.has(Caps::PROBE_TRAIN),
                os != PeerOs::Mac,
                "控制端读到的第 24 位是系统位"
            );
            // 对端是老版本（没有 PROBE_ID）：两边都协商不出来
            let old = Caps(Caps::ALL.0 & !Caps::PROBE_ID.0);
            assert!(!old.common(Caps::ALL).has(Caps::PROBE_ID));
            let from_old_host = Caps::ALL.common(old.with_os(os)).with_os(os);
            assert!(!from_old_host.has(Caps::PROBE_ID));
        }
        // 老版本没有这一位：协商出来就没有
        let old = Caps(Caps::ALL.0 & !Caps::PROBE_ID.0);
        assert!(!Caps::ALL.common(old).has(Caps::PROBE_ID));
    }

    #[test]
    fn long_names_are_clipped_on_char_boundaries() {
        assert_eq!(clip_name("abc"), "abc");
        let long = "电脑".repeat(20); // 120 字节
        let clipped = clip_name(&long);
        assert!(clipped.len() <= MAX_NAME_LEN && clipped.len() == 63);
        let wire = Control::Accept {
            suite: Suite::Aes256Gcm,
            session_id: 1,
            caps: Caps(0),
            name: long,
            purpose: Purpose::PICTURE,
        };
        let back = Control::decode(&wire.encode().unwrap()).unwrap();
        assert!(matches!(back, Control::Accept { name, .. } if name == clipped));
    }

    fn samples() -> Vec<Control> {
        vec![
            Control::Hello {
                version: VERSION,
                device_id: 42,
                caps: Caps::H264.with(Caps::AV1),
                region: "us-east".into(),
                suites: vec![Suite::Aes256Gcm, Suite::None],
                purpose: Purpose::PICTURE,
            },
            Control::Accept {
                suite: Suite::ChaCha20Poly1305,
                session_id: 7,
                caps: Caps::H264,
                name: String::new(),
                purpose: Purpose::PICTURE,
            },
            Control::Accept {
                suite: Suite::Aes256Gcm,
                session_id: 8,
                caps: Caps::H264,
                name: "张三的 MacBook Pro".into(),
                purpose: Purpose::PICTURE,
            },
            Control::Reject {
                reason: RejectReason::Busy,
            },
            Control::Ping { nonce: 1 },
            Control::Pong { nonce: u64::MAX },
            Control::Bye,
            Control::AuthStart { msg: vec![7; 33] },
            Control::AuthStart { msg: vec![] },
            Control::AuthProof { proof: [9; 32] },
            Control::PowerRequest {
                action: PowerAction::Restart,
            },
            Control::PowerRequest {
                action: PowerAction::Shutdown,
            },
            Control::PowerReply {
                outcome: PowerOutcome::Accepted { returns: true },
            },
            Control::PowerReply {
                outcome: PowerOutcome::Accepted { returns: false },
            },
            Control::PowerReply {
                outcome: PowerOutcome::Refused {
                    reason: "对方没有打开“允许远程重启、关机”".into(),
                },
            },
            Control::PowerReply {
                outcome: PowerOutcome::Failed {
                    reason: "Access denied".into(),
                },
            },
        ]
    }

    #[test]
    fn control_roundtrip() {
        let mut names = Vec::new();
        for msg in samples() {
            let bytes = msg.encode().unwrap();
            assert_eq!(Control::decode(&bytes).unwrap(), msg);
            names.push(msg.name());
        }
        assert_eq!(
            names,
            [
                "Hello",
                "Accept",
                "Accept",
                "Reject",
                "Ping",
                "Pong",
                "Bye",
                "AuthStart",
                "AuthStart",
                "AuthProof",
                "PowerRequest",
                "PowerRequest",
                "PowerReply",
                "PowerReply",
                "PowerReply",
                "PowerReply"
            ]
        );
        assert!(matches!(
            Control::AuthStart { msg: vec![0; 65] }.encode(),
            Err(Error::PayloadTooLarge { len: 65, max: 64 })
        ));
        assert!(matches!(
            Control::decode(&[7, 65]),
            Err(Error::PayloadTooLarge { len: 65, max: 64 })
        ));
        assert!(matches!(
            Control::decode(&[7, 5, 1]),
            Err(Error::Truncated { .. })
        ));
        assert!(matches!(
            Control::decode(&[8, 1, 2]),
            Err(Error::Truncated { .. })
        ));
    }

    #[test]
    fn power_messages_reject_bad_values_and_clip_long_reasons() {
        // 未知的操作、未知的答复种类、字符串截断
        assert!(matches!(
            Control::decode(&[9, 0]),
            Err(Error::InvalidArgument(_))
        ));
        assert!(matches!(
            Control::decode(&[9, 3]),
            Err(Error::InvalidArgument(_))
        ));
        assert!(matches!(
            Control::decode(&[10, 9]),
            Err(Error::InvalidArgument(_))
        ));
        assert!(matches!(
            Control::decode(&[10, 1]),
            Err(Error::Truncated { .. })
        ));
        assert!(matches!(
            Control::decode(&[9, 1, 0]),
            Err(Error::TrailingBytes(1))
        ));
        // 原因太长：在字符边界截断，不报错、不切坏字符
        let long = "原因".repeat(100);
        let wire = Control::PowerReply {
            outcome: PowerOutcome::Failed { reason: long },
        };
        let back = Control::decode(&wire.encode().unwrap()).unwrap();
        let Control::PowerReply {
            outcome: PowerOutcome::Failed { reason },
        } = back
        else {
            panic!("不是 Failed");
        };
        assert_eq!(reason.len(), MAX_POWER_REASON_LEN);
        assert!(reason.starts_with("原因原因"));
        // 编号一一对应
        for action in [PowerAction::Restart, PowerAction::Shutdown] {
            assert_eq!(PowerAction::from_id(action.id()).unwrap(), action);
        }
    }

    #[test]
    fn channel_properties() {
        for (i, ch) in Channel::ALL.into_iter().enumerate() {
            assert_eq!(Channel::from_id(ch.id()).unwrap(), ch);
            assert_eq!(usize::from(ch.id()), i);
        }
        // 优先级：输入 > 控制 > 光标 > 声音 > 画面 > 剪贴板 > 文件
        let order = [
            Channel::Input,
            Channel::Control,
            Channel::Cursor,
            Channel::Audio,
            Channel::Video,
            Channel::Clipboard,
            Channel::File,
        ];
        for (i, ch) in order.into_iter().enumerate() {
            assert_eq!(usize::from(ch.priority()), i, "{ch:?}");
        }
        assert!(Channel::Audio.priority() < Channel::Video.priority());
        assert!(Channel::Input.priority() < Channel::Audio.priority());
        assert!(!Channel::Audio.reliable());
        assert!(Channel::File.reliable());
        assert!(Channel::Control.reliable());
        assert!(Channel::Clipboard.reliable());
        assert!(!Channel::Video.reliable());
        assert!(!Channel::Input.reliable());
        assert!(!Channel::Cursor.reliable());
        assert_eq!(Channel::from_id(7), Err(Error::UnknownChannel(7)));
    }

    #[test]
    fn reject_reason_ids() {
        for reason in RejectReason::ALL {
            assert_eq!(RejectReason::from_id(reason.id()).unwrap(), reason);
        }
        assert_eq!(RejectReason::from_id(0), Err(Error::UnknownReason(0)));
    }

    #[test]
    fn caps_set_operations() {
        let a = Caps::H264.with(Caps::H265);
        let b = Caps::H265.with(Caps::YUV444);
        assert_eq!(a.common(b), Caps::H265);
        assert!(a.has(Caps::H264));
        assert!(!a.has(Caps::AV1));
        assert!(a.has(Caps::default()));
    }

    #[test]
    fn datagram_roundtrip() {
        let header = Header {
            channel: Channel::Video,
            flags: 0,
            conn_id: 0xdead_beef,
            seq: 9,
            send_time: Time(123_456),
        };
        let bytes = encode_datagram(&header, b"abc").unwrap();
        assert_eq!(bytes.len(), HEADER_LEN + 3);
        let (decoded, payload) = decode_datagram(&bytes).unwrap();
        assert_eq!(decoded, header);
        assert_eq!(payload, b"abc");
    }

    #[test]
    fn datagram_keeps_the_same_wire_bytes_up_to_the_size_limit() {
        let header = Header {
            channel: Channel::Video,
            flags: 1,
            conn_id: 23,
            seq: 42,
            send_time: Time(654_321),
        };
        let max = MAX_DATAGRAM - HEADER_LEN;
        let data = [0x5a; MAX_DATAGRAM];
        for n in [0, 1, VIDEO_HEADER_LEN, max - 1, max] {
            let mut expected = Writer::new();
            header.encode(&mut expected);
            expected.bytes(&data[..n]);
            assert_eq!(
                encode_datagram(&header, &data[..n]).unwrap(),
                expected.into_vec()
            );
        }
        assert!(matches!(
            encode_datagram(&header, &data[..=max]),
            Err(Error::PayloadTooLarge { .. })
        ));
    }

    #[test]
    fn video_header_roundtrip() {
        let vh = VideoHeader {
            frame_id: 1,
            frag_index: 2,
            frag_count: 3,
            ref_frame: 0,
        };
        let mut w = Writer::new();
        vh.encode(&mut w);
        let bytes = w.into_vec();
        assert_eq!(bytes.len(), VIDEO_HEADER_LEN);
        assert_eq!(VideoHeader::decode(&mut Reader::new(&bytes)).unwrap(), vh);
    }
}

#[cfg(test)]
mod latency_trial_tests {
    use super::*;

    #[test]
    fn mode_is_explicit_and_does_not_consume_os_or_probe_bits() {
        let base = Caps::ALL;
        assert_eq!(base.hello_latency_trial(), None);
        assert_eq!(base.with(Caps::LATENCY_TRIAL).hello_latency_trial(), None);
        for enabled in [true, false] {
            let hello = base.with_latency_trial(enabled);
            assert_eq!(hello.hello_latency_trial(), Some(enabled));
            assert_eq!(hello.common(base), base);
            assert_eq!(hello.has(Caps::PROBE_TRAIN), base.has(Caps::PROBE_TRAIN));
            assert!(!hello.common(base).has(Caps::LATENCY_TRIAL));
            let selected = hello.common(base.with(Caps::LATENCY_TRIAL));
            for os in [PeerOs::Mac, PeerOs::Windows, PeerOs::Linux] {
                let ack = selected.with_os(os);
                assert_eq!(ack.os(), os);
                assert!(ack.has(Caps::LATENCY_TRIAL));
            }
        }
    }
}
