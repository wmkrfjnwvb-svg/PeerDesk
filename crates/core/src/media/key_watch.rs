//! 等清晰帧的时候盯着它的包：按收到的样子，到时限还凑不齐，就不再等。
//!
//! 下结论时只有首帧的几个包，看不出丢包有多重。清晰帧有上百个包，传到一半就看得出来。预计收齐的时刻 =
//! 剩下的原片按现在的速度传完 + 补丢包的轮数 × 一轮补发的时间。传送途中丢的，一轮之内就补上了，不占额外时间；
//! 要多等的只有收尾时还缺的那些，每轮剩下丢包率那么多，直到剩不到 [`SPARE_PERMILLE`]。
use super::sharp_start::LIMITED_PERMILLE;
use crate::proto::VideoHeader;
use crate::time::Time;

/// 排在后面的包到了这么久，前面的还没到，才算丢（微秒）：更短的是乱序。
const REORDER_US: u64 = 3_000;
/// 至少看这么多个包、这么久（微秒）才推算：开头几个包的到达间隔不准。
const LEAST_PACKETS: u64 = 16;
const LEAST_SPAN_US: u64 = 5_000;
/// 预计还缺这么多（千分之一个包）以内，就当一个都不缺：平均缺 1.5 个时，八成的情况真要再补一轮。
/// 取小了会把正好赶得上的认成赶不上：12 个种子的 ms-02560（丢包一成，都赶得上）取 0.5 错 4 个，1 错 2 个，1.5 不错；
/// ms-09235（两成半到四成）真赶不上的 7 个都认得出来。
const SPARE_PERMILLE: u64 = 1_500;
/// 最多推算这么多轮补发，再多早就过了时限。
const MOST_ROUNDS: u64 = 16;

/// 一个包在整帧里排第几，和整帧已知有几个包。校验包排在原片后面，自己带着原片数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    pub index: usize,
    pub originals: usize,
    pub parity: usize,
}

impl Place {
    pub fn of(header: &VideoHeader, parity: bool, data: &[u8]) -> Option<Self> {
        let (index, count) = (
            usize::from(header.frag_index),
            usize::from(header.frag_count),
        );
        if !parity {
            return Some(Self {
                index,
                originals: count,
                parity: 0,
            });
        }
        let originals = usize::from(u16::from_be_bytes(*data.first_chunk::<2>()?));
        Some(Self {
            index: originals.saturating_add(index),
            originals,
            parity: count,
        })
    }
}

/// 按现在收到的样子推算的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Forecast {
    /// 预计收齐的时刻。
    pub done: Time,
    /// 丢包率（千分比），已经扣掉样本少带来的误差。
    pub loss_permille: u64,
    pub rounds: u64,
    pub repair_us: u64,
    /// 收得和发得一样快：到得慢是发送端的节奏，链路至少这么快，不能说明它送不完。
    /// 发送端先按包串量到的下限送，一路往上试（见 [`super::sharp_start`]）。
    pub paced: bool,
}

#[derive(Debug)]
pub(super) struct KeyWatch {
    pub frame: u32,
    first: Time,
    /// 最早、最晚发出的时刻（发送端的钟，只看差值）。
    sent: (Time, Time),
    originals: usize,
    parity: usize,
    /// 见过的最靠后的位置加一。
    next: usize,
    /// 跳过去没收到的位置，和跳过的时刻。
    gaps: Vec<(usize, Time)>,
    /// 一共到了几个包，补发的和重复的也算。
    arrived: u64,
    repaired: u64,
    /// 补上一个包用了多久，取见过最短的：长的是补发的包自己又丢了。
    repair_us: Option<u64>,
}

impl KeyWatch {
    pub const fn new(now: Time, sent: Time, frame: u32) -> Self {
        Self {
            frame,
            first: now,
            sent: (sent, sent),
            originals: 0,
            parity: 0,
            next: 0,
            gaps: Vec::new(),
            arrived: 0,
            repaired: 0,
            repair_us: None,
        }
    }

