//! 清晰起步的接收端：半分辨率首帧到了，先显示，还是等清晰帧来了直接显示清晰的。
//!
//! 首帧的包是背靠背发出的，接收端最先看到它们的到达间隔，不用多走一个往返就能判断链路多快。
//! 发送端在首帧末尾附一份预告（[`Offer`]）：清晰帧大约多大、除了传输还要多久。赶得上就先不显示，
//! 否则立刻显示，和今天一样。结论随反馈带给发送端，发送端照着做，不重算。
//! 首帧本来就是原尺寸时（显卡采集的真机）也一样：首帧是按很低的码率粗编的，等的是同尺寸的清晰帧。
//! 首帧照常解码、留在参考链里，推迟的只是显示。
//!
//! 状态机，每个状态都有出口和时限：
//! - 看包（`Watching`）→ 带预告的首帧收齐 → 掂量；
//! - 掂量（`Weighing`）：到够 [`TRAIN_PACKETS`] 个包，或等了 [`WEIGH_US`]，就下结论。再乐观也赶不上的立刻显示；
//! - 等（`Holding`）：更新的画面来了 → 显示它；清晰帧的包丢得多、到得慢，推算到时限还收不齐
//!   （[`super::key_watch`]）→ 不等了，显示手上的；没丢包、只差一点的，时限延后一次（[`NEAR_US`]）；到了时限（不超过 [`HOLD_LIMIT_US`]）或用户在操作 → 显示手上的；
//! - 完（`Done`）。
//!
//! 显示由调用方做：出图后问 [`super::MediaReceiver::start_display`]，到点问
//! [`super::MediaReceiver::release_start`]。仿真和控制端共用这一份判断。
use crate::time::Time;

use super::key_watch::{KeyWatch, Place};
use super::sharp_start::{Span, MIN_SPAN_US, SHARP_QP};

/// 包串有这么多个包（和 [`super::sharp_start::TRAIN`] 一样）；首帧的原片不够时由校验包补足。
pub(super) const TRAIN_PACKETS: usize = 8;
/// 首帧收齐之后最多再等这么久凑样本（微秒）。
const WEIGH_US: u64 = 20_000;
/// 首帧到了之后最多不显示这么久（微秒）。
pub const HOLD_LIMIT_US: u64 = 600_000;
/// 预计要用的时间之外多等这么久（微秒）：编码、调度、反馈时刻的零头。
const HOLD_MARGIN_US: u64 = 100_000;
/// 清晰帧已经收齐、只差解码时，最多再让出这么久（微秒）。
const DECODE_GRACE_US: u64 = 100_000;
/// 清晰帧没丢包、预计只比时限晚这么一点（微秒）：时限延后这么多，只延一次。
const NEAR_US: u64 = 50_000;
/// 结论最多等这么久才随反馈发出（微秒）：反馈间隔。发送端算预告用。
pub(super) const REPORT_US: u64 = 20_000;
/// 清晰帧的编码时间是首帧的多少倍（千分比）：OpenH264 新开编码器只认 QP 26，按 QP 25 编要先拿黑帧初始化一次，
/// 实测 1440×900 编码 17.2 ms、初始化 12.8 ms。像素多 4 倍这里没算：首帧自己也有初始化和调度的固定开销，
/// 真机上两者约差 5 倍（5.5 和 30 ms），几十毫秒的差由余量兜住，更慢的机器到时限先显示半分辨率。
pub(super) const SHARP_ENCODE_PERMILLE: u64 = 1750;
/// 传输时间按预计的多少算（千分比）。包串压到最短跨度时量到的只是下界，不再加。
const TRANSFER_PERMILLE: u64 = 1250;
/// 包串跨度里最多这么多是路径抖动（微秒）。扣掉它还赶不上，就不用再凑样本。
const JITTER_US: u64 = 3_000;
/// 结论带几份反馈：反馈没有重发，丢一份不能让发送端等到超时。
const REPEATS: u8 = 3;
/// 离首帧第一个包发出不超过这么久的才算包串（微秒）；再晚的是匀速发的，量到的是发送端的节奏。
const TRAIN_SEND_US: u64 = 5_000;

