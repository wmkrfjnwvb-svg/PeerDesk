//! 异步硬编（[`encode_output::EncodeOutput::VtAsync`]）接进会话循环：哪些任务提交、哪些只试取，
//! 成品就绪后什么时候再问一次调度。对应产品的 `peerdesk_net::host`（`encoded_rx`、`tick_or_wake` 两支）
//! 和 `peerdesk_media` 的 `encode_input`、`hardware_result`、`poll_hardware`。

use super::*;
use encode_output::{EncodeOutput, OutputLog, Pipeline};
use peerdesk_core::media::{
    planner::{Capture, Recheck},
    FrameJob,
};
use peerdesk_core::scale::encode_size;
use peerdesk_core::video::{EncodeTiming, EncodedFrame, RefineStatus};

/// 会话线程看到的编码占用时间（微秒）。产品从任务用时里扣掉了等回调的部分，只剩转换和提交；
/// 逐帧的占用时间没有归档，这里取 1 ms（实机 N1 第 133 帧的任务用时是 976 µs），是假设，不是测量。
/// 不能用“提交到就绪”：调节器会当成 CPU 跟不上而降帧率。
pub(super) const BUSY_US: u64 = 1_000;

/// 新开一个硬件会话、编出第一帧要多久（微秒）：2027-01-02 真机（Intel Mac，2880×1800）打开 57 毫秒、出帧 25 毫秒。
pub(super) const FRESH_SESSION_US: u64 = 82_000;

/// 画面停下多久之后，试取会强制编码器交出成品（`peerdesk_media` 的 `REFINE_AFTER_US`）。
const DRAIN_AFTER_US: u64 = 200_000;

/// 提交时就定下来的东西，跟着成品走。取回它的任务可能是后来的。
struct Submitted {
    captured: Time,
    input: CapturedInput,
    /// 编码器把这一帧丢了时是空的，丢了的消息也要排队取回。
    encoded: Option<EncodedFrame>,
    size: (u16, u16),
    timing: EncodeTiming,
}

/// 交给编码线程的任务。
pub(super) struct Task {
    pub(super) job: FrameJob,
    pub(super) changed: bool,
    /// 交进去的画面是什么时候采集的。
    pub(super) captured: Time,
    pub(super) budget: Option<frame_path::BudgetTrace>,
}

pub(super) struct HwOutput {
    pipe: Pipeline<Submitted>,
    current: Option<Task>,
    /// 新变化开不了编时单独取回就绪的成品。
    collect: bool,
    /// 成品就绪时唤醒会话。
    wake: bool,
    /// 最近一次交给编码线程的变化画面和采集时刻，只取回的任务交这一幅（只在 `collect` 时记）。
    held: Option<(CapturedInput, Time)>,
    /// 最近一次取回的成品的编码尺寸。首图取回之前是 `None`，这时画面没变的任务也会再提交一遍（和产品一样）。
    output_size: Option<(u16, u16)>,
    /// 编码会话打开时的尺寸。
    session_size: Option<(u16, u16)>,
    /// 最近一次因为变化（或要关键帧、换尺寸）提交的时刻。
    changed_at: Time,
    /// 调度给的重查时刻或条件。
    retry: Option<Recheck>,
    /// 任务刚结束，手上还有没派发的变化：立即重新准入。
    kick: bool,
    /// 队首就绪已经通知过会话。
    notified: bool,
    /// 清晰起步的关键帧已经交给编码器了。
    sharp_asked: bool,
}

impl HwOutput {
    pub(super) fn new(mode: EncodeOutput) -> Self {
        Self {
            pipe: Pipeline::new(mode),
            current: None,
            collect: mode == EncodeOutput::VtAsync,
            wake: mode != EncodeOutput::VtPoll,
            held: None,
            output_size: None,
            session_size: None,
            changed_at: Time::ZERO,
            retry: None,
            kick: false,
            notified: false,
            sharp_asked: false,
        }
    }

    /// 换用提前编好清晰帧的那个编码器：原来那个手上还没取走的全部作废。
    pub(super) fn adopt(&mut self, now: Time) {
        self.pipe.reopen();
        self.changed_at = now;
        self.retry = None;
        self.sharp_asked = true;
    }

