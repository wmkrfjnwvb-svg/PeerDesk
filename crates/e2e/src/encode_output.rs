//! 编码成品怎么交回会话：默认和以前一样按耗时阻塞到编完；可选的异步硬编模型还原“成品就绪以后还要等会话来取”。
//!
//! 为什么要它（`docs/research/network-planner-p0/windows-mac.md` 的“Mac 硬编回调和取出结果”）：Mac 上一帧已经编完，
//! 平均还要等 19–28 ms 才被取走。阻塞模型里编完就交付，看不到这段等待。
//!
//! 对应的产品是 VideoToolbox 打开回调唤醒（`PEERDESK_VT_CALLBACK=1` 或试验开关）的那条路。规则照抄：
//! - 编码线程交完一帧，最多等 [`NORMAL_US`]（前面有积压，或等的时候来了更新的画面）或 [`LIMIT_US`]
//!   （`peerdesk-media` 的 `output_wait.rs`，那两个常数是私有的，这里抄一份）；
//! - 窗口内队首出来就带着它结束；到点没有就空手结束，成品之后才就绪；
//! - 成品按提交顺序取，一个任务最多取一个：积压时新提交的任务带回的是更早的那一帧；
//! - 画面没变的任务只试取，不提交；停够 200 ms 的试取会强制编码器交出全部成品（`drain`）。
//!
//! 和实机不同的地方：
//! - 码流仍是 openh264 编的，大小、QP、补清晰的次数不是 VideoToolbox 的；强制交出以后系统编码器下一帧会是关键帧，
//!   这里没有；
//! - 每帧的“提交到就绪”独立抽样（[`crate::encode_time`]），不随积压变长；后一帧抽到更短时等前一帧，按序就绪；
//! - 提交本身不占时间（实机上转换、提交约 1 ms），编码器丢帧、出错、改用软件都不模拟。

use std::collections::VecDeque;

use peerdesk_core::Time;

/// 有积压或者来了更新的画面时，编码线程最多等这么久（微秒）。
pub const NORMAL_US: u64 = 20_000;
/// 没有积压也没有新画面时，最多等这么久（微秒）。
pub const LIMIT_US: u64 = 33_333;

/// 编码成品的交回方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EncodeOutput {
    /// 任务阻塞到编完（默认，和以前逐字节相同）。
    #[default]
    Blocking,
    /// VideoToolbox 回调唤醒：有限等待，迟到的成品另找机会取。手上的新变化这一刻开不了编时，
    /// 先派一次只取回的任务拿走就绪的成品（产品低延迟协商组的做法，见 `peerdesk_net::host` 的 `submitted`）。
    VtAsync,
    /// 同上，但有新变化在等时不单独取回，成品跟着下一次开编走。只用来对照。
    VtAsyncNoCollect,
    /// 没有回调唤醒（产品默认，`vt_requested=0`）：窗口固定 [`NORMAL_US`]，迟到的成品就绪时不通知会话，
    /// 等下一次 60 Hz 节拍或下一次变化才取。节拍只在 [`crate::Scenario::arrival_jitter`] 打开时有。
    VtPoll,
}

impl EncodeOutput {
    /// 全部写法，测试和对照用。
    pub const ALL: [Self; 4] = [
        Self::Blocking,
        Self::VtAsync,
        Self::VtAsyncNoCollect,
        Self::VtPoll,
    ];

    /// 世界文件里的写法。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Blocking => "blocking",
            Self::VtAsync => "vt-async",
            Self::VtAsyncNoCollect => "vt-async/no-collect",
            Self::VtPoll => "vt-poll",
        }
    }

    /// 从世界文件的写法读回；认不出时为 `None`。
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.name() == text)
    }
}

/// 一个被取走的成品的两段时间。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputWait {
    /// 提交时刻（微秒，会话本地时间）。
    pub submitted_us: u64,
    /// 提交到就绪（微秒）。
    pub submit_to_ready_us: u64,
    /// 就绪到被取走（微秒）。
    pub ready_to_taken_us: u64,
}