    pub fn on_packet(&mut self, now: Time, sent: Time, place: Place) {
        self.sent = (self.sent.0.min(sent), self.sent.1.max(sent));
        self.arrived = self.arrived.saturating_add(1);
        self.parity = self.parity.max(place.parity);
        self.originals = place.originals;
        if place.index >= self.next {
            // 分片号来自网络，最大 65535，记得下
            self.gaps
                .extend((self.next..place.index).map(|index| (index, now)));
            self.next = place.index.saturating_add(1);
            return;
        }
        let Some(at) = self.gaps.iter().position(|g| g.0 == place.index) else {
            return;
        };
        let (_, skipped) = self.gaps.swap_remove(at);
        let took = now.since(skipped);
        if took > REORDER_US {
            self.repaired = self.repaired.saturating_add(1);
            self.repair_us = Some(self.repair_us.map_or(took, |r| r.min(took)));
        }
    }

    /// 推算什么时候收齐，由调用方和时限比。样本还不够时是 `None`。
    pub fn forecast(&self, now: Time) -> Option<Forecast> {
        let seen = u64::try_from(self.next).unwrap_or(u64::MAX);
        let span = now.since(self.first);
        if seen < LEAST_PACKETS || span < LEAST_SPAN_US {
            return None;
        }
        // 校验包只在补缺时才用等：原片齐了就收齐了
        let needed = self
            .originals
            .saturating_add(self.parity.min(self.gaps.len()));
        let remaining = u64::try_from(needed.saturating_sub(self.next)).unwrap_or(u64::MAX);
        // 补发和重复的包也占了链路，按一共到的包算每个包多久；窄链路上重复的能有一半
        let rest_us = remaining.saturating_mul(span) / seen.max(self.arrived);
        let open = self.gaps.iter().filter(|g| now.since(g.1) > REORDER_US);
        let (missing, oldest) = open.fold((0u64, 0u64), |(n, age), g| {
            (n.saturating_add(1), age.max(now.since(g.1)))
        });
        // 丢的个数减去一个标准差：宁可多等一会儿，也不因为开头运气差就认定赶不上
        let lost = self.repaired.saturating_add(missing);
        let sure = lost.saturating_sub(lost.isqrt());
        let loss_permille = (sure.saturating_mul(1000) / seen).min(999);
        // 还没有补上过的：已经等了这么久，一轮至少这么长
        let repair_us = self.repair_us.unwrap_or(oldest);
        // 传完那一刻还缺多少（千分之一个包）：最后一轮时间里丢的都还没补到；更早丢的只剩补发又丢的
        let window = repair_us.saturating_sub(rest_us);
        let late = self
            .gaps
            .iter()
            .filter(|g| (REORDER_US..window).contains(&now.since(g.1)))
            .count();
        let late = u64::try_from(late).unwrap_or(u64::MAX);
        let recent = remaining.min(repair_us.saturating_mul(seen) / span);
        let mut short = recent
            .saturating_add(missing.saturating_sub(late))
            .saturating_mul(loss_permille)
            .saturating_add(late.saturating_mul(1000));
        let enough = u64::try_from(self.parity)
            .unwrap_or(u64::MAX)
            .saturating_mul(1000)
            .saturating_add(SPARE_PERMILLE);
        let mut rounds = 0;
        while short > enough && rounds < MOST_ROUNDS {
            short = short.saturating_mul(loss_permille) / 1000;
            rounds += 1;
        }
        Some(Forecast {
            done: now.plus(rest_us).plus(rounds.saturating_mul(repair_us)),
            loss_permille,
            rounds,
            repair_us,
            paced: span.saturating_mul(1000)
                <= self
                    .sent
                    .1
                    .since(self.sent.0)
                    .saturating_mul(LIMITED_PERMILLE),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RTT_US: u64 = 60_000;
    const GAP_US: u64 = 1_200;

    /// 136 个原片，每 `every` 个丢一个，丢的一轮之后补到。返回每个包之后的推算。
    fn run(every: u64) -> Vec<(u64, Forecast)> {
        let mut events = Vec::new();
        for i in 0..136u64 {
            let at = i * GAP_US;
            let lost = every > 0 && i % every == 0;
            events.push((if lost { at + RTT_US } else { at }, i));
        }
        events.sort_unstable();
        let mut watch = KeyWatch::new(Time(0), Time(0), 2);
        let mut out = Vec::new();
        for (at, i) in events {
            watch.on_packet(
                Time(at),
                Time(0),
                Place {
                    index: usize::try_from(i).unwrap_or(0),
                    originals: 136,
                    parity: 0,
                },
            );
            out.extend(watch.forecast(Time(at)).map(|f| (at, f)));
        }
        out
    }

    #[test]
    fn a_clean_key_is_expected_when_its_packets_end() {
        for (_, f) in run(0) {
            assert!(f.rounds == 0 && f.loss_permille == 0);
            assert!((150_000..=164_000).contains(&f.done.micros()), "{f:?}");
        }
    }

    #[test]
    fn heavy_loss_needs_more_repair_rounds_than_light_loss() {
        let halfway = |every| {
            let all = run(every);
            all.iter().find(|(at, _)| *at > 90_000).map(|(_, f)| *f)
        };
        let light = halfway(10).filter(|f| f.rounds <= 1);
        let heavy = halfway(3).filter(|f| f.rounds >= 2);
        assert!(light.is_some() && heavy.is_some(), "{light:?} {heavy:?}");
        assert!(heavy.map(|f| f.done) > light.map(|f| f.done.plus(RTT_US / 2)));
    }

    #[test]
    fn a_clean_key_does_not_wait_for_its_parity() {
        let mut watch = KeyWatch::new(Time(0), Time(0), 2);
        for (index, parity) in (0..30).map(|i| (i, 0)).chain([(31, 8)]) {
            let at = Time(u64::try_from(index).unwrap_or(0) * 10_000);
            watch.on_packet(
                at,
                Time(0),
                Place {
                    index,
                    originals: 31,
                    parity,
                },
            );
        }
        // 最后一个原片比第一个校验包晚 1 ms：差的就是它，不是后面 7 个校验包
        let f = watch.forecast(Time(311_000));
        assert_eq!(f.map(|f| (f.done, f.rounds)), Some((Time(311_000), 0)));
    }

    #[test]
    fn repeated_packets_do_not_make_the_link_look_slower() {
        let mut watch = KeyWatch::new(Time(0), Time(0), 2);
        // 前 20 个每个到两遍，每 5 ms 到一个包：剩下 10 个不重复的话再要 50 ms
        for i in 0..40usize {
            watch.on_packet(
                Time(u64::try_from(i).unwrap_or(0) * 5_000),
                Time(0),
                Place {
                    index: i / 2,
                    originals: 30,
                    parity: 0,
                },
            );
        }
        let done = watch.forecast(Time(200_000)).map(|f| f.done);
        assert_eq!(done, Some(Time(250_000)));
    }

    #[test]
    fn packets_out_of_order_are_not_losses() {
        let mut watch = KeyWatch::new(Time(0), Time(0), 2);
        for i in (0..40usize).step_by(2) {
            for index in [i + 1, i] {
                let at = Time(u64::try_from(i).unwrap_or(0) * 1_000 + u64::from(index == i) * 500);
                watch.on_packet(
                    at,
                    Time(0),
                    Place {
                        index,
                        originals: 40,
                        parity: 0,
                    },
                );
            }
        }
        let f = watch.forecast(Time(39_000));
        assert_eq!(f.map(|f| (f.loss_permille, f.rounds)), Some((0, 0)));
    }
}
