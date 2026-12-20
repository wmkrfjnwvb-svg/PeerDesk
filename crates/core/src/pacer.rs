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

// RS 第一组校验与首片原片可以共用 (帧号, 0)，补发也沿用原片序号。
#[derive(Debug, Clone, Copy)]
struct MeasurementTail {
    fragment: (u32, u16),
    parity: bool,
    due: Time,
}

impl MeasurementTail {
    fn matches(self, packet: &Outgoing) -> bool {
        packet.kind == PacketKind::Media
            && packet.fragment == Some(self.fragment)
            && (packet.flags & crate::media::FLAG_PARITY != 0) == self.parity
    }
}

/// 视频分片的发送队列加令牌桶；探测组按自己的速率插在前面发。
#[derive(Debug, Clone)]
pub struct Pacer {
    queue: VecDeque<Outgoing>,
    /// 当前可发的字节数（可以为负：一个包超出额度时先发出，欠的下次补）。
    tokens: i64,
    /// 当前原片批次若按可持续节奏发送时的余额。跨帧、补包或探测前按此余额还账。
    ordinary: Option<(u32, i64)>,
    // 回到普通出队后，先按常速填平余额，再允许新的提前发送。
    repaying: bool,
    last: Time,
    no_burst_until: Time,
    // 测量只指定某一分片的最早交网时刻。普通令牌始终可供插队的修复使用。
    measurement_tail: Option<MeasurementTail>,
    /// 要发的探测组：(组, 已发几个, 下一个什么时候发)。发探测时画面分片先等着（一组约 15 ms）。
    probes: VecDeque<(ProbeCluster, u32, Option<Time>)>,
}

