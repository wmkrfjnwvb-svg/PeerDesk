//! 按拍放行的闸门（tick gate）：一串包里前几个马上走，其余的等到下一个整拍才放行，放行受令牌桶限速。
//!
//! # 为什么有这一层
//!
//! 2026-12-05 实测（Windows 被控端 → Mac 控制端，公网直连，约 20 Mbps），4943 帧：
//! - 一帧不超过 3 个包（约 3.4 KB）时几乎从不拆开（到达跨度 ≥ 0.5 ms 的不到 7%）；第 4 个包起 92–97% 被拆开；
//! - 拆开后的跨度在 0–10 ms 上均匀分布，和帧大小无关（4 KB 到 15 KB 每 1 KB 一组，中位都是 4.0–5.5 ms），
//!   和离上一帧多久、当时的码率估计也无关；
//! - 被拖住的那部分的到达时刻落在严格 10.000 ms 周期的格子上（15 秒窗内 Rayleigh 集中程度 0.57–0.92，
//!   别的周期都低于 0.1），格子的时钟和发送那台机器一致；
//! - 更大的帧：整拍时一下放出约 25 KB，之后按约 20 Mbps 流出。
//!
//! 这不是 Wi-Fi 争用（争用的间隔不会落在固定周期的格子上），是发送那一侧某个按定时器放行的东西。它在哪一层还没定
//! （2026-12-05 的排查，结论要等“原始 UDP 发到机器外面的接收点”的实验）：
//! - 不是 quinn 的节奏器：它每帧开头桶是满的（容量至少 10 个包，`quinn-proto` 的 `connection/pacing.rs`），做不出
//!   “第 4 个包就等”；每拍放出的量也不跟拥塞窗口走；
//! - 不像发送主机：同一台机器上原始 UDP 发到机器外不被挡，网卡上没有第三方过滤驱动，没有 QoS 策略，
//!   系统定时器精度是 15.6 ms（采集时 1 ms），都不是 10 ms；
//! - 最像出口设备上的令牌桶限速：桶深约 3 个包，每个 10 ms 时钟节拍补一次（一拍的量正好是 25 KB = 20 Mbps × 10 ms）。
//!
//! 不管在哪一层，效果一样：小帧的到达跨度和链路容量脱钩。7 KB 的帧可能 0.5 ms 到齐（看上去 100 Mbps），
//! 也可能 9 ms 到齐（看上去 6 Mbps），拿单帧的跨度估容量就会被拉低（#110）。
//! 老的抖动、尖峰都是整包平移，同一帧的包不会在帧内散开，复现不出这个现象。
//!
//! # 模型
//!
//! 一个先进先出的排队点，后面是令牌桶（速率 [`TickGate::rate_bps`]，桶深 [`TickGate::burst_bytes`]，开始时是满的）：
//! - **队列空着**时来的包：这一拍里还没直接放过 [`TickGate::direct_packets`] 个、桶里的令牌也够，就马上走（扣令牌）；
//!   否则等到下一个整拍（`起点 + phase_us + k × tick_us`）才开始放行；
//! - **队列里有包**时来的包排在后面，前一个走了它才走；
//! - 开始放行之后，每个包等桶里攒够它的令牌就走：桶里有多少就一下放出多少，之后按速率流出，不再等整拍；
//! - 一个包要等超过 [`TickGate::max_queue_us`] 才走得了就丢掉（0 是不限）。
//!
//! 所以长期吞吐不超过速率；歇够了之后的一串包是“直接放的几个 + 最多等一拍 + 一桶突发 + 按速率”。
//! 全是整数运算（令牌以“比特 × 10^6”记，和 [`super::Policer`] 一样），没有随机数：拍子的相位由参数给，
//! 包相对拍子的位置由发送时刻决定。
//!
//! # 标定（`docs/research/Q-redesign/data/` 之外的本地数据，过程见提交信息）
//!
//! 把 12-05 实测里每一帧交给 QUIC 的时刻和大小原样喂给这个模型（拍 10 ms、直接放 3 个、桶 25 KB、20 Mbps，
//! 每包 1180 B 加 60 B 包头），按帧大小分组比到达跨度 p10/p50/p90（毫秒，模型 | 实测）：
//!
//! | 帧大小 | 模型 | 实测 |
//! |---|---|---|
//! | 2–5 KB | 0.0 / 1.7 / 8.4 | 0.2 / 2.2 / 8.2 |
//! | 5–10 KB | 0.9 / 4.9 / 8.9 | 1.0 / 4.5 / 9.2 |
//! | 10–20 KB | 1.2 / 5.2 / 9.2 | 1.8 / 5.2 / 9.8 |
//! | 20–50 KB | 3.4 / 8.9 / 15.3 | 3.8 / 9.0 / 16.2 |
//! | 50–100 KB | 16.2 / 24.8 / 35.5 | 14.0 / 23.2 / 38.2 |
//! | 100–200 KB | 38.7 / 47.9 / 73.4 | 38.5 / 50.0 / 72.8 |
//! | 200 KB 以上 | 82.6 / 100.5 / 226.5 | 85.2 / 108.2 / 237.8 |
//!
//! 桶深 20 KB 或 30 KB 时 20–50 KB 那一组的中位变成 10.2 或 7.9 ms，速率 24 Mbps 时 100–200 KB 那一组变成 41.6 ms：
//! 25 KB（正好是一拍的量）和 20 Mbps 最贴。
//!
//! # 在各层里的位置
//!
//! 在瓶颈和丢包之后、传播延迟之前。放在瓶颈之后是因为交叉流量只在瓶颈注入，要求到瓶颈的包按时间先后来，
//! 而闸门会把包往后拖；要“闸门在前、瓶颈在后”就用分段路径，把闸门放在前一段。瓶颈不限速时两种顺序没有区别。闸门里排着的包不算进 `backlog_us`。

