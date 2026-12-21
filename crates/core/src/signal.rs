//! 信令：设备向服务器登记自己在线，控制端通过服务器找到被控端。
//!
//! 服务器从每条信令连接上看到设备的公网地址（设备用同一个 UDP 端口做信令和点对点连接，
//! 所以这个地址就是它在 NAT 上的映射），在两端之间交换地址，并为它们开一条中继通道备用。
//! 设备的身份是它的证书指纹，由加密连接本身证明，消息里不需要再声明。

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::paths::{Candidate, PathKind};
use crate::relay::{SessionId, TICKET_LEN};
use crate::wire::{Reader, Writer};
use crate::Error;

/// 设备指纹。
pub type DeviceId = [u8; 32];

/// 同一中继节点、同一计费身份下的独立媒体通道。两条通道各自锁定 UDP 地址。
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MediaTicket {
    pub session: SessionId,
    pub ticket: [u8; TICKET_LEN],
}

impl std::fmt::Debug for MediaTicket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaTicket").finish_non_exhaustive()
    }
}

/// 一条中继通道的使用凭据。票据及会话号可用于接入，不能写到调试日志。
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RelayGrant {
    /// 中继的地址。
    pub addr: SocketAddr,
    /// 会话号。
    pub session: SessionId,
    /// 本端在这条通道里的方向（0 或 1）。
    pub side: u8,
    /// 中继票据（见 [`crate::relay::Ticket`]），转发器在第一个包里交给中继。
    pub ticket: [u8; TICKET_LEN],
    /// 只在本次连接实际走中继且已授权画面后使用。
    pub media: Option<MediaTicket>,
}

impl std::fmt::Debug for RelayGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayGrant")
            .field("addr", &self.addr)
            .field("side", &self.side)
            .field("media", &self.media.is_some())
            .finish_non_exhaustive()
    }
}

impl RelayGrant {
    /// 只取媒体票据。控制通道的会话号不能再给另一只套接字使用。
    #[must_use]
    pub fn media_grant(&self) -> Option<Self> {
        let media = self.media?;
        (media.session != self.session && media.ticket != self.ticket).then_some(Self {
            addr: self.addr,
            session: media.session,
            side: self.side,
            ticket: media.ticket,
            media: None,
        })
    }
}

/// 只走中继的寻址请求不带本机地址，也不协商打洞。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayTarget {
    Device(DeviceId),
    Code(u32),
}

/// 信令消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignalMsg {
    /// 设备 → 服务器：我在线，可以被连接。附上本机网卡上的地址（端口是同一个），
    /// 同一个局域网里的控制端可以直接连，不用绕到公网（很多路由器不支持回环）。
    Register {
        /// 本机的候选地址（局域网、IPv6、路由器映射的端口），最多 [`MAX_LOCALS`] 个。
        locals: Vec<Candidate>,
    },
    /// 仅中继拨号采用独立的消息类型，双方都不收发直连地址。
    RelayConnect {
        target: RelayTarget,
        account: String,
    },
    /// 只返回目标身份、凭据和说明。没有可用中继时不通知主机。
    RelayPeer {
        device: DeviceId,
        relay: Option<RelayGrant>,
        note: String,
    },
    /// 仅中继模式，连入端不会得到候选、对端地址、打洞暗号。
    RelayIncoming { peer: DeviceId, relay: RelayGrant },
    /// 服务器 → 设备：登记成功，这是我看到的你的公网地址和你的设备码。
    Registered {
        /// 服务器看到的设备地址。
        observed: SocketAddr,
        /// 服务器给这台设备分配的 9 位设备码，同一台设备每次登记都一样。
        code: u32,
        /// 探测地址：设备从同一个端口向这里发 [`observe_packet`]，服务器比较两次看到的端口，
        /// 判断设备的 NAT 是不是“换目的地就换端口”（难打洞）。服务器没开中继时为 `None`。
        probe: Option<SocketAddr>,
    },
    /// 服务器 → 控制端：先从连接用的端口向 `relay` 发几个 [`observe_packet`]，再重发连接请求。
    Probe {
        /// 探测地址。
        relay: SocketAddr,
    },
    /// 控制端 → 服务器：我要连这台设备。
    Connect {
        /// 目标设备的指纹。
        target: DeviceId,
        /// 控制端的候选地址，转给被控端，两端同时互相探测。
        locals: Vec<Candidate>,
        /// 会员账户令牌（空表示免费用户）。
        account: String,
    },
    /// 控制端 → 服务器：我要连设备码是 `code` 的设备。
    ConnectCode {
        /// 设备码。
        code: u32,
        /// 控制端的候选地址。
        locals: Vec<Candidate>,
        /// 会员账户令牌（空表示免费用户）。
        account: String,
    },
    /// 服务器 → 控制端：对方的身份和地址，以及备用的中继通道。
    Peer {
        /// 被控端的指纹。控制端用它核对连上的是不是这台设备。
        device: DeviceId,
        /// 被控端的公网地址。
        addr: SocketAddr,
        /// 被控端的候选地址。
        locals: Vec<Candidate>,
        /// 服务器看到的控制端自己的地址：和被控端公网地址的 IP 相同时，两端在同一个出口后面。
        you: SocketAddr,
        /// 打洞方式。
        punch: PunchInfo,
        /// 中继通道。
        relay: Option<RelayGrant>,
        /// 中继的说明（走会员通道还是免费通道，或者为什么没有中继），给用户看。
        note: String,
    },
    /// 服务器 → 被控端：有人要连你，请向这个地址打洞。
    Incoming {
        /// 控制端的指纹。
        peer: DeviceId,
        /// 控制端的公网地址。
        addr: SocketAddr,
        /// 控制端的候选地址。
        locals: Vec<Candidate>,
        /// 打洞方式。
        punch: PunchInfo,
        /// 中继通道。
        relay: Option<RelayGrant>,
    },
    /// 服务器 → 控制端：目标设备不在线。
    NotFound,
    /// 设备 → 服务器：集群里有哪些节点（用于故障切换）。
    Nodes,
    /// 服务器 → 设备：集群里存活的节点：（信令地址，证书指纹，是否付费节点）。
    NodeList {
        /// 节点。
        nodes: Vec<(SocketAddr, DeviceId, bool)>,
        /// 服务器支持的可选功能（[`FEATURE_WATCH`] 等），追加在消息末尾：老服务器没有这个字节，
        /// 读出来是 0；老客户端读完节点就停了，忽略它。客户端用 `Nodes` 问功能，因为它没有副作用
        /// （体检 `Check` 会清掉服务器记的这台设备的 NAT 探测结果，被控端的打洞判断会被影响）。
        features: u8,
    },
    /// 设备 → 服务器：网络体检，问服务器看到的本机地址。
    Check,
    /// 服务器 → 设备：体检结果。
    Checked {
        /// 服务器在信令端口看到的本机地址。
        observed: SocketAddr,
        /// 探测地址（服务器没开中继时为 `None`）：从同一个端口向这里发 [`observe_packet`]，
        /// 再体检一次，`seen` 就是这次探测看到的地址。
        probe: Option<SocketAddr>,
        /// 上一次体检以后，服务器在探测地址看到的本机地址。
        seen: Option<SocketAddr>,
    },
    /// 客户端 → 服务器：订阅这些设备的在线状态，**整个替换**上一次订阅的集合（空表示取消订阅）。
    /// 最多 [`MAX_WATCH`] 个；同一条连接上太频繁的订阅服务器会忽略。
    /// 只能发给在 [`SignalMsg::NodeList`] 里声明了 [`FEATURE_WATCH`] 的服务器：老服务器认不出这条消息，
    /// 会把整条信令连接关掉。
    Watch {
        /// 要关注的设备。
        ids: Vec<DeviceId>,
    },
    /// 服务器 → 客户端：设备的在线状态。订阅后马上收到一条，带着订阅集合里每台设备的现状；
    /// 之后只有状态变了的设备才会推送。
    Presence {
        /// （设备，是否在线）。
        items: Vec<(DeviceId, bool)>,
    },
}

/// 服务器支持在线状态订阅（[`SignalMsg::Watch`]）。
pub const FEATURE_WATCH: u8 = 1;
/// 一次订阅最多关注这么多台设备（防止拿订阅枚举设备）。
pub const MAX_WATCH: usize = 256;

fn put_addr(w: &mut Writer, addr: &SocketAddr) {
    match addr.ip() {
        IpAddr::V4(ip) => w.u8(4).bytes(&ip.octets()),
        IpAddr::V6(ip) => w.u8(6).bytes(&ip.octets()),
    };
    w.u16(addr.port());
}

fn get_addr(r: &mut Reader<'_>) -> Result<SocketAddr, Error> {
    let ip = match r.u8()? {
        4 => {
            let mut b = [0u8; 4];
            b.copy_from_slice(r.take(4)?);
            IpAddr::V4(Ipv4Addr::from(b))
        }
        6 => {
            let mut b = [0u8; 16];
            b.copy_from_slice(r.take(16)?);
            IpAddr::V6(Ipv6Addr::from(b))
        }
        _ => return Err(Error::Inconsistent("未知的地址族")),
    };
    Ok(SocketAddr::new(ip, r.u16()?))
}

fn put_opt_addr(w: &mut Writer, addr: Option<&SocketAddr>) {
    match addr {
        None => {
            w.u8(0);
        }
        Some(a) => {
            w.u8(1);
            put_addr(w, a);
        }
    }
}

