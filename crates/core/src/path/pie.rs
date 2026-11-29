//! DOCSIS-PIE（RFC 8034 附录 A）：DOCSIS 3.1 规范要求线缆调制解调器在上行实现的 AQM
//! （RFC 8034 第 2 节：“CableLabs' DOCSIS 3.1 specification [DOCSIS_3.1] mandates that cable modems implement a specific
//! variant of the Proportional Integral controller Enhanced (PIE) AQM algorithm”；DOCSIS 3.0 是“recommend”）。
//!
//! 按 RFC 8034 附录 A 的伪代码写（只看原文的算法，代码是自己写的）：
//! - 控制环每 16 ms（`INTERVAL`）按排队时长和它的变化更新丢包概率：`p = A·(qdelay − 目标) + B·(qdelay − 上次)`，
//!   A = 0.25、B = 2.5，按现在的概率大小缩放，概率 ≥ 0.1 时一次最多加 0.02；两次排队都低于 5 ms 时乘 0.98 衰减，
//!   超过 200 ms 时直接加 0.02；上限 0.85 × 1024 / 64；
//! - 入队时判丢：突发保护期（第一次丢之后 142 ms）里不丢；队列不到缓冲的 1/3 时（INACTIVE）不丢；
//!   按包长缩放概率（÷ 1024 字节，上限 0.85），累计概率小于 0.85 不丢、到 8.5 一定丢、中间按概率丢；
//!   排队低于目标一半且概率小于 0.2、或者队列不到两个平均包时不丢；
//! - 三个状态：INACTIVE → QUIESCENT（队列过了 1/3）→ ACTIVE（第一次丢，开始 150 ms 的突发保护）→ QUIESCENT（概率衰减到 0、
//!   两次排队都低于目标一半）→ INACTIVE（安静满 1 秒）。
//!
//! 和原文的差别（我们的瓶颈模型里没有的东西）：
//! - 原文的排队时长按令牌桶算（`queue_.byte_length()` ÷ PEAK_RATE 或 MSR）。我们的瓶颈没有令牌桶，排队时长直接用
//!   “链路什么时候空出来 − 现在”，和原文在匀速、令牌用完时的 `字节 ÷ MSR` 是同一个量；
//! - 控制环不单独排事件：每个包到达时，把到这一刻为止该跑的那几次更新补跑完（每次用那一刻的排队时长），结果和按时跑一样；
//! - 概率用整数定点（单位 10⁻¹²），时间用微秒，只有加减乘除，跨平台逐位相同。

/// 概率的定点单位：1 = 10⁻¹²。
const ONE: i128 = 1_000_000_000_000;
/// 控制环的间隔（微秒）。
pub const INTERVAL_US: u64 = 16_000;
/// 突发保护（微秒）：150 ms 减去 8 ms 的更新误差。
const MAX_BURST_US: u64 = 142_000;
/// 安静多久回到 INACTIVE（微秒）。
const BURST_RESET_TIMEOUT_US: u64 = 1_000_000;
const MEAN_PKTSIZE: i128 = 1024;
const MIN_PKTSIZE: i128 = 64;
/// 0.85
const PROB_LOW: i128 = ONE * 85 / 100;
/// 8.5
const PROB_HIGH: i128 = ONE * 85 / 10;
const LATENCY_LOW_US: u64 = 5_000;
const LATENCY_HIGH_US: u64 = 200_000;
/// RFC 8034 第 4.1 节的默认目标（微秒）：“If not explicitly set by the operator, the modem will use 10 ms”。
pub const DEFAULT_TARGET_US: u64 = 10_000;

/// AQM 的状态（RFC 8034 第 4.3 节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// 队列一直不到缓冲的 1/3，不主动丢。
    Inactive,
    /// 过渡。
    Quiescent,
    /// 正常丢（突发保护期之后）。
    Active,
}

/// DOCSIS-PIE 的状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pie {
    target_us: u64,
    drop_prob: i128,
    accu_prob: i128,
    qdelay_old_us: u64,
    burst_allowance_us: u64,
    burst_reset_us: u64,
    state: State,
    /// 下一次控制环更新的时刻（微秒）。
    next_update_us: u64,
}

impl Pie {
    /// 新的；`target_us` 是目标排队时长，`now_us` 是开始的时刻（第一次更新在一个间隔之后）。
    #[must_use]
    pub const fn new(target_us: u64, now_us: u64) -> Self {
        Self {
            target_us,
            drop_prob: 0,
            accu_prob: 0,
            qdelay_old_us: 0,
            burst_allowance_us: 0,
            burst_reset_us: 0,
            state: State::Inactive,
            next_update_us: now_us + INTERVAL_US,
        }
    }