/// 反馈的请求列表里表示结论的两个“分片号”，“帧号”的位置放量到的速率（kbps）。
/// 只在双方都打开清晰起步时出现。
const HOLD: u16 = 0xfffe;
const SHOW: u16 = 0xfffd;

/// 发送端附在半分辨率首帧末尾的预告。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Offer {
    /// 清晰帧预计多少字节。
    pub sharp_bytes: u32,
    /// 从首帧到达算起，除了清晰帧的传输还要多久（毫秒）：反馈间隔、往返、编码（能提前编时和往返重叠）。
    pub lead_ms: u16,
}

const OFFER_MARK: [u8; 4] = *b"PDSS";
const OFFER_LEN: usize = 10;
/// 首帧之后、清晰帧之前的增量帧末尾带这个：还是粗的，接着等。异步硬编在首帧发布前后已经又交了一两帧，
/// 它们紧跟着首帧到，不带记号的话接收端会以为清晰帧来了。用户操作之后的帧不带。
const COARSE_MARK: [u8; 4] = *b"PDSC";
/// 首帧之后这么多帧以内才认 [`COARSE_MARK`]，再往后的帧不看末尾。
const COARSE_FRAMES: u32 = 64;

/// 给清晰帧之前的粗帧带上记号。
pub(super) fn mark_coarse(payload: &mut Vec<u8>) {
    payload.extend(COARSE_MARK);
}

impl Offer {
    /// 按半分辨率帧的大小和 QP 推算清晰帧：QP 每差 6.7，字节翻一倍；像素多 4 倍，字节多约 3.5 倍。
    /// 1440×900 桌面实测：半分辨率 QP 49 是 5.4 KB，原尺寸 QP 25 是 227 KB，按这个式子 226 KB。
    /// 硬件编码器不报 QP 时按每像素 1.4 比特（同一画面的实测）。
    pub fn predict(half_bytes: usize, qp: Option<u8>, half_px: u64, native_px: u64) -> u32 {
        /// 2^(n/6.7) × 1000，n 是 0–6。
        const STEP: [u64; 7] = [1000, 1109, 1230, 1364, 1513, 1677, 1860];
        let bytes = qp.map_or_else(
            || native_px.saturating_mul(1400) / 8000,
            |qp| {
                // 每 20 档是 2^(20/6.7) ≈ 7.92 倍
                let mut left = qp.saturating_sub(SHARP_QP);
                let mut bytes = u64::try_from(half_bytes).unwrap_or(u64::MAX);
                while left > 0 {
                    let step = left.min(6);
                    let scale = STEP.get(usize::from(step)).copied().unwrap_or(1000);
                    bytes = bytes.saturating_mul(scale) / 1000;
                    left -= step;
                }
                if native_px > half_px {
                    // 像素多 k 倍，字节多 0.875k 倍
                    bytes.saturating_mul(native_px).saturating_mul(875) / half_px.max(1) / 1000
                } else {
                    bytes
                }
            },
        );
        u32::try_from(bytes).unwrap_or(u32::MAX)
    }

    pub fn append(self, payload: &mut Vec<u8>) {
        payload.extend(self.sharp_bytes.to_le_bytes());
        payload.extend(self.lead_ms.to_le_bytes());
        payload.extend(OFFER_MARK);
    }

    /// 取下末尾的预告。
    fn take(payload: &mut Vec<u8>) -> Option<Self> {
        let at = payload.len().checked_sub(OFFER_LEN)?;
        let tail: [u8; OFFER_LEN] = payload.get(at..)?.try_into().ok()?;
        let [b0, b1, b2, b3, l0, l1, mark @ ..] = tail;
        if mark != OFFER_MARK {
            return None;
        }
        payload.truncate(at);
        Some(Self {
            sharp_bytes: u32::from_le_bytes([b0, b1, b2, b3]),
            lead_ms: u16::from_le_bytes([l0, l1]),
        })
    }

    /// 从首帧到达到清晰帧送到要多久（微秒）。`exact` 表示速率是量出来的，不是下界。
    fn wait_us(self, bps: u64, exact: bool) -> u64 {
        let transfer = u64::from(self.sharp_bytes).saturating_mul(8_000_000) / bps.max(1);
        let factor = if exact { TRANSFER_PERMILLE } else { 1000 };
        (u64::from(self.lead_ms) * 1000).saturating_add(transfer.saturating_mul(factor) / 1000)
    }
}