fn get_opt_addr(r: &mut Reader<'_>) -> Result<Option<SocketAddr>, Error> {
    match r.u8()? {
        0 => Ok(None),
        1 => Ok(Some(get_addr(r)?)),
        _ => Err(Error::Inconsistent("地址标志不合法")),
    }
}

/// 一台设备的 NAT 好不好打洞。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nat {
    /// 不知道（服务器没开中继，或者设备的探测包没到）。
    Unknown,
    /// 映射与目的地无关：发往不同目的地用同一个公网端口（各种锥形 NAT，或者没有 NAT）。
    Easy,
    /// 映射随目的地变化（对称型）：对方看到的端口和服务器看到的不一样。
    Hard,
}

impl Nat {
    /// 比较服务器在信令端口和探测端口看到的同一个设备端口的地址。
    #[must_use]
    pub fn classify(signal: SocketAddr, probe: Option<SocketAddr>) -> Self {
        match probe {
            None => Nat::Unknown,
            Some(p) if p == signal => Nat::Easy,
            Some(_) => Nat::Hard,
        }
    }

    const fn code(self) -> u8 {
        match self {
            Nat::Unknown => 0,
            Nat::Easy => 1,
            Nat::Hard => 2,
        }
    }

    fn from_code(code: u8) -> Result<Self, Error> {
        match code {
            0 => Ok(Nat::Unknown),
            1 => Ok(Nat::Easy),
            2 => Ok(Nat::Hard),
            _ => Err(Error::Inconsistent("未知的 NAT 类型")),
        }
    }
}

/// 设备登记时判它作为被控端的 NAT 类型：登记连接的地址 `expect`，和登记后它从同一个端口发到探测地址的包比。
///
/// 为什么登记时判、判完存下来（12-06 用户实测）：探测结果原来只按设备记、每次连接时现比。
/// 同一台设备去控制别人时另开端口，控制端的探测包会把被控端那条覆盖掉，之后它再被连时就被当成
/// “难打洞”；对方是手机（运营商 NAT 本来就难）时凑成两边都难，直接走中继。
/// 登记后的一小段时间里只收这台设备的探测包，有一个和登记地址相同就是容易打洞，
/// 只有别的地址就是难打洞；控制端端口发来的包最多是“别的地址”，不会把容易打洞判成难。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegisterCheck {
    /// 登记连接的地址（服务器看到的）。
    expect: SocketAddr,
    /// 收到过和登记地址相同的探测包。
    matched: bool,
    /// 最近一个同一地址族、地址不同的探测包的来源。
    other: Option<SocketAddr>,
}

impl RegisterCheck {
    /// 开始判：`expect` 是登记连接的地址。
    #[must_use]
    pub const fn new(expect: SocketAddr) -> Self {
        Self {
            expect,
            matched: false,
            other: None,
        }
    }

    /// 记下一个探测包的来源。地址族不同的不算（例如登记走 IPv6、探测地址是 IPv4，本来就比不了）。
    pub fn note(&mut self, from: SocketAddr) {
        if from == self.expect {
            self.matched = true;
        } else if from.is_ipv4() == self.expect.is_ipv4() {
            self.other = Some(from);
        }
    }

    /// 已经能下结论（收到和登记地址相同的包，再等也不会变）。
    #[must_use]
    pub const fn settled(&self) -> bool {
        self.matched
    }

    /// 结论：有相同的是容易打洞；只有不同的是难打洞；什么都没收到是不知道。
    #[must_use]
    pub const fn verdict(&self) -> Nat {
        if self.matched {
            Nat::Easy
        } else if self.other.is_some() {
            Nat::Hard
        } else {
            Nat::Unknown
        }
    }

    /// 最近一个和登记地址不同的探测包从哪来（写日志用）。
    #[must_use]
    pub const fn other(&self) -> Option<SocketAddr> {
        self.other
    }
}

/// 一次连接的打洞方式：两端的 NAT 类型和这次的随机暗号（探测包里带上，收到时核对）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PunchInfo {
    /// 暗号。
    pub nonce: [u8; 16],
    /// 收到这条消息的一端的 NAT。
    pub me: Nat,
    /// 对端的 NAT。
    pub peer: Nat,
}

/// 根据两端的 NAT 选的打洞方法（每一端各自算，结果互相对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PunchPlan {
    /// 普通打洞：向对方的公网地址发包。
    Plain,
    /// 对方是难打洞的一端：向对方公网 IP 的随机端口撒探测包，等它的某个端口撞上。
    Spray,
    /// 本端是难打洞的一端：开很多个端口，都向对方发探测包，用最先收到对方探测包的那个端口连接。
    Sockets,
    /// 两端都难：打洞几乎不可能成功（两端各撒 256 个包时 20 秒成功率约万分之一），直接走中继。
    Skip,
}

impl PunchInfo {
    /// 这一端该用的打洞方法。
    #[must_use]
    pub const fn plan(&self) -> PunchPlan {
        match (self.me, self.peer) {
            (Nat::Hard, Nat::Hard) => PunchPlan::Skip,
            (Nat::Hard, Nat::Easy | Nat::Unknown) => PunchPlan::Sockets,
            (Nat::Easy | Nat::Unknown, Nat::Hard) => PunchPlan::Spray,
            (Nat::Easy | Nat::Unknown, Nat::Easy | Nat::Unknown) => PunchPlan::Plain,
        }
    }

    fn put(&self, w: &mut Writer) {
        w.bytes(&self.nonce).u8(self.me.code()).u8(self.peer.code());
    }

    fn get(r: &mut Reader<'_>) -> Result<Self, Error> {
        let mut nonce = [0u8; 16];
        nonce.copy_from_slice(r.take(16)?);
        Ok(Self {
            nonce,
            me: Nat::from_code(r.u8()?)?,
            peer: Nat::from_code(r.u8()?)?,
        })
    }
}

/// 探测包的开头。
pub const OBSERVE_MAGIC: &[u8; 8] = b"PDOBSV01";
/// 打洞探测包的开头。
pub const PROBE_MAGIC: &[u8; 8] = b"PDPROBE1";

/// NAT 探测包：从连接用的端口发往服务器的探测地址，带上设备指纹。
#[must_use]
pub fn observe_packet(device: &DeviceId) -> Vec<u8> {
    let mut p = OBSERVE_MAGIC.to_vec();
    p.extend_from_slice(device);
    p
}

/// 解析 NAT 探测包，返回设备指纹。
#[must_use]
pub fn parse_observe(packet: &[u8]) -> Option<DeviceId> {
    let rest = packet.strip_prefix(OBSERVE_MAGIC.as_slice())?;
    DeviceId::try_from(rest).ok()
}

/// 打洞探测包：带上这次连接的暗号和发往的端口（对方据此知道自己的公网端口）。
#[must_use]
pub fn probe_packet(nonce: &[u8; 16], to_port: u16) -> Vec<u8> {
    let mut p = PROBE_MAGIC.to_vec();
    p.extend_from_slice(nonce);
    p.extend_from_slice(&to_port.to_be_bytes());
    p
}

/// 解析打洞探测包：暗号对得上时返回包里写的目的端口。
#[must_use]
pub fn parse_probe(packet: &[u8], nonce: &[u8; 16]) -> Option<u16> {
    let rest = packet.strip_prefix(PROBE_MAGIC.as_slice())?;
    let (got, port) = rest.split_at_checked(16)?;
    if got != nonce {
        return None;
    }
    Some(u16::from_be_bytes(<[u8; 2]>::try_from(port).ok()?))
}

/// 节点列表最多这么多个节点。
pub const MAX_NODES: usize = 64;
/// 文本字段（账户令牌、说明）的最大长度。
const MAX_TEXT: usize = 256;

fn put_text(w: &mut Writer, text: &str) {
    // 截断时不切开一个字符。
    let n = (0..=text.len().min(MAX_TEXT))
        .rev()
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(0);
    let bytes = text.as_bytes().get(..n).unwrap_or_default();
    w.u16(u16::try_from(n).unwrap_or(0)).bytes(bytes);
}

fn get_text(r: &mut Reader<'_>) -> Result<String, Error> {
    let n = usize::from(r.u16()?);
    if n > MAX_TEXT {
        return Err(Error::Inconsistent("文本太长"));
    }
    String::from_utf8(r.take(n)?.to_vec()).map_err(|_| Error::BadUtf8)
}

/// 一台设备最多报告这么多个候选地址。
pub const MAX_LOCALS: usize = 12;

fn put_addrs(w: &mut Writer, cands: &[Candidate]) {
    let cands = cands.get(..cands.len().min(MAX_LOCALS)).unwrap_or_default();
    w.u8(u8::try_from(cands.len()).unwrap_or(0));
    for c in cands {
        w.u8(c.kind.to_code());
        put_addr(w, &c.addr);
    }
}

fn get_addrs(r: &mut Reader<'_>) -> Result<Vec<Candidate>, Error> {
    let n = usize::from(r.u8()?);
    if n > MAX_LOCALS {
        return Err(Error::Inconsistent("本机地址太多"));
    }
    (0..n)
        .map(|_| {
            let kind =
                PathKind::from_code(r.u8()?).ok_or(Error::Inconsistent("未知的候选地址种类"))?;
            Ok(Candidate {
                addr: get_addr(r)?,
                kind,
            })
        })
        .collect()
}