    /// 该先单独取回成品时，交回那次任务要带的画面。
    pub(super) fn collectable(&self, now: Time) -> Option<(CapturedInput, Time)> {
        self.held
            .clone()
            .filter(|_| self.collect && self.output_ready(now))
    }

    pub(super) const fn busy(&self) -> bool {
        self.pipe.busy()
    }

    /// 编码线程正在做一次画面没变的任务。
    #[cfg(test)]
    pub(super) fn collecting(&self) -> bool {
        self.current.as_ref().is_some_and(|c| !c.changed)
    }

    pub(super) fn due(&self) -> Option<Time> {
        self.pipe.due()
    }

    /// 空闲而且队首已经就绪（产品的 `output_ready`）。
    pub(super) fn output_ready(&self, now: Time) -> bool {
        !self.busy() && self.pipe.front_ready().is_some_and(|at| at <= now)
    }

    /// 编码期间采集到更新的画面。
    pub(super) fn newer(&mut self, now: Time) {
        self.pipe.newer(now);
    }

    /// 会话这一轮问过调度了：旧的重查作废，换成这一次的。
    pub(super) fn asked(&mut self, now: Time, recheck: Recheck) {
        self.kick = false;
        self.notified = self.output_ready(now);
        self.retry = match recheck {
            Recheck::Normal => None,
            Recheck::Cadence(_) | Recheck::Decoder(_) | Recheck::Transport => Some(recheck),
        };
    }

    /// 下一次该醒来的时刻（除了任务结束）。等传输放行没有自己的时钟。
    pub(super) fn wake_at(&self) -> Option<Time> {
        if self.busy() {
            return None;
        }
        let ready = self
            .pipe
            .front_ready()
            .filter(|_| self.wake && !self.notified);
        let retry = match self.retry {
            Some(Recheck::Cadence(at) | Recheck::Decoder(at)) => Some(at),
            Some(Recheck::Transport | Recheck::Normal) | None => None,
        };
        [ready, retry].into_iter().flatten().min()
    }

    /// 现在要不要再问一次调度。
    pub(super) fn wants_attempt(&self, now: Time, transport_ready: impl FnOnce() -> bool) -> bool {
        !self.busy()
            && (self.kick
                || self.wake_at().is_some_and(|at| at <= now)
                || (self.retry == Some(Recheck::Transport) && transport_ready()))
    }

    /// 编码线程开始一个任务：提交新的一帧，或者只试取。
    pub(super) fn start(
        &mut self,
        encoder: &mut dyn VideoEncoder,
        clock: &mut encode_time::Sampler,
        task: Task,
        input: CapturedInput,
    ) -> Result<(), Error> {
        let (job, changed) = (&task.job, task.changed);
        let now = job.started;
        if self.collect && changed {
            self.held = Some((input.clone(), task.captured));
        }
        let size = encode_size(input.size(), job.scale_permille, job.view);
        if job.key_qp.is_none() {
            self.sharp_asked = false;
        }
        // 清晰起步要的关键帧：画面没变也要交，交一次就等它出来
        let sharp = job.key_qp.is_some() && !self.sharp_asked;
        let submit = changed || sharp || !job.lost.is_empty() || self.output_size != Some(size);
        if !submit && self.pipe.awaiting() {
            // 画面没变，成品还攒着：先取回来，停够了就强制交出
            self.pipe
                .poll(now, now.since(self.changed_at) >= DRAIN_AFTER_US);
        } else {
            if submit {
                self.changed_at = now;
            }
            let (encoded, _) = input.encode(encoder, job, submit)?;
            let mut timing = encoder.timing();
            timing.hardware = true;
            if job.key_qp.is_some() && encoded.is_some() {
                self.sharp_asked = true;
            }
            let dropped = timing.dropped;
            match encoded {
                encoded if encoded.is_some() || dropped => {
                    if self.session_size.replace(size).is_some_and(|s| s != size) {
                        self.pipe.reopen();
                    }
                    self.pipe.submit(
                        now,
                        clock.next_at(now),
                        Submitted {
                            captured: task.captured,
                            input,
                            encoded,
                            size,
                            timing,
                        },
                    );
                }
                // 编码器决定不编（补清晰还没到时候或已经补完）：没有提交，任务当场结束
                _ => self.pipe.poll(now, false),
            }
        }
        self.current = Some(task);
        Ok(())
    }