use crate::Time;

/// 闸门参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickGate {
    /// 拍子的周期（微秒）。0 按 1 算。
    pub tick_us: u64,
    /// 第一拍离起点多久（微秒）：拍子在 `起点 + phase_us + k × tick_us`。
    pub phase_us: u64,
    /// 队列空着时，一拍里最多直接放过几个包。
    pub direct_packets: u32,
    /// 放行速率（比特每秒）。0 是一个包也放不出去（要等令牌的包都丢）。
    pub rate_bps: u64,
    /// 桶深（字节）：歇够了之后一下能放出这么多。比它大的包永远过不去。
    pub burst_bytes: u64,
    /// 一个包最多等多久（微秒），超过就丢；0 是不限。
    pub max_queue_us: u64,
}

impl TickGate {
    /// 2026-12-05 实测标定出来的那一个（见模块说明）：拍 10 ms，直接放 3 个，桶 25 KB，20 Mbps，最多等 0.5 秒。
    pub const MEASURED_1205: Self = Self {
        tick_us: 10_000,
        phase_us: 0,
        direct_packets: 3,
        rate_bps: 20_000_000,
        burst_bytes: 25_000,
        max_queue_us: 500_000,
    };
}

/// 闸门状态。
#[derive(Debug, Clone, Copy)]
pub struct GateState {
    /// 拍子的起点。
    origin: Time,
    /// 现有令牌（比特 × 10^6）和结算到的时刻。
    tokens: u128,
    settled: Time,
    /// 队列排空的时刻：最后一个放行的包走的时刻。
    free: Time,
    /// 队列空着时直接放过的：（这一拍结束的时刻，个数）。
    direct: (Time, u32),
}

impl GateState {
    /// 新闸门：桶是满的，队列是空的；`origin` 是拍子的起点。
    #[must_use]
    pub fn new(gate: &TickGate, origin: Time) -> Self {
        Self {
            origin,
            tokens: capacity(gate),
            settled: origin,
            free: origin,
            direct: (origin, 0),
        }
    }

    /// `now` 之后的第一个整拍（`now` 正好在拍子上时是下一拍）。
    fn next_tick(&self, gate: &TickGate, now: Time) -> Time {
        let tick = gate.tick_us.max(1);
        let first = self.origin.plus(gate.phase_us);
        if now < first {
            return first;
        }
        let passed = now.since(first) / tick;
        first.plus(passed.saturating_add(1).saturating_mul(tick))
    }

    /// 从 `at` 起，最早什么时候桶里有 `cost` 个令牌；返回（那个时刻，扣掉之后剩的令牌）。放不出去时是 `None`。
    fn tokens_ready(&self, gate: &TickGate, at: Time, cost: u128) -> Option<(Time, u128)> {
        let have = (self.tokens + u128::from(at.since(self.settled)) * u128::from(gate.rate_bps))
            .min(capacity(gate));
        if have >= cost {
            return Some((at, have - cost));
        }
        if gate.rate_bps == 0 || cost > capacity(gate) {
            return None;
        }
        let wait = (cost - have).div_ceil(u128::from(gate.rate_bps));
        Some((at.plus(u64::try_from(wait).unwrap_or(u64::MAX)), 0))
    }

