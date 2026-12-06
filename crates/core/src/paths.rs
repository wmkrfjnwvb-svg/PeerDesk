//! 连接路径的探测和选择（不做 IO）。
//!
//! 两端交换所有候选地址（局域网、IPv6、公网、路由器映射的端口、中继），然后同时向对方的每个
//! 候选地址发探测包（ping），对方从同一个端口回 pong。这一步本身就是打洞：两端同时发包，
//! 双方的 NAT 都会为对方的地址开门。pong 带回发送时间，得到每条路径的往返时间，
//! 选最好的一条再建 QUIC 连接，整个过程限定在几秒内。
//!
//! 选路规则：只在直连之间选，几条直连都通时选往返时间最短的。中继也参加探测，但只测往返、不参与选：
//! 中继占服务器带宽，是我们的成本，用不用由用户决定（打不通时问用户，或用户在工具条上主动改用，
//! 见 `docs/design/peerdesk/pages/relay.md`）。中继比直连快 [`RELAY_HINT_US`] 以上时只给建议（[`relay_faster`]）。

use std::net::SocketAddr;

/// 探测包的开头。
pub const PING_MAGIC: &[u8; 8] = b"PDPING01";
/// 探测包长度：开头 8 + 暗号 16 + 类型 1 + 序号 4 + 时间 8。
pub const PING_LEN: usize = 37;
/// 中继比直连快这么多（微秒）以上时，工具条建议改用中继。只是建议，不自动换（用的是用户的中继额度）。
pub const RELAY_HINT_US: u64 = 15_000;
/// 穿过 NAT 的 IPv4 直连（映射端口、打洞、对端反射地址）比 IPv6 直连多算的代价（微秒）。
/// IPv6 没有 NAT：映射不会过期，路由器不会换端口，长时间会话更稳；海外 IPv6 普及，优先用它。
pub const NAT_PENALTY_US: u64 = 10_000;
/// 探测阶段的时间安排（微秒）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// 第一条直连回应之后，再等这么久看有没有更好的。
    pub settle_us: u64,
    /// 一条直连都没回应时，最多等这么久就放弃（交给多端口打洞）。中继回应了也一样等：中继不参与选路，
    /// 它先回应不能让探测提前结束。被控端开始多端口打洞的时间和它一致（`rendezvous` 的
    /// `PLAIN_FALLBACK`、`HARD_HEAD_START`）。
    pub direct_wait_us: u64,
    /// 总时限：有直连回应时，最晚到这时选定。
    pub budget_us: u64,
    /// 穿过 NAT 的 IPv4 直连比 IPv6 多算的代价（微秒），见 [`NAT_PENALTY_US`]；0 表示只比延迟。
    pub nat_penalty_us: u64,
}

impl Limits {
    /// 一般情况：普通打洞一般几十到几百毫秒就通。
    pub const NORMAL: Self = Self {
        settle_us: 300_000,
        direct_wait_us: 1_500_000,
        budget_us: 2_000_000,
        nat_penalty_us: NAT_PENALTY_US,
    };
    /// 有一端是难打洞的 NAT：公网地址基本不会通，只等局域网、IPv6、端口映射这些快路径，
    /// 早点交给多端口打洞（整个连接仍在 5 秒内）。
    pub const HARD: Self = Self {
        settle_us: 200_000,
        direct_wait_us: 1_000_000,
        budget_us: 1_200_000,
        nat_penalty_us: NAT_PENALTY_US,
    };
}

/// 路径的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PathKind {
    /// 同一个局域网。
    Lan,
    /// IPv6 直连（没有 NAT）。
    Ipv6,
    /// 路由器为对方映射出来的端口（UPnP、NAT-PMP、PCP）。
    Mapped,
    /// 对方的公网地址（打洞）。
    Public,
    /// 探测中才发现的对方地址（对方的 NAT 换了端口）。
    PeerReflexive,
    /// 经服务器中继。
    Relay,
}

impl PathKind {
    /// 给用户看的名字。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            PathKind::Lan => "局域网直连",
            PathKind::Ipv6 => "IPv6 直连",
            PathKind::Mapped => "端口映射直连",
            PathKind::Public => "公网直连（打洞）",
            PathKind::PeerReflexive => "公网直连（打洞，对方换了端口）",
            PathKind::Relay => "中继",
        }
    }

    /// 是否是直连。
    #[must_use]
    pub const fn direct(self) -> bool {
        match self {
            PathKind::Relay => false,
            PathKind::Lan
            | PathKind::Ipv6
            | PathKind::Mapped
            | PathKind::Public
            | PathKind::PeerReflexive => true,
        }
    }

    const fn code(self) -> u8 {
        match self {
            PathKind::Lan => 0,
            PathKind::Ipv6 => 1,
            PathKind::Mapped => 2,
            PathKind::Public => 3,
            PathKind::PeerReflexive => 4,
            PathKind::Relay => 5,
        }
    }

    /// 从编码还原。
    #[must_use]
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(PathKind::Lan),
            1 => Some(PathKind::Ipv6),
            2 => Some(PathKind::Mapped),
            3 => Some(PathKind::Public),
            4 => Some(PathKind::PeerReflexive),
            5 => Some(PathKind::Relay),
            _ => None,
        }
    }

    /// 编码（写进信令）。
    #[must_use]
    pub const fn to_code(self) -> u8 {
        self.code()
    }
}