fn put_grant(w: &mut Writer, grant: Option<&RelayGrant>) {
    match grant {
        None => {
            w.u8(0);
        }
        Some(g) => {
            // 2 是独立控制票据，3 是控制与媒体的成对票据。桌面中继必须有两张。
            w.u8(if g.media.is_some() { 3 } else { 2 });
            put_addr(w, &g.addr);
            w.bytes(&g.session).u8(g.side).bytes(&g.ticket);
            if let Some(media) = g.media {
                w.bytes(&media.session).bytes(&media.ticket);
            }
        }
    }
}

fn get_grant(r: &mut Reader<'_>) -> Result<Option<RelayGrant>, Error> {
    match r.u8()? {
        0 => Ok(None),
        kind @ 1..=3 => {
            let addr = get_addr(r)?;
            let mut session = [0u8; 16];
            session.copy_from_slice(r.take(16)?);
            let side = r.u8()?;
            if side > 1 {
                return Err(Error::Inconsistent("中继方向只能是 0 或 1"));
            }
            let mut ticket = [0u8; TICKET_LEN];
            ticket.copy_from_slice(r.take(TICKET_LEN)?);
            // 旧格式的单张票据也有地址、方向和固定长度。先排除截断或损坏，
            // 再报告旧格式，绝不把它当作独立的控制授权交给调用方。
            if kind == 1 {
                return Err(Error::LegacyRelayGrant);
            }
            let media = if kind == 3 {
                Some(get_media(r, session, &ticket)?)
            } else {
                None
            };
            Ok(Some(RelayGrant {
                addr,
                session,
                side,
                ticket,
                media,
            }))
        }
        _ => Err(Error::Inconsistent("中继凭据标志不合法")),
    }
}

fn get_media(
    r: &mut Reader<'_>,
    control: SessionId,
    control_ticket: &[u8; TICKET_LEN],
) -> Result<MediaTicket, Error> {
    let mut session = [0; 16];
    session.copy_from_slice(r.take(16)?);
    let mut ticket = [0; TICKET_LEN];
    ticket.copy_from_slice(r.take(TICKET_LEN)?);
    // 实际签名由中继验证。客户端拒绝通道混用以及会话号与票据不符的消息。
    let matches = |ticket: &[u8; TICKET_LEN], id: &SessionId| {
        *id != [0; 16]
            && ticket
                .strip_prefix(crate::relay::TICKET_MAGIC.as_slice())
                .is_some_and(|body| body.starts_with(id))
    };
    if session == control
        || control_ticket == &ticket
        || !matches(control_ticket, &control)
        || !matches(&ticket, &session)
    {
        return Err(Error::Inconsistent("媒体中继会话不合法"));
    }
    Ok(MediaTicket { session, ticket })
}

fn get_id(r: &mut Reader<'_>) -> Result<DeviceId, Error> {
    let mut id = [0u8; 32];
    id.copy_from_slice(r.take(32)?);
    Ok(id)
}

impl SignalMsg {
    /// 消息里的打洞方式（只有 `Peer` 和 `Incoming` 带）。
    #[must_use]
    pub const fn punch(&self) -> Option<&PunchInfo> {
        match self {
            SignalMsg::Peer { punch, .. } | SignalMsg::Incoming { punch, .. } => Some(punch),
            SignalMsg::Register { .. }
            | SignalMsg::RelayConnect { .. }
            | SignalMsg::RelayPeer { .. }
            | SignalMsg::RelayIncoming { .. }
            | SignalMsg::Registered { .. }
            | SignalMsg::Probe { .. }
            | SignalMsg::Connect { .. }
            | SignalMsg::ConnectCode { .. }
            | SignalMsg::NotFound
            | SignalMsg::Check
            | SignalMsg::Nodes
            | SignalMsg::NodeList { .. }
            | SignalMsg::Checked { .. }
            | SignalMsg::Watch { .. }
            | SignalMsg::Presence { .. } => None,
        }
    }

    /// 消息名。
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            SignalMsg::Register { .. } => "Register",
            SignalMsg::RelayConnect { .. } => "RelayConnect",
            SignalMsg::RelayPeer { .. } => "RelayPeer",
            SignalMsg::RelayIncoming { .. } => "RelayIncoming",
            SignalMsg::Registered { .. } => "Registered",
            SignalMsg::Connect { .. } => "Connect",
            SignalMsg::ConnectCode { .. } => "ConnectCode",
            SignalMsg::Peer { .. } => "Peer",
            SignalMsg::Incoming { .. } => "Incoming",
            SignalMsg::Probe { .. } => "Probe",
            SignalMsg::NotFound => "NotFound",
            SignalMsg::Check => "Check",
            SignalMsg::Nodes => "Nodes",
            SignalMsg::NodeList { .. } => "NodeList",
            SignalMsg::Checked { .. } => "Checked",
            SignalMsg::Watch { .. } => "Watch",
            SignalMsg::Presence { .. } => "Presence",
        }
    }

    /// 编码。
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        match self {
            SignalMsg::Register { locals } => {
                w.u8(1);
                put_addrs(&mut w, locals);
            }
            SignalMsg::RelayConnect { target, account } => {
                w.u8(15);
                match target {
                    RelayTarget::Device(id) => w.u8(0).bytes(id),
                    RelayTarget::Code(code) => w.u8(1).u32(*code),
                };
                put_text(&mut w, account);
            }
            SignalMsg::RelayPeer {
                device,
                relay,
                note,
            } => {
                w.u8(16).bytes(device);
                put_grant(&mut w, relay.as_ref());
                put_text(&mut w, note);
            }
            SignalMsg::RelayIncoming { peer, relay } => {
                w.u8(17).bytes(peer);
                put_grant(&mut w, Some(relay));
            }
            SignalMsg::Registered {
                observed,
                code,
                probe,
            } => {
                w.u8(2);
                put_addr(&mut w, observed);
                w.u32(*code);
                put_opt_addr(&mut w, probe.as_ref());
            }
            SignalMsg::Probe { relay } => {
                w.u8(8);
                put_addr(&mut w, relay);
            }
            SignalMsg::Connect {
                target,
                locals,
                account,
            } => {
                w.u8(3).bytes(target);
                put_addrs(&mut w, locals);
                put_text(&mut w, account);
            }
            SignalMsg::Nodes => {
                w.u8(11);
            }
            SignalMsg::NodeList { nodes, features } => {
                let n = nodes.len().min(MAX_NODES);
                w.u8(12).u8(u8::try_from(n).unwrap_or(0));
                for (addr, fp, paid) in nodes.iter().take(n) {
                    put_addr(&mut w, addr);
                    w.bytes(fp).u8(u8::from(*paid));
                }
                w.u8(*features);
            }
            SignalMsg::Peer {
                device,
                addr,
                locals,
                you,
                punch,
                relay,
                note,
            } => {
                w.u8(4).bytes(device);
                put_addr(&mut w, addr);
                put_addrs(&mut w, locals);
                put_addr(&mut w, you);
                punch.put(&mut w);
                put_grant(&mut w, relay.as_ref());
                put_text(&mut w, note);
            }
            SignalMsg::Incoming {
                peer,
                addr,
                locals,
                punch,
                relay,
            } => {
                w.u8(5).bytes(peer);
                put_addr(&mut w, addr);
                put_addrs(&mut w, locals);
                punch.put(&mut w);
                put_grant(&mut w, relay.as_ref());
            }
            SignalMsg::NotFound => {
                w.u8(6);
            }
            SignalMsg::Check => {
                w.u8(9);
            }
            SignalMsg::Checked {
                observed,
                probe,
                seen,
            } => {
                w.u8(10);
                put_addr(&mut w, observed);
                put_opt_addr(&mut w, probe.as_ref());
                put_opt_addr(&mut w, seen.as_ref());
            }
            SignalMsg::Watch { ids } => {
                let n = ids.len().min(MAX_WATCH);
                w.u8(13).u16(u16::try_from(n).unwrap_or(0));
                for id in ids.iter().take(n) {
                    w.bytes(id);
                }
            }
            SignalMsg::Presence { items } => {
                let n = items.len().min(MAX_WATCH);
                w.u8(14).u16(u16::try_from(n).unwrap_or(0));
                for (id, online) in items.iter().take(n) {
                    w.bytes(id).u8(u8::from(*online));
                }
            }
            SignalMsg::ConnectCode {
                code,
                locals,
                account,
            } => {
                w.u8(7).u32(*code);
                put_addrs(&mut w, locals);
                put_text(&mut w, account);
            }
        }
        w.into_vec()
    }

    /// 解码。
    pub fn decode(buf: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(buf);
        let msg = match r.u8()? {
            1 => SignalMsg::Register {
                locals: get_addrs(&mut r)?,
            },
            15 => {
                let target = match r.u8()? {
                    0 => RelayTarget::Device(get_id(&mut r)?),
                    1 => RelayTarget::Code(r.u32()?),
                    _ => return Err(Error::Inconsistent("仅中继目标类型不合法")),
                };
                SignalMsg::RelayConnect {
                    target,
                    account: get_text(&mut r)?,
                }
            }
            16 => {
                let device = get_id(&mut r)?;
                let relay = get_grant(&mut r)?;
                let note = get_text(&mut r)?;
                if relay.is_some_and(|g| g.side != 0) {
                    return Err(Error::Inconsistent("仅中继控制端方向不合法"));
                }
                SignalMsg::RelayPeer {
                    device,
                    relay,
                    note,
                }
            }
            17 => {
                let peer = get_id(&mut r)?;
                let relay = get_grant(&mut r)?
                    .filter(|g| g.side == 1)
                    .ok_or(Error::Inconsistent("仅中继被控端凭据不合法"))?;
                SignalMsg::RelayIncoming { peer, relay }
            }
            2 => SignalMsg::Registered {
                observed: get_addr(&mut r)?,
                code: r.u32()?,
                probe: get_opt_addr(&mut r)?,
            },
            8 => SignalMsg::Probe {
                relay: get_addr(&mut r)?,
            },
            3 => SignalMsg::Connect {
                target: get_id(&mut r)?,
                locals: get_addrs(&mut r)?,
                account: get_text(&mut r)?,
            },
            11 => SignalMsg::Nodes,
            12 => {
                let n = usize::from(r.u8()?);
                if n > MAX_NODES {
                    return Err(Error::Inconsistent("节点太多"));
                }
                let mut nodes = Vec::with_capacity(n);
                for _ in 0..n {
                    let addr = get_addr(&mut r)?;
                    let fp = get_id(&mut r)?;
                    nodes.push((addr, fp, r.u8()? == 1));
                }
                SignalMsg::NodeList {
                    nodes,
                    features: if r.remaining() > 0 { r.u8()? } else { 0 },
                }
            }
            4 => SignalMsg::Peer {
                device: get_id(&mut r)?,
                addr: get_addr(&mut r)?,
                locals: get_addrs(&mut r)?,
                you: get_addr(&mut r)?,
                punch: PunchInfo::get(&mut r)?,
                relay: get_grant(&mut r)?,
                note: get_text(&mut r)?,
            },
            5 => SignalMsg::Incoming {
                peer: get_id(&mut r)?,
                addr: get_addr(&mut r)?,
                locals: get_addrs(&mut r)?,
                punch: PunchInfo::get(&mut r)?,
                relay: get_grant(&mut r)?,
            },
            6 => SignalMsg::NotFound,
            9 => SignalMsg::Check,
            10 => SignalMsg::Checked {
                observed: get_addr(&mut r)?,
                probe: get_opt_addr(&mut r)?,
                seen: get_opt_addr(&mut r)?,
            },
            13 => {
                let n = usize::from(r.u16()?);
                if n > MAX_WATCH {
                    return Err(Error::Inconsistent("订阅的设备太多"));
                }
                let ids = (0..n).map(|_| get_id(&mut r)).collect::<Result<_, _>>()?;
                SignalMsg::Watch { ids }
            }
            14 => {
                let n = usize::from(r.u16()?);
                if n > MAX_WATCH {
                    return Err(Error::Inconsistent("在线状态太多"));
                }
                let items = (0..n)
                    .map(|_| Ok((get_id(&mut r)?, r.u8()? == 1)))
                    .collect::<Result<_, Error>>()?;
                SignalMsg::Presence { items }
            }
            7 => SignalMsg::ConnectCode {
                code: r.u32()?,
                locals: get_addrs(&mut r)?,
                account: get_text(&mut r)?,
            },
            other => return Err(Error::UnknownMessage(other)),
        };
        // 仅中继的协议没有地址扩展。不能在消息尾附带未协商的字段。
        if r.remaining() != 0
            && matches!(
                msg,
                SignalMsg::RelayConnect { .. }
                    | SignalMsg::RelayPeer { .. }
                    | SignalMsg::RelayIncoming { .. }
            )
        {
            return Err(Error::Inconsistent("仅中继消息含未识别的字段"));
        }
        Ok(msg)
    }
}

