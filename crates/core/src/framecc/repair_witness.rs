//! 窄带恢复实验。复用小帧后已在发送的 RS 校验，观察三个独立发送批次。
//! 不把校验算成画面吞吐，不修改探测组或起步下界。
use super::{FrameCc, PacketKind, PacketResult, Sample, Time, KEEP_US, MIN_SPAN_US, PACER_TICK_US};
use crate::{cc::report::DELTA_UNIT_US, transport::RS_PARITY_PREFIX};

#[derive(Debug, Clone, Default)]
pub(super) struct Witness {
    data: Option<Group>,
    streak: Option<Streak>,
}

#[derive(Debug, Clone)]
struct Group {
    first: PacketResult,
    expected: u32,
    second: Option<PacketResult>,
}

impl Group {
    fn add(&mut self, packet: PacketResult) -> bool {
        if self.expected != 2
            || self.second.is_some()
            || !Self::follows(self.first, packet)
            || packet.sent.frame != self.first.sent.frame
            || packet.sent.size > self.first.sent.size
        {
            return false;
        }
        self.second = Some(packet);
        true
    }

    fn follows(prev: PacketResult, next: PacketResult) -> bool {
        prev.sent.seq.wrapping_add(1) == next.sent.seq
            && prev.sent.send_time == next.sent.send_time
            && prev
                .recv_time
                .zip(next.recv_time)
                .is_some_and(|(a, b)| a < b)
    }

    fn delivery_rate(&self, parity: PacketResult) -> Option<u64> {
        if self.expected != 1 + u32::from(self.second.is_some())
            || !Self::follows(self.second.unwrap_or(self.first), parity)
            || parity.sent.size.checked_sub(self.first.sent.size)?
                != u32::try_from(RS_PARITY_PREFIX).ok()?
        {
            return None;
        }
        let recv = parity.recv_time?.since(self.first.recv_time?);
        if recv < MIN_SPAN_US {
            return None;
        }
        // 只计首包之后确实交付的内容，留一拍与一个反馈刻度给计时误差。
        let duration = recv.saturating_add(PACER_TICK_US + DELTA_UNIT_US);
        let bytes = u64::from(parity.sent.size) + self.second.map_or(0, |p| u64::from(p.sent.size));
        Some(bytes * 1_000_000 / duration)
    }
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
            let span = self.frames.get(&frame);
            let expected = span.and_then(|s| s.known_total).map_or(0, |n| n.get());
            if span
                .is_some_and(|s| matches!(expected, 1 | 2) && s.sent == expected && s.resolved == 0)
            {
                self.witness.data = Some(Group {
                    first: *result,
                    expected,
                    second: None,
                });
            } else if !self
                .witness
                .data
                .as_mut()
                .is_some_and(|group| group.add(*result))
            {
                self.witness = Witness::default();
            }
            return;
        }
        let Some(rate) = self.witness.close_group(result) else {
            return;
        };
        let before = self.capacity_bps();
        if rate.saturating_mul(8) > before {
            self.capacity.on_sample(Sample::AtLeast(rate));
            self.notes.push(format!(
                "容量 {} → {} kbps：连续三组原片与校验包的交付间隔支持 {} kbps",
                before / 1000,
                self.capacity_bps() / 1000,
                rate / 125
            ));
        }
    }
}

impl Witness {
    // 同一发送批次的完整原片和校验提供一次独立的收包间隔，取连续三组中最低的速率。
    fn close_group(&mut self, parity: &PacketResult) -> Option<u64> {
        let group = self.data.take()?;
        let rate = group.delivery_rate(*parity)?;
        let data = group.first;
        let p = parity.sent;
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