/// 接收端的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Decision {
    pub hold: bool,
    pub bps: u64,
}

impl Decision {
    fn entry(self) -> (u32, u16) {
        let kbps = u32::try_from(self.bps / 1000).unwrap_or(u32::MAX);
        (kbps, if self.hold { HOLD } else { SHOW })
    }

    /// 从请求列表里取出结论，剩下的是普通请求。
    pub fn take(requests: &mut Vec<(u32, u16)>) -> Option<Self> {
        let mut found = None;
        requests.retain(|&(kbps, code)| {
            if code != HOLD && code != SHOW {
                return true;
            }
            found = Some(Self {
                hold: code == HOLD,
                bps: u64::from(kbps).saturating_mul(1000),
            });
            false
        });
        found
    }
}

/// 出图之后现在显示，还是先留着。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    Show,
    Hold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Watching,
    Weighing { frame: u32, offer: Offer, at: Time },
    Holding { frame: u32, at: Time, until: Time },
    Done,
}

#[derive(Debug)]
pub(super) struct StartHold {
    state: State,
    first: Option<u32>,
    packets: Vec<(Time, Time, u32)>,
    decision: Option<Decision>,
    held: Option<bool>,
    repeats: u8,
    /// 首帧从收齐到解出来用了多久。清晰帧也要解码，到时限时按它让出时间。
    decode_us: u64,
    /// 调用方手上留着没显示的帧。
    kept: Option<u32>,
    /// 首帧之后收齐的最新一个粗帧。
    coarse: Option<u32>,
    /// 等的那个清晰帧的包。
    watch: Option<KeyWatch>,
    /// 因为只差一点延过时限了。
    near: bool,
    notes: Vec<String>,
    /// 为什么不再等（日志用，见 [`super::StartOutcome::why`]）。
    why: &'static str,
}

impl StartHold {
    pub const fn new() -> Self {
        Self {
            state: State::Watching,
            first: None,
            packets: Vec::new(),
            decision: None,
            held: None,
            repeats: 0,
            decode_us: 0,
            kept: None,
            coarse: None,
            watch: None,
            near: false,
            notes: Vec::new(),
            why: "",
        }
    }

    /// 首帧的每个包（含校验），按到达顺序。只留下包串。
    pub fn on_packet(&mut self, now: Time, sent: Time, frame: u32, size: usize) {
        if matches!(self.state, State::Holding { .. } | State::Done)
            || *self.first.get_or_insert(frame) != frame
            || self.packets.len() >= TRAIN_PACKETS
            || self
                .packets
                .first()
                .is_some_and(|p| sent.since(p.0) > TRAIN_SEND_US)
        {
            return;
        }
        self.packets
            .push((sent, now, u32::try_from(size).unwrap_or(u32::MAX)));
        self.weigh(now);
    }

    /// 等待期间，下一个关键帧（就是清晰帧）的每个包。推算到时限还收不齐就不再等，接着问 [`Self::release`]。
    pub fn on_key_packet(&mut self, now: Time, sent: Time, frame: u32, place: Place) {
        let State::Holding {
            frame: first,
            at,
            until,
        } = self.state
        else {
            return;
        };
        if frame == first {
            return;
        }
        let watch = self
            .watch
            .get_or_insert_with(|| KeyWatch::new(now, sent, frame));
        if watch.frame != frame {
            return;
        }
        watch.on_packet(now, sent, place);
        let Some(f) = watch.forecast(now).filter(|f| f.done > until) else {
            return;
        };
        // 没丢包、只差一点：再等这一点，好过先闪一下粗的。只让一次，也不超过总时限
        if f.rounds == 0 && !self.near && f.done <= until.plus(NEAR_US) {
            self.near = true;
            let longer = until.plus(NEAR_US).min(at.plus(HOLD_LIMIT_US));
            self.state = State::Holding {
                frame: first,
                at,
                until: longer.max(until),
            };
            return;
        }
        // 没丢包、收得和发得一样快：慢的是发送端起头的节奏，它还会加快，等到时限再说
        if f.rounds == 0 && f.paced {
            return;
        }
        self.notes.push(format!(
            "清晰起步：清晰帧赶不上，丢包 {}‰、还要补 {} 轮、每轮 {} ms，预计再等 {} ms 才收齐，时限只剩 {} ms；等了 {} ms，显示首帧",
            f.loss_permille,
            f.rounds,
            f.repair_us / 1000,
            f.done.since(now) / 1000,
            until.since(now) / 1000,
            now.since(at) / 1000
        ));
        self.finish("sharp_late");
    }

