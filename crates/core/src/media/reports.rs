//! 收端决定何时回报。产品事件循环和仿真各自推进时钟，共用触发条件。
use super::{decode_feedback_v2, encode_feedback_v2, Error, Feedback, MediaReceiver, Time};

/// 一直没有新包、需要的补片或结算变化时，沿用 v1 的空闲反馈间隔。
const IDLE_US: u64 = 1_000_000;

// H.264 双端实验。仅媒体数据报有效，与奇偶校验、探测和控制通道分开。
// 请求再报告一次当前送达边界，不要求重放原始到达记录。
pub(super) const REQUEST_CONFIRMATION: u8 = 8;

/// 实验控制通道。仍按同一份反馈长度计费。只有位图有效，不产生新的网络测量。
pub const DELIVERY_ONLY: u8 = 8;

fn confirmation(rx: &MediaReceiver) -> Vec<u8> {
    let (floor, delivered) = rx.log.snapshot();
    let receipt = Feedback {
        floor,
        delivered,
        ..Feedback::default()
    };
    encode_feedback_v2(&receipt, &[], None)
}

pub(super) fn decode_confirmation(body: &[u8]) -> Result<Feedback, Error> {
    let (receipt, nacks, arrivals) = decode_feedback_v2(body)?;
    if !nacks.is_empty()
        || arrivals.is_some()
        || receipt.recv_bytes_per_s != 0
        || receipt.loss_permille != 0
        || receipt.queue_delay_us != 0
        || !receipt.confirms(receipt.floor)
    {
        return Err(Error::Inconsistent("补确认只能携带肯定送达位图"));
    }
    Ok(receipt)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Settled,
    Received,
    Missing,
    Idle,
    Confirmation,
}

#[derive(Debug)]
pub struct Report {
    pub reason: Reason,
    pub body: Vec<u8>,
}

impl Report {
    #[must_use]
    pub const fn control_flags(&self) -> u8 {
        match self.reason {
            Reason::Confirmation => DELIVERY_ONLY,
            Reason::Settled | Reason::Received | Reason::Missing | Reason::Idle => 0,
        }
    }
}

#[derive(Debug)]
pub struct Check {
    pub expired: Vec<u32>,
    pub report: Option<Report>,
}

#[derive(Debug)]
pub struct Schedule {
    received: bool,
    confirm: bool,
    repeated_floor: bool,
    floor: u32,
    last: Time,
}

impl Schedule {
    #[must_use]
    pub const fn new(now: Time) -> Self {
        Self {
            received: false,
            confirm: false,
            repeated_floor: false,
            floor: 0,
            last: now,
        }
    }

    /// 任一视频数据报到达，包括探测与补片。多包合并在一次检查里。
    pub const fn received(&mut self) {
        self.received = true;
    }

    /// 关键帧的原始分片已验证，且异步解码队列已接收任务或已出图。
    /// 与定期反馈相同，这里检查的是传输送达，不能据此报告解码成功或显示。
    /// 只提前唤醒普通反馈检查，不构造确认或消耗到达记录。旧边界、丢帧和
    /// 未经原始分片验证的预览都不能提前确认。
    #[must_use]
    pub fn delivered_key_ready(
        &self,
        rx: &MediaReceiver,
        id: crate::stage_feedback::Identity,
    ) -> bool {
        if !rx.reports
            || !id.header.key
            || id.header.codec != super::Codec::H264
            || id.frame == self.floor
            || rx.decoded != Some(id.frame)
        {
            return false;
        }
        let (floor, delivered) = rx.log.snapshot();
        floor == id.frame && delivered & 1 == 1
    }

    /// 本地结算先于回报。边界进展可以来自重组超时，不能直接解释为帧已显示。
    #[must_use]
    pub fn poll(&mut self, rx: &mut MediaReceiver, now: Time) -> Check {
        let (floor, expired) = rx.settle(now);
        let report = self.reason(rx, now, floor).map(|reason| {
            // 正常的新报告可直接携带肯定结果。新一轮请求必须来自新结算。
            // 请求保护的是本帧所依赖的直接前序。若该前序已有自然重复的回报，
            // 不再追加一份。是否真正抵达仍由发送端独立结算。
            let covered = self.repeated_floor && self.floor.checked_add(1) == Some(floor);
            self.confirm = rx.confirmation_requested.take() == Some(floor)
                && reason == Reason::Settled
                && rx.decoded == Some(floor)
                && !covered;
            self.repeated_floor = self.floor == floor && rx.log.snapshot().1 & 1 == 1;
            self.received = false;
            self.floor = floor;
            self.last = now;
            Report {
                reason,
                body: if reason == Reason::Confirmation {
                    confirmation(rx)
                } else {
                    rx.feedback_datagram(now)
                },
            }
        });
        Check { expired, report }
    }

    fn reason(&self, rx: &MediaReceiver, now: Time, floor: u32) -> Option<Reason> {
        if floor != self.floor {
            Some(Reason::Settled)
        } else if self.received || rx.start_reporting() {
            Some(Reason::Received)
        } else if rx.wants_nack(now) {
            Some(Reason::Missing)
        } else if self.confirm && now > self.last && rx.decoded == Some(floor) && rx.reports {
            Some(Reason::Confirmation)
        } else {
            (now.since(self.last) >= IDLE_US).then_some(Reason::Idle)
        }
    }
}