/// 根据地址判断一个本机地址是哪种候选：全局 IPv6 是 IPv6 直连，其余是局域网。
#[must_use]
pub fn local_kind(addr: &SocketAddr) -> PathKind {
    match addr {
        SocketAddr::V6(v6) => {
            let first = v6.ip().segments().first().copied().unwrap_or(0);
            // 2000::/3 是全局单播地址；fc00::/7（ULA）只在局域网里有效。
            if first & 0xe000 == 0x2000 {
                PathKind::Ipv6
            } else {
                PathKind::Lan
            }
        }
        SocketAddr::V4(_) => PathKind::Lan,
    }
}

/// 一个候选地址。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    /// 地址。
    pub addr: SocketAddr,
    /// 种类。
    pub kind: PathKind,
}

/// 探测包。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ping {
    /// 这次连接的暗号。
    pub nonce: [u8; 16],
    /// 是回应（pong）还是探测（ping）。
    pub pong: bool,
    /// 序号。
    pub seq: u32,
    /// 发送 ping 的一端的发送时间（微秒，发送方自己的时钟）；pong 原样带回。
    pub sent_us: u64,
}

impl Ping {
    /// 编码。
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut p = Vec::with_capacity(PING_LEN);
        p.extend_from_slice(PING_MAGIC);
        p.extend_from_slice(&self.nonce);
        p.push(u8::from(self.pong));
        p.extend_from_slice(&self.seq.to_be_bytes());
        p.extend_from_slice(&self.sent_us.to_be_bytes());
        p
    }

    /// 解码；不是探测包时返回 `None`。
    #[must_use]
    pub fn decode(packet: &[u8]) -> Option<Self> {
        let rest = packet.strip_prefix(PING_MAGIC.as_slice())?;
        if rest.len() != PING_LEN - PING_MAGIC.len() {
            return None;
        }
        let (nonce, rest) = rest.split_at_checked(16)?;
        let (kind, rest) = rest.split_first()?;
        let (seq, sent) = rest.split_at_checked(4)?;
        let pong = match kind {
            0 => false,
            1 => true,
            _ => return None,
        };
        Some(Self {
            nonce: <[u8; 16]>::try_from(nonce).ok()?,
            pong,
            seq: u32::from_be_bytes(<[u8; 4]>::try_from(seq).ok()?),
            sent_us: u64::from_be_bytes(<[u8; 8]>::try_from(sent).ok()?),
        })
    }

    /// 对这个 ping 的回应。
    #[must_use]
    pub const fn reply(&self) -> Self {
        Self {
            pong: true,
            ..*self
        }
    }
}

/// 一条测到了往返时间的路径。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Measured {
    /// 候选地址。
    pub candidate: Candidate,
    /// 最小往返时间（微秒）。
    pub rtt_us: u64,
    /// 第一次收到回应的时刻（探测开始后的微秒数）。
    pub first_us: u64,
}

/// 直连的综合代价：往返时间，穿过 NAT 的 IPv4 直连加上 `nat_penalty_us`（见 [`NAT_PENALTY_US`]）；
/// 相同时按种类排（局域网优先，其次 IPv6）。中继不参与选路，没有代价（`None`）。
fn score(m: &Measured, nat_penalty_us: u64) -> Option<(u64, PathKind)> {
    let penalty = match m.candidate.kind {
        PathKind::Lan | PathKind::Ipv6 => 0,
        PathKind::Mapped | PathKind::Public | PathKind::PeerReflexive => nat_penalty_us,
        PathKind::Relay => return None,
    };
    Some((m.rtt_us.saturating_add(penalty), m.candidate.kind))
}

/// 已测到的直连里最好的一条（中继再快也不选它）；穿过 NAT 的 IPv4 直连多算 `nat_penalty_us`。
#[must_use]
pub fn best_direct(measured: &[Measured], nat_penalty_us: u64) -> Option<Measured> {
    measured
        .iter()
        .filter_map(|m| Some((score(m, nat_penalty_us)?, *m)))
        .min_by_key(|(s, _)| *s)
        .map(|(_, m)| m)
}

/// 探测时测到的中继往返（微秒）；中继没回应、或没有中继时为 `None`。
#[must_use]
pub fn relay_rtt_us(measured: &[Measured]) -> Option<u64> {
    measured
        .iter()
        .filter(|m| m.candidate.kind == PathKind::Relay)
        .map(|m| m.rtt_us)
        .min()
}