    /// 现在的丢包概率（10⁻¹² 为单位），测试和诊断用。
    #[must_use]
    pub const fn drop_prob(&self) -> i128 {
        self.drop_prob
    }

    /// 现在的状态。
    #[must_use]
    pub const fn state(&self) -> State {
        self.state
    }

    /// 把到 `now_us` 为止该跑的控制环更新补跑完；`backlog_us(t)` 给出 `t` 时刻的排队时长。
    pub fn catch_up(&mut self, now_us: u64, backlog_us: impl Fn(u64) -> u64) {
        // 长时间空闲之后最多补这么多次：概率早就衰减到 0、状态早就回到 INACTIVE，再多补结果也一样
        let mut budget = 200u32;
        while self.next_update_us <= now_us {
            if budget == 0 {
                self.next_update_us = now_us - (now_us - self.next_update_us) % INTERVAL_US;
                break;
            }
            budget -= 1;
            let t = self.next_update_us;
            self.update(backlog_us(t));
            self.next_update_us = t + INTERVAL_US;
        }
    }

    /// 一次控制环（附录 A.2 的 `calculate_drop_prob`）。
    fn update(&mut self, qdelay_us: u64) {
        if self.burst_allowance_us > 0 {
            self.drop_prob = 0;
            self.burst_allowance_us = self.burst_allowance_us.saturating_sub(INTERVAL_US);
        } else {
            // p = A·(qdelay − 目标) + B·(qdelay − 上次)，延迟按秒：Δµs × 10⁻⁶ × ONE = Δµs × 10⁶
            let q = i128::from(qdelay_us);
            let mut p = (q - i128::from(self.target_us)) * 1_000_000 / 4
                + (q - i128::from(self.qdelay_old_us)) * 2_500_000;
            let d = self.drop_prob;
            p = if d < ONE / 1_000_000 {
                p / 2048
            } else if d < ONE / 100_000 {
                p / 512
            } else if d < ONE / 10_000 {
                p / 128
            } else if d < ONE / 1_000 {
                p / 32
            } else if d < ONE / 100 {
                p / 8
            } else if d < ONE / 10 {
                p / 2
            } else if d < ONE {
                p * 2
            } else if d < ONE * 10 {
                p * 8
            } else {
                p * 32
            };
            if d >= ONE / 10 && p > ONE / 50 {
                p = ONE / 50;
            }
            self.drop_prob += p;
            if qdelay_us < LATENCY_LOW_US && self.qdelay_old_us < LATENCY_LOW_US {
                self.drop_prob = self.drop_prob * 98 / 100;
            } else if qdelay_us > LATENCY_HIGH_US {
                self.drop_prob += ONE / 50;
            }
            self.drop_prob = self
                .drop_prob
                .clamp(0, PROB_LOW * MEAN_PKTSIZE / MIN_PKTSIZE);
        }
        let half = self.target_us / 2;
        let quiet = qdelay_us < half
            && self.qdelay_old_us < half
            && self.drop_prob == 0
            && self.burst_allowance_us == 0;
        match self.state {
            State::Active if quiet => {
                self.state = State::Quiescent;
                self.burst_reset_us = 0;
            }
            State::Quiescent if quiet => {
                self.burst_reset_us += INTERVAL_US;
                if self.burst_reset_us > BURST_RESET_TIMEOUT_US {
                    self.burst_reset_us = 0;
                    self.state = State::Inactive;
                }
            }
            State::Quiescent => self.burst_reset_us = 0,
            State::Active | State::Inactive => {}
        }
        self.qdelay_old_us = qdelay_us;
    }

    /// 队列满了丢了一个包（附录 A.3 `enque` 的第一支）：累计概率清零。
    pub fn tail_dropped(&mut self) {
        self.accu_prob = 0;
    }

