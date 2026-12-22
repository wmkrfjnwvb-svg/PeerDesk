//! 并行探测所有候选路径，测出往返时间，在直连之间选最好的一条（核心逻辑在 `peerdesk_core::paths`）。
//! 中继也参加探测，只测往返（打不通时问用户、工具条的建议要用），不参与选路。
//!
//! 两端同时进行：每 [`PING_EVERY`] 向对方的每个候选地址发一个 ping；对方的端口自动回 pong
//! （见 [`crate::sidechannel`]）。控制端根据 pong 算往返时间并选路；被控端只负责发 ping
//! （让自己的 NAT 为控制端开门）。从对方没报告过的地址来的 ping/pong 说明对方的 NAT 换了端口，
//! 也当作一个候选（“对方换了端口”）加进去。

use std::future::Future;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use peerdesk_core::paths::{
    decide, relay_rtt_us, Candidate, Decision, Limits, Measured, PathKind, Ping,
};

use tokio::sync::oneshot;

use crate::node::Subscription;
use crate::sidechannel::canonical;
use crate::{Fingerprint, Node};

/// 每隔多久向每个候选地址发一个 ping。
pub const PING_EVERY: Duration = Duration::from_millis(50);

/// 一次探测的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Race {
    /// 普通探测选中的直连。未通或并行直连先成功时为空，中继不参与选。
    pub picked: Option<Measured>,
    /// 测到的所有路径（写日志、给用户看）。
    pub measured: Vec<Measured>,
    /// 探测的所有候选（包括探测中发现的）。
    pub candidates: Vec<Candidate>,
    /// 用时。
    pub elapsed: Duration,
}

impl Race {
    /// 探测时测到的中继往返（微秒）；中继没回应或没有中继时为 `None`。
    #[must_use]
    pub fn relay_rtt_us(&self) -> Option<u64> {
        relay_rtt_us(&self.measured)
    }
}

/// 探测进行中的状态（不做 IO，便于测试）。
#[derive(Debug, Clone, Default)]
struct Board {
    candidates: Vec<Candidate>,
    measured: Vec<Measured>,
    /// 是否接受探测中发现的新地址（只走中继时不接受）。
    reflexive: bool,
}

impl Board {
    fn new(candidates: Vec<Candidate>, reflexive: bool) -> Self {
        let mut board = Self {
            reflexive,
            ..Self::default()
        };
        for c in candidates {
            board.add(c);
        }
        board
    }

    /// 加一个候选（同一地址不重复）；返回它的种类。
    fn add(&mut self, c: Candidate) -> PathKind {
        let addr = canonical(c.addr);
        if let Some(known) = self.candidates.iter().find(|k| k.addr == addr) {
            return known.kind;
        }
        self.candidates.push(Candidate { addr, kind: c.kind });
        c.kind
    }

    /// 探测中发现的新地址；不接受时返回 `None`。
    fn discovered(&mut self, from: SocketAddr) -> Option<PathKind> {
        let from = canonical(from);
        let known = self
            .candidates
            .iter()
            .find(|k| k.addr == from)
            .map(|k| k.kind);
        if known.is_some() || !self.reflexive {
            return known;
        }
        Some(self.add(Candidate {
            addr: from,
            kind: PathKind::PeerReflexive,
        }))
    }

    /// 首次从未知地址收到合法 ping 时，只向这个新候选补测一次往返。
    /// 已有地址（包括映射到 IPv4 的 IPv6 地址）和仅中继模式不补发。
    fn new_peer(&mut self, from: SocketAddr) -> Option<Candidate> {
        let next = self.candidates.len();
        self.discovered(from)?;
        self.candidates.get(next).copied()
    }

    /// 收到 `from` 来的 pong，往返时间 `rtt_us`，在探测开始后 `at_us`。
    fn pong(&mut self, from: SocketAddr, rtt_us: u64, at_us: u64) {
        let Some(kind) = self.discovered(from) else {
            return;
        };
        let from = canonical(from);
        if let Some(m) = self.measured.iter_mut().find(|m| m.candidate.addr == from) {
            m.rtt_us = m.rtt_us.min(rtt_us);
            return;
        }
        self.measured.push(Measured {
            candidate: Candidate { addr: from, kind },
            rtt_us,
            first_us: at_us,
        });
    }
}

