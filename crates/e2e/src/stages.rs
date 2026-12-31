//! 一次画面变化从发生到显示的时间花在哪几段。只在异步硬编模型（[`crate::encode_output`]）打开时记，只读，不影响会话。
//!
//! 每次变化跟着第一幅包含它的画面走，各段首尾相接，加起来正好是这次等待。

use std::collections::BTreeMap;

use peerdesk_core::Time;

/// 一次变化的各段（微秒）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stages {
    /// 画面变化的时刻（微秒，会话本地时间）。
    pub changed_us: u64,
    /// 凑齐这幅画面的那个包发出的时刻。
    pub sent_us: u64,
    /// 变化到交给编码器：等帧率节拍、网络准入、编码线程空闲。
    pub gate: u64,
    /// 提交到成品就绪。
    pub encode: u64,
    /// 成品就绪到会话取走。
    pub taken: u64,
    /// 取走到凑齐画面的那个包发出：节奏器排队，丢包时还含等重传。
    pub send: u64,
    /// 那个包在路上：传播、链路排队、串行发送和抖动。
    pub network: u64,
    /// 等前面的帧解完。
    pub decode_queue: u64,
    /// 解码到显示。
    pub decode: u64,
}

impl Stages {
    /// 各段之和，等于这次变化到显示的等待。
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.gate
            + self.encode
            + self.taken
            + self.send
            + self.network
            + self.decode_queue
            + self.decode
    }
}

#[derive(Debug, Clone, Copy)]
struct Output {
    submitted: Time,
    ready: Time,
    taken: Time,
}

/// 逐帧记下经过各处的时刻，显示时结成 [`Stages`]。
#[derive(Debug, Default)]
pub(crate) struct Tracker {
    outputs: BTreeMap<u32, Output>,
    arrivals: BTreeMap<u32, (Time, Time)>,
    done: Vec<Stages>,
}

impl Tracker {
    pub(crate) fn taken(&mut self, frame: u32, submitted: Time, ready: Time, taken: Time) {
        self.outputs.insert(
            frame,
            Output {
                submitted,
                ready,
                taken,
            },
        );
    }

    /// 这幅画面凑齐、可以解码了；`sent` 是最后凑齐它的那个包的发出时刻。
    pub(crate) fn arrived(&mut self, frame: u32, sent: Time, at: Time) {
        self.arrivals.entry(frame).or_insert((sent, at));
    }

    /// `since` 起的变化随这一帧显示了；`decoding` 是解码开始的时刻，收包当场解码时没有。
    pub(crate) fn shown(&mut self, frame: u32, since: Time, decoding: Option<Time>, now: Time) {
        let (Some(o), Some(&(sent, arrived))) =
            (self.outputs.get(&frame), self.arrivals.get(&frame))
        else {
            return;
        };
        // 乱序时，凑齐前一帧的包会同时放行这一帧，它可能比这一帧的成品发得更早
        let sent = sent.max(o.taken);
        let decoding = decoding.unwrap_or(arrived);
        self.done.push(Stages {
            changed_us: since.micros(),
            sent_us: sent.micros(),
            gate: o.submitted.since(since),
            encode: o.ready.since(o.submitted),
            taken: o.taken.since(o.ready),
            send: sent.since(o.taken),
            network: arrived.since(sent),
            decode_queue: decoding.since(arrived),
            decode: now.since(decoding),
        });
    }

    /// 比这一帧早的都不会再显示了。
    pub(crate) fn forget_before(&mut self, frame: u32) {
        self.outputs = self.outputs.split_off(&frame);
        self.arrivals = self.arrivals.split_off(&frame);
    }

    pub(crate) fn finish(&mut self) -> Vec<Stages> {
        std::mem::take(&mut self.done)
    }
}
