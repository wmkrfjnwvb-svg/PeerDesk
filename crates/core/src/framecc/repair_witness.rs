//! 窄带恢复实验。复用单原片后已在发送的 RS 校验，观察三个独立发送批次。
//! 不把校验算成画面吞吐，不修改探测组或起步下界。
use super::{FrameCc, PacketKind, PacketResult, Sample, Time, KEEP_US, MIN_SPAN_US, PACER_TICK_US};
use crate::{cc::report::DELTA_UNIT_US, transport::RS_PARITY_PREFIX};

#[derive(Debug, Clone, Default)]
pub(super) struct Witness {
    data: Option<PacketResult>,
    streak: Option<Streak>,
}

#[derive(Debug, Clone)]
struct Streak {
    next_seq: u32,
    last_send: Time,
    first_send: Time,
    count: u8,
    min_bytes_per_s: u64,
}

impl FrameCc {
    pub(super) fn observe_existing_repair(&mut self, now: Time, result: &PacketResult) {
        let p = result.sent;
        if self.last_limited.is_none()
            || p.kind != PacketKind::Media
            || result.recv_time.is_none()
            || now.since(p.send_time) > KEEP_US
        {
            self.witness = Witness::default();
            return;
        }
        if let Some(frame) = p.frame {
            let single = self.frames.get(&frame).is_some_and(|span| {
                span.known_total.is_some_and(|n| n.get() == 1) && span.sent == 1
            });
            self.witness.data = single.then_some(*result);
            return;
        }
        let Some(rate) = self.witness.close_pair(result) else {
            return;
        };
        let before = self.capacity_bps();
        if rate.saturating_mul(8) > before {
            self.capacity.on_sample(Sample::AtLeast(rate));
            self.notes.push(format!(
                "容量 {} → {} kbps：连续三个原片与校验包的交付间隔支持 {} kbps",
                before / 1000,
                self.capacity_bps() / 1000,
                rate / 125
            ));
        }
    }
}

impl Witness {
    // 仅接受与已声明的单原片同批、紧邻、大小吻合的校验。
    fn close_pair(&mut self, parity: &PacketResult) -> Option<u64> {
        let data = self.data.take()?;
        let p = parity.sent;
        let recv = parity.recv_time?.since(data.recv_time?);
        if data.sent.seq.wrapping_add(1) != p.seq
            || p.send_time != data.sent.send_time
            || p.size.checked_sub(data.sent.size) != u32::try_from(RS_PARITY_PREFIX).ok()
            || recv < MIN_SPAN_US
        {
            self.streak = None;
            return None;
        }
        // 按两端实际间隔估算，仅计第二包。加一拍与一个反馈刻度，抑制批读造成的偏高值。
        let duration = recv.saturating_add(PACER_TICK_US + DELTA_UNIT_US);
        let rate = u64::from(p.size) * 1_000_000 / duration;
        let mut s = self
            .streak
            .take()
            .filter(|s| {
                s.next_seq == data.sent.seq
                    && p.send_time > s.last_send
                    && p.send_time.since(s.first_send) <= KEEP_US
            })
            .unwrap_or(Streak {
                next_seq: data.sent.seq,
                last_send: p.send_time,
                first_send: p.send_time,
                count: 0,
                min_bytes_per_s: rate,
            });
        s.next_seq = p.seq.wrapping_add(1);
        s.last_send = p.send_time;
        s.min_bytes_per_s = s.min_bytes_per_s.min(rate);
        s.count += 1;
        if s.count == 3 {
            Some(s.min_bytes_per_s)
        } else {
            self.streak = Some(s);
            None
        }
    }
}