/// 设备码的范围：9 位数，首位不为 0。
pub const CODE_MIN: u32 = 100_000_000;
/// 设备码的上限（含）。
pub const CODE_MAX: u32 = 999_999_999;

/// 把设备码显示成 `123 456 789`。
#[must_use]
pub fn format_code(code: u32) -> String {
    format!(
        "{:03} {:03} {:03}",
        code / 1_000_000,
        code / 1000 % 1000,
        code % 1000
    )
}

/// 解析用户输入的设备码：忽略空格和短横线，必须正好是 9 位数。
#[must_use]
pub fn parse_code(text: &str) -> Option<u32> {
    let digits: String = text.chars().filter(|c| !matches!(c, ' ' | '-')).collect();
    if digits.len() != 9 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits
        .parse()
        .ok()
        .filter(|c| (CODE_MIN..=CODE_MAX).contains(c))
}

/// 服务器端的在线设备表和设备码簿（不做 IO）。连接用一个由 IO 层分配的编号标识。
///
/// 设备码一经分配就固定在这台设备（指纹）上，码簿由 IO 层存盘，服务器重启后不变。
#[derive(Debug, Clone, Default)]
pub struct Registry {
    devices: BTreeMap<DeviceId, Online>,
    codes: BTreeMap<DeviceId, u32>,
    owners: BTreeMap<u32, DeviceId>,
    /// 每条连接订阅了哪些设备的在线状态。
    watching: BTreeMap<u64, BTreeSet<DeviceId>>,
    /// 反向索引：每台设备被哪些连接订阅了。设备上线、下线时只通知这些连接。
    watchers: BTreeMap<DeviceId, BTreeSet<u64>>,
}

/// 一台在线设备。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Online {
    conn: u64,
    observed: SocketAddr,
    locals: Vec<Candidate>,
    /// 登记时判出的 NAT 类型（见 [`RegisterCheck`]）；还没判完时为 `None`。
    nat: Option<Nat>,
}

/// 发起连接的一端：指纹、服务器看到的地址、它自己报告的候选地址。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    /// 指纹。
    pub device: DeviceId,
    /// 服务器看到的地址。
    pub addr: SocketAddr,
    /// 候选地址。
    pub locals: Vec<Candidate>,
}

/// [`Registry::connect`] 的结果：要发给谁什么消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Introduction {
    /// 回给控制端的消息。
    pub to_controller: SignalMsg,
    /// 被控端的连接编号和要发给它的消息；目标不在线时为 `None`。
    pub to_host: Option<(u64, SignalMsg)>,
}

/// [`Registry::register`] 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registered {
    /// 回给设备的消息。
    pub reply: SignalMsg,
    /// 设备码。
    pub code: u32,
    /// 这次登记新分配了设备码，码簿需要存盘。
    pub new_code: bool,
    /// 设备刚才还不在线（这次是上线，要通知订阅者）。同一台设备换连接重新登记时为 `false`：状态没变。
    pub came_online: bool,
}