    /// 一帧收齐了：取下预告。没有预告的第一帧说明发送端没打开，不等。
    pub fn on_frame(&mut self, now: Time, frame: u32, payload: &mut Vec<u8>) {
        let near = self
            .first
            .is_some_and(|first| first != frame && frame.wrapping_sub(first) <= COARSE_FRAMES);
        if near && payload.ends_with(&COARSE_MARK) {
            payload.truncate(payload.len().saturating_sub(COARSE_MARK.len()));
            self.coarse = Some(frame);
            return;
        }
        if let State::Holding {
            frame: first,
            until,
            ..
        } = &mut self.state
        {
            // 后来的帧收齐了，只差解码：这时换回半分辨率只会闪一下。像素是首帧的 4 倍，按两倍耗时让
            if frame != *first && now < *until {
                self.watch = None;
                let grace = self.decode_us.saturating_mul(2).min(DECODE_GRACE_US);
                *until = (*until).max(now.plus(grace));
            }
            return;
        }
        if self.state != State::Watching {
            return;
        }
        let offer = Offer::take(payload);
        self.state = match offer {
            Some(offer) if self.first == Some(frame) => State::Weighing {
                frame,
                offer,
                at: now,
            },
            Some(_) | None => State::Done,
        };
        if self.state == State::Done {
            self.why = "no_offer";
        }
        self.weigh(now);
    }

    /// 让没让首帧等清晰帧，没下过结论是 `None`。
    pub const fn held(&self) -> Option<bool> {
        self.held
    }

    fn weigh(&mut self, now: Time) {
        let State::Weighing { frame, offer, at } = self.state else {
            return;
        };
        let span = Span::of(self.packets.iter());
        let bps = span.bps(MIN_SPAN_US);
        let bound = Span {
            send_us: 0,
            recv_us: span.recv_us.saturating_sub(JITTER_US),
            ..span
        }
        .bps(1_000);
        let exact = span.recv_us > MIN_SPAN_US;
        let wait = offer.wait_us(bps, exact);
        let ready = self.packets.len() >= TRAIN_PACKETS || now.since(at) >= WEIGH_US;
        if !ready && offer.wait_us(bound, false) <= HOLD_LIMIT_US {
            return;
        }
        let hold = wait <= HOLD_LIMIT_US && span.packets > 1;
        self.decision = Some(Decision { hold, bps });
        self.held = Some(hold);
        self.repeats = REPEATS;
        self.notes.push(format!(
            "清晰起步：首帧 {} 个包、跨 {} µs，链路约 {} kbps；清晰帧约 {} 字节，预计再等 {} ms，{}",
            span.packets,
            span.recv_us,
            bps / 1000,
            offer.sharp_bytes,
            wait / 1000,
            if hold { "先不显示" } else { "立刻显示" }
        ));
        if !hold {
            self.why = "verdict_show";
        }
        self.state = if hold {
            State::Holding {
                frame,
                at,
                until: at.plus(wait.saturating_add(HOLD_MARGIN_US).min(HOLD_LIMIT_US)),
            }
        } else {
            State::Done
        };
    }

    /// `frame` 解出来了。
    pub fn display(&mut self, now: Time, frame: u32) -> Display {
        self.advance(now);
        match self.state {
            State::Weighing { frame: first, .. } | State::Holding { frame: first, .. }
                if first == frame =>
            {
                if let State::Weighing { at, .. } | State::Holding { at, .. } = self.state {
                    self.decode_us = now.since(at);
                }
                self.kept = Some(frame);
                return Display::Hold;
            }
            State::Weighing { .. } | State::Holding { .. } if self.coarse == Some(frame) => {
                self.kept = Some(frame);
                return Display::Hold;
            }
            State::Holding { at, .. } => self.notes.push(format!(
                "清晰起步：等了 {} ms，显示后来的第 {frame} 帧",
                now.since(at) / 1000
            )),
            State::Weighing { .. } | State::Watching | State::Done => {}
        }
        self.finish("newer_frame");
        self.kept = None;
        Display::Show
    }

