//! 一次画面变化从发生到显示的时间花在哪几段。只在异步硬编模型（[`crate::encode_output`]）打开时记，只读，不影响会话。
//!
//! 每次变化跟着第一幅包含它的画面走，各段首尾相接，加起来正好是这次等待。

use std::collections::BTreeMap;

use peerdesk_core::cc::report::PacketKind;
use peerdesk_core::media::{Outgoing, FLAG_PARITY};
use peerdesk_core::sim::Link;
use peerdesk_core::Time;

/// 一次变化的各段（微秒）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stages {
    /// 画面变化的时刻（微秒，会话本地时间）。
    pub changed_us: u64,
    /// 凑齐这幅画面的那个包发出的时刻。
    pub sent_us: u64,
    /// 源变化到被采到（等屏幕刷新）；不算在 [`Self::total`] 里，`changed_us` 是采到的时刻。
    pub capture: u64,
    /// 采到变化到交给编码器：等帧率节拍、网络准入、编码线程空闲。
    pub gate: u64,
    /// `gate` 按当时挡住它的原因拆开。
    pub blocked: Blocked,
    /// 提交到成品就绪。
    pub encode: u64,
    /// 成品就绪到会话取走。
    pub taken: u64,
    /// 取走到凑齐画面的那个包发出：节奏器排队，丢包时还含等重传。
    pub send: u64,
    /// 那个包在路上：传播、链路排队、串行发送和抖动。
    pub network: u64,
    /// `network` 里在瓶颈排队和串行发送的部分；布局 2 的网络拆不出来，为 `None`。
    pub link: Option<u64>,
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

/// 一次变化等着交给编码器时被什么挡住（微秒）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Blocked {
    /// 帧率节拍没到，含等下一次重查。
    pub cadence: u64,
    /// 编码线程还没空。
    pub encoder: u64,
    /// 参考链、在途上限或节奏器。
    pub network: u64,
}

/// 一帧怎么发出去的（时刻都是微秒，会话本地时间）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameSend {
    /// 交给节奏器的时刻。
    pub taken_us: u64,
    /// 关键帧。
    pub key: bool,
    /// 编码后的字节数。
    pub bytes: u64,
    /// 交给节奏器时的帧率上限。
    pub fps: u32,
    /// 那时因为控制端解码积压放宽到的帧间隔，没限为 `None`。
    pub decode_interval_us: Option<u64>,
    /// 交给节奏器时控制器的目标码率。
    pub target_bps: u64,
    /// 第一个包出队时的节奏速率。
    pub pace_bps: u64,
    /// 原片加校验片的数据报字节数，不含重传。
    pub wire_bytes: u64,
    /// 最后一个原片交给链路的时刻；一个都没发出时为 `None`。
    pub sent_us: Option<u64>,
    /// 最后一个原片离开瓶颈的时刻；没发出、丢了或布局 2 时为 `None`。
    pub depart_us: Option<u64>,
}

/// 照着布局 1 的瓶颈再算一遍每个包什么时候离开（和 `peerdesk_core::sim::Net::send` 同一个算法），不影响网络。
#[derive(Debug)]
struct Bottleneck {
    links: Vec<(u64, Link)>,
    busy_until: Time,
}

impl Bottleneck {
    fn depart(&mut self, now: Time, bytes: usize) -> Option<Time> {
        let past = self
            .links
            .iter()
            .take_while(|(from, _)| *from <= now.micros());
        let (_, link) = past.last()?;
        let Some(rate) = link.rate_bps.filter(|r| *r > 0) else {
            return Some(now);
        };
        let bits = u64::try_from(bytes).unwrap_or(u64::MAX).saturating_mul(8);
        let start = self.busy_until.max(now);
        self.busy_until = start.plus(bits.saturating_mul(1_000_000) / rate);
        Some(self.busy_until)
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
    arrivals: BTreeMap<u32, Arrival>,
    done: Vec<Stages>,
    /// 每次提交之前手上的变化等在哪，按提交时刻。
    blocked: BTreeMap<Time, Blocked>,
    frames: BTreeMap<u32, FrameSend>,
    bottleneck: Option<Bottleneck>,
    /// 在路上的包离开瓶颈的时刻，按包序号。
    departs: BTreeMap<u32, Time>,
}

#[derive(Debug, Clone, Copy)]
struct Arrival {
    sent: Time,
    depart: Option<Time>,
    at: Time,
}

/// 发出的一个包。
pub(crate) struct Sent<'a> {
    pub(crate) seq: u32,
    pub(crate) packet: &'a Outgoing,
    pub(crate) wire_bytes: usize,
    /// 这一批的节奏速率。
    pub(crate) pace_bps: u64,
    /// 在链路上丢了，或者排队太长被丢弃：不占瓶颈的时间。
    pub(crate) dropped: bool,
}

