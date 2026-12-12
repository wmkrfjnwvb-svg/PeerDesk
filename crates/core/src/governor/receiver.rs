//! 协商后才有的解码线程预算。只用两端各自的时间差，不从画面到达间隔推算解码速度。

use super::FpsGovernor;
use crate::stage_feedback::{DecodeResult, DurationUs, Record};
use crate::video::{Codec, FrameHeader};
use crate::Time;

// 报告自身排队和失联各限 250 ms；另用本地首片提交到反馈的总耗时挡住网络迟到。
const FRESH_US: u64 = 250_000;
const SUBMIT_LIMIT_US: u64 = 500_000;
// 超过现有策略最低 5 fps 间隔的单次解码，无法用于此高帧率实验。
const MAX_SERVICE_US: u32 = 200_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sample {
    queue: u32,
    service: u32,
    expires: Time,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cadence {
    interval: u32,
    next: Time,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ReceiverBudget {
    format: Option<(Codec, u16, u16)>,
    first_frame: u32,
    expires: Time,
    history: [Option<Sample>; 2],
    cadence: Option<Cadence>,
}

impl ReceiverBudget {
    pub(super) fn limit(&self, local: u32) -> u32 {
        self.cadence
            .map_or(local, |c| local.min(1_000_000 / c.interval))
    }

    pub(super) fn due(&self, now: Time) -> bool {
        now >= self.expires || self.cadence.is_none_or(|c| now >= c.next)
    }

    pub(super) fn sent(&mut self, start: Time) {
        if let Some(c) = &mut self.cadence {
            // 采集拍可能长于半个解码周期。只要没错过下一整拍，就按原时限推进，
            // 否则 60 fps 采集、20 ms 解码会每秒少发约 5 帧。错过整拍后从实际开始重算。
            let interval = u64::from(c.interval);
            let next = c.next.plus(interval);
            c.next = if start >= next {
                start.plus(interval)
            } else {
                next
            };
        }
    }

    fn update(&mut self, now: Time, s: Sample, local: u32, last: Time) {
        let [a, b] = self.history;
        self.history = [b, Some(s)];
        let (Some(a), Some(b)) = (a, b) else { return };
        if now >= a.expires || now >= b.expires {
            return;
        }
        // 打断后孤立的一两帧即使有效，也不为先前的结论续期。
        self.expires = s.expires;
        let mut times = [a.service, b.service, s.service];
        times.sort_unstable();
        let [fastest, median, _] = times;
        let local_interval = 1_000_000_u32.div_ceil(local);
        if median <= local_interval {
            self.cadence = None;
            return;
        }
        // 变快时跟随中位数恢复。变慢必须连续三帧服务超时，且队列不降、已积压一帧。
        if let Some(c) = &mut self.cadence {
            if median == c.interval {
                return;
            }
            if median < c.interval {
                c.interval = median;
                c.next = c.next.min(last.plus(u64::from(median)));
                return;
            }
        }
        if fastest > local_interval && a.queue <= b.queue && b.queue <= s.queue && s.queue >= median
        {
            // 只在积压首次证实时让出已知积压中的一拍，以后按服务时间走。
            let drain = if self.cadence.is_none() { median } else { 0 };
            self.cadence = Some(Cadence {
                interval: median,
                next: last.plus(u64::from(median) + u64::from(drain)),
            });
        }
    }
}

impl Sample {
    fn fresh(
        now: Time,
        submitted: Time,
        record: Record,
        age: DurationUs,
        continuing: bool,
    ) -> Option<Self> {
        let Record::ReceiveDone {
            identity,
            result: DecodeResult::Picture,
            queue,
            service,
            ..
        } = record
        else {
            return None;
        };
        let queue = queue.get()?;
        let service = service.get()?;
        let age = u64::from(age.get()?);
        let elapsed = now.since(submitted);
        // 首次建立预算必须拿到及时的样本。保持同一已经确认的瓶颈时，
        // 串行解码前的等待不代表回报本身陈旧。继续限制回传和服务时间，
        // 并保持驻留、总时间自洽、连续三份、断联和格式变化时的原有保护。
        let origin = if cfg!(feature = "receiver-fresh") && continuing {
            submitted.plus(u64::from(queue))
        } else {
            submitted
        };
        if identity.header.key
            || service == 0
            || service > MAX_SERVICE_US
            || age >= FRESH_US
            || now.since(origin) >= SUBMIT_LIMIT_US
            || u64::from(queue) + u64::from(service) + age > elapsed
        {
            return None;
        }
        let expires = origin.plus(SUBMIT_LIMIT_US).min(now.plus(FRESH_US - age));
        Some(Self {
            queue,
            service,
            expires,
        })
    }
}

impl FpsGovernor {
    // 返回是否撤销了已有的解码上限，供发送器在实际撤销时记一次原因。
    pub(crate) fn receiver_format(&mut self, frame: u32, header: FrameHeader) -> bool {
        let format = (header.codec, header.width, header.height);
        if self.receiver.format == Some(format) {
            return false;
        }
        let was_limited = self.receiver.cadence.is_some();
        self.receiver = ReceiverBudget {
            format: Some(format),
            first_frame: frame,
            ..ReceiverBudget::default()
        };
        was_limited
    }

    pub(crate) fn expire_receiver(&mut self, now: Time) -> bool {
        if self.receiver.expires == Time::ZERO || now < self.receiver.expires {
            return false;
        }
        self.receiver.expires = Time::ZERO;
        self.receiver.history = [None; 2];
        self.receiver.cadence.take().is_some()
    }

    pub(crate) fn receiver_feedback(
        &mut self,
        now: Time,
        submitted: Time,
        record: Record,
        age: DurationUs,
        #[cfg(feature = "receiver-drain")] sent: Option<&crate::stage_feedback::IdentityRing>,
    ) -> Option<String> {
        // 身份环允许旧画面延迟完成，包括 A → B → A 后的第一个 A。
        if record
            .identity()
            .frame
            .wrapping_sub(self.receiver.first_frame)
            >= 0x8000_0000
        {
            return None;
        }
        let was_limited = self.receiver.cadence.is_some();
        let Some(sample) = Sample::fresh(now, submitted, record, age, was_limited) else {
            self.receiver.history = [None; 2];
            return None;
        };
        self.receiver.update(
            now,
            sample,
            self.local_fps(),
            self.last_frame.unwrap_or(submitted),
        );
        // 反馈到达时，发送端往往已交出若干后继帧。按同一串行解码器估计
        // 它们的完成时刻，留一帧给采集取整和抖动。
        // 以本机提交时间为原点。未知后继与断链不延长现有等待。
        #[cfg(feature = "receiver-drain")]
        if let (Some(history), Some(c)) = (sent, &mut self.receiver.cadence) {
            // 组帧确认可比首次判定积压晚到。按已知服务时长和绝对时刻更新，
            // 不能从收到新报告的时刻再等整个队列。服务变化时先让原策略重新取样。
            if was_limited
                && (!cfg!(feature = "receiver-progress")
                    || sample.service != c.interval
                    || sample.queue < c.interval)
            {
                return None;
            }
            let (submitted_frames, confirmed) = history.successors(record.identity());
            let later = if cfg!(feature = "receiver-confirmed") {
                confirmed
            } else {
                submitted_frames
            };
            let before = c.next;
            if later > 0 {
                let after_queue = submitted.plus(u64::from(sample.queue));
                let until = after_queue.plus(u64::from(later) * u64::from(c.interval));
                c.next = c.next.max(until.min(sample.expires));
            }
            if was_limited && before == c.next {
                return None;
            }
            return Some(format!(
                "解码积压：帧 {}，后继提交 {submitted_frames}，已组帧 {confirmed}，排队 {} µs，节拍 {} µs，下次 {} µs",
                record.identity().frame, sample.queue, c.interval, c.next.micros()
            ));
        }
        match (was_limited, self.receiver.cadence) {
            (false, Some(c)) => Some(format!(
                "解码积压：排队 {} µs，按每帧 {} µs 控制节拍",
                sample.queue, c.interval
            )),
            (true, None) => Some("解码服务已跟上，解除解码帧率上限".into()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::ContentPolicy;

    #[test]
    fn independent_decoder_clock_does_not_change_the_cpu_or_fit_ladder() {
        let mut g = FpsGovernor::with_policy(120, &ContentPolicy::FIXED_TARGET);
        g.receiver.cadence = Some(Cadence {
            interval: 20_000,
            next: Time(20_000),
        });
        g.receiver.expires = Time(250_000);
        assert_eq!(g.fps(), 50);
        for n in 1..=3 {
            g.on_frame(Time(n * 20_000), 1_000, false, 3000, 1000, None);
        }
        assert_eq!(g.fps(), 50);
        assert_eq!(g.fit_fps, 90);
        g.cpu_fps = 30;
        assert_eq!(g.fps(), 30);
        assert!(g.expire_receiver(Time(250_000)));
        assert_eq!(g.fps(), 30);
        g.cpu_fps = 120;
        assert_eq!(g.fps(), 90);
    }

    #[test]
    fn sampling_more_than_half_a_decode_interval_preserves_each_deadline() {
        // 两种目标都不整除采集拍。持续有画面且没有其他阻塞时，
        // 每个解码节拍都应由不早于它的第一拍采集兑现。
        for (fps, interval) in [(60, 20_000), (360, 4_000)] {
            let mut g = FpsGovernor::with_policy(fps, &ContentPolicy::FIXED_TARGET);
            g.receiver.cadence = Some(Cadence {
                interval,
                next: Time::ZERO,
            });
            g.receiver.expires = Time(2_000_000);
            let capture = 1_000_000 / u64::from(fps);
            let mut deadline = Time::ZERO;
            for n in 0..2 * fps {
                let now = Time(u64::from(n) * capture);
                assert_eq!(g.due(now), now >= deadline, "{fps} fps 第 {n} 拍");
                if now >= deadline {
                    g.on_frame(now, 0, false, 1, 100, None);
                    deadline = deadline.plus(u64::from(interval));
                }
            }
        }
    }

    #[test]
    fn a_whole_missed_decode_interval_cannot_fund_a_burst() {
        for start in [40_000, 160_000] {
            let mut g = FpsGovernor::with_policy(120, &ContentPolicy::FIXED_TARGET);
            g.receiver.cadence = Some(Cadence {
                interval: 20_000,
                next: Time(20_000),
            });
            g.receiver.expires = Time(250_000);
            assert!(g.due(Time(start)));
            g.on_frame(Time(start), 0, false, 1, 100, None);
            assert!(!g.due(Time(start + 19_999)));
            assert!(g.due(Time(start + 20_000)));
        }
    }
}