    fn advance(&mut self, now: Time) {
        self.weigh(now);
        if let State::Holding { at, until, .. } = self.state {
            if now >= until {
                self.notes.push(format!(
                    "清晰起步：等了 {} ms 清晰帧没到，显示首帧",
                    now.since(at) / 1000
                ));
                self.finish("limit");
            }
        }
    }

    /// 到点了，或者结论是立刻显示：返回留着的那一帧，调用方马上显示它。
    pub fn release(&mut self, now: Time) -> Option<u32> {
        self.advance(now);
        match self.state {
            State::Done => self.kept.take(),
            State::Watching | State::Weighing { .. } | State::Holding { .. } => None,
        }
    }

    /// 下一次要来问 [`Self::release`] 的时刻。
    pub fn next_at(&self) -> Option<Time> {
        match self.state {
            State::Weighing { at, .. } => Some(at.plus(WEIGH_US)),
            State::Holding { until, .. } => Some(until),
            State::Watching | State::Done => None,
        }
    }

    /// 用户按键、点击了：不再等。
    pub fn on_operation(&mut self, now: Time) {
        let waited = match self.state {
            State::Weighing { at, .. } | State::Holding { at, .. } => now.since(at),
            State::Watching | State::Done => {
                self.finish("operation");
                return;
            }
        };
        self.notes.push(format!(
            "清晰起步：用户在操作，等了 {} ms，显示首帧",
            waited / 1000
        ));
        self.finish("operation");
    }

    /// 不再等，只记第一个原因。
    const fn finish(&mut self, why: &'static str) {
        if self.why.is_empty() {
            self.why = why;
        }
        self.state = State::Done;
    }

    pub fn outcome(&self) -> super::StartOutcome {
        super::StartOutcome {
            hold: self.held,
            bps: self.decision.map_or(0, |d| d.bps),
            why: self.why,
        }
    }

    /// 写进这份反馈的结论。
    pub fn entry(&mut self) -> Option<(u32, u16)> {
        let decision = self.decision.filter(|_| self.repeats > 0)?;
        self.repeats -= 1;
        Some(decision.entry())
    }

    /// 结论还没带够份数：没有新包也要照常发反馈。
    pub const fn reporting(&self) -> bool {
        self.repeats > 0
    }

    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFER: Offer = Offer {
        sharp_bytes: 227_000,
        lead_ms: 200,
    };

    /// 首帧 5 个原片加 3 个校验，每包隔 `gap`；原片到齐时收齐。
    fn fed(packets: u32, gap: u64) -> (StartHold, Time) {
        let mut h = StartHold::new();
        let mut now = Time(0);
        for i in 0..packets {
            now = Time(u64::from(i) * gap);
            h.on_packet(now, Time(0), 1, 1200);
            if i == 4 {
                let mut payload = vec![7; 20];
                OFFER.append(&mut payload);
                h.on_frame(now, 1, &mut payload);
                assert_eq!(payload, vec![7; 20], "预告不交给解码器");
            }
        }
        (h, now)
    }

    #[test]
    fn a_fast_link_holds_the_first_picture_until_the_next_one() {
        // 20 Mbps
        let (mut h, now) = fed(8, 480);
        assert_eq!(h.display(now, 1), Display::Hold);
        let (kbps, code) = h.entry().unwrap();
        assert!(code == HOLD && kbps > 10_000, "{kbps}");
        assert_eq!(h.held(), Some(true));
        assert_eq!(h.release(Time(200_000)), None);
        assert_eq!(h.display(Time(330_000), 2), Display::Show);
        assert_eq!(h.release(Time(900_000)), None, "留着的已经被替换");
        assert_eq!(h.next_at(), None);
    }

    #[test]
    fn a_narrow_link_shows_at_once_without_waiting_for_more_samples() {
        for gap in [32_000, 6_900, 4_800] {
            let (mut h, now) = fed(5, gap);
            assert_eq!(h.display(now, 1), Display::Show, "{gap}");
            assert_eq!(h.entry().unwrap().1, SHOW);
            assert_eq!(h.held(), Some(false));
        }
    }