impl Registry {
    /// 创建。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            devices: BTreeMap::new(),
            codes: BTreeMap::new(),
            owners: BTreeMap::new(),
            watching: BTreeMap::new(),
            watchers: BTreeMap::new(),
        }
    }

    /// 从存盘的码簿恢复（每行 `设备码 指纹十六进制`）。返回读不懂的行数，这些行被跳过。
    pub fn load_codes(&mut self, text: &str) -> usize {
        let mut bad = 0;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let mut parts = line.split_whitespace();
            let code = parts.next().and_then(|c| c.parse::<u32>().ok());
            let id = parts.next().and_then(parse_id);
            match (code, id, parts.next()) {
                (Some(code), Some(id), None)
                    if (CODE_MIN..=CODE_MAX).contains(&code)
                        && !self.owners.contains_key(&code)
                        && !self.codes.contains_key(&id) =>
                {
                    self.codes.insert(id, code);
                    self.owners.insert(code, id);
                }
                _ => bad += 1,
            }
        }
        bad
    }

    /// 码簿的存盘文本，格式见 [`Registry::load_codes`]。
    #[must_use]
    pub fn codes_text(&self) -> String {
        let mut out = String::new();
        for (code, id) in &self.owners {
            out.push_str(&format!("{code} {}\n", hex(id)));
        }
        out
    }

    /// 已分配的设备码数。
    #[must_use]
    pub fn known(&self) -> usize {
        self.codes.len()
    }

    /// 登记设备在线。同一台设备重新登记时以最新的连接为准。
    ///
    /// 设备还没有设备码时，从 `random` 取随机数分配一个不冲突的；取 64 次都冲突
    /// （码簿接近装满，实际不会发生）时返回 `None`。
    pub fn register(
        &mut self,
        conn: u64,
        device: DeviceId,
        observed: SocketAddr,
        locals: &[Candidate],
        probe: Option<SocketAddr>,
        random: &mut dyn FnMut() -> u32,
    ) -> Option<Registered> {
        let (code, new_code) = match self.codes.get(&device) {
            Some(code) => (*code, false),
            None => {
                let span = CODE_MAX - CODE_MIN + 1;
                let code = (0..64)
                    .map(|_| CODE_MIN + random() % span)
                    .find(|c| !self.owners.contains_key(c))?;
                self.codes.insert(device, code);
                self.owners.insert(code, device);
                (code, true)
            }
        };
        let locals = locals
            .get(..locals.len().min(MAX_LOCALS))
            .unwrap_or_default()
            .to_vec();
        let came_online = self
            .devices
            .insert(
                device,
                Online {
                    conn,
                    observed,
                    locals,
                    nat: None,
                },
            )
            .is_none();
        Some(Registered {
            reply: SignalMsg::Registered {
                observed,
                code,
                probe,
            },
            code,
            new_code,
            came_online,
        })
    }

    /// 只建立中继。接口不接收发起方的地址，主机的地址也不进入任何应答。
    #[must_use]
    pub fn connect_private(
        &self,
        caller: DeviceId,
        target: DeviceId,
        relay: Option<RelayGrant>,
        note: String,
    ) -> Introduction {
        let Some(host) = self.devices.get(&target) else {
            return Introduction {
                to_controller: SignalMsg::NotFound,
                to_host: None,
            };
        };
        let to_host = relay.map(|g| {
            (
                host.conn,
                SignalMsg::RelayIncoming {
                    peer: caller,
                    relay: RelayGrant { side: 1, ..g },
                },
            )
        });
        Introduction {
            to_controller: SignalMsg::RelayPeer {
                device: target,
                relay: relay.map(|g| RelayGrant { side: 0, ..g }),
                note,
            },
            to_host,
        }
    }

    /// 记下设备登记时判出的 NAT 类型。只在 `conn` 仍是它当前的登记连接时记，返回是否记上
    /// （判的过程中设备换了连接重新登记，旧的结论不用，新登记会重新判）。
    pub fn set_nat(&mut self, device: &DeviceId, conn: u64, nat: Nat) -> bool {
        match self.devices.get_mut(device) {
            Some(online) if online.conn == conn => {
                online.nat = Some(nat);
                true
            }
            _ => false,
        }
    }

    /// 设备登记时判出的 NAT 类型；不在线或还没判完时为 `None`。
    #[must_use]
    pub fn nat_of(&self, device: &DeviceId) -> Option<Nat> {
        self.devices.get(device).and_then(|d| d.nat)
    }

    /// 设备是否在线。
    #[must_use]
    pub fn is_online(&self, device: &DeviceId) -> bool {
        self.devices.contains_key(device)
    }

    /// 设备码对应的设备。
    #[must_use]
    pub fn device_of(&self, code: u32) -> Option<DeviceId> {
        self.owners.get(&code).copied()
    }

    /// 一条连接断开：如果它是某台设备当前的登记连接，把设备标为离线，并取消这条连接的订阅。
    /// 返回因此下线的设备（要通知订阅者）。
    pub fn disconnect(&mut self, conn: u64) -> Vec<DeviceId> {
        let gone: Vec<DeviceId> = self
            .devices
            .iter()
            .filter(|(_, d)| d.conn == conn)
            .map(|(id, _)| *id)
            .collect();
        for id in &gone {
            self.devices.remove(id);
        }
        self.unwatch(conn);
        gone
    }

    /// 连接 `conn` 订阅这些设备（整个替换上一次的订阅，最多 [`MAX_WATCH`] 个，多的忽略），
    /// 返回每台设备现在是否在线。
    pub fn watch(&mut self, conn: u64, ids: &[DeviceId]) -> Vec<(DeviceId, bool)> {
        self.unwatch(conn);
        let set: BTreeSet<DeviceId> = ids.iter().copied().take(MAX_WATCH).collect();
        for id in &set {
            self.watchers.entry(*id).or_default().insert(conn);
        }
        let state = set.iter().map(|id| (*id, self.is_online(id))).collect();
        if !set.is_empty() {
            self.watching.insert(conn, set);
        }
        state
    }

    /// 取消一条连接的全部订阅。
    pub fn unwatch(&mut self, conn: u64) {
        for id in self.watching.remove(&conn).unwrap_or_default() {
            if let Some(conns) = self.watchers.get_mut(&id) {
                conns.remove(&conn);
                if conns.is_empty() {
                    self.watchers.remove(&id);
                }
            }
        }
    }

    /// 订阅了这台设备的连接。
    pub fn watchers_of(&self, device: &DeviceId) -> impl Iterator<Item = u64> + '_ {
        self.watchers
            .get(device)
            .into_iter()
            .flat_map(|conns| conns.iter().copied())
    }

    /// 订阅着的连接数（测试和状态页用）。
    #[must_use]
    pub fn watching(&self) -> usize {
        self.watching.len()
    }

    /// 在线设备数。
    #[must_use]
    pub fn online(&self) -> usize {
        self.devices.len()
    }

    /// `caller` 请求连接 `target`。`relay` 是为这次连接准备的中继地址和会话号（没有中继时为 `None`）；
    /// `nonce` 是这次连接的暗号；`probe_of` 给出服务器在探测地址上看到的某台设备的地址。
    #[must_use]
    pub fn connect(
        &self,
        caller: &Caller,
        target: &DeviceId,
        relay: Option<(SocketAddr, SessionId, [u8; TICKET_LEN])>,
        nonce: [u8; 16],
        probe_of: &dyn Fn(&DeviceId) -> Option<SocketAddr>,
    ) -> Introduction {
        let Some(host) = self.devices.get(target) else {
            return Introduction {
                to_controller: SignalMsg::NotFound,
                to_host: None,
            };
        };
        let grant = |side| {
            relay.map(|(addr, session, ticket)| RelayGrant {
                addr,
                session,
                side,
                ticket,
                media: None,
            })
        };
        let (controller, controller_addr) = (caller.device, caller.addr);
        let ctrl_nat = Nat::classify(controller_addr, probe_of(&controller));
        // 被控端用登记时判好的；刚登记、还没判完的那一小会儿才现比
        let host_nat = host
            .nat
            .unwrap_or_else(|| Nat::classify(host.observed, probe_of(target)));
        Introduction {
            to_controller: SignalMsg::Peer {
                device: *target,
                addr: host.observed,
                locals: host.locals.clone(),
                you: controller_addr,
                punch: PunchInfo {
                    nonce,
                    me: ctrl_nat,
                    peer: host_nat,
                },
                relay: grant(0),
                note: String::new(),
            },
            to_host: Some((
                host.conn,
                SignalMsg::Incoming {
                    peer: controller,
                    addr: controller_addr,
                    locals: caller
                        .locals
                        .get(..caller.locals.len().min(MAX_LOCALS))
                        .unwrap_or_default()
                        .to_vec(),
                    punch: PunchInfo {
                        nonce,
                        me: host_nat,
                        peer: ctrl_nat,
                    },
                    relay: grant(1),
                },
            )),
        }
    }
}

fn hex(id: &DeviceId) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