/// 中继是不是比直连快 [`RELAY_HINT_US`] 以上：是的话工具条建议改用中继（只建议，由用户选）。
#[must_use]
pub const fn relay_faster(direct_us: u64, relay_us: u64) -> bool {
    direct_us.saturating_sub(relay_us) >= RELAY_HINT_US
}

/// 探测进行到 `elapsed_us` 时该怎么办。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// 继续等。
    Wait,
    /// 就用这一条直连。
    Pick(Measured),
    /// 没有直连可用：等到时限也没有直连回应（中继回应了也一样），或者候选里根本没有直连（只走中继）。
    GiveUp,
}

/// 根据已测到的路径决定，只在直连之间选（中继只测往返）：
/// - 有直连回应后再等 `settle_us` 看有没有更好的，最晚到 `budget_us`；
/// - 一条直连都没回应时最多等 `direct_wait_us`，中继先回应也照样等，不提前结束；
/// - 所有候选（含中继）都回应了就不必再等。
#[must_use]
pub fn decide(
    measured: &[Measured],
    candidates: usize,
    elapsed_us: u64,
    limits: Limits,
) -> Decision {
    let all_in = measured.len() >= candidates;
    let first_direct = measured
        .iter()
        .filter(|m| m.candidate.kind.direct())
        .map(|m| m.first_us)
        .min();
    let Some((top, first)) = best_direct(measured, limits.nat_penalty_us).zip(first_direct) else {
        return if all_in || elapsed_us >= limits.direct_wait_us {
            Decision::GiveUp
        } else {
            Decision::Wait
        };
    };
    if all_in
        || elapsed_us >= first.saturating_add(limits.settle_us)
        || elapsed_us >= limits.budget_us
    {
        Decision::Pick(top)
    } else {
        Decision::Wait
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    fn m(kind: PathKind, rtt_ms: u64, first_ms: u64) -> Measured {
        Measured {
            candidate: Candidate {
                addr: addr("1.2.3.4:5"),
                kind,
            },
            rtt_us: rtt_ms * 1000,
            first_us: first_ms * 1000,
        }
    }

    #[test]
    fn ping_roundtrip_and_rejects() {
        let p = Ping {
            nonce: [3; 16],
            pong: false,
            seq: 7,
            sent_us: 123_456_789,
        };
        let bytes = p.encode();
        assert_eq!(bytes.len(), PING_LEN);
        assert_eq!(Ping::decode(&bytes), Some(p));
        assert_eq!(
            Ping::decode(&p.reply().encode()).map(|r| r.pong),
            Some(true)
        );
        assert_eq!(Ping::decode(&bytes[..PING_LEN - 1]), None);
        assert_eq!(Ping::decode(b"other"), None);
        let mut bad = bytes.clone();
        *bad.get_mut(24).unwrap() = 9;
        assert_eq!(Ping::decode(&bad), None, "类型只能是 0 或 1");
    }

    #[test]
    fn kinds_codes_labels() {
        for k in [
            PathKind::Lan,
            PathKind::Ipv6,
            PathKind::Mapped,
            PathKind::Public,
            PathKind::PeerReflexive,
            PathKind::Relay,
        ] {
            assert_eq!(PathKind::from_code(k.to_code()), Some(k));
            assert!(!k.label().is_empty());
            assert_eq!(k.direct(), k != PathKind::Relay);
        }
        assert_eq!(PathKind::from_code(9), None);
        assert_eq!(local_kind(&addr("192.168.1.2:1")), PathKind::Lan);
        assert_eq!(local_kind(&addr("[2408:8000::1]:1")), PathKind::Ipv6);
        assert_eq!(local_kind(&addr("[fd00::1]:1")), PathKind::Lan);
    }

    #[test]
    fn only_direct_paths_are_picked() {
        let best = |m: &[Measured]| best_direct(m, NAT_PENALTY_US);
        assert_eq!(best(&[]), None);
        // 中继再快也不选：中继是成本，用不用由用户决定
        let pick = best(&[m(PathKind::Relay, 30, 0), m(PathKind::Public, 50, 0)]).unwrap();
        assert_eq!(pick.candidate.kind, PathKind::Public);
        let pick = best(&[m(PathKind::Relay, 5, 0), m(PathKind::Public, 90, 0)]).unwrap();
        assert_eq!(
            pick.candidate.kind,
            PathKind::Public,
            "中继快 85 ms 也用直连"
        );
        assert_eq!(
            best(&[m(PathKind::Relay, 5, 0)]),
            None,
            "只有中继：没有可选的"
        );
        let pick = best(&[m(PathKind::Public, 5, 0), m(PathKind::Lan, 5, 0)]).unwrap();
        assert_eq!(pick.candidate.kind, PathKind::Lan, "一样快时局域网优先");
        let pick = best(&[m(PathKind::Public, 20, 0), m(PathKind::Ipv6, 12, 0)]).unwrap();
        assert_eq!(pick.candidate.kind, PathKind::Ipv6);
        // IPv6 优先：比打洞的 IPv4 慢 8 ms 仍用 IPv6，慢 15 ms 才用 IPv4
        let pick = best(&[m(PathKind::Public, 20, 0), m(PathKind::Ipv6, 28, 0)]).unwrap();
        assert_eq!(pick.candidate.kind, PathKind::Ipv6, "IPv6 只慢 8 ms");
        let pick = best(&[m(PathKind::Mapped, 20, 0), m(PathKind::Ipv6, 35, 0)]).unwrap();
        assert_eq!(pick.candidate.kind, PathKind::Mapped, "IPv6 慢 15 ms");
        let pick = best(&[m(PathKind::Lan, 5, 0), m(PathKind::Ipv6, 5, 0)]).unwrap();
        assert_eq!(pick.candidate.kind, PathKind::Lan, "局域网仍然最优先");
        // 不偏向 IPv6 时只比延迟
        let pick = best_direct(&[m(PathKind::Public, 20, 0), m(PathKind::Ipv6, 28, 0)], 0).unwrap();
        assert_eq!(pick.candidate.kind, PathKind::Public);
    }

    #[test]
    fn relay_rtt_and_hint() {
        assert_eq!(relay_rtt_us(&[m(PathKind::Public, 50, 0)]), None);
        assert_eq!(
            relay_rtt_us(&[m(PathKind::Public, 50, 0), m(PathKind::Relay, 22, 0)]),
            Some(22_000)
        );
        // 中继快 15 ms 以上才建议
        assert!(relay_faster(58_000, 22_000));
        assert!(relay_faster(37_000, 22_000));
        assert!(!relay_faster(36_999, 22_000));
        assert!(!relay_faster(10_000, 22_000), "中继更慢");
    }

    #[test]
    fn decisions_over_time() {
        let n = Limits::NORMAL;
        // 什么都没有：等到直连的时限再放弃
        assert_eq!(decide(&[], 3, 100_000, n), Decision::Wait);
        assert_eq!(decide(&[], 3, n.direct_wait_us, n), Decision::GiveUp);
        assert_eq!(
            decide(&[], 3, Limits::HARD.direct_wait_us, Limits::HARD),
            Decision::GiveUp
        );
        // 第一条直连在 40 ms 到：再等 300 ms
        let one = [m(PathKind::Public, 40, 40)];
        assert_eq!(decide(&one, 3, 200_000, n), Decision::Wait);
        assert!(matches!(decide(&one, 3, 340_000, n), Decision::Pick(_)));
        // 所有候选都回应了：不用等
        assert!(matches!(decide(&one, 1, 50_000, n), Decision::Pick(_)));
        // 时限到了，有什么直连用什么
        let late = [m(PathKind::Public, 40, 1_900)];
        assert!(matches!(
            decide(&late, 3, n.budget_us, n),
            Decision::Pick(_)
        ));
    }

    /// 中继先回应不能让探测提前结束：和没有中继时一样等直连；直连在时限内回应了就用直连，
    /// 中继再快也不选。
    #[test]
    fn a_relay_answering_first_does_not_end_the_wait() {
        let n = Limits::NORMAL;
        let relay = m(PathKind::Relay, 5, 5);
        // 只有中继回应：等到直连的时限，和什么都没回应时一样，然后放弃（不选中继）
        for at in [10_000, 500_000, n.direct_wait_us - 1] {
            assert_eq!(decide(&[relay], 3, at, n), Decision::Wait, "{at}");
            assert_eq!(decide(&[], 3, at, n), Decision::Wait, "{at}");
        }
        assert_eq!(decide(&[relay], 3, n.direct_wait_us, n), Decision::GiveUp);
        assert_eq!(
            decide(&[relay], 3, Limits::HARD.direct_wait_us, Limits::HARD),
            Decision::GiveUp
        );
        // 直连在 1.4 秒才回应，比中继慢 85 ms：照样用直连
        let both = [relay, m(PathKind::Public, 90, 1_400)];
        assert_eq!(decide(&both, 3, 1_600_000, n), Decision::Wait);
        assert_eq!(decide(&both, 3, 1_700_000, n), Decision::Pick(both[1]));
        // 所有候选都回应了：马上选，选的仍是直连
        assert_eq!(decide(&both, 2, 1_400_000, n), Decision::Pick(both[1]));
        // 只走中继（候选里没有直连）：中继回应了就结束，没有直连可选
        assert_eq!(decide(&[relay], 1, 10_000, n), Decision::GiveUp);
    }
}