/// 一组时长的分布（微秒）。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Spread {
    /// 个数。
    pub count: usize,
    /// 平均。
    pub mean_us: f64,
    /// 中位。
    pub p50_us: u64,
    /// 95% 分位。
    pub p95_us: u64,
    /// 最大。
    pub max_us: u64,
}

impl Spread {
    /// 从样本算；没有样本时为 `None`，不能当成零等待。
    #[must_use]
    pub fn of(values: impl IntoIterator<Item = u64>) -> Option<Self> {
        let mut v: Vec<u64> = values.into_iter().collect();
        v.sort_unstable();
        let max_us = *v.last()?;
        let sum: u128 = v.iter().copied().map(u128::from).sum();
        Some(Self {
            count: v.len(),
            mean_us: sum as f64 / v.len() as f64,
            p50_us: crate::percentile(&v, 50),
            p95_us: crate::percentile(&v, 95),
            max_us,
        })
    }
}

/// 异步硬编模型一场会话的观测。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutputLog {
    /// 每个被取走的成品，按取走的先后。
    pub waits: Vec<OutputWait>,
    /// 有提交、窗口内没等到成品而空手结束的任务数。
    pub empty_jobs: u32,
    /// 取回的不是自己提交的那一帧的任务数（包括只试取的任务）。
    pub earlier_outputs: u32,
    /// 换编码尺寸时随旧编码会话作废的提交数。
    pub discarded: u32,
    /// 会话结束时还没取走的提交数。
    pub untaken: u32,
}

impl OutputLog {
    /// 提交到就绪的分布。
    #[must_use]
    pub fn submit_to_ready(&self) -> Option<Spread> {
        Spread::of(self.waits.iter().map(|w| w.submit_to_ready_us))
    }

    /// 就绪到取走的分布。
    #[must_use]
    pub fn ready_to_taken(&self) -> Option<Spread> {
        Spread::of(self.waits.iter().map(|w| w.ready_to_taken_us))
    }
}

/// 硬编队列里的一帧。
#[derive(Debug)]
pub(crate) struct Submission<T> {
    pub(crate) started: Time,
    pub(crate) ready: Time,
    pub(crate) item: T,
}

/// 编码线程手上的任务。
#[derive(Debug, Clone, Copy)]
struct Worker {
    started: Time,
    /// 这个任务自己提交了一帧（否则只试取）。
    submitted: bool,
    /// 等到这一刻还没有成品就空手结束。
    until: Time,
}

/// 一个任务结束时交回的东西。
#[derive(Debug)]
pub(crate) struct Finished<T> {
    pub(crate) output: Option<Submission<T>>,
    /// 队列里还有没取走的提交（产品的 `awaiting_output`）。
    pub(crate) awaiting: bool,
}

/// 编码线程加硬编队列的时钟。不碰像素和发送端。
#[derive(Debug)]
pub(crate) struct Pipeline<T> {
    queue: VecDeque<Submission<T>>,
    worker: Option<Worker>,
    log: OutputLog,
    /// 没有积压时最多等多久。
    limit_us: u64,
}

impl<T> Default for Pipeline<T> {
    fn default() -> Self {
        Self {
            queue: VecDeque::new(),
            worker: None,
            log: OutputLog::default(),
            limit_us: LIMIT_US,
        }
    }
}

impl<T> Pipeline<T> {
    pub(crate) fn new(mode: EncodeOutput) -> Self {
        Self {
            limit_us: match mode {
                EncodeOutput::VtPoll => NORMAL_US,
                EncodeOutput::Blocking | EncodeOutput::VtAsync | EncodeOutput::VtAsyncNoCollect => {
                    LIMIT_US
                }
            },
            ..Self::default()
        }
    }

    pub(crate) const fn busy(&self) -> bool {
        self.worker.is_some()
    }

    pub(crate) fn awaiting(&self) -> bool {
        !self.queue.is_empty()
    }

    /// 队首（下一个能取的）什么时候就绪。
    pub(crate) fn front_ready(&self) -> Option<Time> {
        self.queue.front().map(|s| s.ready)
    }