    /// 到点的任务交回会话。`pending` 是会话手上还有没派发的变化。
    pub(super) fn finish(
        &mut self,
        now: Time,
        encoder: &dyn VideoEncoder,
        pending: bool,
    ) -> Option<PendingEncode> {
        let done = self.pipe.finish(now)?;
        let current = self.current.take()?;
        self.kick = pending;
        self.notified = false;
        // 队列里还有提交时，产品的编码器一直要求接着交画面，好把它们取回来
        let refine = if done.awaiting {
            RefineStatus::Pending
        } else {
            encoder.refine_status()
        };
        let output_ready = done.output.as_ref().map(|s| s.ready);
        let captured = done
            .output
            .as_ref()
            .map_or(current.captured, |s| s.item.captured);
        let (input, encoded, timing) = match done.output {
            Some(s) => {
                if s.item.encoded.is_some() {
                    self.output_size = Some(s.item.size);
                }
                (Some(s.item.input), s.item.encoded, s.item.timing)
            }
            None => (
                None,
                None,
                EncodeTiming {
                    hardware: true,
                    ..EncodeTiming::default()
                },
            ),
        };
        Some(PendingEncode {
            budget: current.budget,
            ready: now,
            job: current.job,
            input,
            captured,
            encoded,
            refine,
            changed: current.changed,
            timing,
            awaiting: Some(done.awaiting),
            output_ready,
        })
    }

    pub(super) fn take_log(&mut self) -> OutputLog {
        self.pipe.take_log()
    }
}

impl Pair<'_> {
    /// 手上的新变化这一刻开不了编，又有成品就绪：派一次只取回的任务。变化留在手上，任务一结束就重新准入。
    /// 能开编时不走这里：成品随新任务取回，先取走反而让新任务空等自己的输出。
    pub(super) fn collect_ready<N: Wire>(&mut self, net: &mut Shared<N>) -> Result<(), Error> {
        let now = self.now;
        let Some((input, captured)) = self.encoding.hw().and_then(|hw| hw.collectable(now)) else {
            return Ok(());
        };
        let plan = self
            .tx
            .plan_frame(now, &self.pacer, self.pacing, Capture::OutputReady, false);
        let Some(start) = plan.into_start() else {
            return Ok(());
        };
        let budget = self.budget_trace();
        let rtt = self.nominal_rtt_us(net);
        if let Encoding::Delayed {
            encoder,
            clock,
            hw: Some(hw),
            ..
        } = &mut self.encoding
        {
            hw.asked(now, Recheck::Normal);
            let task = Task {
                job: self.tx.start_frame(start, rtt),
                changed: false,
                captured,
                budget,
            };
            hw.start(encoder.as_mut(), clock, task, input)?;
            // 后继已经在等，硬编等待也要看到这份压力
            hw.newer(now);
        }
        self.send(net)
    }

    /// 这一轮的反馈和出队都处理完以后：成品就绪、任务刚结束、约好的重查到点，都再问一次调度。
    /// 只取当前画面，不推进源；普通帧边界照常问。
    pub(super) fn serve_output<N: Wire>(&mut self, net: &mut Shared<N>) -> Result<(), Error> {
        if !self.active() {
            return Ok(());
        }
        let ticked = self.host_tick.is_some_and(|at| at <= self.now);
        if let Some(at) = self.host_tick.as_mut().filter(|_| ticked) {
            // 错过的节拍不补
            let missed = self.now.since(*at) / HOST_TICK_US;
            *at = at.plus((missed + 1) * HOST_TICK_US);
        }
        let wanted = self.encoding.hw().is_some_and(|hw| {
            hw.wants_attempt(self.now, || {
                self.tx.transport_ready(self.now, &self.pacer, self.pacing)
            })
        });
        if wanted || ticked {
            self.attempt_frame(net, false, None)?;
        }
        Ok(())
    }
}