/// 只在本次测往返的中继通道上协商。旧版从 0 递增，每 50 ms 一个序号，
/// 另有首次直连探测 u32::MAX，不会进入这两个区间。pong 原样回显，不能证明对端支持。
const OFFER: u32 = 0x5044_0100;
const READY: u32 = 0x5044_0200;
const OVERLAP_AFTER: Duration = Duration::from_millis(500);

fn confirmed(heard: &crate::sidechannel::Heard, relay: Option<SocketAddr>, prefix: u32) -> bool {
    !heard.ping.pong && Some(heard.from) == relay && heard.ping.seq & !0xff == prefix
}

/// 向所有候选发一轮 ping。
pub(crate) fn ping_all(node: &Node, nonce: [u8; 16], seq: u32, candidates: &[Candidate]) {
    ping_round(node, nonce, seq, candidates, None);
}

fn ping_round(
    node: &Node,
    nonce: [u8; 16],
    seq: u32,
    candidates: &[Candidate],
    offer: Option<(SocketAddr, u32)>,
) {
    let ping = Ping {
        nonce,
        pong: false,
        seq,
        sent_us: node.now_us(),
    };
    let plain = ping.encode();
    for c in candidates {
        if let Some((_, prefix)) = offer.filter(|(relay, _)| *relay == c.addr) {
            node.send_raw(
                c.addr,
                &Ping {
                    seq: prefix | (seq & 0xff),
                    ..ping
                }
                .encode(),
            );
        } else {
            node.send_raw(c.addr, &plain);
        }
    }
}

/// 控制端：并行探测 `candidates`，按 `limits` 选路。`reflexive` 为假时（只走中继）
/// 不接受探测中才发现的对方地址。
pub async fn race(
    node: &Node,
    sub: &mut Subscription,
    nonce: [u8; 16],
    candidates: Vec<Candidate>,
    limits: Limits,
    reflexive: bool,
) -> Race {
    race_with(
        node,
        sub,
        nonce,
        candidates,
        limits,
        reflexive,
        (None, std::future::pending::<(Instant, Result<(), ()>)>()),
    )
    .await
    .0
}

/// 有对方主动确认才并行轮询备用直连。普通路径有回应后照旧等齐、评分，
/// 没回应的也保留完整时限。到时仍未结束的备用尝试由调用方继续，不重开。
pub(crate) async fn race_with<T, E, F>(
    node: &Node,
    sub: &mut Subscription,
    nonce: [u8; 16],
    candidates: Vec<Candidate>,
    limits: Limits,
    reflexive: bool,
    (relay, fallback): (Option<SocketAddr>, F),
) -> (Race, Option<F::Output>)
where
    F: Future<Output = (Instant, Result<T, E>)>,
{
    tokio::pin!(fallback);
    let mut failed = None;
    let mut ready = false;
    let started = Instant::now();
    let since = |at: Instant| {
        u64::try_from(at.saturating_duration_since(started).as_micros()).unwrap_or(u64::MAX)
    };
    let mut board = Board::new(candidates, reflexive);
    let mut tick = tokio::time::interval(PING_EVERY);
    let mut seq = 0u32;
    loop {
        let decision = decide(
            &board.measured,
            board.candidates.len(),
            since(Instant::now()),
            limits,
        );
        match decision {
            Decision::Wait => {}
            Decision::Pick(m) => return (finish(board, Some(m), started), None),
            Decision::GiveUp => return (finish(board, None, started), failed),
        }
        // READY 是对方主动发来的 ping；还须收到本端发出的 ping 的回声，
        // 确认协调通道双向可用。只收到单向通知时仍执行原来的等待。
        let overlap = ready
            && relay_rtt_us(&board.measured).is_some()
            && started.elapsed() >= OVERLAP_AFTER
            && !board.measured.iter().any(|m| m.candidate.kind.direct());
        tokio::select! {
            result = &mut fallback, if overlap && failed.is_none() => {
                // 失败只结算一次，迟到的局域网或 IPv6 回应仍能赢。
                if result.1.is_ok() {
                    return (finish(board, None, started), Some(result));
                }
                failed = Some(result);
            }
            _ = tick.tick() => {
                ping_round(node, nonce, seq, &board.candidates, relay.map(|addr| (addr, OFFER)));
                seq = seq.wrapping_add(1);
            }
            heard = sub.recv() => {
                let Some(heard) = heard else { return (finish(board, None, started), failed) };
                ready |= confirmed(&heard, relay, READY);
                if heard.ping.pong {
                    let rtt = node.at_us(heard.at).saturating_sub(heard.ping.sent_us);
                    board.pong(heard.from, rtt, since(heard.at));
                } else if let Some(new) = board.new_peer(heard.from) {
                    ping_all(node, nonce, seq, &[new]);
                    seq = seq.wrapping_add(1);
                }
            }
        }
    }
}