    /// 任务提交一帧，`delay_us` 之后就绪，然后等队首。
    pub(crate) fn submit(&mut self, now: Time, delay_us: u64, item: T) {
        let window = if self.queue.is_empty() {
            self.limit_us
        } else {
            NORMAL_US
        };
        // 参考链按提交顺序交付，后一帧不能先就绪
        let ready = self
            .queue
            .back()
            .map_or(Time::ZERO, |s| s.ready)
            .max(now.plus(delay_us));
        self.queue.push_back(Submission {
            started: now,
            ready,
            item,
        });
        self.worker = Some(Worker {
            started: now,
            submitted: true,
            until: now.plus(window),
        });
    }

    /// 任务只试取，不提交。`drain` 时强制编码器交出全部成品，线程等到最后一帧就绪。
    pub(crate) fn poll(&mut self, now: Time, drain: bool) {
        let until = self
            .queue
            .back()
            .filter(|_| drain && self.front_ready().is_some_and(|t| t > now))
            .map_or(now, |s| s.ready.max(now));
        self.worker = Some(Worker {
            started: now,
            submitted: false,
            until,
        });
    }

    /// 编码线程还在等的时候来了更新的画面：窗口缩到 [`NORMAL_US`]，已经超过就立即结束。
    pub(crate) fn newer(&mut self, now: Time) {
        if let Some(w) = self.worker.as_mut().filter(|w| w.submitted) {
            w.until = w.until.min(w.started.plus(NORMAL_US).max(now));
        }
    }

    /// 手上的任务什么时候结束。
    pub(crate) fn due(&self) -> Option<Time> {
        let w = self.worker?;
        // 强制交出是同步的，全部就绪才返回；其余情况队首一出来就结束
        if !w.submitted {
            return Some(w.until);
        }
        Some(
            self.front_ready()
                .map_or(w.until, |ready| ready.max(w.started).min(w.until)),
        )
    }

    /// 到点的任务结束，带回最多一个就绪的成品（最早提交的）。
    pub(crate) fn finish(&mut self, now: Time) -> Option<Finished<T>> {
        self.due().filter(|at| *at <= now)?;
        let worker = self.worker.take()?;
        let output = if self.front_ready().is_some_and(|at| at <= now) {
            self.queue.pop_front()
        } else {
            None
        };
        match &output {
            Some(s) => {
                self.log.waits.push(OutputWait {
                    submitted_us: s.started.micros(),
                    submit_to_ready_us: s.ready.since(s.started),
                    ready_to_taken_us: now.since(s.ready),
                });
                if !worker.submitted || s.started != worker.started {
                    self.log.earlier_outputs += 1;
                }
            }
            None if worker.submitted => self.log.empty_jobs += 1,
            None => {}
        }
        Some(Finished {
            output,
            awaiting: self.awaiting(),
        })
    }

    /// 换编码尺寸会重开编码会话，还没取走的提交全部作废。
    pub(crate) fn reopen(&mut self) {
        let n = u32::try_from(self.queue.len()).unwrap_or(u32::MAX);
        self.log.discarded = self.log.discarded.saturating_add(n);
        self.queue.clear();
    }