    /// 入队前判丢（附录 A.3 的 `drop_early`）：`queue_bytes` 是现在队列里的字节，`buffer_bytes` 是缓冲大小，
    /// `draw` 是 `[0, 10¹²)` 里均匀的一个数（只在要按概率丢时才用，见 [`Self::needs_draw`]）。返回要不要丢。
    pub fn drop_early(
        &mut self,
        size_bytes: u64,
        queue_bytes: u64,
        buffer_bytes: u64,
        draw: impl FnOnce() -> u64,
    ) -> bool {
        if self.burst_allowance_us > 0 {
            return false;
        }
        if self.drop_prob == 0 {
            self.accu_prob = 0;
        }
        if self.state == State::Inactive {
            if queue_bytes < buffer_bytes / 3 {
                return false;
            }
            self.state = State::Quiescent;
        }
        let p1 = (self.drop_prob * i128::from(size_bytes) / MEAN_PKTSIZE).min(PROB_LOW);
        self.accu_prob += p1;
        if (self.qdelay_old_us < self.target_us / 2 && self.drop_prob < ONE / 5)
            || i128::from(queue_bytes) <= 2 * MEAN_PKTSIZE
        {
            return false;
        }
        if self.accu_prob < PROB_LOW {
            return false;
        }
        if self.accu_prob < PROB_HIGH && i128::from(draw()) > p1 {
            return false;
        }
        self.accu_prob = 0;
        if self.state == State::Quiescent {
            self.state = State::Active;
            self.burst_allowance_us = MAX_BURST_US;
        }
        true
    }

    /// 按概率丢时用的随机数的范围（`[0, 这个数)`）。
    #[must_use]
    pub const fn draw_range() -> u64 {
        1_000_000_000_000
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// 控制环：排队一直高于目标时概率涨上去，回到 5 ms 以下时衰减；突发保护期里概率是 0；状态按 RFC 的规则走。
    #[test]
    fn the_control_loop_follows_rfc_8034() {
        let mut p = Pie::new(DEFAULT_TARGET_US, 0);
        // 一直 30 ms 的排队：概率单调涨
        let mut last = 0;
        for k in 1..=50u64 {
            p.catch_up(k * INTERVAL_US, |_| 30_000);
            assert!(p.drop_prob() >= last, "{k}");
            last = p.drop_prob();
        }
        assert!(last > ONE / 100, "{last}");
        // 队列很小时不丢（INACTIVE，不到缓冲的 1/3）
        assert!(!p.drop_early(1_000, 10_000, 100_000, || 0));
        assert_eq!(p.state(), State::Inactive);
        // 过了 1/3：进 QUIESCENT；累计到 0.85 以后按概率丢（这里随机数给 0，一定丢），丢了以后进 ACTIVE、开始突发保护
        let mut dropped = false;
        for _ in 0..10_000 {
            if p.drop_early(1_500, 60_000, 100_000, || 0) {
                dropped = true;
                break;
            }
        }
        assert!(dropped);
        assert_eq!(p.state(), State::Active);
        // 突发保护期里不丢，控制环把概率清 0
        assert!(!p.drop_early(1_500, 60_000, 100_000, || 0));
        let t = 50 * INTERVAL_US;
        p.catch_up(t + INTERVAL_US, |_| 30_000);
        assert_eq!(p.drop_prob(), 0);
        // 保护期过去以后，排队回到 1 ms：概率衰减到 0，两次低于目标一半 → QUIESCENT，再安静 1 秒 → INACTIVE
        p.catch_up(t + 20 * INTERVAL_US, |_| 30_000);
        assert!(p.drop_prob() > 0);
        p.catch_up(t + 2_000 * INTERVAL_US, |_| 1_000);
        assert_eq!(p.drop_prob(), 0);
        assert_eq!(p.state(), State::Inactive);
        // 累计概率到 8.5 一定丢、按包长缩放、满了以后清零
        let mut q = Pie::new(DEFAULT_TARGET_US, 0);
        q.catch_up(2_000 * INTERVAL_US, |_| 300_000);
        assert!(q.drop_prob() > ONE);
        q.tail_dropped();
        assert!(
            !q.drop_early(64, 1_000, 100_000, || 0),
            "不到两个平均包不丢"
        );
        let draws = std::cell::Cell::new(0);
        let mut n = 0;
        while !q.drop_early(1_500, 80_000, 100_000, || {
            draws.set(draws.get() + 1);
            Pie::draw_range() - 1
        }) {
            n += 1;
            assert!(n < 100);
        }
        assert!(draws.get() > 0, "累计在 0.85 和 8.5 之间时按概率丢");
    }

    /// 长时间空闲之后只补有限次，结果和补满一样（概率 0、INACTIVE）。
    #[test]
    fn a_long_idle_gap_is_bounded() {
        let mut p = Pie::new(DEFAULT_TARGET_US, 0);
        p.catch_up(100 * INTERVAL_US, |_| 50_000);
        p.catch_up(1_000_000_000, |_| 0);
        assert_eq!(p.drop_prob(), 0);
        assert_eq!(p.state(), State::Inactive);
        assert!(p.next_update_us > 1_000_000_000 - INTERVAL_US);
        assert!(p.next_update_us <= 1_000_000_000 + INTERVAL_US);
    }
}