fn finish(board: Board, picked: Option<Measured>, started: Instant) -> Race {
    Race {
        picked,
        measured: board.measured,
        candidates: board.candidates,
        elapsed: started.elapsed(),
    }
}

/// 被控端发第一个 ping 之前等多久：让控制端先向这边发包，它那边的路由器先为这边开好门。
/// 有些路由器不丢外网主动发来的包，而是记一笔；被控端的 ping 抢先到达时，路由器会给控制端
/// 换一个公网端口，这边就再也找不到它了（NAT 仿真里一侧这样的路由器 3 次有 1 次失败）。
pub const HOST_PING_DELAY: Duration = Duration::from_millis(150);

/// 被控端：等 [`HOST_PING_DELAY`]，然后在 `within` 内不停向控制端的候选地址发 ping
/// （让本端 NAT 开门），对方从新地址发来的 ping 也加进去。已经接受了 `peer` 的连接就提前停。
pub async fn keep_pinging(
    node: &Node,
    sub: Subscription,
    nonce: [u8; 16],
    candidates: Vec<Candidate>,
    peer: Fingerprint,
    within: Duration,
) {
    keep_pinging_with(node, sub, nonce, candidates, peer, within, None).await;
}

pub(crate) async fn keep_pinging_with(
    node: &Node,
    mut sub: Subscription,
    nonce: [u8; 16],
    candidates: Vec<Candidate>,
    peer: Fingerprint,
    within: Duration,
    mut early: Option<(SocketAddr, oneshot::Sender<()>)>,
) {
    let started = Instant::now();
    let mut ready = None;
    tokio::time::sleep(HOST_PING_DELAY).await;
    let mut board = Board::new(candidates, true);
    let deadline = tokio::time::sleep(within);
    tokio::pin!(deadline);
    let mut tick = tokio::time::interval(PING_EVERY);
    let mut seq = 0u32;
    loop {
        tokio::select! {
            () = &mut deadline => return,
            _ = tick.tick() => {
                if node.accepted_recently(&peer, within) {
                    return;
                }
                ping_round(node, nonce, seq, &board.candidates, ready);
                if ready.is_some() && started.elapsed() >= OVERLAP_AFTER {
                    if let Some((_, tx)) = early.take() {
                        let _ = tx.send(());
                    }
                }
                seq = seq.wrapping_add(1);
            }
            heard = sub.recv() => {
                let Some(heard) = heard else { return };
                if confirmed(&heard, early.as_ref().map(|(addr, _)| *addr), OFFER) {
                    ready = Some((heard.from, READY));
                }
                let _ = board.discovered(heard.from);
            }
        }
    }
}

/// 一次探测结果的一行说明（写日志）。
#[must_use]
pub fn describe(race: &Race) -> String {
    let mut parts: Vec<String> = race
        .measured
        .iter()
        .map(|m| {
            format!(
                "{} {} {:.1} ms",
                m.candidate.kind.label(),
                m.candidate.addr,
                to_ms(m.rtt_us)
            )
        })
        .collect();
    let silent = race
        .candidates
        .iter()
        .filter(|c| !race.measured.iter().any(|m| m.candidate.addr == c.addr))
        .map(|c| format!("{} {} 不通", c.kind.label(), c.addr));
    parts.extend(silent);
    let picked = race.picked.map_or_else(
        || "没有通的直连".to_owned(),
        |m| format!("选 {} {}", m.candidate.kind.label(), m.candidate.addr),
    );
    format!("探测 {:?}：{}；{picked}", race.elapsed, parts.join("，"))
}