/// QUIC 数据报没有可靠重发。首图分批到达时，反向漏掉一份反馈就可能使整帧
/// 无法对账。只在首次肯定签收时顺带重报连续的原始到达记录。发送历史按序号
/// 一次性取出，所以已经处理过的片不会重复记账，也不需要另发包或更改协议。
#[derive(Debug, Default)]
pub struct StartupHistory {
    prior: Option<super::ArrivalReport>,
    finished: bool,
}

impl StartupHistory {
    /// 只保护短的首图，超出上限或 MTU 时原样保留本次反馈和所有补片请求。
    pub fn protect(&mut self, body: &mut Vec<u8>, max_payload: usize) {
        const LIMIT: usize = 128;
        if self.finished {
            return;
        }
        let Ok((feedback, nacks, report)) = decode_feedback_v2(body) else {
            self.finished = true;
            return;
        };
        self.finished = feedback.floor != 0;
        if self.finished && (feedback.floor != 1 || !feedback.confirms(1)) {
            return;
        }
        let previous = self.prior.take();
        let combined = match (previous, report) {
            (None, None) => return,
            (None, Some(report)) => {
                if self.finished || report.arrivals.len() > LIMIT {
                    self.finished = true;
                    return;
                }
                report
            }
            (Some(prior), None) => prior,
            (Some(mut prior), Some(report)) => {
                let next = prior
                    .base_seq
                    .wrapping_add(u32::try_from(prior.arrivals.len()).unwrap_or(u32::MAX));
                if report.base_seq != next
                    || prior.arrivals.len().saturating_add(report.arrivals.len()) > LIMIT
                {
                    self.finished = true;
                    return;
                }
                prior.arrivals.extend(report.arrivals);
                prior
            }
        };
        if !self.finished {
            self.prior = Some(combined);
            return;
        }
        // 不把缺口改成肯定结果，也不重复回报包含丢失的窗口。
        if feedback.loss_permille == 0 && combined.arrivals.iter().all(Option::is_some) {
            let extended = encode_feedback_v2(&feedback, &nacks, Some(&combined));
            if extended.len() <= max_payload {
                *body = extended;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_report_is_not_solicited_by_the_clock_and_video_is_coalesced() {
        let mut rx = MediaReceiver::detached(Time(3), 20_000);
        let mut schedule = Schedule::new(Time(3));
        assert!(schedule.poll(&mut rx, Time(20_003)).report.is_none());
        schedule.received();
        schedule.received();
        let result = schedule.poll(&mut rx, Time(40_003));
        let report = result.report.unwrap();
        assert_eq!(report.reason, Reason::Received);
        assert!(!report.body.is_empty());
        assert!(schedule.poll(&mut rx, Time(40_003)).report.is_none());
        assert!(schedule.poll(&mut rx, Time(1_040_002)).report.is_none());
        assert_eq!(
            schedule
                .poll(&mut rx, Time(1_040_003))
                .report
                .unwrap()
                .reason,
            Reason::Idle
        );
    }

    #[test]
    fn a_decoded_key_only_advances_a_real_unreported_delivery_once() {
        let mut rx = MediaReceiver::detached(Time::ZERO, 20_000);
        let mut schedule = Schedule::new(Time::ZERO);
        let mut id = crate::stage_feedback::Identity {
            frame: 2,
            reference: 0,
            header: crate::video::FrameHeader {
                codec: crate::video::Codec::H264,
                key: true,
                width: 80,
                height: 64,
            },
        };
        rx.decoded = Some(2);
        rx.set_reports(true);
        schedule.received();
        assert!(!schedule.delivered_key_ready(&rx, id));
        rx.log.delivered(2);
        assert!(schedule.delivered_key_ready(&rx, id));
        id.header.key = false;
        assert!(!schedule.delivered_key_ready(&rx, id));
        id.header.key = true;
        rx.set_reports(false);
        assert!(!schedule.delivered_key_ready(&rx, id));
        rx.set_reports(true);
        let early = schedule.poll(&mut rx, Time(2_000)).report.unwrap();
        assert_eq!(early.reason, Reason::Settled);
        assert_eq!(early.control_flags(), 0);
        assert!(!schedule.delivered_key_ready(&rx, id));
        assert!(schedule.poll(&mut rx, Time(20_000)).report.is_none());
        rx.decoded = Some(3);
        rx.log.advance(3);
        id.frame = 3;
        assert!(!schedule.delivered_key_ready(&rx, id));
    }

    #[test]
    fn floor_can_advance_without_a_new_packet_and_is_only_reported_once() {
        let mut rx = MediaReceiver::detached(Time(0), 20_000);
        let mut schedule = Schedule::new(Time(0));
        rx.log.advance(5);
        let report = schedule.poll(&mut rx, Time(20_000)).report.unwrap();
        assert_eq!(report.reason, Reason::Settled);
        assert_eq!(rx.last_feedback().unwrap().floor, 5);
        assert!(schedule.poll(&mut rx, Time(40_000)).report.is_none());
    }
}