impl Tracker {
    /// `links` 是布局 1 的链路表；别的布局给 `None`，拆不出瓶颈。
    pub(crate) fn new(links: Option<Vec<(u64, Link)>>) -> Self {
        Self {
            bottleneck: links.map(|links| Bottleneck {
                links,
                busy_until: Time::ZERO,
            }),
            ..Self::default()
        }
    }

    /// 一帧交给节奏器。
    pub(crate) fn queued(
        &mut self,
        frame: u32,
        now: Time,
        key: bool,
        bytes: u64,
        (target_bps, fps): (u64, u32),
        decode_interval_us: Option<u64>,
    ) {
        self.frames.insert(
            frame,
            FrameSend {
                taken_us: now.micros(),
                key,
                bytes,
                fps,
                decode_interval_us,
                target_bps,
                pace_bps: 0,
                wire_bytes: 0,
                sent_us: None,
                depart_us: None,
            },
        );
    }

    pub(crate) fn sent(&mut self, now: Time, sent: &Sent<'_>) {
        let bottleneck = self.bottleneck.as_mut().filter(|_| !sent.dropped);
        let depart = bottleneck.and_then(|b| b.depart(now, sent.wire_bytes));
        if let Some(at) = depart {
            self.departs.insert(sent.seq, at);
        }
        let frame = sent.packet.fragment.map(|(id, _)| id);
        let Some(row) = frame
            .filter(|_| sent.packet.kind == PacketKind::Media)
            .and_then(|id| self.frames.get_mut(&id))
        else {
            return;
        };
        if row.wire_bytes == 0 {
            row.pace_bps = sent.pace_bps;
        }
        row.wire_bytes += u64::try_from(sent.wire_bytes).unwrap_or(u64::MAX);
        if sent.packet.flags & FLAG_PARITY == 0 {
            row.sent_us = Some(now.micros());
            row.depart_us = depart.map(Time::micros);
        }
    }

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
    pub(crate) fn arrived(&mut self, frame: u32, seq: u32, sent: Time, at: Time) {
        let depart = self.departs.get(&seq).copied();
        self.arrivals
            .entry(frame)
            .or_insert(Arrival { sent, depart, at });
        // 更早的包即使还没到，也只会是乱序的零星几个
        self.departs = self.departs.split_off(&seq.saturating_sub(4_096));
    }

    /// `submitted` 提交的变化之前等在哪。
    pub(crate) fn waited(&mut self, submitted: Time, blocked: Blocked) {
        self.blocked.insert(submitted, blocked);
    }

    /// `since` 起采到、源变化还要早 `capture` 的变化随这一帧显示了；`decoding` 是解码开始的时刻，收包当场解码时没有。
    pub(crate) fn shown(
        &mut self,
        frame: u32,
        (since, capture): (Time, u64),
        decoding: Option<Time>,
        now: Time,
    ) {
        let (Some(o), Some(arrival)) = (self.outputs.get(&frame), self.arrivals.get(&frame)) else {
            return;
        };
        // 乱序时，凑齐前一帧的包会同时放行这一帧，它可能比这一帧的成品发得更早
        let sent = arrival.sent.max(o.taken);
        let arrived = arrival.at;
        let decoding = decoding.unwrap_or(arrived);
        self.done.push(Stages {
            changed_us: since.micros(),
            sent_us: sent.micros(),
            capture,
            gate: o.submitted.since(since),
            blocked: self.blocked.get(&o.submitted).copied().unwrap_or_default(),
            encode: o.ready.since(o.submitted),
            taken: o.taken.since(o.ready),
            send: sent.since(o.taken),
            network: arrived.since(sent),
            link: arrival.depart.map(|at| at.since(sent)),
            decode_queue: decoding.since(arrived),
            decode: now.since(decoding),
        });
    }

    /// 比这一帧早的都不会再显示了。
    pub(crate) fn forget_before(&mut self, frame: u32) {
        self.outputs = self.outputs.split_off(&frame);
        if let Some(o) = self.outputs.values().next() {
            self.blocked = self.blocked.split_off(&o.submitted);
        }
        self.arrivals = self.arrivals.split_off(&frame);
    }

    pub(crate) fn finish(&mut self) -> (Vec<Stages>, Vec<FrameSend>) {
        let frames = std::mem::take(&mut self.frames);
        (
            std::mem::take(&mut self.done),
            frames.into_values().collect(),
        )
    }
}
