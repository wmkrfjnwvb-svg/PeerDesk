//! 发送节奏（pacing）：大帧的分片按估计带宽的 [`PACE_FACTOR_PERMILLE`]（千分比）倍匀速发出，而不是一次全部发出。
//!
//! 为什么：瓶颈的缓冲区很小（400 kbps、排队 200 ms 时只有约 10 KB），一个 96 KB 的关键帧整帧突发，
//! 八成以上在瓶颈被丢；QUIC 不重传数据报，靠我们自己的重传又受码率限制，结果画面一直出不来
//! （真实二进制在 400 kbps 上实测 10 秒 0 帧）。设计见 `docs/research/README.md` 第 3.3 节。
//!
//! 为了不破坏带宽估计的“包串测速”（一帧的包背靠背发出、按到达间隔测瓶颈），
//! 允许一小段突发：[`BURST_US`] 的量，至少 [`MIN_BURST_PACKETS`] 个包。
//! 正常带宽上一帧在预算之内，几乎都在突发额度里直接发出，行为和原来一样。
//! 重传的分片插到队首：接收端正在等它们。
//!
//! **frame-v1（[`crate::framecc`]）下一直打开**：节奏速率由它给（容量乘一个每帧随机的系数），
//! 节奏器是唯一出口，探测包也由它按探测组的速率发出（[`Pacer::push_probe`]）。
//!
//! 下面是已经删掉的老码率估计（`classic-v1`、`legacy`）下的校准记录，那时默认关
//! （`PEERDESK_PACE=1` 打开，打开时按估计带宽的 2.5 倍发）。现在只有没有到达报告的链路才走这条老规则
//! （被控端已经不再接受这样的对端，见 `peerdesk_net::host::PEER_TOO_OLD`），留作历史依据。
//! 2026-11-24 校准，两边的证据不一致，所以不默认打开：
//! - 真实二进制、tbf 限速的回环（`scripts/pace-lab.sh`，没有随机丢包和抖动）：2.5 倍时 400 kbps 最长停顿
//!   3.8 → 2.0 秒，5 Mbps 441 → 225 ms，1.5 Mbps（缓冲 60 ms）700 → 439 ms。
//! - 仿真 10 个场景全过，瓶颈排队丢包几乎都降到 0。
//! - 微软真实网络轨迹（带宽变化、随机丢包；冻结次数 / 最长等待 ms / 首帧 ms）：
//!   | 轨迹 | 关 | 2.5 倍 | 4 倍 |
//!   |---|---|---|---|
//!   | ms-09401 | 4 / 1519 / 526 | 7 / 1784 / 461 | 4 / 1310 / 471 |
//!   | ms-02560 | 19 / 322 / 66 | 18 / 409 / 186 | 23 / 339 / 110 |
//!   | ms-05729 | 13 / 1531 / 558 | 15 / 2020 / 493 | 15 / 1366 / 515 |
//!   每种倍数都有一项变差（超过回归门槛）。
//! - 2026-11-26 定下来：默认关。真实程序 + 真实轨迹回放（`scripts/trace-lab.py`：用户态中继按 12 条微软轨迹回放
//!   带宽和丢包，排队上限 200 ms，Xvfb 里做办公操作，按仿真同样的定义算等待），每种 24 次：关 冻结 50 次、最长等待
//!   平均 303 ms、最大 1088 ms；2.5 倍 57 次、380 ms、1262 ms。和仿真的 36 次评估一致（关 83 次 / 389 ms，
//!   2.5 倍 110 次 / 350 ms）。上面 tbf 回环“打开更好”是因为 tbf 的突发只有 5 KB（缓冲极浅），真实轨迹按 200 ms 排队建模。

/// 发送节奏是否打开：默认关，`PEERDESK_PACE=1` 打开（见模块说明里的取舍）。
#[must_use]
pub fn enabled() -> bool {
    enabled_from(std::env::var_os("PEERDESK_PACE").as_deref())
}