    /// 会话结束，取走观测。
    pub(crate) fn take_log(&mut self) -> OutputLog {
        self.log.untaken = u32::try_from(self.queue.len()).unwrap_or(u32::MAX);
        std::mem::take(&mut self.log)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn output_inside_the_window_returns_with_its_own_job() {
        let mut p = Pipeline::default();
        p.submit(Time(1_000), LIMIT_US, 'a');
        assert_eq!(p.due(), Some(Time(1_000 + LIMIT_US)));
        assert!(p.finish(Time(LIMIT_US)).is_none(), "没到点不能取");
        let done = p.finish(Time(1_000 + LIMIT_US)).unwrap();
        assert_eq!(done.output.unwrap().item, 'a');
        assert!(!done.awaiting && !p.busy());
        let log = p.take_log();
        assert_eq!((log.empty_jobs, log.earlier_outputs), (0, 0));
        assert_eq!(log.waits.first().unwrap().ready_to_taken_us, 0);
    }

    #[test]
    fn late_output_is_taken_by_a_later_poll() {
        let mut p = Pipeline::default();
        p.submit(Time::ZERO, 40_000, 'a');
        assert_eq!(p.due(), Some(Time(LIMIT_US)));
        let empty = p.finish(Time(LIMIT_US)).unwrap();
        assert!(empty.output.is_none() && empty.awaiting);
        assert_eq!(p.front_ready(), Some(Time(40_000)));
        // 没就绪时试取空手而回，不算空提交
        p.poll(Time(36_000), false);
        assert!(p.finish(Time(36_000)).unwrap().output.is_none());
        p.poll(Time(47_000), false);
        let got = p.finish(Time(47_000)).unwrap();
        assert!(got.output.is_some() && !got.awaiting);
        let log = p.take_log();
        assert_eq!((log.empty_jobs, log.earlier_outputs), (1, 1));
        assert_eq!(
            log.waits,
            [OutputWait {
                submitted_us: 0,
                submit_to_ready_us: 40_000,
                ready_to_taken_us: 7_000,
            }]
        );
    }

    #[test]
    fn a_newer_picture_shortens_the_wait() {
        for (at, until) in [(5_000, NORMAL_US), (25_000, 25_000)] {
            let mut p = Pipeline::default();
            p.submit(Time::ZERO, 60_000, 'a');
            p.newer(Time(at));
            assert_eq!(p.due(), Some(Time(until)));
        }
    }

    #[test]
    fn backlog_returns_the_oldest_and_keeps_submission_order() {
        let mut p = Pipeline::default();
        p.submit(Time::ZERO, 50_000, 'a');
        assert!(p.finish(Time(LIMIT_US)).unwrap().output.is_none());
        // 有积压：窗口 20 ms；第二帧抽到更短的耗时也不能越过第一帧
        p.submit(Time(34_000), 1_000, 'b');
        assert_eq!(p.due(), Some(Time(50_000)));
        assert_eq!(p.finish(Time(50_000)).unwrap().output.unwrap().item, 'a');
        assert_eq!(p.front_ready(), Some(Time(50_000)));
        // 队首早已就绪：第三个任务提交完立即带回第二帧
        p.submit(Time(60_000), 90_000, 'c');
        assert_eq!(p.due(), Some(Time(60_000)));
        let b = p.finish(Time(60_000)).unwrap();
        assert_eq!(b.output.unwrap().item, 'b');
        assert!(b.awaiting);
        p.submit(Time(70_000), 90_000, 'd');
        assert_eq!(p.due(), Some(Time(70_000 + NORMAL_US)));
        let log = p.take_log();
        assert_eq!((log.earlier_outputs, log.untaken), (2, 2));
    }

    #[test]
    fn drain_waits_for_everything_and_reopen_discards() {
        let mut p = Pipeline::default();
        p.submit(Time::ZERO, 60_000, 'a');
        let _ = p.finish(Time(LIMIT_US));
        p.submit(Time(LIMIT_US), 60_000, 'b');
        let _ = p.finish(Time(LIMIT_US + NORMAL_US));
        p.poll(Time(55_000), true);
        assert_eq!(p.due(), Some(Time(LIMIT_US + 60_000)));
        // 已经有成品时不强制
        let mut q = Pipeline::default();
        q.submit(Time::ZERO, 40_000, 'a');
        let _ = q.finish(Time(LIMIT_US));
        q.poll(Time(41_000), true);
        assert_eq!(q.due(), Some(Time(41_000)));
        q.reopen();
        assert!(!q.awaiting());
        assert_eq!(q.take_log().discarded, 1);
    }

    #[test]
    fn names_round_trip_and_empty_spread_is_not_zero() {
        for v in EncodeOutput::ALL {
            assert_eq!(EncodeOutput::parse(v.name()), Some(v));
        }
        assert_eq!(EncodeOutput::parse("async"), None);
        assert!(Spread::of([]).is_none());
        let s = Spread::of([3, 1, 2]).unwrap();
        assert_eq!((s.count, s.p50_us, s.max_us), (3, 2, 3));
        assert!((s.mean_us - 2.0).abs() < 1e-9);
    }
}
