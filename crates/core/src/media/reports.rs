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

/// 按本轮控制通道的实际提交结果，返回阶段记录新增的协议字节数。
pub fn submit<E>(
    now: Time,
    report: Option<Report>,
    stage_outbox: &mut crate::stage_feedback::Outbox,
    max_payload: impl FnOnce() -> usize,
    mut send: impl FnMut(u8, &[u8]) -> Result<(), E>,
) -> Result<u64, E> {
    // 补确认只带送达位图。阶段封装中的 feedback 固定按网络测量解释，
    // 因而补确认必须保留自己的标志单发，不能作为普通反馈合入。
    let mut feedback = None;
    if let Some(report) = report {
        let flags = report.control_flags();
        if flags == 0 && stage_outbox.dirty() {
            feedback = Some(report.body);
        } else {
            send(flags, &report.body)?;
        }
    }
    let Some(envelope) = stage_outbox.envelope(now, feedback) else {
        return Ok(0);
    };
    submit_stage(envelope, stage_outbox, max_payload(), send)
}

fn submit_stage<E>(
    mut envelope: crate::stage_feedback::Envelope,
    outbox: &mut crate::stage_feedback::Outbox,
    limit: usize,
    mut send: impl FnMut(u8, &[u8]) -> Result<(), E>,
) -> Result<u64, E> {
    use crate::proto::HEADER_LEN;
    let (bytes, prior) = if let Some(bytes) = envelope.encode(limit) {
        let prior = envelope
            .feedback
            .as_ref()
            .map_or(0, |body| body.len() + HEADER_LEN);
        (bytes, prior)
    } else {
        // 不截短到达报告。单独的阶段记录仍然放不下时保留到下一轮。
        let Some(body) = envelope.feedback.take() else {
            return Ok(0);
        };
        send(0, &body)?;
        let Some(bytes) = envelope.encode(limit) else {
            return Ok(0);
        };
        (bytes, 0)
    };
    send(crate::stage_feedback::CONTROL_FLAG, &bytes)?;
    outbox.submitted();
    Ok(u64::try_from(bytes.len() + HEADER_LEN - prior).unwrap_or(u64::MAX))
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
        } else if self.received {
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

#[cfg(test)]
mod tests {
    use super::*;

    use crate::proto::HEADER_LEN;
    use crate::stage_feedback::{Envelope, Outbox, CONTROL_FLAG};
    use crate::video::{Codec, FrameHeader};

    fn completed_picture() -> crate::stage_feedback::Record {
        use crate::stage_feedback::{DecodeResult, Identity, Record};
        Record::receive_done(
            Identity {
                frame: 3,
                reference: 2,
                header: FrameHeader {
                    codec: Codec::H264,
                    key: false,
                    width: 320,
                    height: 192,
                },
            },
            DecodeResult::Picture,
            Some(5),
            Some(8),
            Some(10),
        )
    }

    #[test]
    fn delivery_only_is_never_sent_as_a_measurement() {
        for stage in [false, true] {
            let mut outbox = if stage {
                pending_stage()
            } else {
                Outbox::default()
            };
            let body = encode_feedback_v2(
                &Feedback {
                    floor: 3,
                    delivered: 3,
                    ..Feedback::default()
                },
                &[],
                None,
            );
            let report = Report {
                reason: Reason::Confirmation,
                body: body.clone(),
            };
            let (sent, added) = submit_at_limit(&mut outbox, Some(report), 1200);
            assert_eq!(sent.first(), Some(&(DELIVERY_ONLY, body)));
            assert_eq!(sent.len(), 1 + usize::from(stage));
            if stage {
                let (flags, bytes) = sent.last().unwrap();
                assert_eq!(*flags, CONTROL_FLAG);
                let envelope = Envelope::decode(bytes).unwrap();
                assert!(envelope.feedback.is_none());
                assert_eq!(envelope.record, completed_picture());
                assert_eq!(added, (HEADER_LEN + bytes.len()) as u64);
            } else {
                assert_eq!(added, 0);
            }
            assert!(!outbox.dirty());
        }
    }

    fn pending_stage() -> Outbox {
        let mut out = Outbox::default();
        out.offer(completed_picture(), Time(50));
        out
    }

    fn normal_report() -> Report {
        Report {
            reason: Reason::Received,
            body: encode_feedback_v2(
                &Feedback {
                    floor: 3,
                    delivered: 3,
                    loss_permille: 111,
                    ..Feedback::default()
                },
                &[],
                None,
            ),
        }
    }

    fn submit_at_limit(
        out: &mut Outbox,
        report: Option<Report>,
        limit: usize,
    ) -> (Vec<(u8, Vec<u8>)>, u64) {
        let mut sent = vec![];
        let added = submit(
            Time(100),
            report,
            out,
            || limit,
            |flags, bytes| {
                sent.push((flags, bytes.to_vec()));
                Ok::<_, ()>(())
            },
        )
        .unwrap();
        (sent, added)
    }

    #[test]
    fn normal_feedback_is_complete_when_the_stage_record_needs_a_second_datagram() {
        let body = normal_report().body;
        let single = pending_stage()
            .envelope(Time(100), None)
            .unwrap()
            .encode(1200)
            .unwrap();
        let combined = pending_stage()
            .envelope(Time(100), Some(body.clone()))
            .unwrap()
            .encode(1200)
            .unwrap();
        let mut out = pending_stage();
        let (sent, added) = submit_at_limit(&mut out, Some(normal_report()), combined.len());
        assert_eq!(sent, [(CONTROL_FLAG, combined.clone())]);
        assert_eq!(added, (combined.len() - body.len()) as u64);
        assert!(!out.dirty());
        let mut out = pending_stage();
        let (sent, added) = submit_at_limit(&mut out, Some(normal_report()), combined.len() - 1);
        assert_eq!(sent, [(0, body.clone()), (CONTROL_FLAG, single.clone())]);
        assert_eq!(added, (single.len() + HEADER_LEN) as u64);
        assert!(!out.dirty());
        let mut out = pending_stage();
        let (sent, added) = submit_at_limit(&mut out, Some(normal_report()), single.len() - 1);
        assert_eq!(sent, [(0, body)]);
        assert_eq!(added, 0);
        assert!(out.dirty());
        assert_eq!(submit_at_limit(&mut out, None, 0), (vec![], 0));
        assert!(out.dirty());
        let (sent, added) = submit_at_limit(&mut out, None, single.len());
        assert_eq!(added, (single.len() + HEADER_LEN) as u64);
        assert_eq!(sent, [(CONTROL_FLAG, single)]);
        assert!(!out.dirty());
        assert_eq!(submit_at_limit(&mut out, None, 1200), (vec![], 0));
    }

    #[test]
    fn a_send_failure_does_not_consume_an_unsent_snapshot() {
        let split = pending_stage()
            .envelope(Time(100), None)
            .unwrap()
            .encode(1200)
            .unwrap()
            .len();
        for (limit, fail_at) in [(1200, 1), (split, 1), (split, 2)] {
            let mut out = pending_stage();
            let mut calls = 0;
            let result = submit(
                Time(100),
                Some(normal_report()),
                &mut out,
                || limit,
                |_, _| {
                    calls += 1;
                    if calls == fail_at {
                        Err(calls)
                    } else {
                        Ok(())
                    }
                },
            );
            assert_eq!(result, Err(fail_at));
            assert_eq!(calls, fail_at);
            assert!(out.dirty());
        }
    }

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