/// 按环境变量的值判断：只有 `1` 表示开。
#[must_use]
pub fn enabled_from(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

/// 老的码率估计下交给 [`Pacer`] 的发送速率：打开时是估计带宽乘 [`factor_permille`]，关闭时不限速。
#[must_use]
pub fn rate_for(enabled: bool, rate_bps: u64) -> u64 {
    if enabled {
        rate_bps.saturating_mul(factor_permille()) / 1000
    } else {
        u64::MAX
    }
}

use std::collections::VecDeque;
use std::sync::OnceLock;

use crate::cc::probe::{ProbeCluster, PROBE_PACKET_BYTES};
use crate::cc::report::PacketKind;
use crate::media::{Outgoing, Traffic};
use crate::proto::HEADER_LEN;
use crate::time::Time;

mod frame_limit;
pub(crate) use frame_limit::FrameLimit;

/// 数据报标志位：填充包（探测用），开头 4 字节是探测组号（小端），其余内容丢弃。
pub const FLAG_PADDING: u8 = 2;

/// 发送速率是估计带宽的多少倍（千分比）。2.5 倍（WebRTC 同值）：估计偏低时很快探上去，大帧又不会整帧突发挤爆瓶颈缓冲区。
pub const PACE_FACTOR_PERMILLE: u64 = 2500;
/// 实际用的倍数：默认 [`PACE_FACTOR_PERMILLE`]；校准时（`scripts/pace-lab.sh`）用 `PEERDESK_PACE_FACTOR`
/// （千分比，1000–5000）改。
#[must_use]
pub fn factor_permille() -> u64 {
    static FACTOR: OnceLock<u64> = OnceLock::new();
    *FACTOR.get_or_init(|| factor_from(std::env::var_os("PEERDESK_PACE_FACTOR").as_deref()))
}

/// 从环境变量的值得到倍数；没有或不合理时用默认值。
#[must_use]
pub fn factor_from(value: Option<&std::ffi::OsStr>) -> u64 {
    value
        .and_then(|v| v.to_str()?.trim().parse::<u64>().ok())
        .filter(|f| (1000..=5000).contains(f))
        .unwrap_or(PACE_FACTOR_PERMILLE)
}

/// 允许的突发：这么长时间的发送量。
pub const BURST_US: u64 = 10_000;
/// 突发至少允许这么多个包（包串测速需要几个背靠背的包）。
pub const MIN_BURST_PACKETS: u64 = 4;
/// 一个包按这么大估计突发额度的下限。
const PACKET_BYTES: u64 = 1200;

/// 普通队列按载荷字节记账。探测组另行计时，不扣这里的额度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Credit {
    pub queued_packets: usize,
    pub before: i64,
    pub ready: i64,
    pub after: i64,
}

/// 一次真实出队与同一次结算。多次调用可有相同时间戳。
#[derive(Debug)]
pub struct Dispatch {
    /// 本批回填令牌时给定的速率。不能从交网回调之后的控制器状态倒推。
    pub rate_bps: u64,
    pub packets: Vec<Outgoing>,
    pub credit: Credit,
}

/// 视频分片的发送队列加令牌桶；探测组按自己的速率插在前面发。
#[derive(Debug, Clone)]
pub struct Pacer {
    limit: Option<FrameLimit>,
    queue: VecDeque<Outgoing>,
    /// 当前可发的字节数（可以为负：一个包超出额度时先发出，欠的下次补）。
    tokens: i64,
    last: Time,
    no_burst_until: Time,
    /// 仅队尾一个冗余包适用。新媒体或补片到达时不阻塞它们。
    spaced: Option<(u32, Time)>,
    /// 要发的探测组：(组, 已发几个, 下一个什么时候发)。发探测时画面分片先等着（一组约 15 ms）。
    probes: VecDeque<(ProbeCluster, u32, Option<Time>)>,
}

impl Pacer {
    /// 空队列，额度满（第一次取用时按突发上限截断）。
    #[must_use]
    pub const fn new(now: Time) -> Self {
        Self {
            limit: None,
            queue: VecDeque::new(),
            tokens: i64::MAX,
            last: now,
            no_burst_until: Time::ZERO,
            spaced: None,
            probes: VecDeque::new(),
        }
    }

    /// 排一组探测（按组的速率发填充包）。
    pub fn push_probe(&mut self, cluster: ProbeCluster) {
        self.probes.push_back((cluster, 0, None));
    }

    /// 发出到期的探测包；探测还没发完时返回 `true`（画面分片先不发）。
    fn pop_probes(&mut self, now: Time, out: &mut Vec<Outgoing>) -> bool {
        while let Some((cluster, sent, next)) = self.probes.front_mut() {
            let gap = cluster.gap_us();
            let mut due = next.unwrap_or(now);
            while *sent < cluster.packets && due <= now {
                // 开头 4 字节是组号（接收端按组测包串速率，见 Caps::PROBE_TRAIN），接着 4 字节是组里第几个、
                // 4 字节是一共几个（接收端收到最后一个就结算，不用等之后没有新包；老版本只读组号），其余填 0
                let mut body = vec![
                    0;
                    usize::try_from(PROBE_PACKET_BYTES)
                        .unwrap_or(0)
                        .saturating_sub(HEADER_LEN)
                ];
                let stamp = [cluster.id, *sent, cluster.packets];
                for (b, v) in body
                    .iter_mut()
                    .zip(stamp.iter().flat_map(|v| v.to_le_bytes()))
                {
                    *b = v;
                }
                out.push(Outgoing {
                    flags: FLAG_PADDING,
                    body,
                    kind: PacketKind::Probe(cluster.id),
                    fragment: None,
                });
                *sent += 1;
                due = due.plus(gap);
            }
            if *sent < cluster.packets {
                *next = Some(due);
                return true;
            }
            self.probes.pop_front();
        }
        false
    }