    #[test]
    fn a_native_first_key_is_judged_by_its_train_only() {
        // 最前 8 个包一批发、20 Mbps 到，后面的按 1.75 Mbps 匀速
        let mut h = StartHold::new();
        let mut now = Time(0);
        for i in 0..50u64 {
            let paced = i.saturating_sub(7) * 5_500;
            now = Time(i.min(7) * 480 + paced);
            h.on_packet(now, Time(paced), 1, 1200);
        }
        let mut payload = Vec::new();
        OFFER.append(&mut payload);
        h.on_frame(now, 1, &mut payload);
        assert_eq!(h.display(now, 1), Display::Hold);
        assert_eq!(h.entry().unwrap(), (16_800, HOLD));
    }

    #[test]
    fn the_hold_is_bounded_and_shows_what_it_kept() {
        let (mut h, now) = fed(8, 480);
        assert_eq!(h.display(now, 1), Display::Hold);
        let until = h.next_at().unwrap();
        assert!(until <= Time(5 * 480).plus(HOLD_LIMIT_US));
        assert_eq!(h.release(until), Some(1));
        assert_eq!(h.release(until), None);
        // 样本不够时最多再凑 20 ms，也只显示一次
        let (mut h, now) = fed(5, 480);
        assert_eq!(h.display(now, 1), Display::Hold);
        assert_eq!(h.next_at(), Some(now.plus(WEIGH_US)));
    }

    #[test]
    fn coarse_followers_replace_what_is_kept_but_do_not_end_the_hold() {
        let (mut h, now) = fed(8, 480);
        assert_eq!(h.display(now, 1), Display::Hold);
        let until = h.next_at();
        let mut payload = vec![7; 20];
        mark_coarse(&mut payload);
        h.on_frame(now, 2, &mut payload);
        assert_eq!(payload, vec![7; 20], "记号不交给解码器");
        assert_eq!(h.next_at(), until, "不多给时间");
        assert_eq!(h.display(now, 2), Display::Hold);
        assert_eq!(h.release(until.unwrap()), Some(2), "到时限显示最新的");
        // 已经在显示了：照样去掉记号，照常显示
        mark_coarse(&mut payload);
        h.on_frame(now, 3, &mut payload);
        assert_eq!((payload.len(), h.display(now, 3)), (20, Display::Show));
        // 清晰帧不带记号，来了就显示
        let (mut h, now) = fed(8, 480);
        h.display(now, 1);
        h.on_frame(now, 2, &mut vec![7; 20]);
        assert_eq!(h.display(now, 2), Display::Show);
    }

    #[test]
    fn a_collected_sharp_key_gets_time_to_decode_but_not_forever() {
        let (mut h, now) = fed(8, 480);
        assert_eq!(h.display(now.plus(50_000), 1), Display::Hold);
        let until = h.next_at().unwrap();
        h.on_frame(Time(until.micros() - 1_000), 2, &mut vec![7; 20]);
        assert_eq!(h.release(until), None, "清晰帧在解码");
        let last = h.next_at().unwrap();
        assert!(last <= until.plus(DECODE_GRACE_US));
        assert_eq!(h.release(last), Some(1), "解不出来也有时限");
    }

    #[test]
    fn a_key_that_will_not_make_it_ends_the_hold_early() {
        // 清晰帧 190 个原片，每包 0.9 ms；丢三分之一，补发一轮 60 ms
        for (every, early) in [(0, false), (3, true)] {
            let (mut h, now) = fed(8, 480);
            assert_eq!(h.display(now, 1), Display::Hold);
            let (until, start) = (h.next_at().unwrap(), now.plus(200_000));
            let mut released = None;
            for i in 0..190u64 {
                let at = start.plus(i * 900);
                let fixed = i.checked_sub(67).filter(|i| every > 0 && i % every == 0);
                let fresh = (every == 0 || i % every != 0).then_some(i);
                for index in fixed.into_iter().chain(fresh) {
                    let place = Place {
                        index: usize::try_from(index).unwrap(),
                        originals: 190,
                        parity: 0,
                    };
                    h.on_key_packet(at, Time(0), 2, place);
                }
                released = released.or_else(|| h.release(at).map(|f| (f, at)));
            }
            assert_eq!(released.is_some(), early, "{released:?} {until:?}");
            if let Some((frame, at)) = released {
                assert!(frame == 1 && at > start && at < until, "{at:?}");
                assert!(h.take_notes().iter().any(|n| n.contains("清晰帧赶不上")));
            }
        }
    }