    /// 时刻 `now` 到了一个 `size_bytes` 字节的包：返回它放行的时刻，丢掉时是 `None`（丢掉的包不改状态）。
    /// `now` 不能早于上一次调用的 `now`。
    pub fn arrive(&mut self, gate: &TickGate, now: Time, size_bytes: u64) -> Option<Time> {
        let cost = u128::from(size_bytes) * 8 * 1_000_000;
        let boundary = self.next_tick(gate, now);
        let empty = now >= self.free;
        let direct_used = if self.direct.0 == boundary {
            self.direct.1
        } else {
            0
        };
        // 队列空着、这一拍的直接名额没用完、令牌现成：马上走
        if empty && direct_used < gate.direct_packets {
            if let Some((at, left)) = self.tokens_ready(gate, now, cost) {
                if at == now {
                    self.direct = (boundary, direct_used + 1);
                    self.commit(now, left);
                    return Some(now);
                }
            }
        }
        // 否则：队列空着就等下一拍，队列里有包就排在最后一个后面
        let start = if empty { boundary } else { self.free };
        let (at, left) = self.tokens_ready(gate, start, cost)?;
        if gate.max_queue_us > 0 && at.since(now) > gate.max_queue_us {
            return None;
        }
        self.commit(at, left);
        Some(at)
    }

    fn commit(&mut self, at: Time, tokens: u128) {
        self.tokens = tokens;
        self.settled = at;
        self.free = at;
    }
}