    /// 一帧的分片排到队尾。
    pub fn push(&mut self, out: Vec<Outgoing>) {
        self.queue.extend(out);
    }

    pub(crate) fn space_pair(&mut self, id: u32, until: Time) {
        self.spaced = Some((id, until));
    }

    fn parity_due(&self) -> Option<Time> {
        let (id, time) = self.spaced?;
        let packet = self.queue.front()?;
        (self.queue.len() == 1
            && packet.flags & crate::media::FLAG_PARITY != 0
            && packet.fragment == Some((id, 0)))
        .then_some(time)
    }

    /// 重传的分片插到队首（按原顺序）。
    pub(crate) fn push_front(&mut self, out: Vec<Outgoing>) {
        for o in out.into_iter().rev() {
            self.queue.push_front(o);
        }
    }

    /// 队列空了（也没有要发的探测）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty() && self.probes.is_empty()
    }

    /// 队列里的东西按 `rate_bps` 发完要超过 `interval_us`：这时不该再编新的一帧（发送队列最多放约一帧），
    /// 变化攒着，等发得差不多再编最新的画面。只剩一点尾巴时照常编，免得停下后补清晰被推迟。
    #[must_use]
    pub fn busy(&self, rate_bps: u64, interval_us: u64) -> bool {
        let bits = u64::try_from(self.queued_bytes())
            .unwrap_or(u64::MAX)
            .saturating_mul(8);
        let drain_us = bits.saturating_mul(1_000_000) / rate_bps.max(1);
        drain_us > interval_us
    }

    /// 只留下 `keep` 说还要发的包（丢掉已经有定论的帧的包），返回丢了几个。
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&Outgoing) -> bool) -> usize {
        let before = self.queue.len();
        self.queue.retain(|o| keep(o));
        before - self.queue.len()
    }

    /// 此刻尚未派发的预留。撤销后费用随原队列项一起消失，无需再维护一份计数。
    #[must_use]
    pub fn reserved(&self) -> Traffic {
        let mut cost = Traffic::packets(&self.queue);
        for (cluster, sent, _) in &self.probes {
            cost.reserve_probes(cluster.packets.saturating_sub(*sent));
        }
        cost
    }

    /// 各组剩余包按各自间隔占用出口，末片也保留一个完整间隔。
    pub(crate) fn probe_occupancy_us(&self) -> u64 {
        self.probes.iter().fold(0u64, |total, (cluster, sent, _)| {
            let count = u64::from(cluster.packets.saturating_sub(*sent));
            total.saturating_add(count.saturating_mul(cluster.gap_us()))
        })
    }

    /// 待发媒体包体，不含另有派发节奏的探测。
    #[must_use]
    pub fn queued_bytes(&self) -> usize {
        self.queue.iter().map(|o| o.body.len()).sum()
    }

    fn burst_bytes(rate_bps: u64) -> i64 {
        let by_time = rate_bps.saturating_mul(BURST_US) / 8_000_000;
        i64::try_from(by_time.max(MIN_BURST_PACKETS * PACKET_BYTES)).unwrap_or(i64::MAX)
    }

    pub(crate) fn dispatch_bps(&self, normal: u64, repair: u64) -> u64 {
        // 只能给积压的重传还债。整批必须能花完最多一次回填，不能留下额度给下一帧。
        if repair <= normal || self.tokens > 0 || !self.probes.is_empty() {
            return normal;
        }
        let mut remaining = Self::burst_bytes(repair);
        for packet in &self.queue {
            if packet.kind != PacketKind::Retransmit {
                return normal;
            }
            remaining =
                remaining.saturating_sub(i64::try_from(packet.body.len()).unwrap_or(i64::MAX));
        }
        if remaining <= 0 {
            repair
        } else {
            normal
        }
    }

    // 补片等到审批过期，队列已无法兑现刚才的发包速度。保留实际欠账，
    // 在一个桶的正常回填期内只允许逐包重新出发。未发的包不消耗令牌。
    pub(crate) fn backlog_expired(&mut self, now: Time, rate_bps: u64) {
        let capacity = u64::try_from(Self::burst_bytes(rate_bps)).unwrap_or(u64::MAX);
        let span = capacity.saturating_mul(8_000_000).div_ceil(rate_bps.max(1));
        self.no_burst_until = now.plus(span);
    }

    // 探测也会打断已发出前缀的画面。只要还有原片在等，就允许评估完整副本；
    // 补发仍留在队首，原片全部交网后不再为校验包触发副本。
    #[cfg(feature = "h264-recovery-preview")]
    pub(crate) fn probe_candidate(&self) -> Option<u32> {
        let head = self
            .queue
            .iter()
            .find(|p| p.kind != PacketKind::Retransmit)?;
        let (frame, _) = head.fragment?;
        (head.kind == PacketKind::Media && head.flags & crate::media::FLAG_PARITY == 0)
            .then_some(frame)
    }

    pub(crate) fn starting_frame(&self) -> Option<u32> {
        let head = self.queue.front()?;
        match (head.kind, head.fragment) {
            (PacketKind::Media, Some((id, 0))) if head.flags & crate::media::FLAG_PARITY == 0 => {
                Some(id)
            }
            _ => None,
        }
    }
    pub(crate) fn restarting_media(&self, now: Time) -> bool {
        now < self.no_burst_until
            && self
                .queue
                .front()
                .is_none_or(|p| p.kind == PacketKind::Media)
    }

    fn refill(&mut self, now: Time, rate_bps: u64) {
        let cap = if now < self.no_burst_until {
            1
        } else {
            Self::burst_bytes(rate_bps)
        };
        let earned = rate_bps.saturating_mul(now.since(self.last)) / 8_000_000;
        self.tokens = self
            .tokens
            .saturating_add(i64::try_from(earned).unwrap_or(i64::MAX))
            .min(cap);
        self.last = now;
    }

    /// 取出现在可以发的分片（`rate_bps` 是发送速率）。有探测组时先发探测包。
    pub fn pop_ready(&mut self, now: Time, rate_bps: u64) -> Vec<Outgoing> {
        self.dispatch(now, rate_bps).packets
    }

    /// 同一条出队路径向仿真提供回填前、回填后、出队后的值。
    pub fn dispatch(&mut self, now: Time, rate_bps: u64) -> Dispatch {
        let rate_bps = self.limited_rate(rate_bps);
        let before = self.tokens;
        let queued_packets = self.queue.len();
        self.refill(now, rate_bps);
        let ready = self.tokens;
        let mut packets = Vec::new();
        if !self.pop_probes(now, &mut packets) {
            self.pop_media(&mut packets);
        }
        Dispatch {
            rate_bps,
            packets,
            credit: Credit {
                queued_packets,
                before,
                ready,
                after: self.tokens,
            },
        }
    }

    /// 第 `frame` 帧最前 `packets` 个包一批放完，当量链路的包串。用掉的额度照记：欠下的由这一帧后面的包还，
    /// 累计发出的量最多比平常的节奏超前这一串，不会多占瓶颈的缓冲。队首不是这一帧时照常出队。
    pub(crate) fn dispatch_train(
        &mut self,
        now: Time,
        rate_bps: u64,
        frame: u32,
        packets: usize,
    ) -> Dispatch {
        let ours = |p: &Outgoing| {
            p.kind == PacketKind::Media && p.fragment.is_some_and(|(id, _)| id == frame)
        };
        if !self.probes.is_empty() || !self.queue.front().is_some_and(ours) {
            return self.dispatch(now, rate_bps);
        }
        let (before, queued_packets) = (self.tokens, self.queue.len());
        self.refill(now, rate_bps);
        let ready = self.tokens;
        let count = self.queue.iter().take(packets).take_while(|p| ours(p));
        let count = count.count();
        let packets: Vec<Outgoing> = self.queue.drain(..count).collect();
        for p in &packets {
            let size = i64::try_from(p.body.len()).unwrap_or(i64::MAX);
            self.tokens = self.tokens.saturating_sub(size);
        }
        Dispatch {
            rate_bps,
            packets,
            credit: Credit {
                queued_packets,
                before,
                ready,
                after: self.tokens,
            },
        }
    }

    // 调用方已验证只剩最后一个原片。不得越过其他帧、补发、探测或分段限速。
    pub(crate) fn finish_tail(&mut self, now: Time, batch: &mut Dispatch) -> bool {
        if self.limit.is_some()
            || !self.probes.is_empty()
            || now < self.no_burst_until
            || self.tokens > 0
            || batch.rate_bps == 0
        {
            return false;
        }
        let (Some(prev), Some(tail)) = (batch.packets.last(), self.queue.front()) else {
            return false;
        };
        let Some((id, index)) = prev.fragment else {
            return false;
        };
        if [prev, tail]
            .iter()
            .any(|p| p.kind != PacketKind::Media || p.flags & crate::media::FLAG_PARITY != 0)
            || index.checked_add(1).map(|i| (id, i)) != tail.fragment
            || tail.body.len() >= prev.body.len()
        {
            return false;
        }
        let debt = self
            .tokens
            .unsigned_abs()
            .saturating_add(u64::try_from(tail.body.len()).unwrap_or(u64::MAX));
        if debt > PACKET_BYTES
            || debt.saturating_mul(8_000_000) > batch.rate_bps.saturating_mul(2_000)
        {
            return false;
        }
        let Some(packet) = self.queue.pop_front() else {
            return false;
        };
        self.tokens = -i64::try_from(debt).unwrap_or(i64::MAX);
        batch.credit.after = self.tokens;
        batch.packets.push(packet);
        true
    }

    fn pop_media(&mut self, out: &mut Vec<Outgoing>) {
        while self.tokens > 0 && self.parity_due().is_none_or(|due| due <= self.last) {
            let Some(o) = self.queue.pop_front() else {
                break;
            };
            self.tokens = self
                .tokens
                .saturating_sub(i64::try_from(o.body.len()).unwrap_or(i64::MAX));
            let boundary = self.rate_boundary(&o);
            out.push(o);
            if boundary {
                break;
            }
        }
    }

    /// 下一个分片（或探测包）什么时候能发；都空时为 `None`。
    #[must_use]
    pub fn next_due(&self, now: Time, rate_bps: u64) -> Option<Time> {
        if let Some((_, _, next)) = self.probes.front() {
            return Some(next.unwrap_or(now).max(now));
        }
        if self.queue.is_empty() {
            return None;
        }
        let due = self.parity_due().unwrap_or(Time::ZERO);
        if self.tokens > 0 {
            return Some(now.max(due));
        }
        let deficit =
            u64::try_from(self.tokens.saturating_neg().saturating_add(1)).unwrap_or(u64::MAX);
        let bps = self.limited_rate(rate_bps).max(1);
        let wait = deficit.saturating_mul(8_000_000).div_ceil(bps);
        Some(self.last.plus(wait.max(1)).max(due))
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn factor_from_environment() {
        use std::ffi::OsStr;
        assert_eq!(factor_from(None), PACE_FACTOR_PERMILLE);
        assert_eq!(factor_from(Some(OsStr::new("2500"))), 2500);
        assert_eq!(factor_from(Some(OsStr::new("9000"))), PACE_FACTOR_PERMILLE);
        assert_eq!(factor_from(Some(OsStr::new("快"))), PACE_FACTOR_PERMILLE);
        assert!(factor_permille() >= 1000);
        assert!(!enabled_from(None));
        assert!(enabled_from(Some(OsStr::new("1"))));
        assert!(!enabled_from(Some(OsStr::new("0"))));
    }
    use super::*;

    #[test]
    fn a_train_leaves_at_once_and_the_rest_of_its_frame_pays_it_back() {
        let rate = 1_000_000;
        let fill = |p: &mut Pacer| {
            let mut data = pkt(20);
            for packet in &mut data {
                packet.fragment = Some((1, 0));
            }
            p.push(data);
        };
        let (mut train, mut usual) = (Pacer::new(Time::ZERO), Pacer::new(Time::ZERO));
        fill(&mut train);
        fill(&mut usual);
        assert!(train.dispatch_train(Time::ZERO, rate, 2, 8).packets.len() < 8);
        let mut train = Pacer::new(Time::ZERO);
        fill(&mut train);
        let (mut a, mut b) = (0, 0);
        for ms in 0..200 {
            let now = Time(ms * 1000);
            a += if ms == 0 {
                train.dispatch_train(now, rate, 1, 8).packets.len()
            } else {
                train.pop_ready(now, rate).len()
            };
            b += usual.pop_ready(now, rate).len();
            assert!(a >= b && (a == 8 || a == b), "{ms} ms：{a} 和 {b}");
        }
        assert_eq!((a, b), (20, 20));
    }

    #[test]
    fn frame_limit_only_caps_selected_media_and_allows_repairs() {
        let mut p = Pacer::new(Time::ZERO);
        p.limit_frame(Some(FrameLimit {
            frame: 7,
            head_bytes: 1000,
            head_bps: 4_000_000,
            tail_bps: 1_000_000,
        }));
        let mut data = pkt(4);
        for (i, packet) in data.iter_mut().enumerate() {
            packet.fragment = Some((7, u16::try_from(i).unwrap()));
        }
        p.push(data);
        let normal = 8_000_000;
        let mut repair = repairs(1);
        repair[0].fragment = Some((7, 0));
        p.push_front(repair);
        let sent = p.dispatch(Time(15), normal);
        assert_eq!(sent.rate_bps, normal);
        assert_eq!(sent.packets.len(), 1);
        assert_eq!(sent.packets[0].kind, PacketKind::Retransmit);
        let first = p.dispatch(Time(25_000), normal);
        assert_eq!(first.rate_bps, 4_000_000);
        assert_eq!(first.packets.len(), 1);
        let tail = p.dispatch(Time(25_000), normal);
        assert_eq!(tail.rate_bps, 1_000_000);
        assert_eq!(tail.packets.len(), 3);
        p.push(pkt(1));
        assert_eq!(p.dispatch(Time(50_000), normal).rate_bps, normal);
    }

    #[test]
    fn frame_limit_does_not_speed_up_the_controller_or_skip_token_debt() {
        let mut p = Pacer::new(Time::ZERO);
        p.limit_frame(Some(FrameLimit {
            frame: 1,
            head_bytes: 100_000,
            head_bps: 4_000_000,
            tail_bps: 1_000_000,
        }));
        let mut data = pkt(10);
        for packet in &mut data {
            packet.fragment = Some((1, 0));
        }
        p.push(data);
        let batch = p.dispatch(Time::ZERO, 2_000_000);
        assert_eq!(batch.rate_bps, 2_000_000);
        let next = p.next_due(Time::ZERO, 8_000_000).unwrap();
        assert!(next > Time::ZERO);
        assert!(!p.dispatch(next, 8_000_000).packets.is_empty());
    }

    fn pkt(n: usize) -> Vec<Outgoing> {
        (0..n)
            .map(|i| Outgoing {
                flags: u8::try_from(i % 200).unwrap(),
                body: vec![0; 1000],
                kind: PacketKind::Media,
                fragment: None,
            })
            .collect()
    }

    #[test]
    fn short_tail_advances_one_tick_and_preserves_debt() {
        let mut p = Pacer::new(Time::ZERO);
        p.tokens = 500;
        let mut packets = pkt(3);
        for (i, packet) in packets.iter_mut().enumerate() {
            packet.flags = 0;
            packet.fragment = Some((7, u16::try_from(i).unwrap()));
        }
        packets[1].body.truncate(400);
        packets[2].flags = crate::media::FLAG_PARITY;
        p.push(packets.clone());
        let rate = 4_000_000;
        let mut batch = p.dispatch(Time::ZERO, rate);
        assert_eq!(batch.packets, packets[..1]);
        let mut baseline = p.clone();
        assert!(p.finish_tail(Time::ZERO, &mut batch));
        assert_eq!(batch.credit.after, -900);
        assert_eq!(batch.packets, packets[..2]);
        assert!(!p.finish_tail(Time::ZERO, &mut batch));
        assert_eq!(baseline.next_due(Time::ZERO, rate), Some(Time(1002)));
        assert_eq!(baseline.pop_ready(Time(1002), rate), packets[1..2]);
        assert_eq!(
            p.next_due(Time::ZERO, rate),
            baseline.next_due(Time(1002), rate)
        );
        assert_eq!(
            p.pop_ready(Time(2000), rate),
            baseline.pop_ready(Time(2000), rate)
        );
        assert_eq!(p.tokens, baseline.tokens);
    }

    #[test]
    fn tail_cannot_cross_a_frame_or_spend_unbounded_credit() {
        for (id, flags, rate, bytes, cooldown) in [
            (8, 0, 8_000_000, 300, 0),
            (7, crate::media::FLAG_PARITY, 8_000_000, 300, 0),
            (7, 0, 2_000_000, 300, 0),
            (7, 0, 8_000_000, 800, 0),
            (7, 0, 8_000_000, 300, 1),
        ] {
            let mut p = Pacer::new(Time::ZERO);
            p.tokens = 500;
            let mut packets = pkt(2);
            packets[0].fragment = Some((7, 0));
            packets[1].fragment = Some((id, 1));
            packets[1].flags = flags;
            packets[1].body.truncate(bytes);
            p.push(packets);
            let mut batch = p.dispatch(Time::ZERO, rate);
            p.no_burst_until = Time(cooldown);
            assert!(!p.finish_tail(Time::ZERO, &mut batch));
            assert_eq!(batch.credit.after, -500);
            assert_eq!(p.queue.len(), 1);
        }
    }

    fn repairs(n: usize) -> Vec<Outgoing> {
        let mut packets = pkt(n);
        for packet in &mut packets {
            packet.kind = PacketKind::Retransmit;
        }
        packets
    }

    #[test]
    fn repair_allowance_never_funds_originals_or_probes() {
        let mut p = Pacer::new(Time(0));
        let rate = |p: &Pacer| p.dispatch_bps(4_000_000, 8_000_000);
        p.tokens = -100;
        assert_eq!(rate(&p), 4_000_000);
        p.push(pkt(12));
        assert_eq!(rate(&p), 4_000_000);
        p.push_front(repairs(12));
        assert_eq!(rate(&p), 4_000_000);
        p.retain(|o| o.kind == PacketKind::Retransmit);
        assert_eq!(rate(&p), 8_000_000);
        p.push_probe(ProbeCluster {
            id: 1,
            target_bps: 1_000_000,
            packets: 2,
        });
        assert_eq!(rate(&p), 4_000_000);
    }

    #[test]
    fn repair_allowance_requires_backlog_and_cannot_leave_credit() {
        let mut p = Pacer::new(Time(0));
        let rate = |p: &Pacer| p.dispatch_bps(4_000_000, 8_000_000);
        p.push_front(repairs(10));
        assert_eq!(rate(&p), 4_000_000);
        p.tokens = -100;
        assert_eq!(p.next_due(Time(0), rate(&p)), Some(Time(101)));
        let batch = p.dispatch(Time(20_000), rate(&p));
        assert_eq!(batch.packets.len(), 10);
        assert_eq!(batch.credit.after, 0);
        p.push_front(repairs(9));
        assert_eq!(rate(&p), 4_000_000);
        assert_eq!(p.dispatch_bps(4_000_000, 2_000_000), 4_000_000);
    }

    fn spaced_pair() -> Pacer {
        let mut p = Pacer::new(Time::ZERO);
        let mut pair = pkt(2);
        for packet in &mut pair {
            packet.fragment = Some((7, 0));
        }
        pair[1].flags = crate::media::FLAG_PARITY;
        p.space_pair(7, Time(8_000));
        p.push(pair);
        p
    }

    #[test]
    fn only_redundancy_waits_and_uses_normal_credit() {
        let mut p = spaced_pair();
        let rate = 8_000_000;
        let batch = p.pop_ready(Time::ZERO, rate);
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].flags, 0);
        assert_eq!(p.next_due(Time::ZERO, rate), Some(Time(8_000)));
        assert!(p.pop_ready(Time(7_999), rate).is_empty());
        let sent = p.dispatch(Time(8_000), rate);
        assert_eq!(sent.packets.len(), 1);
        assert_eq!(sent.credit.ready - sent.credit.after, 1_000);
        assert!(p.is_empty());
        let mut p = spaced_pair();
        p.tokens = 1;
        assert_eq!(p.pop_ready(Time::ZERO, 400_000).len(), 1);
        assert_eq!(p.next_due(Time::ZERO, 400_000), Some(Time(20_000)));
    }

    #[test]
    fn parity_spacing_never_blocks_new_work_or_resurrects_cancelled_packets() {
        let rate = 8_000_000;
        let mut p = spaced_pair();
        p.pop_ready(Time::ZERO, rate);
        p.push_front(repairs(1));
        assert_eq!(p.next_due(Time(1), rate), Some(Time(1)));
        assert_eq!(p.pop_ready(Time(1), rate), repairs(1));
        p.push(pkt(1));
        assert_eq!(p.pop_ready(Time(2), rate).len(), 2);
        let mut p = spaced_pair();
        p.pop_ready(Time::ZERO, rate);
        p.retain(|_| false);
        assert_eq!(p.next_due(Time(8_000), rate), None);
        assert!(p.pop_ready(Time(8_000), rate).is_empty());
    }

    #[test]
    fn small_frames_go_out_at_once() {
        // 20 Mbps：突发额度 31 KB，一帧 10 个包立刻全部发出
        let mut p = Pacer::new(Time(0));
        p.push(pkt(10));
        assert_eq!(p.pop_ready(Time(0), 20_000_000).len(), 10);
        assert!(p.is_empty() && p.next_due(Time(0), 20_000_000).is_none());
    }

    #[test]
    fn large_frames_are_spread_at_the_pace_rate() {
        // 400 kbps：发送速率 1 Mbps（2.5 倍），突发额度 4 个包；96 个 1000 字节的包约 0.77 秒发完
        let rate = rate_for(true, 400_000);
        // 起步额度也只是一个突发的量，不会一下全发
        let mut p = Pacer::new(Time(0));
        p.push(pkt(96));
        let mut now = Time(0);
        let mut sent = p.pop_ready(now, rate).len();
        assert!(sent <= 5, "突发 {sent}");
        while let Some(due) = p.next_due(now, rate) {
            assert!(due > now || p.next_due(now, rate) == Some(now));
            now = due;
            sent += p.pop_ready(now, rate).len();
        }
        assert_eq!(sent, 96);
        let secs = now.micros() as f64 / 1e6;
        assert!((0.7..0.85).contains(&secs), "用了 {secs} 秒");
        assert_eq!(p.queued_bytes(), 0);
    }

    #[test]
    fn disabled_means_unlimited() {
        let mut p = Pacer::new(Time(0));
        p.push(pkt(500));
        assert_eq!(p.pop_ready(Time(0), rate_for(false, 400_000)).len(), 500);
        assert_eq!(rate_for(true, 400_000), 400_000 * factor_permille() / 1000);
        let _ = enabled();
    }

    #[test]
    fn retransmissions_jump_the_queue() {
        let mut p = Pacer::new(Time(0));
        let _ = p.pop_ready(Time(0), 1_000_000);
        p.push(pkt(3));
        let mut again = pkt(1);
        again[0].flags = 250;
        p.push_front(again);
        assert_eq!(p.queued_bytes(), 4000);
        // 有额度时下一个包马上可以发
        let mut fresh = Pacer::new(Time(0));
        fresh.push(pkt(1));
        let _ = fresh.pop_ready(Time(0), 1); // 1 bps：发一个包就欠很多
        fresh.push(pkt(1));
        fresh.tokens = 1;
        assert_eq!(fresh.next_due(Time(5), 1), Some(Time(5)));
        // 1 Mbps（发送 2.5 Mbps）发 4000 字节要 12.8 ms
        let rate = rate_for(true, 1_000_000);
        assert!(p.busy(rate, 10_000) && !p.busy(rate, 15_000));
        let now = Time(1_000_000);
        let out = p.pop_ready(now, rate);
        assert_eq!(out.first().map(|o| o.flags), Some(250));
    }

    #[cfg(feature = "h264-recovery-preview")]
    #[test]
    fn interrupted_frame_remains_a_probe_copy_candidate_until_its_last_original() {
        let mut p = Pacer::new(Time::ZERO);
        let mut data = pkt(7);
        for (packet, fragment) in data.iter_mut().zip(0u16..) {
            packet.fragment = Some((7, fragment));
            packet.flags = 0;
        }
        let mut parity = data[0].clone();
        parity.flags = crate::media::FLAG_PARITY;
        let mut retry = data[0].clone();
        retry.kind = PacketKind::Retransmit;
        retry.fragment = Some((6, 0));
        p.push(data.clone());
        p.push(vec![parity.clone()]);
        let rate = 800_000;
        assert_eq!(p.pop_ready(Time::ZERO, rate), data[..5]);
        p.push_front(vec![retry.clone()]);
        p.push_probe(ProbeCluster {
            id: 8,
            target_bps: 9_600_000,
            packets: 32,
        });
        let probe = p.pop_ready(Time::ZERO, rate);
        assert_eq!(probe[0].kind, PacketKind::Probe(8));
        let waiting = p.queued_bytes();
        assert_eq!(p.starting_frame(), None);
        assert_eq!(p.probe_candidate(), Some(7));
        assert_eq!(p.queued_bytes(), waiting);
        let after = p.pop_ready(Time(31_000), rate);
        assert_eq!(after[31], retry);
        assert_eq!(&after[32..], &data[5..]);
        assert_eq!(p.probe_candidate(), None);
        assert_eq!(p.pop_ready(Time(50_000), rate), vec![parity]);
    }

    #[test]
    fn probe_tail_exposes_the_same_refill_released_to_the_waiting_media() {
        let mut p = Pacer::new(Time(0));
        let bps = 800_000;
        p.push(pkt(12));
        let initial = p.dispatch(Time(0), bps);
        assert_eq!(initial.packets.len(), 5);
        assert_eq!(initial.credit.before, i64::MAX);
        assert_eq!(initial.credit.ready, 4800);
        assert_eq!(initial.credit.after, -200);

        p.push_probe(ProbeCluster {
            id: 8,
            target_bps: u64::from(PROBE_PACKET_BYTES) * 800,
            packets: 2,
        });
        let head = p.dispatch(Time(0), bps);
        assert_eq!(head.packets.len(), 1);
        assert_eq!(head.credit.after, -200);
        assert_eq!(p.next_due(Time(0), bps), Some(Time(10_000)));

        let tail = p.dispatch(Time(10_000), bps);
        assert_eq!(tail.credit.queued_packets, 7);
        assert_eq!(tail.credit.before, -200);
        assert_eq!(tail.credit.ready, 800);
        assert_eq!(tail.credit.after, -200);
        assert_eq!(tail.packets.len(), 2);
        assert_eq!(tail.packets[0].kind, PacketKind::Probe(8));
        assert_eq!(tail.packets[1].kind, PacketKind::Media);
        assert_eq!(p.queued_bytes(), 6000);
        assert_eq!(p.next_due(Time(10_000), bps), Some(Time(12_010)));
    }

    #[test]
    fn probes_go_first_at_their_own_rate() {
        let mut p = Pacer::new(Time(0));
        p.push(pkt(3));
        let cluster = ProbeCluster {
            id: 7,
            target_bps: 9_600_000,
            packets: 5,
        };
        p.push_probe(cluster);
        assert_eq!(p.next_due(Time(0), 1_000_000), Some(Time(0)));
        // 9.6 Mbps、1200 字节：每 1 ms 一个
        let out = p.pop_ready(Time(0), 100_000_000);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, PacketKind::Probe(7));
        assert_eq!(out[0].flags, FLAG_PADDING);
        // 开头 4 字节是组号（接收端按组测包串速率）
        assert_eq!(out[0].body[..4], 7u32.to_le_bytes());
        assert_eq!(out[0].body.len() + HEADER_LEN, 1200);
        assert_eq!(p.next_due(Time(0), 1_000_000), Some(Time(1_000)));
        assert_eq!(
            p.pop_ready(Time(2_500), 100_000_000).len(),
            2,
            "1 ms、2 ms 到期的两个"
        );
        let rest = p.pop_ready(Time(10_000), 100_000_000);
        // 探测发完，接着发画面分片
        assert_eq!(
            rest.iter()
                .filter(|o| o.kind == PacketKind::Probe(7))
                .count(),
            2
        );
        assert_eq!(
            rest.iter().filter(|o| o.kind == PacketKind::Media).count(),
            3
        );
        assert!(p.next_due(Time(10_000), 1_000_000).is_none());
    }
}