fn parse_id(text: &str) -> Option<DeviceId> {
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut id = [0u8; 32];
    for (i, byte) in id.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lan(a: &str) -> Candidate {
        Candidate {
            addr: a.parse().unwrap(),
            kind: PathKind::Lan,
        }
    }

    fn caller(device: DeviceId, a: SocketAddr) -> Caller {
        Caller {
            device,
            addr: a,
            locals: vec![lan("10.9.9.9:1")],
        }
    }

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    fn grant(side: u8) -> RelayGrant {
        RelayGrant {
            addr: addr("[2001:db8::1]:3478"),
            session: [5; 16],
            side,
            ticket: [4; TICKET_LEN],
            media: None,
        }
    }

    #[test]
    fn private_registration_never_sends_addresses_to_either_peer() {
        let mut registry = Registry::new();
        let (caller, device) = ([71; 32], [72; 32]);
        registry
            .register(
                1,
                device,
                addr("198.51.100.8:35500"),
                &[lan("10.0.0.1:35500")],
                None,
                &mut || 17,
            )
            .unwrap();
        let no_relay = registry.connect_private(caller, device, None, String::new());
        assert!(no_relay.to_host.is_none());
        assert!(matches!(
            no_relay.to_controller,
            SignalMsg::RelayPeer { relay: None, .. }
        ));
        let intro = registry.connect_private(caller, device, Some(grant(0)), "free".to_owned());
        assert_eq!(
            intro.to_controller,
            SignalMsg::RelayPeer {
                device,
                relay: Some(grant(0)),
                note: "free".to_owned()
            }
        );
        assert_eq!(
            intro.to_host,
            Some((
                1,
                SignalMsg::RelayIncoming {
                    peer: caller,
                    relay: grant(1)
                }
            ))
        );
    }

    #[test]
    fn paired_relay_grants_fail_closed() {
        let mut control = grant(0);
        control.ticket[..8].copy_from_slice(crate::relay::TICKET_MAGIC);
        control.ticket[8..24].copy_from_slice(&control.session);
        let session = [13; 16];
        let mut ticket = [0; TICKET_LEN];
        ticket[..8].copy_from_slice(crate::relay::TICKET_MAGIC);
        ticket[8..24].copy_from_slice(&session);
        control.media = Some(MediaTicket { session, ticket });
        let host = RelayGrant { side: 1, ..control };
        let media = host.media_grant().unwrap();
        assert_eq!(media.session, session);
        assert_eq!(media.ticket, ticket);
        assert_eq!(media.side, 1);
        assert_eq!(media.addr, host.addr);
        assert!(media.media.is_none());
        let id = [42; 32];
        let punch = PunchInfo {
            nonce: [2; 16],
            me: Nat::Easy,
            peer: Nat::Hard,
        };
        for msg in [
            SignalMsg::RelayConnect {
                target: RelayTarget::Code(CODE_MIN),
                account: "会员".into(),
            },
            SignalMsg::RelayConnect {
                target: RelayTarget::Device(id),
                account: String::new(),
            },
            SignalMsg::RelayPeer {
                device: id,
                relay: Some(control),
                note: "会员".into(),
            },
            SignalMsg::RelayIncoming {
                peer: id,
                relay: host,
            },
            SignalMsg::Peer {
                device: id,
                addr: addr("10.1.1.1:1"),
                locals: vec![],
                you: addr("10.1.1.2:1"),
                punch,
                relay: Some(control),
                note: "会员".into(),
            },
            SignalMsg::Incoming {
                peer: id,
                addr: addr("10.1.1.2:1"),
                locals: vec![],
                punch,
                relay: Some(host),
            },
        ] {
            assert_eq!(SignalMsg::decode(&msg.encode()).unwrap(), msg);
        }
        let incoming = SignalMsg::RelayIncoming {
            peer: id,
            relay: host,
        };
        let mut unexpected = incoming.encode();
        unexpected.push(0);
        assert!(SignalMsg::decode(&unexpected).is_err());
        let mut unsupported = incoming.encode();
        unsupported[33] = 1;
        assert!(SignalMsg::decode(&unsupported).is_err());
        // 还原真正的旧式单票消息，不携带上面的媒体票据。
        let mut legacy = SignalMsg::RelayIncoming {
            peer: id,
            relay: RelayGrant {
                media: None,
                ..host
            },
        }
        .encode();
        assert_eq!(legacy[33], 2);
        legacy[33] = 1;
        assert_eq!(SignalMsg::decode(&legacy), Err(Error::LegacyRelayGrant));
        legacy.pop();
        assert!(matches!(
            SignalMsg::decode(&legacy),
            Err(Error::Truncated { .. })
        ));
        let mut data = incoming.encode();
        data.pop();
        assert!(SignalMsg::decode(&data).is_err());
        let bad = SignalMsg::RelayIncoming {
            peer: id,
            relay: control,
        };
        assert!(SignalMsg::decode(&bad.encode()).is_err());
        let duplicate = RelayGrant { session, ..host };
        assert!(duplicate.media_grant().is_none());
        let bad = SignalMsg::RelayIncoming {
            peer: id,
            relay: duplicate,
        };
        assert!(SignalMsg::decode(&bad.encode()).is_err());
        let mut mismatched = ticket;
        mismatched[9] ^= 8;
        control.media = Some(MediaTicket {
            session,
            ticket: mismatched,
        });
        let bad = SignalMsg::RelayPeer {
            device: id,
            relay: Some(control),
            note: String::new(),
        };
        assert!(SignalMsg::decode(&bad.encode()).is_err());
        assert!(SignalMsg::decode(&[15, 2]).is_err());
    }

    #[test]
    fn messages_roundtrip() {
        let all = [
            SignalMsg::Register { locals: vec![] },
            SignalMsg::Register {
                locals: vec![lan("192.168.1.5:4433"), lan("[fd00::5]:4433")],
            },
            SignalMsg::Registered {
                observed: addr("203.0.113.9:40000"),
                code: 123_456_789,
                probe: Some(addr("203.0.113.1:3478")),
            },
            SignalMsg::Registered {
                observed: addr("203.0.113.9:40000"),
                code: 123_456_789,
                probe: None,
            },
            SignalMsg::Probe {
                relay: addr("203.0.113.1:3478"),
            },
            SignalMsg::Check,
            SignalMsg::Nodes,
            SignalMsg::NodeList {
                nodes: vec![(addr("203.0.113.1:4433"), [1; 32], true)],
                features: FEATURE_WATCH,
            },
            SignalMsg::Checked {
                observed: addr("203.0.113.9:4000"),
                probe: Some(addr("203.0.113.1:3478")),
                seen: None,
            },
            SignalMsg::Watch { ids: vec![] },
            SignalMsg::Watch {
                ids: vec![[1; 32], [2; 32]],
            },
            SignalMsg::Presence {
                items: vec![([1; 32], true), ([2; 32], false)],
            },
            SignalMsg::Connect {
                target: [1; 32],
                locals: vec![lan("10.0.0.3:9")],
                account: "pdk1-token".into(),
            },
            SignalMsg::ConnectCode {
                code: 987_654_321,
                locals: vec![],
                account: String::new(),
            },
            SignalMsg::Peer {
                device: [3; 32],
                addr: addr("[2001:db8::2]:1"),
                locals: vec![lan("10.0.0.2:1")],
                you: addr("[2001:db8::3]:2"),
                punch: PunchInfo {
                    nonce: [6; 16],
                    me: Nat::Easy,
                    peer: Nat::Hard,
                },
                relay: Some(grant(0)),
                note: "免费通道".into(),
            },
            SignalMsg::Peer {
                device: [4; 32],
                addr: addr("1.2.3.4:5"),
                locals: vec![],
                you: addr("1.2.3.4:6"),
                punch: PunchInfo {
                    nonce: [6; 16],
                    me: Nat::Easy,
                    peer: Nat::Hard,
                },
                relay: None,
                note: "免费通道".into(),
            },
            SignalMsg::Incoming {
                peer: [2; 32],
                addr: addr("1.2.3.4:5"),
                locals: vec![lan("10.0.0.4:1")],
                punch: PunchInfo {
                    nonce: [6; 16],
                    me: Nat::Easy,
                    peer: Nat::Hard,
                },
                relay: Some(grant(1)),
            },
            SignalMsg::NotFound,
        ];
        let mut names = Vec::new();
        for msg in all {
            assert_eq!(SignalMsg::decode(&msg.encode()).unwrap(), msg);
            names.push(msg.name());
        }
        assert_eq!(
            names,
            [
                "Register",
                "Register",
                "Registered",
                "Registered",
                "Probe",
                "Check",
                "Nodes",
                "NodeList",
                "Checked",
                "Watch",
                "Watch",
                "Presence",
                "Connect",
                "ConnectCode",
                "Peer",
                "Peer",
                "Incoming",
                "NotFound"
            ]
        );
    }

    #[test]
    fn text_fields_are_bounded_and_utf8() {
        let long = "中".repeat(200);
        let msg = SignalMsg::ConnectCode {
            code: 1,
            locals: vec![],
            account: long,
        };
        let SignalMsg::ConnectCode { account, .. } = SignalMsg::decode(&msg.encode()).unwrap()
        else {
            panic!("应为 ConnectCode")
        };
        assert_eq!(account.chars().count(), MAX_TEXT / 3, "截断时不切开字符");
        // 长度超过上限、内容不是 UTF-8 都拒绝
        let mut too_long = vec![7u8, 0, 0, 0, 1, 0];
        too_long.extend_from_slice(&(u16::try_from(MAX_TEXT).unwrap() + 1).to_be_bytes());
        assert_eq!(
            SignalMsg::decode(&too_long),
            Err(Error::Inconsistent("文本太长"))
        );
        assert_eq!(
            SignalMsg::decode(&[7, 0, 0, 0, 1, 0, 0, 1, 0xff]),
            Err(Error::BadUtf8)
        );
        assert_eq!(
            SignalMsg::decode(&[12, u8::try_from(MAX_NODES).unwrap() + 1]),
            Err(Error::Inconsistent("节点太多"))
        );
    }

    #[test]
    fn malformed_messages_are_rejected() {
        assert_eq!(
            SignalMsg::decode(&[1u8, 13]),
            Err(Error::Inconsistent("本机地址太多"))
        );
        assert_eq!(
            SignalMsg::decode(&[1u8, 1, 9, 4, 1, 2, 3, 4, 0, 1]),
            Err(Error::Inconsistent("未知的候选地址种类"))
        );
        // 编码时多出来的地址截掉
        let many = SignalMsg::Register {
            locals: vec![lan("10.0.0.1:1"); 20],
        };
        assert_eq!(
            SignalMsg::decode(&many.encode()),
            Ok(SignalMsg::Register {
                locals: vec![lan("10.0.0.1:1"); MAX_LOCALS]
            })
        );
        assert_eq!(SignalMsg::decode(&[0]), Err(Error::UnknownMessage(0)));
        // 末尾多出来的字节是新版本追加的字段，忽略
        assert_eq!(
            SignalMsg::decode(&[1, 0, 0]),
            Ok(SignalMsg::Register { locals: vec![] })
        );
        assert_eq!(
            SignalMsg::decode(&[2, 9]),
            Err(Error::Inconsistent("未知的地址族"))
        );
        assert!(matches!(
            SignalMsg::decode(&[2, 4, 1, 2]),
            Err(Error::Truncated { .. })
        ));
        assert!(matches!(
            SignalMsg::decode(&[3, 1, 2]),
            Err(Error::Truncated { .. })
        ));
        let mut bad_flag = SignalMsg::Peer {
            device: [4; 32],
            addr: addr("1.2.3.4:5"),
            locals: vec![],
            you: addr("1.2.3.4:6"),
            punch: PunchInfo {
                nonce: [6; 16],
                me: Nat::Easy,
                peer: Nat::Hard,
            },
            relay: None,
            note: String::new(),
        }
        .encode();
        // 最后是说明的长度（2 字节），前面一个字节是中继凭据标志
        let flag = bad_flag.len() - 3;
        bad_flag[flag] = 7;
        assert_eq!(
            SignalMsg::decode(&bad_flag),
            Err(Error::Inconsistent("中继凭据标志不合法"))
        );
        let mut bad_side = SignalMsg::Peer {
            device: [4; 32],
            addr: addr("1.2.3.4:5"),
            locals: vec![],
            you: addr("1.2.3.4:6"),
            punch: PunchInfo {
                nonce: [6; 16],
                me: Nat::Easy,
                peer: Nat::Hard,
            },
            relay: Some(grant(0)),
            note: String::new(),
        }
        .encode();
        // 方向后面是票据（65 字节）和说明的长度（2 字节）
        let side = bad_side.len() - 3 - TICKET_LEN;
        // 普通寻址的备用中继授权也可能来自旧服务器。
        let mut legacy = bad_side.clone();
        assert_eq!(legacy[flag], 2);
        legacy[flag] = 1;
        assert_eq!(SignalMsg::decode(&legacy), Err(Error::LegacyRelayGrant));
        legacy[side] = 2;
        assert_eq!(
            SignalMsg::decode(&legacy),
            Err(Error::Inconsistent("中继方向只能是 0 或 1"))
        );
        bad_side[side] = 2;
        assert_eq!(
            SignalMsg::decode(&bad_side),
            Err(Error::Inconsistent("中继方向只能是 0 或 1"))
        );
        let good = SignalMsg::Incoming {
            peer: [2; 32],
            addr: addr("1.2.3.4:5"),
            locals: vec![lan("10.0.0.4:1")],
            punch: PunchInfo {
                nonce: [6; 16],
                me: Nat::Easy,
                peer: Nat::Hard,
            },
            relay: Some(grant(1)),
        }
        .encode();
        for len in 0..good.len() {
            assert!(SignalMsg::decode(&good[..len]).is_err(), "{len}");
        }
    }

    #[test]
    fn registry_introduces_peers_with_matching_relay_sides() {
        let mut reg = Registry::new();
        let (host, ctrl) = ([1; 32], [2; 32]);
        let mut next = || 5;
        assert_eq!(
            reg.register(
                10,
                host,
                addr("198.51.100.1:5000"),
                &[lan("192.168.0.9:5000"); 20],
                None,
                &mut next
            ),
            Some(Registered {
                reply: SignalMsg::Registered {
                    observed: addr("198.51.100.1:5000"),
                    code: CODE_MIN + 5,
                    probe: None,
                },
                code: CODE_MIN + 5,
                new_code: true,
                came_online: true,
            })
        );
        assert_eq!(reg.online(), 1);

        let relay = Some((addr("203.0.113.1:3478"), [8; 16], [4; TICKET_LEN]));
        let intro = reg.connect(
            &caller(ctrl, addr("192.0.2.7:6000")),
            &host,
            relay,
            [6; 16],
            &|_| None,
        );
        match (&intro.to_controller, &intro.to_host) {
            (
                SignalMsg::Peer {
                    device,
                    addr: host_addr,
                    locals,
                    you,
                    punch,
                    relay: Some(c),
                    ..
                },
                Some((
                    10,
                    SignalMsg::Incoming {
                        peer,
                        addr: ctrl_addr,
                        relay: Some(h),
                        ..
                    },
                )),
            ) => {
                assert_eq!(*device, host);
                assert_eq!(punch.plan(), PunchPlan::Plain, "不知道 NAT 类型时普通打洞");
                assert_eq!(locals.len(), MAX_LOCALS, "多报的地址截掉");
                assert_eq!(*you, addr("192.0.2.7:6000"));
                assert_eq!(*host_addr, addr("198.51.100.1:5000"));
                assert_eq!(*ctrl_addr, addr("192.0.2.7:6000"));
                assert_eq!(*peer, ctrl);
                assert_eq!((c.session, h.session), ([8; 16], [8; 16]));
                assert_eq!((c.side, h.side), (0, 1), "两端拿到同一条通道的两个方向");
            }
            other => panic!("{other:?}"),
        }
        // 没有中继可用
        let intro = reg.connect(
            &caller(ctrl, addr("192.0.2.7:6000")),
            &host,
            None,
            [6; 16],
            &|_| None,
        );
        assert!(matches!(
            intro.to_controller,
            SignalMsg::Peer { relay: None, .. }
        ));

        // 目标不在线
        let intro = reg.connect(
            &caller(ctrl, addr("192.0.2.7:6000")),
            &[9; 32],
            relay,
            [6; 16],
            &|_| None,
        );
        assert_eq!(
            intro,
            Introduction {
                to_controller: SignalMsg::NotFound,
                to_host: None
            }
        );

        // 重新登记：以新连接为准；旧连接断开不影响
        let again = reg
            .register(11, host, addr("198.51.100.1:5001"), &[], None, &mut next)
            .unwrap();
        assert_eq!(
            (again.code, again.new_code),
            (CODE_MIN + 5, false),
            "设备码不变"
        );
        reg.disconnect(10);
        assert_eq!(reg.online(), 1);
        reg.disconnect(11);
        assert_eq!(reg.online(), 0);
    }

    #[test]
    fn node_list_without_features_is_an_old_server() {
        // 老服务器的 NodeList 到节点为止，没有 features 字节：读出来是 0。
        let old = SignalMsg::NodeList {
            nodes: vec![(addr("203.0.113.1:4433"), [1; 32], true)],
            features: 0,
        };
        let mut bytes = old.encode();
        assert_eq!(bytes.pop(), Some(0), "新版本在末尾追加 features");
        assert_eq!(SignalMsg::decode(&bytes).unwrap(), old);
        // 声明了订阅功能的服务器
        bytes.push(FEATURE_WATCH);
        assert!(matches!(
            SignalMsg::decode(&bytes).unwrap(),
            SignalMsg::NodeList {
                features: FEATURE_WATCH,
                ..
            }
        ));
    }

    #[test]
    fn watch_is_capped_on_both_ends() {
        // 编码时多的截掉，解码时超过上限的整条拒绝
        let many: Vec<DeviceId> = (0..=MAX_WATCH)
            .map(|i| [u8::try_from(i % 256).unwrap(); 32])
            .collect();
        let bytes = SignalMsg::Watch { ids: many.clone() }.encode();
        let SignalMsg::Watch { ids } = SignalMsg::decode(&bytes).unwrap() else {
            panic!("不是 Watch")
        };
        assert_eq!(ids.len(), MAX_WATCH);
        let items: Vec<(DeviceId, bool)> = many.iter().map(|id| (*id, true)).collect();
        let bytes = SignalMsg::Presence { items }.encode();
        let SignalMsg::Presence { items } = SignalMsg::decode(&bytes).unwrap() else {
            panic!("不是 Presence")
        };
        assert_eq!(items.len(), MAX_WATCH);
        for tag in [13u8, 14] {
            let mut raw = vec![tag];
            raw.extend_from_slice(&u16::try_from(MAX_WATCH + 1).unwrap().to_be_bytes());
            raw.resize(3 + (MAX_WATCH + 1) * 33, 0);
            assert!(SignalMsg::decode(&raw).is_err(), "{tag}");
        }
        // 截断的消息
        assert!(SignalMsg::decode(&[13, 0, 1, 7]).is_err());
        assert!(SignalMsg::decode(&[14, 0, 1, 7]).is_err());
    }

    #[test]
    fn registry_pushes_only_to_the_watchers_of_a_device() {
        let mut reg = Registry::new();
        let mut next = || 5u32;
        let (a, b, c) = ([1; 32], [2; 32], [3; 32]);
        // 订阅时设备还不在线：现状是离线
        assert_eq!(reg.watch(100, &[a, b]), vec![(a, false), (b, false)]);
        assert_eq!(
            reg.watch(101, &[b, c, c]),
            vec![(b, false), (c, false)],
            "重复的只算一个"
        );
        assert_eq!(reg.watching(), 2);

        let up = reg
            .register(1, a, addr("1.1.1.1:1"), &[], None, &mut next)
            .unwrap();
        assert!(up.came_online);
        assert_eq!(reg.watchers_of(&a).collect::<Vec<_>>(), vec![100]);
        assert_eq!(reg.watchers_of(&b).collect::<Vec<_>>(), vec![100, 101]);
        assert_eq!(reg.watchers_of(&[9; 32]).count(), 0);

        // 换连接重新登记：状态没变，不算上线
        let again = reg
            .register(2, a, addr("1.1.1.1:2"), &[], None, &mut next)
            .unwrap();
        assert!(!again.came_online);
        assert!(reg.disconnect(1).is_empty(), "旧连接断开不影响新的登记");
        assert!(reg.is_online(&a));

        // 现在订阅，马上能看到在线
        assert_eq!(reg.watch(102, &[a]), vec![(a, true)]);
        assert_eq!(reg.disconnect(2), vec![a]);
        assert!(!reg.is_online(&a));

        // 整个替换：100 不再关注 b
        assert_eq!(reg.watch(100, &[a]), vec![(a, false)]);
        assert_eq!(reg.watchers_of(&b).collect::<Vec<_>>(), vec![101]);
        // 订阅的连接断开：订阅清掉，反向索引也清掉
        assert!(reg.disconnect(101).is_empty());
        assert_eq!(reg.watchers_of(&b).count(), 0);
        assert_eq!(reg.watchers_of(&c).count(), 0);
        reg.unwatch(100);
        reg.unwatch(102);
        assert_eq!(reg.watching(), 0);
        // 空集合等于取消订阅
        assert!(reg.watch(103, &[]).is_empty());
        assert_eq!(reg.watching(), 0);
    }

    #[test]
    fn registry_ignores_ids_beyond_the_cap() {
        let mut reg = Registry::new();
        let ids: Vec<DeviceId> = (0..300u16)
            .map(|i| {
                let mut id = [0u8; 32];
                id[..2].copy_from_slice(&i.to_be_bytes());
                id
            })
            .collect();
        assert_eq!(reg.watch(1, &ids).len(), MAX_WATCH);
    }

    #[test]
    fn codes_are_unique_and_survive_a_restart() {
        let mut reg = Registry::new();
        // 随机数先给一个会冲突的值，再给新值
        let mut seq = [7u32, 7, 7, 9].into_iter();
        let mut next = || seq.next().unwrap_or(0);
        let a = reg
            .register(1, [1; 32], addr("1.1.1.1:1"), &[], None, &mut next)
            .unwrap();
        let b = reg
            .register(2, [2; 32], addr("1.1.1.1:2"), &[], None, &mut next)
            .unwrap();
        assert_eq!((a.code, b.code), (CODE_MIN + 7, CODE_MIN + 9));
        assert_eq!(reg.device_of(b.code), Some([2; 32]));
        assert_eq!(reg.device_of(CODE_MIN), None);
        // 码簿装不下（随机数一直冲突）时拒绝登记
        let mut stuck = || 7;
        assert_eq!(
            reg.register(3, [3; 32], addr("1.1.1.1:3"), &[], None, &mut stuck),
            None
        );

        let text = reg.codes_text();
        let mut restarted = Registry::new();
        let junk = format!(
            "{text}\nnot a line\n1 {}\n{} zz\n{text}",
            "00".repeat(32),
            CODE_MIN + 1
        );
        assert_eq!(restarted.load_codes(&junk), 5, "坏行、越界、重复的都跳过");
        assert_eq!(restarted.known(), 2);
        assert_eq!(restarted.online(), 0);
        let again = restarted
            .register(5, [1; 32], addr("2.2.2.2:2"), &[], None, &mut stuck)
            .unwrap();
        assert_eq!((again.code, again.new_code), (CODE_MIN + 7, false));
        assert_eq!(
            restarted.load_codes(&format!("{} {} extra", CODE_MIN + 2, "ab".repeat(32))),
            1
        );
        assert_eq!(parse_id("é".repeat(32).as_str()), None);
    }

    #[test]
    fn codes_are_shown_and_typed_like_phone_numbers() {
        assert_eq!(format_code(123_045_009), "123 045 009");
        assert_eq!(parse_code(" 123 045-009 "), Some(123_045_009));
        assert_eq!(parse_code("12345678"), None);
        assert_eq!(parse_code("1234567890"), None);
        assert_eq!(parse_code("12345678x"), None);
        assert_eq!(parse_code("012345678"), None, "首位不能是 0");
    }

    #[test]
    fn nat_classes_pick_matching_plans() {
        let a = addr("203.0.113.9:4000");
        assert_eq!(Nat::classify(a, None), Nat::Unknown);
        assert_eq!(Nat::classify(a, Some(a)), Nat::Easy);
        assert_eq!(Nat::classify(a, Some(addr("203.0.113.9:4001"))), Nat::Hard);
        let plan = |me, peer| {
            PunchInfo {
                nonce: [0; 16],
                me,
                peer,
            }
            .plan()
        };
        assert_eq!(plan(Nat::Hard, Nat::Hard), PunchPlan::Skip);
        assert_eq!(plan(Nat::Hard, Nat::Easy), PunchPlan::Sockets);
        assert_eq!(plan(Nat::Hard, Nat::Unknown), PunchPlan::Sockets);
        assert_eq!(plan(Nat::Easy, Nat::Hard), PunchPlan::Spray);
        assert_eq!(plan(Nat::Unknown, Nat::Hard), PunchPlan::Spray);
        assert_eq!(plan(Nat::Easy, Nat::Unknown), PunchPlan::Plain);
        assert_eq!(
            Nat::from_code(3),
            Err(Error::Inconsistent("未知的 NAT 类型"))
        );

        // 服务器按探测结果给两端算出对应的方法：难的一端开很多端口，容易的一端撒包
        let mut reg = Registry::new();
        let (host, ctrl) = ([1; 32], [2; 32]);
        let host_seen = addr("198.51.100.1:5000");
        let mut next = || 1;
        reg.register(1, host, host_seen, &[], None, &mut next)
            .unwrap();
        let probes = move |d: &DeviceId| match d {
            [1, ..] => Some(host_seen),
            _ => Some(addr("192.0.2.7:6001")),
        };
        let intro = reg.connect(
            &caller(ctrl, addr("192.0.2.7:6000")),
            &host,
            None,
            [9; 16],
            &probes,
        );
        let ctrl_plan = intro.to_controller.punch().map(PunchInfo::plan);
        let host_punch = intro.to_host.as_ref().and_then(|(_, m)| m.punch());
        assert_eq!(ctrl_plan, Some(PunchPlan::Sockets));
        assert_eq!(host_punch.map(PunchInfo::plan), Some(PunchPlan::Spray));
        assert_eq!(host_punch.map(|p| p.nonce), Some([9; 16]));
        assert_eq!(SignalMsg::NotFound.punch(), None);
    }

    #[test]
    fn register_check_judges_the_host_port_only() {
        let reg = addr("198.51.100.1:5000");
        // 什么都没收到：不知道
        let check = RegisterCheck::new(reg);
        assert_eq!(check.verdict(), Nat::Unknown);
        assert!(!check.settled());
        // 和登记地址相同：容易打洞，马上能下结论
        let mut check = RegisterCheck::new(reg);
        check.note(reg);
        assert!(check.settled());
        assert_eq!(check.verdict(), Nat::Easy);
        // 只有别的端口：难打洞，但还不能下结论（相同的包可能还在路上）
        let mut check = RegisterCheck::new(reg);
        check.note(addr("198.51.100.1:5999"));
        assert!(!check.settled());
        assert_eq!(check.verdict(), Nat::Hard);
        assert_eq!(check.other(), Some(addr("198.51.100.1:5999")));
        // 先到的是同一设备控制端端口的包，后到的是登记端口的：仍是容易打洞
        check.note(reg);
        assert!(check.settled());
        assert_eq!(check.verdict(), Nat::Easy);
        // 地址族不同的比不了，不算难打洞
        let mut check = RegisterCheck::new(reg);
        check.note(addr("[2001:db8::9]:5000"));
        assert_eq!(check.verdict(), Nat::Unknown);
        let mut check = RegisterCheck::new(addr("[2001:db8::9]:5000"));
        check.note(addr("198.51.100.1:5000"));
        assert_eq!(check.verdict(), Nat::Unknown);
    }

    /// 12-06 用户实测的回归：Mac 先去控制别的设备（控制端端口的探测包覆盖了 Mac 被控端的那条），
    /// 再被手机连。被控端要用登记时判出的类型，不能被控制端端口的探测结果带偏。
    #[test]
    fn host_nat_judged_at_registration_survives_its_controller_probes() {
        let mut reg = Registry::new();
        let (host, phone) = ([1; 32], [2; 32]);
        let host_seen = addr("198.51.100.1:5000");
        let mut next = || 1;
        reg.register(7, host, host_seen, &[], None, &mut next)
            .unwrap();
        assert_eq!(reg.nat_of(&host), None);
        assert!(reg.set_nat(&host, 7, Nat::Easy));
        assert_eq!(reg.nat_of(&host), Some(Nat::Easy));
        // 探测表里这台设备的最新记录来自它的控制端端口；手机是运营商 NAT（难打洞）
        let probes = |d: &DeviceId| match d {
            [1, ..] => Some(addr("198.51.100.1:6123")),
            _ => Some(addr("192.0.2.7:7001")),
        };
        let intro = reg.connect(
            &caller(phone, addr("192.0.2.7:7000")),
            &host,
            None,
            [3; 16],
            &probes,
        );
        let ctrl = intro.to_controller.punch();
        assert_eq!(ctrl.map(|p| (p.me, p.peer)), Some((Nat::Hard, Nat::Easy)));
        assert_eq!(ctrl.map(PunchInfo::plan), Some(PunchPlan::Sockets));
        let host_punch = intro.to_host.as_ref().and_then(|(_, m)| m.punch());
        assert_eq!(host_punch.map(PunchInfo::plan), Some(PunchPlan::Spray));

        // 没存结论时（刚登记）才按探测表现比：同样的输入会判成两边都难、不打洞
        reg.register(8, host, host_seen, &[], None, &mut next)
            .unwrap();
        assert_eq!(reg.nat_of(&host), None, "重新登记要重新判");
        let intro = reg.connect(
            &caller(phone, addr("192.0.2.7:7000")),
            &host,
            None,
            [3; 16],
            &probes,
        );
        let plan = intro.to_controller.punch().map(PunchInfo::plan);
        assert_eq!(plan, Some(PunchPlan::Skip));

        // 判的过程中换了登记连接：旧连接的结论不记
        assert!(!reg.set_nat(&host, 7, Nat::Easy));
        assert_eq!(reg.nat_of(&host), None);
        assert!(!reg.set_nat(&[9; 32], 8, Nat::Easy), "不在线的设备不记");
        assert_eq!(reg.nat_of(&[9; 32]), None);
        assert!(reg.set_nat(&host, 8, Nat::Hard));
        assert_eq!(reg.nat_of(&host), Some(Nat::Hard));
    }

    #[test]
    fn probe_packets_carry_nonce_and_port() {
        let fp = [7u8; 32];
        assert_eq!(parse_observe(&observe_packet(&fp)), Some(fp));
        assert_eq!(parse_observe(b"PDOBSV01short"), None);
        assert_eq!(parse_observe(b"other"), None);
        let nonce = [3u8; 16];
        let p = probe_packet(&nonce, 40_123);
        assert_eq!(parse_probe(&p, &nonce), Some(40_123));
        assert_eq!(parse_probe(&p, &[4; 16]), None, "暗号不对");
        assert_eq!(parse_probe(&p[..p.len() - 1], &nonce), None);
        assert_eq!(parse_probe(&p[..10], &nonce), None);
        assert_eq!(parse_probe(b"junk", &nonce), None);
        // 地址标志不合法
        let mut bad = SignalMsg::Registered {
            observed: addr("1.2.3.4:5"),
            code: 1,
            probe: None,
        }
        .encode();
        *bad.last_mut().unwrap() = 9;
        assert_eq!(
            SignalMsg::decode(&bad),
            Err(Error::Inconsistent("地址标志不合法"))
        );
    }
}
