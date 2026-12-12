//! 单原片的非关键帧若整帧丢失，接收端只能等下一帧引用它才知道该请求重传。
//! 发送端在画面停下时多等一个反馈周期，至多主动补一次。正常 NACK 仍能继续恢复。
use super::*;
use crate::pacer::Pacer;

const FEEDBACK_US: u64 = 20_000;

/// 只保存当前候选的包号。原包和校验包中任意一个到达，单片帧就有足够的数据。
#[derive(Clone, Copy)]
pub(super) struct Tail {
    frame: u32,
    original: Option<u32>,
    parity: Option<u32>,
    last_sent: Time,
    /// 相邻两幅实际产帧的编码开始间隔。没有新画面的空编码不计入。
    gap: u64,
}

impl Tail {
    pub(super) const fn new(frame: u32, gap: u64) -> Self {
        Self {
            frame,
            original: None,
            parity: None,
            last_sent: Time::ZERO,
            gap,
        }
    }

    pub(super) fn sent(&mut self, now: Time, seq: u32, out: &Outgoing) {
        if out.kind != PacketKind::Media || out.fragment != Some((self.frame, 0)) {
            return;
        }
        if out.flags & FLAG_PARITY == 0 {
            self.original = Some(seq);
        } else {
            self.parity = Some(seq);
        }
        self.last_sent = now;
    }

    // 直接核对原始报告，即使先前的乱序报告已将这个序号按缺失结算，也保留迟到的正向证据。
    pub(super) fn answered(self, report: Option<&ArrivalReport>, marks: &[(u32, u16)]) -> bool {
        if marks.iter().any(|(frame, _)| *frame == self.frame) {
            return true;
        }
        let Some(report) = report else { return false };
        [self.original, self.parity]
            .into_iter()
            .flatten()
            .any(|seq| {
                usize::try_from(seq.wrapping_sub(report.base_seq))
                    .ok()
                    .and_then(|index| report.arrivals.get(index))
                    .is_some_and(Option::is_some)
            })
    }
}

impl MediaSender {
    pub(super) fn cancel_tail(&mut self, frame: u32) {
        if self.tail.is_some_and(|t| t.frame == frame) {
            self.tail = None;
        }
    }

    // 决定时只读本会话的真实发包、结论与时钟，不改变估计器，不生成虚构的丢包或请求。
    fn due_tail(&self, now: Time) -> Option<u32> {
        let tail = self.tail?;
        let frame = tail.frame;
        let &(unacked, _, _) = self.unacked.front()?;
        let age = now.since(tail.last_sent);
        // 稀疏更新时，沉默一个往返仍可能处于两次正常变化之间。
        // 给下一次变化预留上个间隔，最多两个往返；然后仍留一个反馈周期。
        let wait = if cfg!(feature = "tail-confirm") {
            self.resend_after_us()
                .max(tail.gap.min(self.rtt_us.saturating_mul(2)))
        } else {
            self.resend_after_us()
        };
        (tail.original.is_some()
            && self.reports
            && self.rtt_us > 0
            && self.unacked.len() == 1
            && unacked == frame
            && self.last_frame == frame
            && !self.resent.contains_key(&(frame, 0))
            && age >= wait.saturating_add(FEEDBACK_US)
            && age < self.cfg.deadline_us)
            .then_some(frame)
    }

    pub(super) fn queue_tail(&mut self, now: Time, pacer: &mut Pacer, pacing: bool) {
        let Some(frame) = self.due_tail(now) else {
            return;
        };
        // 不留下等待令牌的主动重传。调用方在本轮同步取走，下一帧没有机会越过它。
        if pacer.can_send_immediately(now, self.pacing_bps(pacing)) {
            self.tail = None;
            let out = self.retransmit(now, &[(frame, 0)]);
            if let Some(packet) = out.first() {
                let bytes = packet.body.len().saturating_add(HEADER_LEN);
                self.event(format!("尾帧 {frame} 主动补发入队 {bytes} B"));
                pacer.push_front(out);
            }
        }
    }
}