fn capacity(gate: &TickGate) -> u128 {
    u128::from(gate.burst_bytes) * 8 * 1_000_000
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: TickGate = TickGate::MEASURED_1205;
    /// 实测里一个包：1180 B 的数据报加包头。
    const PACKET: u64 = 1_240;

    /// 一串背靠背的包从 `at` 进去，各自什么时候出来（相对 `at`，微秒）。
    fn burst(state: &mut GateState, gate: &TickGate, at: u64, packets: usize) -> Vec<Option<u64>> {
        (0..packets)
            .map(|_| {
                state
                    .arrive(gate, Time(at), PACKET)
                    .map(|t| t.since(Time(at)))
            })
            .collect()
    }

    /// 实测的头一条：不超过 3 个包的帧不拆；第 4 个包起等到下一个整拍，等多久只看离整拍多远。
    #[test]
    fn three_packets_pass_and_the_rest_wait_for_the_tick() {
        for offset in [1u64, 2_500, 9_999] {
            let mut s = GateState::new(&G, Time(0));
            let at = 1_000_000 + offset;
            assert_eq!(burst(&mut s, &G, at, 3), [Some(0), Some(0), Some(0)]);
            let mut s = GateState::new(&G, Time(0));
            let out = burst(&mut s, &G, at, 8);
            let wait = 10_000 - offset;
            assert_eq!(out[..3], [Some(0), Some(0), Some(0)], "{offset}");
            // 桶里还有 25 KB − 3 个包，剩下 5 个包（6.2 KB）在整拍上一起出来
            assert!(
                out[3..].iter().all(|t| *t == Some(wait)),
                "{offset} {out:?}"
            );
        }
        // 正好踩在拍子上来的：直接名额照给，其余的等下一拍（整整一拍）
        let mut s = GateState::new(&G, Time(0));
        let out = burst(&mut s, &G, 1_000_000, 5);
        assert_eq!(out, [Some(0), Some(0), Some(0), Some(10_000), Some(10_000)]);
    }

    /// 大帧：整拍上一下放出桶里剩的，之后按速率流出，不再等整拍。
    #[test]
    fn a_big_burst_drains_the_bucket_then_follows_the_rate() {
        let mut s = GateState::new(&G, Time(0));
        // 50 个包（62 KB），离整拍 4 ms
        let out: Vec<u64> = burst(&mut s, &G, 6_000, 50).into_iter().flatten().collect();
        assert_eq!(out.len(), 50);
        // 整拍时桶是满的（直接放的 3 个扣掉的 3.72 KB，4 ms 里补回 10 KB，封顶 25 KB）：20 个包（24.8 KB）一起出来
        let at_tick = out.iter().filter(|t| **t == 4_000).count();
        assert_eq!(at_tick, 20, "{out:?}");
        // 之后每个包隔 1240 B ÷ 20 Mbps = 496 µs（头一个只差桶里剩的 200 B）
        let rest = &out[23..];
        assert!(
            rest.windows(2).skip(1).all(|w| w[1] - w[0] == 496),
            "{rest:?}"
        );
        // 整串：等 4 ms，再加（62 KB − 3 个直接放的 − 一桶）÷ 20 Mbps
        let total = *out.last().unwrap();
        let want = 4_000 + (50 - 3) * PACKET * 8 / 20 - 25_000 * 8 / 20;
        assert!(total.abs_diff(want) <= 2, "{total} {want}");
        // 排着的时候再来的包接在后面，不享受直接名额
        let late = s.arrive(&G, Time(6_000 + total - 100), PACKET).unwrap();
        assert_eq!(late.since(Time(6_000)), total + 496);
    }

    /// 直接名额一拍一份；队列排空之后，同一拍里不再给，下一拍重新给。
    #[test]
    fn the_direct_allowance_is_per_tick() {
        let mut s = GateState::new(&G, Time(0));
        assert_eq!(burst(&mut s, &G, 100, 2), [Some(0), Some(0)]);
        // 同一拍里稍后再来 2 个：只剩 1 个名额
        assert_eq!(burst(&mut s, &G, 3_000, 2), [Some(0), Some(7_000)]);
        // 下一拍（那个包已经在整拍上走了）：名额回来了
        assert_eq!(burst(&mut s, &G, 12_000, 3), [Some(0), Some(0), Some(0)]);
        // 名额是 0 的闸门：每个包都等整拍
        let strict = TickGate {
            direct_packets: 0,
            ..G
        };
        let mut s = GateState::new(&strict, Time(0));
        assert_eq!(burst(&mut s, &strict, 2_000, 2), [Some(8_000), Some(8_000)]);
    }

    /// 长期吞吐不超过速率：一直以 2 倍速率发，过去的字节数 = 速率 × 时长 + 一桶（误差一个包）；等太久的丢掉。
    #[test]
    fn long_run_throughput_is_the_rate() {
        let mut s = GateState::new(&G, Time(0));
        // 40 Mbps：每 248 µs 一个包，发 2 秒
        let (mut passed, mut dropped, mut last) = (0u64, 0u64, Time(0));
        for i in 0..8_064u64 {
            match s.arrive(&G, Time(i * 248), PACKET) {
                Some(at) => {
                    assert!(at >= last, "出来的顺序和进去的一样");
                    last = at;
                    passed += PACKET;
                }
                None => dropped += 1,
            }
        }
        // 最后一个放行的包走的时刻之前，令牌一共是一桶加速率 × 时长
        let budget = 25_000 + 20_000_000 / 8 * last.micros() / 1_000_000;
        assert!(passed <= budget + PACKET, "{passed} {budget}");
        // 少的那一点：开头等整拍时桶是满的，那几毫秒的令牌没处放；每个包等令牌向上取整到微秒
        assert!(passed + 25_000 >= budget, "{passed} {budget}");
        // 排队到 0.5 秒之后开始丢：没丢的包等的时间都不超过上限
        assert!(dropped > 3_000, "{dropped}");
        assert!(last.micros() <= 8_063 * 248 + 500_000);
        // 低于速率、每串不超过 3 个包的流：一个都不等、一个都不丢
        let mut s = GateState::new(&G, Time(0));
        for frame in 0..600u64 {
            let at = frame * 16_667;
            assert_eq!(burst(&mut s, &G, at, 3), [Some(0), Some(0), Some(0)]);
        }
    }

    /// 边界：拍子有相位；第一拍之前来的等第一拍；比桶大的包、速率为 0 时要等令牌的包过不去，状态不变。
    #[test]
    fn phase_and_impossible_packets() {
        let shifted = TickGate {
            phase_us: 3_000,
            direct_packets: 0,
            ..G
        };
        let mut s = GateState::new(&shifted, Time(50_000));
        // 起点 50 ms，相位 3 ms：拍子在 53、63、73 ms
        assert_eq!(s.arrive(&shifted, Time(50_500), PACKET), Some(Time(53_000)));
        assert_eq!(s.arrive(&shifted, Time(53_000), PACKET), Some(Time(63_000)));
        assert_eq!(s.arrive(&shifted, Time(71_000), PACKET), Some(Time(73_000)));
        // 比桶大的包
        assert_eq!(s.arrive(&shifted, Time(80_000), 25_001), None);
        assert_eq!(s.arrive(&shifted, Time(80_000), PACKET), Some(Time(83_000)));
        // 周期写成 0 按 1 微秒算（不除以零），等于没有拍子
        let no_tick = TickGate {
            tick_us: 0,
            direct_packets: 0,
            ..G
        };
        let mut s = GateState::new(&no_tick, Time(0));
        assert_eq!(s.arrive(&no_tick, Time(700), PACKET), Some(Time(701)));
        // 速率 0：桶里的令牌用完之后一个也放不出去；不限等待时间也一样
        let stuck = TickGate {
            rate_bps: 0,
            burst_bytes: 2 * PACKET,
            max_queue_us: 0,
            ..G
        };
        let mut s = GateState::new(&stuck, Time(0));
        assert_eq!(
            burst(&mut s, &stuck, 5_000, 4),
            [Some(0), Some(0), None, None]
        );
        // 不限等待时间时再久也等
        let patient = TickGate {
            rate_bps: 8_000,
            burst_bytes: PACKET,
            max_queue_us: 0,
            ..G
        };
        let mut s = GateState::new(&patient, Time(0));
        assert_eq!(s.arrive(&patient, Time(1), PACKET), Some(Time(1)));
        // 1240 B 在 1 kB/s 上要 1.24 秒：从整拍（10 ms）起算
        assert_eq!(
            s.arrive(&patient, Time(1), PACKET),
            Some(Time(10_000 + 1_240_000 - 9_999))
        );
    }
}