    #[test]
    fn a_clean_key_a_little_late_gets_the_little_it_needs_once() {
        // 100 个原片，每 `gap` 到一个，头一个在约 203 ms，时限约 410 ms
        for (gap, held) in [(2_300, true), (4_500, false)] {
            let (mut h, now) = fed(8, 480);
            assert_eq!(h.display(now, 1), Display::Hold);
            let (until, start) = (h.next_at().unwrap(), now.plus(200_000));
            let mut released = None;
            for i in 0..100u64 {
                let at = start.plus(i * gap);
                let place = Place {
                    index: usize::try_from(i).unwrap(),
                    originals: 100,
                    parity: 0,
                };
                h.on_key_packet(at, Time(0), 2, place);
                released = released.or_else(|| h.release(at));
            }
            assert_eq!(released.is_none(), held, "{gap} {until:?}");
            if held {
                assert_eq!(h.next_at(), Some(until.plus(NEAR_US)));
            }
        }
    }

    /// 一个不丢、收得和发得一样快：慢的是发送端起头的节奏，不提前放弃（真机 ae74af41：推算还要 254 毫秒，
    /// 实际 97 毫秒就收齐了）。到时限照旧显示首帧。
    #[test]
    fn the_senders_own_pace_is_not_a_slow_link() {
        for paced in [true, false] {
            let (mut h, now) = fed(8, 480);
            assert_eq!(h.display(now, 1), Display::Hold);
            let (until, start) = (h.next_at().unwrap(), now.plus(200_000));
            let mut released = None;
            for i in 0..100u64 {
                let at = start.plus(i * 4_500);
                let place = Place {
                    index: usize::try_from(i).unwrap(),
                    originals: 100,
                    parity: 0,
                };
                let sent = Time(if paced { i * 4_500 } else { i * 100 });
                h.on_key_packet(at, sent, 2, place);
                released = released.or_else(|| h.release(at).map(|_| at));
            }
            let at = released.unwrap();
            assert_eq!(at >= until, paced, "{at:?} {until:?}");
        }
    }

    #[test]
    fn an_operation_ends_the_hold() {
        let (mut h, now) = fed(8, 480);
        assert_eq!(h.display(now, 1), Display::Hold);
        h.on_operation(now.plus(10_000));
        assert_eq!(h.release(now.plus(10_000)), Some(1));
    }

    #[test]
    fn a_first_frame_without_an_offer_is_never_held() {
        let mut h = StartHold::new();
        h.on_packet(Time(0), Time(0), 1, 1200);
        let mut payload = vec![7; 20];
        h.on_frame(Time(0), 1, &mut payload);
        assert_eq!((payload.len(), h.display(Time(0), 1)), (20, Display::Show));
        assert_eq!(h.entry(), None);
    }

    #[test]
    fn the_verdict_rides_in_three_reports_and_leaves_real_requests_alone() {
        let (mut h, _) = fed(8, 480);
        for _ in 0..REPEATS {
            assert!(h.reporting());
            let mut list = vec![(3, 1), h.entry().unwrap(), (4, u16::MAX)];
            assert!(Decision::take(&mut list).unwrap().hold);
            assert_eq!(list, vec![(3, 1), (4, u16::MAX)]);
        }
        assert!(!h.reporting() && h.entry().is_none());
    }

    #[test]
    fn the_size_prediction_matches_the_measured_desktop() {
        let (half, native) = (720 * 450, 1440 * 900);
        // 同尺寸只按 QP 推算
        assert_eq!(Offer::predict(50_000, Some(25), native, native), 50_000);
        let bytes = Offer::predict(5_400, Some(49), half, native);
        assert!((200_000..250_000).contains(&bytes), "{bytes}");
        assert_eq!(Offer::predict(5_400, None, half, native), 226_800);
    }
}