impl Pacer {
    /// 空队列，额度满（第一次取用时按突发上限截断）。
    #[must_use]
    pub const fn new(now: Time) -> Self {
        Self {
            queue: VecDeque::new(),
            tokens: i64::MAX,
            ordinary: None,
            repaying: false,
            last: now,
            no_burst_until: Time::ZERO,
            measurement_tail: None,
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

    /// 重传的分片插到队首（按原顺序）。
    pub(crate) fn push_front(&mut self, out: Vec<Outgoing>) {
        if !out.is_empty() {
            self.cancel_parity_measurement();
        }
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
        self.queue.retain(|o| {
            let retained = keep(o);
            if !retained && self.measurement_tail.is_some_and(|tail| tail.matches(o)) {
                self.measurement_tail = None;
            }
            retained
        });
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
        self.cancel_parity_measurement();
        let capacity = u64::try_from(Self::burst_bytes(rate_bps)).unwrap_or(u64::MAX);
        let span = capacity.saturating_mul(8_000_000).div_ceil(rate_bps.max(1));
        self.no_burst_until = now.plus(span);
    }

    pub(crate) fn original_frame(&self) -> Option<u32> {
        let head = self.queue.front()?;
        if !self.probes.is_empty()
            || head.kind != PacketKind::Media
            || head.flags & crate::media::FLAG_PARITY != 0
        {
            return None;
        }
        Some(head.fragment?.0)
    }

    pub(crate) fn original_bytes(&self, frame: u32) -> u64 {
        self.queue
            .iter()
            .take_while(|p| {
                p.kind == PacketKind::Media
                    && p.flags & crate::media::FLAG_PARITY == 0
                    && p.fragment.is_some_and(|(id, _)| id == frame)
            })
            .map(Outgoing::body_bytes)
            .sum()
    }

    pub(crate) fn may_advance(&self, frame: u32, normal: u64) -> bool {
        let cap = Self::burst_bytes(normal);
        // 上一片可能刚好把普通余额扣到借额以下。此时必须按常速排下一拍，
        // 否则高速时钟到期而普通额度仍非正，空批次会在原时刻反复被唤醒。
        !self.repaying
            && self.tokens > -cap
            && self.ordinary.is_none_or(|(id, balance)| {
                id == frame && balance > -cap && self.tokens.saturating_sub(balance) < cap
            })
    }

    /// 绑定一个原片序列。普通余额只按实际交网的分片扣费，不能给重传或下一帧留下提速。
    pub(crate) fn advance_original(
        &mut self,
        now: Time,
        frame: u32,
        normal: u64,
        rate: u64,
    ) -> Dispatch {
        if !self.may_advance(frame, normal) {
            return self.dispatch(now, normal);
        }
        let elapsed = now.since(self.last);
        let balance = self.ordinary.map_or(self.tokens, |(_, n)| n);
        let earned = normal.saturating_mul(elapsed) / 8_000_000;
        let regular = balance
            .saturating_add(i64::try_from(earned).unwrap_or(i64::MAX))
            .min(Self::burst_bytes(normal));
        let limit = regular.saturating_add(Self::burst_bytes(normal));
        let mut dispatched = self.dispatch_limited(now, rate, Some(frame), limit);
        if !dispatched.packets.is_empty() {
            let sent = dispatched.packets.iter().fold(0_i64, |bytes, p| {
                bytes.saturating_add(i64::try_from(p.body.len()).unwrap_or(i64::MAX))
            });
            self.ordinary = Some((frame, regular.saturating_sub(sent)));
            if self.original_frame() != Some(frame) || !self.may_advance(frame, normal) {
                self.repay();
                dispatched.credit.after = self.tokens;
            }
        }
        dispatched
    }

    fn repay(&mut self) {
        if let Some((_, regular)) = self.ordinary.take() {
            self.repaying = self.tokens > regular && regular < 0;
            self.tokens = self.tokens.min(regular);
        }
    }

    pub(crate) fn change_route(&mut self, now: Time) {
        self.probes.clear();
        self.measurement_tail = None;
        self.repay();
        self.tokens = self.tokens.min(0);
        self.last = now;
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

    fn refilled(&self, now: Time, rate_bps: u64) -> i64 {
        let cap = if now < self.no_burst_until {
            1
        } else {
            Self::burst_bytes(rate_bps)
        };
        let earned = rate_bps.saturating_mul(now.since(self.last)) / 8_000_000;
        self.tokens
            .saturating_add(i64::try_from(earned).unwrap_or(i64::MAX))
            .min(cap)
    }

    /// 取出现在可以发的分片（`rate_bps` 是发送速率）。有探测组时先发探测包。
    pub fn pop_ready(&mut self, now: Time, rate_bps: u64) -> Vec<Outgoing> {
        self.dispatch(now, rate_bps).packets
    }

    /// 只有本来能整批发完的原片才留一片作测量，不改回填量或借用后续额度。
    pub(crate) fn dispatch_measurement(&mut self, now: Time, rate_bps: u64) -> Dispatch {
        if let Some(tail) = self.measurement_candidate(now, rate_bps) {
            self.measurement_tail = Some(MeasurementTail {
                fragment: tail,
                parity: false,
                due: now.plus(crate::framecc::PACER_TICK_US),
            });
        }
        self.dispatch(now, rate_bps)
    }

    pub(crate) fn parity_measurement(&self) -> Option<(u32, u16)> {
        self.measurement_tail
            .filter(|t| t.parity)
            .map(|t| t.fragment)
    }

    /// 只延迟原本同批的校验，给逐包实际交网留出时差。不增加包、不预支令牌。
    pub(crate) fn dispatch_parity_measurement(&mut self, now: Time, rate_bps: u64) -> Dispatch {
        let Some(fragment) = self.parity_candidate(now, rate_bps) else {
            return self.dispatch_measurement(now, rate_bps);
        };
        self.measurement_tail = Some(MeasurementTail {
            fragment,
            parity: true,
            due: now.plus(crate::framecc::MIN_SPAN_US),
        });
        self.dispatch(now, rate_bps)
    }

    fn parity_candidate(&self, now: Time, rate_bps: u64) -> Option<(u32, u16)> {
        if self.queue.len() != 2
            || !self.probes.is_empty()
            || self.measurement_tail.is_some()
            || self.repaying
            || self.ordinary.is_some()
            || rate_bps == 0
        {
            return None;
        }
        let frame = self.starting_frame()?;
        let parity = self.queue.back()?;
        let fragment = parity.fragment?;
        // 普通出队只要求发完原片后余额仍为正，否则自然拆批，不设置时钟。
        let available = u64::try_from(self.refilled(now, rate_bps)).ok()?;
        (parity.kind == PacketKind::Media
            && parity.flags & crate::media::FLAG_PARITY != 0
            && fragment.0 == frame
            && self.queue.front()?.body_bytes() < available)
            .then_some(fragment)
    }

    fn cancel_parity_measurement(&mut self) {
        if self.measurement_tail.is_some_and(|tail| tail.parity) {
            self.measurement_tail = None;
        }
    }

    fn measurement_candidate(&self, now: Time, rate_bps: u64) -> Option<(u32, u16)> {
        use crate::framecc::{MIN_ARRIVED_TO_RAISE, MIN_LENGTH, PACER_TICK_US};

        let frame = self.starting_frame()?;
        if !self.probes.is_empty() || self.repaying || self.ordinary.is_some() {
            return None;
        }
        let available = u64::try_from(self.refilled(now, rate_bps)).ok()?;
        let mut count = 0;
        let mut total = 0_u64;
        let mut before_tail = 0;
        let mut tail = None;
        for packet in &self.queue {
            if packet.kind != PacketKind::Media
                || packet.flags & crate::media::FLAG_PARITY != 0
                || packet.fragment.is_none_or(|(id, _)| id != frame)
            {
                break;
            }
            before_tail = total;
            if before_tail >= available {
                return None; // 本来就会拆批，不延长大帧。
            }
            tail = packet.fragment;
            total = total.checked_add(packet.body_bytes())?;
            count += 1;
        }
        if count < MIN_ARRIVED_TO_RAISE || total < MIN_LENGTH || rate_bps == 0 {
            return None;
        }
        // 帧太短，按当前速率不足一拍时不人为拖慢。
        let tick = rate_bps.checked_mul(PACER_TICK_US)?.div_ceil(8_000_000);
        tail.filter(|_| before_tail >= tick)
    }

    fn tail_due(&self) -> Option<Time> {
        let tail = self.measurement_tail?;
        tail.matches(self.queue.front()?).then_some(tail.due)
    }

    /// 同一条出队路径向仿真提供回填前、回填后、出队后的值。
    pub fn dispatch(&mut self, now: Time, rate_bps: u64) -> Dispatch {
        self.repay();
        let batch = self.dispatch_scoped(now, rate_bps, None);
        if batch.credit.ready > 0 {
            self.repaying = false;
        }
        batch
    }

    /// 高于普通出队速率的余量只允许用于同一帧的原片。结尾不够一桶时丢弃
    /// 正余额，欠下的包仍须下次偿还。不能用余量发校验、重传或下一帧。
    pub(crate) fn dispatch_scoped(
        &mut self,
        now: Time,
        rate_bps: u64,
        original: Option<u32>,
    ) -> Dispatch {
        self.dispatch_limited(now, rate_bps, original, i64::MAX)
    }

    fn dispatch_limited(
        &mut self,
        now: Time,
        rate_bps: u64,
        original: Option<u32>,
        limit: i64,
    ) -> Dispatch {
        let last = self.last;
        let before = self.tokens;
        let queued_packets = self.queue.len();
        self.tokens = self.refilled(now, rate_bps).min(limit);
        self.last = now;
        let ready = self.tokens;
        let mut packets = Vec::new();
        if original.is_some() || !self.pop_probes(now, &mut packets) {
            self.pop_media(&mut packets, original);
        }
        if original.is_some() {
            if packets.is_empty() {
                // 还没到交网时机就被唤醒。若下一刻插入重传，不可用原片的
                // 短时速率替它抵债。保留原时钟，让下一次按当时的速率重算。
                self.last = last;
                self.tokens = before;
            } else {
                self.tokens = self.tokens.min(0);
            }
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

    fn pop_media(&mut self, out: &mut Vec<Outgoing>, original: Option<u32>) {
        while self.tokens > 0 && (original.is_none() || self.original_frame() == original) {
            if let Some(due) = self.tail_due() {
                if self.last < due {
                    break;
                }
                self.measurement_tail = None;
            }
            let Some(o) = self.queue.pop_front() else {
                break;
            };
            self.tokens = self
                .tokens
                .saturating_sub(i64::try_from(o.body.len()).unwrap_or(i64::MAX));
            out.push(o);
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
        let earliest = self.tail_due().unwrap_or(Time::ZERO);
        if self.tokens > 0 {
            return Some(now.max(earliest));
        }
        let deficit =
            u64::try_from(self.tokens.saturating_neg().saturating_add(1)).unwrap_or(u64::MAX);
        let bps = rate_bps.max(1);
        let wait = deficit.saturating_mul(8_000_000).div_ceil(bps);
        Some(self.last.plus(wait.max(1)).max(earliest))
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

    fn repairs(n: usize) -> Vec<Outgoing> {
        let mut packets = pkt(n);
        for packet in &mut packets {
            packet.kind = PacketKind::Retransmit;
        }
        packets
    }

    fn original(id: u32) -> Outgoing {
        Outgoing {
            flags: 0,
            body: vec![0; 1000],
            kind: PacketKind::Media,
            fragment: Some((id, 0)),
        }
    }

    fn train(n: u16) -> Vec<Outgoing> {
        (0..n)
            .map(|i| Outgoing {
                fragment: Some((7, i)),
                ..original(7)
            })
            .collect()
    }

    fn parity(id: u32) -> Outgoing {
        Outgoing {
            flags: crate::media::FLAG_PARITY,
            ..original(id)
        }
    }

    #[test]
    fn parity_waits_a_real_tick_without_delaying_the_matching_original() {
        let mut p = Pacer::new(Time::ZERO);
        let rate = 800_000;
        let pair = vec![original(7), parity(7)];
        p.push(pair.clone());
        assert_eq!(
            p.clone().dispatch_measurement(Time::ZERO, rate).packets,
            pair
        );
        let now = Time(50_000);
        let first = p.dispatch_parity_measurement(now, rate);
        assert_eq!(first.packets, vec![original(7)]);
        assert_eq!(first.credit.after, first.credit.ready - 1000);
        assert_eq!(p.reserved().parity, 1000);
        assert_eq!(p.reserved().original, 0);
        let due = now.plus(4_000);
        assert_eq!(p.parity_measurement(), parity(7).fragment);
        assert_eq!(p.next_due(now, rate), Some(due));
        assert!(p
            .dispatch_parity_measurement(now.plus(3_999), rate)
            .packets
            .is_empty());
        assert_eq!(p.next_due(now.plus(3_999), rate), Some(due));
        let last = p.dispatch(due, rate);
        assert_eq!(p.parity_measurement(), None);
        assert_eq!(last.packets, vec![parity(7)]);
        assert_eq!(last.credit.after, last.credit.ready - 1000);
        assert!(p.is_empty() && p.measurement_tail.is_none());
    }

    #[test]
    fn parity_measurement_requires_an_isolated_pair_and_normal_credit() {
        let rate = 800_000;
        for packets in [
            vec![original(7), parity(8)],
            vec![original(7), parity(7), original(8)],
            vec![original(7), parity(7), parity(7)],
            vec![parity(7), original(7)],
            vec![
                original(7),
                Outgoing {
                    kind: PacketKind::Retransmit,
                    ..parity(7)
                },
            ],
            train(2),
            train(3),
        ] {
            let mut p = Pacer::new(Time::ZERO);
            p.push(packets);
            let mut legacy = p.clone();
            let expected = legacy.dispatch_measurement(Time::ZERO, rate);
            let actual = p.dispatch_parity_measurement(Time::ZERO, rate);
            assert_eq!(actual.packets, expected.packets);
            assert_eq!(actual.credit, expected.credit);
            assert_eq!(
                p.next_due(Time::ZERO, rate),
                legacy.next_due(Time::ZERO, rate)
            );
        }
        let mut p = Pacer::new(Time::ZERO);
        p.push(vec![original(7), parity(7)]);
        p.push_probe(ProbeCluster {
            id: 1,
            target_bps: rate,
            packets: 1,
        });
        let batch = p.dispatch_parity_measurement(Time::ZERO, rate);
        assert_eq!(batch.packets.len(), 3);
        assert_eq!(batch.packets[0].kind, PacketKind::Probe(1));
        assert!(p.is_empty());

        let mut p = Pacer::new(Time::ZERO);
        p.tokens = 1000;
        p.push(vec![original(7), parity(7)]);
        let first = p.dispatch_parity_measurement(Time::ZERO, rate);
        assert_eq!(first.credit.after, 0);
        assert!(p.measurement_tail.is_none());
        assert_eq!(p.next_due(Time::ZERO, rate), Some(Time(10)));
        assert!(p.dispatch(Time(9), rate).packets.is_empty());
    }

    #[test]
    fn repair_preempts_parity_but_cannot_fund_it_with_borrowed_tokens() {
        let rate = 800_000;
        let mut p = Pacer::new(Time::ZERO);
        p.tokens = 1001;
        p.push(vec![original(7), parity(7)]);
        let first = p.dispatch_parity_measurement(Time::ZERO, rate);
        assert_eq!(first.credit.after, 1);
        assert_eq!(
            p.next_due(Time::ZERO, rate),
            Some(Time(crate::framecc::MIN_SPAN_US))
        );
        let repair = Outgoing {
            kind: PacketKind::Retransmit,
            ..original(7)
        };
        p.push_front(vec![repair.clone()]);
        assert!(p.measurement_tail.is_none());
        let sent = p.dispatch(Time::ZERO, rate);
        assert_eq!(sent.packets, vec![repair]);
        assert_eq!(sent.credit.after, -999);
        assert!(p.dispatch(Time(2000), rate).packets.is_empty());
        assert_eq!(p.next_due(Time(2000), rate), Some(Time(10_000)));
        assert_eq!(p.dispatch(Time(10_000), rate).packets, vec![parity(7)]);
    }

    #[test]
    fn retiring_parity_or_changing_route_cancels_the_measurement_clock() {
        let rate = 800_000;
        let mut p = Pacer::new(Time::ZERO);
        p.push(vec![original(7), parity(7)]);
        assert_eq!(
            p.dispatch_parity_measurement(Time::ZERO, rate).packets,
            vec![original(7)]
        );
        let mut retired = p.clone();
        assert_eq!(retired.retain(|_| false), 1);
        assert!(retired.is_empty() && retired.measurement_tail.is_none());
        let mut expired = p.clone();
        expired.backlog_expired(Time(100), rate);
        assert_eq!(expired.next_due(Time(100), rate), Some(Time(100)));
        assert_eq!(expired.dispatch(Time(100), rate).packets, vec![parity(7)]);
        p.change_route(Time(100));
        assert_eq!(p.next_due(Time(100), rate), Some(Time(110)));
        assert!(p.dispatch(Time(100), rate).packets.is_empty());
        assert_eq!(p.dispatch(Time(110), rate).packets, vec![parity(7)]);
    }

    #[test]
    fn measurement_uses_real_dispatch_time_and_ordinary_credit() {
        let mut p = Pacer::new(Time::ZERO);
        p.push(train(6));
        let rate = 8_000_000;
        let first = p.dispatch_measurement(Time::ZERO, rate);
        assert_eq!(first.packets.len(), 5);
        assert_eq!(first.credit.ready, 10_000);
        assert_eq!(first.credit.after, 5000);
        let mut sent = first.packets.len();
        let mut at = Time::ZERO;
        while let Some(next) = p.next_due(at, rate) {
            assert!(next > at);
            at = next;
            sent += p.dispatch_measurement(at, rate).packets.len();
        }
        assert_eq!(sent, 6);
        assert_eq!(at, Time(crate::framecc::PACER_TICK_US));
        assert_eq!(p.tokens, 6000);
        assert!(p.ordinary.is_none());
    }

    #[test]
    fn a_repair_can_take_ordinary_credit_while_the_measurement_tail_waits() {
        let mut p = Pacer::new(Time::ZERO);
        let rate = 1_000_000;
        let mut packets = train(3);
        for packet in &mut packets {
            packet.body.resize(1200, 0);
        }
        p.push(packets);
        let first = p.dispatch_measurement(Time::ZERO, rate);
        assert_eq!(first.credit.after, 2400);
        let due = Time(crate::framecc::PACER_TICK_US);
        assert_eq!(p.next_due(Time::ZERO, rate), Some(due));
        let mut repair = original(7);
        repair.kind = PacketKind::Retransmit;
        repair.fragment = Some((7, 2));
        repair.body.resize(1200, 0);
        p.push_front(vec![repair]);
        assert_eq!(p.next_due(Time::ZERO, rate), Some(Time::ZERO));
        let batch = p.dispatch(Time::ZERO, rate);
        assert_eq!(batch.packets.len(), 1);
        assert_eq!(batch.packets[0].kind, PacketKind::Retransmit);
        assert_eq!(batch.credit.after, 1200);
        assert!(p.dispatch(Time(1000), rate).packets.is_empty());
        assert_eq!(p.next_due(Time(1000), rate), Some(due));
        assert_eq!(p.dispatch(due, rate).credit.after, 250);
        assert!(p.is_empty());
    }

    #[test]
    fn measurement_leaves_short_large_and_unrelated_batches_alone() {
        let rate = 8_000_000;
        for packets in [train(2), train(12), repairs(6), pkt(6)] {
            let mut p = Pacer::new(Time::ZERO);
            p.push(packets);
            let normal = p.clone().dispatch(Time::ZERO, rate);
            let measured = p.dispatch_measurement(Time::ZERO, rate);
            assert_eq!(normal.credit, measured.credit);
            assert_eq!(normal.packets.len(), measured.packets.len());
        }
        let mut p = Pacer::new(Time::ZERO);
        p.push(train(3));
        // 能量到的跨度不足一拍，不能通过拖慢首片制造跨度。
        assert_eq!(
            p.dispatch_measurement(Time::ZERO, 16_000_000).packets.len(),
            3
        );
    }

    #[test]
    fn borrowed_credit_always_advances_virtual_time_or_sends_a_packet() {
        let mut p = Pacer::new(Time::ZERO);
        p.tokens = 0;
        p.push((0..100).map(|_| original(7)).collect());
        let mut now = Time::ZERO;
        let normal = 7_840_000;
        for _ in 0..150 {
            let burst = p.may_advance(7, normal);
            let rate = if burst { normal * 2 } else { normal };
            let Some(next) = p.next_due(now, rate) else {
                break;
            };
            let batch = if burst {
                p.advance_original(next, 7, normal, rate)
            } else {
                p.dispatch(next, rate)
            };
            assert!(!batch.packets.is_empty() || next > now);
            now = next;
        }
        assert!(p.is_empty());
    }

    #[test]
    fn one_backlogged_frame_cannot_borrow_the_same_cap_twice() {
        let mut p = Pacer::new(Time::ZERO);
        p.push((0..300).map(|_| original(7)).collect());
        let mut sent = 0;
        for t in [0, 6_000, 12_000] {
            sent += p
                .advance_original(Time(t), 7, 40_000_000, 80_000_000)
                .packets
                .len() as u64;
            assert!(sent * 1000 <= 100_000 + 5 * t);
        }
    }

    #[test]
    fn borrowed_original_credit_is_repaid_before_the_next_frame() {
        let mut p = Pacer::new(Time::ZERO);
        p.tokens = 0;
        p.push(vec![original(7), original(7), original(8)]);
        assert_eq!(p.original_bytes(7), 2000);
        let first = p.advance_original(Time(1000), 7, 8_000_000, 16_000_000);
        assert_eq!(first.packets.len(), 2);
        assert_eq!(p.tokens, -1000);
        assert!(p.dispatch(Time(2000), 8_000_000).packets.is_empty());
        assert_eq!(p.dispatch(Time(2001), 8_000_000).packets.len(), 1);
    }

    #[test]
    fn a_short_train_cannot_fund_parity_a_repair_or_the_next_frame() {
        for second in [
            original(9),
            Outgoing {
                flags: crate::media::FLAG_PARITY,
                ..original(8)
            },
            Outgoing {
                kind: PacketKind::Retransmit,
                ..original(8)
            },
        ] {
            let mut pacer = Pacer::new(Time::ZERO);
            pacer.push(vec![original(8), second]);
            let now = Time(10_000);
            let first = pacer.dispatch_scoped(now, 80_000_000, Some(8));
            assert_eq!(first.packets.len(), 1);
            assert_eq!(first.credit.after, 0);
            assert!(pacer.dispatch(now, 8_000_000).packets.is_empty());
            assert_eq!(pacer.dispatch(now.plus(1), 8_000_000).packets.len(), 1);
        }
    }

    #[test]
    fn an_early_poll_cannot_pay_debt_for_a_later_repair() {
        let mut p = Pacer::new(Time::ZERO);
        p.tokens = 0;
        p.push(vec![original(8), original(8)]);
        let first = p.dispatch_scoped(Time(10), 80_000_000, Some(8));
        assert_eq!(first.credit.after, -900);
        let early = p.dispatch_scoped(Time(90), 80_000_000, Some(8));
        assert!(early.packets.is_empty());
        assert_eq!(early.credit.after, -900);
        assert_eq!(p.next_due(Time(90), 80_000_000), Some(Time(101)));
        p.push_front(repairs(1));
        assert_eq!(p.next_due(Time(90), 8_000_000), Some(Time(911)));
        assert!(p.dispatch(Time(910), 8_000_000).packets.is_empty());
        assert_eq!(p.dispatch(Time(911), 8_000_000).packets.len(), 1);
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