/// 微秒换成毫秒（日志用）。
fn to_ms(us: u64) -> f64 {
    // 往返时间远小于 2^52 微秒，换成浮点数不丢精度。
    #[allow(clippy::cast_precision_loss)]
    let ms = us as f64 / 1000.0;
    ms
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn c(addr: &str, kind: PathKind) -> Candidate {
        Candidate {
            addr: addr.parse().unwrap(),
            kind,
        }
    }

    #[tokio::test]
    async fn early_failure_keeps_the_ipv6_window() {
        let policy = peerdesk_core::crypto::Policy::recommended();
        let any: SocketAddr = "[::1]:0".parse().unwrap();
        let node = || Node::bind(any, &crate::Identity::generate().unwrap(), &policy).unwrap();
        let ctrl = node();
        let relay = node();
        let host = node();
        let nonce = [83; 16];
        let mut sub = ctrl.subscribe(nonce);
        let _echo = relay.subscribe(nonce);
        let relay_addr = relay.local_addr().unwrap();
        let v6 = Candidate {
            addr: host.local_addr().unwrap(),
            kind: PathKind::Ipv6,
        };
        let candidates = vec![
            Candidate {
                addr: relay_addr,
                kind: PathKind::Relay,
            },
            v6,
        ];
        let mut attempts = 0;
        let fallback = async {
            attempts += 1;
            (Instant::now(), Err::<(), _>("失败"))
        };
        let race = race_with(
            &ctrl,
            &mut sub,
            nonce,
            candidates,
            Limits::HARD,
            true,
            (Some(relay_addr), fallback),
        );
        let delayed = async {
            let target = Candidate {
                addr: ctrl.local_addr().unwrap(),
                kind: PathKind::Relay,
            };
            ping_all(&relay, nonce, READY, &[target]);
            tokio::time::sleep(Duration::from_millis(700)).await;
            host.subscribe(nonce)
        };
        let ((race, _), _sub) = tokio::join!(race, delayed);
        assert_eq!(attempts, 1);
        assert_eq!(race.picked.map(|m| m.candidate), Some(v6));
    }

    #[tokio::test]
    async fn ready_without_a_relay_echo_does_not_start_early() {
        let policy = peerdesk_core::crypto::Policy::recommended();
        let node = || {
            Node::bind(
                "127.0.0.1:0".parse().unwrap(),
                &crate::Identity::generate().unwrap(),
                &policy,
            )
            .unwrap()
        };
        let ctrl = node();
        let relay = node();
        let nonce = [89; 16];
        let mut sub = ctrl.subscribe(nonce);
        // 不订阅，不会回 pong。向控制端送一份单向 READY。
        let relay_addr = relay.local_addr().unwrap();
        ping_all(
            &relay,
            nonce,
            READY,
            &[Candidate {
                addr: ctrl.local_addr().unwrap(),
                kind: PathKind::Relay,
            }],
        );
        let mut started = false;
        let fallback = async {
            started = true;
            (Instant::now(), Ok::<(), ()>(()))
        };
        let (race, _) = race_with(
            &ctrl,
            &mut sub,
            nonce,
            vec![Candidate {
                addr: relay_addr,
                kind: PathKind::Relay,
            }],
            Limits::HARD,
            true,
            (Some(relay_addr), fallback),
        )
        .await;
        assert_eq!(race.relay_rtt_us(), None);
        assert!(!started);
    }

    #[test]
    fn only_a_new_direct_candidate_gets_an_immediate_check() {
        let a = c("127.0.0.1:61", PathKind::Public);
        let b = c("127.0.0.1:62", PathKind::PeerReflexive);
        let mut board = Board::new(vec![a], true);
        assert_eq!(board.new_peer(a.addr), None);
        assert_eq!(board.new_peer(b.addr), Some(b));
        assert_eq!(
            board.new_peer("[::ffff:127.0.0.1]:62".parse().unwrap()),
            None
        );
        assert_eq!(board.candidates, vec![a, b]);
        assert!(board.measured.is_empty());
        let mut relay = Board::new(Vec::new(), false);
        assert_eq!(relay.new_peer(b.addr), None);
        assert!(relay.candidates.is_empty());
    }

    #[test]
    fn legacy_sequences_and_echoes_never_confirm_overlap() {
        let relay = c("127.0.0.1:5", PathKind::Relay).addr;
        let direct = c("127.0.0.1:6", PathKind::Lan).addr;
        let heard = |seq, pong| crate::sidechannel::Heard {
            from: relay,
            ping: Ping {
                nonce: [5; 16],
                pong,
                seq,
                sent_us: 0,
            },
            at: Instant::now(),
        };
        for (local, peer) in [(OFFER, READY), (READY, OFFER)] {
            let accepts = |seq, pong| confirmed(&heard(seq, pong), Some(relay), peer);
            for old in (0..=110).chain([u32::MAX]) {
                assert!(!accepts(old, false));
            }
            assert!(!accepts(local, false));
            assert!(!accepts(peer, true));
            assert!(!confirmed(&heard(peer, false), None, peer));
            assert!(!confirmed(&heard(peer, false), Some(direct), peer));
            assert!(accepts(peer + 10, false));
        }
    }

    #[test]
    fn board_tracks_minimum_rtt_and_reflexive_addresses() {
        let mut only_relay = Board::new(vec![c("127.0.0.1:7", PathKind::Relay)], false);
        only_relay.pong("1.2.3.4:5".parse().unwrap(), 1, 1);
        assert!(only_relay.measured.is_empty(), "只走中继时不接受新地址");
        only_relay.pong("127.0.0.1:7".parse().unwrap(), 1, 1);
        assert_eq!(only_relay.measured.len(), 1);
        let mut b = Board::new(
            vec![
                c("10.0.0.2:5", PathKind::Lan),
                c("10.0.0.2:5", PathKind::Lan),
                c("[::ffff:1.2.3.4]:5", PathKind::Public),
            ],
            true,
        );
        assert_eq!(
            b.candidates.len(),
            2,
            "重复的地址只留一个，映射地址还原成 IPv4"
        );
        b.pong("1.2.3.4:5".parse().unwrap(), 30_000, 30_000);
        b.pong("1.2.3.4:5".parse().unwrap(), 20_000, 60_000);
        assert_eq!(b.measured.len(), 1);
        assert_eq!(b.measured[0].rtt_us, 20_000);
        assert_eq!(b.measured[0].first_us, 30_000);
        assert_eq!(b.measured[0].candidate.kind, PathKind::Public);
        b.pong("1.2.3.4:6".parse().unwrap(), 25_000, 70_000);
        assert_eq!(b.candidates.len(), 3);
        assert_eq!(b.measured[1].candidate.kind, PathKind::PeerReflexive);
        let race = Race {
            picked: b.measured.first().copied(),
            measured: b.measured.clone(),
            candidates: b.candidates.clone(),
            elapsed: Duration::from_millis(80),
        };
        let line = describe(&race);
        assert!(
            line.contains("20.0 ms") && line.contains("局域网直连 10.0.0.2:5 不通"),
            "{line}"
        );
        assert!(line.contains("选 公网直连"), "{line}");
        let none = Race {
            picked: None,
            ..race
        };
        assert!(describe(&none).contains("没有通的直连"));
        assert_eq!(none.relay_rtt_us(), None);
        let with_relay = Race {
            measured: vec![Measured {
                candidate: c("127.0.0.1:7", PathKind::Relay),
                rtt_us: 9,
                first_us: 1,
            }],
            ..none
        };
        assert_eq!(with_relay.relay_rtt_us(), Some(9));
    }

    /// 对方的 NAT 换了端口：服务器报告的地址不通，对方从一个新地址发来 ping。新地址加进候选
    /// （“对方换了端口”），探测它、选它。真实的 QUIC 端口，跑在回环上。
    #[tokio::test(flavor = "multi_thread")]
    async fn a_ping_from_a_new_address_becomes_a_candidate() {
        let policy = peerdesk_core::crypto::Policy::recommended();
        let any: SocketAddr = ([127, 0, 0, 1], 0).into();
        let ctrl = Node::bind(any, &crate::Identity::generate().unwrap(), &policy).unwrap();
        let host = Node::bind(any, &crate::Identity::generate().unwrap(), &policy).unwrap();
        let nonce = [41; 16];
        let mut sub = ctrl.subscribe(nonce);
        // 被控端为这次的暗号回应探测
        let _host_sub = host.subscribe(nonce);
        let silent = std::net::UdpSocket::bind(any).unwrap();
        let reported = Candidate {
            addr: silent.local_addr().unwrap(),
            kind: PathKind::Public,
        };
        let to_ctrl = [Candidate {
            addr: ctrl.local_addr().unwrap(),
            kind: PathKind::Public,
        }];
        let host_pings = async {
            for seq in 0..3 {
                tokio::time::sleep(PING_EVERY).await;
                ping_all(&host, nonce, seq, &to_ctrl);
            }
        };
        let probe = race(&ctrl, &mut sub, nonce, vec![reported], Limits::NORMAL, true);
        let (race, ()) = tokio::join!(probe, host_pings);
        let host_addr = host.local_addr().unwrap();
        assert_eq!(race.candidates.len(), 2, "{}", describe(&race));
        assert_eq!(
            race.picked.map(|m| m.candidate),
            Some(Candidate {
                addr: host_addr,
                kind: PathKind::PeerReflexive
            }),
            "{}",
            describe(&race)
        );
    }
}
