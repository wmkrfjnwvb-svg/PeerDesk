//! 反馈数据报也会丢失。首图未确认期间，让下一份报告可以携带最近一段真实的到达历史。
//! 不改变到达时钟、丢包位或序号。发送端 SendHistory::resolve 会剔除已经结算过的序号。

use super::{encode_feedback_v2, ArrivalReport, Feedback, HEADER_LEN, MAX_DATAGRAM};
use crate::cc::report::MAX_REPORT_PACKETS;

/// 三个初始探测窗口，向上取整到 64 位。限制额外内存及反向带宽。
const TAIL: usize = 64;

#[derive(Default)]
pub(super) struct EarlyReports {
    tail: Option<ArrivalReport>,
}

impl EarlyReports {
    /// 只有可以完整放进一份原格式数据报时才返回带重叠的编码。
    pub(super) fn extend(
        &mut self,
        feedback: &Feedback,
        nacks: &[(u32, u16)],
        current: &ArrivalReport,
    ) -> Option<Vec<u8>> {
        let mut prefix = self.tail.take().filter(|p| {
            let count = u32::try_from(p.arrivals.len()).unwrap_or(u32::MAX);
            p.base_seq.wrapping_add(count) == current.base_seq
                && p.arrivals.len().saturating_add(current.arrivals.len()) <= MAX_REPORT_PACKETS
        });
        let packet = prefix.as_mut().and_then(|p| {
            p.arrivals.extend_from_slice(&current.arrivals);
            let bytes = encode_feedback_v2(feedback, nacks, Some(p));
            (bytes.len() <= MAX_DATAGRAM - HEADER_LEN).then_some(bytes)
        });
        let recent = prefix.as_ref().unwrap_or(current);
        let skip = recent.arrivals.len().saturating_sub(TAIL);
        self.tail = Some(ArrivalReport {
            base_seq: recent
                .base_seq
                .wrapping_add(u32::try_from(skip).unwrap_or(u32::MAX)),
            arrivals: recent.arrivals.iter().skip(skip).copied().collect(),
        });
        packet
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::cc::report::{PacketKind, SendHistory, SentPacket};
    use crate::media::decode_feedback_v2;
    use crate::time::Time;

    fn report(base_seq: u32, n: usize) -> ArrivalReport {
        ArrivalReport {
            base_seq,
            arrivals: vec![Some(Time(500)); n],
        }
    }

    #[test]
    fn a_lost_report_is_recovered_without_counting_a_duplicate_or_inventing_arrivals() {
        let mut carry = EarlyReports::default();
        let mut histories = [SendHistory::new(), SendHistory::new()];
        for h in &mut histories {
            for seq in [u32::MAX, 0, 1, 2] {
                h.on_sent(SentPacket {
                    seq,
                    send_time: Time::ZERO,
                    size: 1194,
                    frame: Some(1),
                    kind: PacketKind::Media,
                });
            }
        }
        let feedback = Feedback::default();
        let mut first = report(u32::MAX, 2);
        first.arrivals.push(None);
        assert!(carry.extend(&feedback, &[], &first).is_none());
        let [lost, received] = &mut histories;
        assert_eq!(received.resolve(&first).len(), 3);
        let wire = carry.extend(&feedback, &[(1, 7)], &report(2, 1)).unwrap();
        let (f, nacks, full) = decode_feedback_v2(&wire).unwrap();
        assert_eq!((f, nacks), (feedback, vec![(1, 7)]));
        let full = full.unwrap();
        let recovered = lost.resolve(&full);
        assert_eq!(recovered.len(), 4);
        assert_eq!(
            recovered.iter().filter(|p| p.recv_time.is_none()).count(),
            1
        );
        assert_eq!(received.resolve(&full).len(), 1);
        assert!(received.resolve(&full).is_empty());
    }

    #[test]
    fn a_gap_never_becomes_a_loss_report_and_the_overlap_stays_bounded() {
        let mut carry = EarlyReports::default();
        let f = Feedback::default();
        assert!(carry.extend(&f, &[], &report(0, 1)).is_none());
        assert!(carry.extend(&f, &[], &report(10, 100)).is_none());
        let bytes = carry.extend(&f, &[], &report(110, 2)).unwrap();
        assert_eq!(
            decode_feedback_v2(&bytes).unwrap().2.unwrap(),
            report(46, 66)
        );
        assert!(carry
            .extend(&f, &[], &report(112, MAX_REPORT_PACKETS))
            .is_none());
        let large = report(112 + 1024, 900);
        assert!(carry.extend(&f, &[(1, 0); 48], &large).is_none());
        assert_eq!(carry.tail.unwrap().arrivals.len(), TAIL);
    }
}
