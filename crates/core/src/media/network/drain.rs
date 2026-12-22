//! 低目标大帧的队列保护。只有开头已受阻、随后同帧时差明显回落时，才允许
//! 重新收集一次试发证据。单向时差仅作差使用，接收端无须与发送端对时。
use super::recovery::Recovery;
use crate::cc::report::{PacketKind, PacketResult, SentPacket};
use crate::time::Time;

struct Span {
    sent: Time,
    first: Time,
    last: Time,
    bytes: u64,
    count: u64,
    common_size: Option<u32>,
}

impl Span {
    fn new(packet: SentPacket, received: Time) -> Self {
        Self {
            sent: packet.send_time,
            first: received,
            last: received,
            bytes: 0,
            count: 0,
            common_size: Some(packet.size),
        }
    }
}

// 同一批连续等长包的最小时差及每包串行化用时，仅用来压低再次试发的上限。
struct Burst {
    size: u32,
    minimum: i128,
    spacing: u64,
}

pub(super) struct FramePace {
    pub(super) frame: u32,
    trial: Option<Recovery>,
    minimum: Option<i128>,
    burst: Option<Burst>,
    span: Option<Span>,
    cap: Option<(Time, u64)>,
    restarted: bool,
}

impl FramePace {
    pub(super) fn new(now: Time, frame: u32) -> Self {
        Self {
            frame,
            trial: Some(Recovery::new(now, frame)),
            minimum: None,
            burst: None,
            span: None,
            cap: None,
            restarted: false,
        }
    }

    pub(super) fn trial(&self, now: Time) -> Option<(u32, u64)> {
        self.trial.as_ref()?.trial(now)
    }

    pub(super) fn drain(&self, now: Time) -> Option<(u32, u64)> {
        let (at, rate) = self.cap?;
        (now.since(at) <= 500_000).then_some((self.frame, rate))
    }

    fn recheck(&mut self, now: Time, packet: SentPacket, transit: i128) {
        let Some(b) = &self.burst else { return };
        if packet.size != b.size || now.since(packet.send_time) > 150_000 {
            return;
        }
        let gain = u64::try_from(b.minimum - transit).unwrap_or(0);
        if gain <= 15_000 {
            return;
        }
        if !self.restarted && self.trial.is_none() {
            self.trial = Some(Recovery::new(now, self.frame));
            self.restarted = true;
        }
        if let Some(t) = self.trial.as_mut().filter(|t| !t.confirmed()) {
            // 排空期间最小时差可能分多次回落。扣除累计降幅后仍给包头和抖动留余量。
            // 不能以此确认容量，必须另行通过全新窗口的收发验证。
            let remaining = b.spacing.saturating_sub(gain).max(1);
            t.cap(u64::from(b.size) * 7_600_000 / remaining);
        }
    }

    fn sample(&mut self, now: Time, packet: SentPacket, r: Time) -> bool {
        let s = packet.send_time;
        let transit = i128::from(r.micros()) - i128::from(s.micros());
        let baseline = *self.minimum.get_or_insert(transit);
        let growth = transit - baseline;
        if growth <= 0 {
            self.minimum = Some(transit);
            self.recheck(now, packet, transit);
        }
        if let Some((_, rate)) = self.cap {
            // 降速后单包本身也需要串行化，留一个包的余量，不能把它一直算作排队。
            let serial = u64::from(packet.size) * 8_000_000 / rate;
            if growth <= i128::from(serial + 15_000) {
                self.cap = None;
            } else if now.since(s) <= 2_000_000 {
                self.cap = Some((now, rate));
            }
        }
        let w = self.span.get_or_insert_with(|| Span::new(packet, r));
        if r < w.last || s < w.sent {
            return false;
        }
        if r == w.last {
            return true;
        }
        w.last = r;
        w.common_size = w.common_size.filter(|size| *size == packet.size);
        w.bytes += u64::from(packet.size).saturating_sub(crate::proto::HEADER_LEN as u64);
        w.count += 1;
        let elapsed = r.since(w.first);
        if w.count < 2 || elapsed < 100_000 {
            return true;
        }
        let sent = s.since(w.sent);
        if sent <= 2_000 && self.burst.is_none() {
            self.burst = w.common_size.map(|size| Burst {
                size,
                minimum: baseline,
                spacing: elapsed / w.count,
            });
        }
        // 这个窗口只可降速。收包跨度不再拉长时，可能已受自己的限速约束，不能反复折扣。
        if growth > 60_000 && elapsed > sent.saturating_add(4_000) && now.since(s) <= 2_000_000 {
            let measured = w.bytes.saturating_mul(8_000_000) / elapsed;
            self.cap = Some((
                now,
                (measured.saturating_mul(9) / 10).clamp(60_000, 450_000),
            ));
        }
        self.span = Some(Span::new(packet, r));
        true
    }

    pub(super) fn report(&mut self, now: Time, packets: &[PacketResult]) -> bool {
        if packets.iter().any(|p| p.recv_time.is_none()) {
            return false;
        }
        if let Some(t) = &mut self.trial {
            // 一旦已放行试发，后续减速不能再次启动。
            self.restarted |= t.confirmed();
            if !t.report(now, packets) {
                self.trial = None;
            }
        }
        for p in packets {
            if p.sent.kind == PacketKind::Media && p.sent.frame == Some(self.frame) {
                let Some(r) = p.recv_time else { return false };
                if !self.sample(now, p.sent, r) {
                    return false;
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(s: u64, delay: u64) -> PacketResult {
        PacketResult {
            sent: SentPacket {
                seq: 1,
                send_time: Time(s),
                size: 1200,
                kind: PacketKind::Media,
                frame: Some(4),
            },
            recv_time: Some(Time(s + delay + 3_000_000)),
        }
    }

    fn congested() -> FramePace {
        let mut pace = FramePace::new(Time::ZERO, 4);
        for delay in [100_000, 174_000, 248_000] {
            assert!(pace.report(Time(delay + 25_000), &[packet(0, delay)]));
        }
        assert!(pace.trial(Time(280_000)).is_none());
        assert!(pace.drain(Time(280_000)).is_some());
        pace
    }

    #[test]
    fn restart_needs_independent_samples_and_expires_on_feedback_silence() {
        let mut pace = congested();
        assert!(pace.drain(Time(780_000)).is_none());
        let mut other = packet(340_000, 40_000);
        other.sent.frame = Some(8);
        assert!(pace.report(Time(410_000), &[other]));
        assert!(pace.trial.is_none());
        // 触发重测的包不计入下一次测量。
        assert!(pace.report(Time(450_000), &[packet(380_000, 40_000)]));
        for i in 0..4 {
            let sent = 460_000 + i * 55_000;
            assert!(pace.report(Time(sent + 70_000), &[packet(sent, 40_000)]));
            assert!(pace.trial(Time(sent + 70_000)).is_none());
        }
        assert!(pace.report(Time(750_000), &[packet(680_000, 40_000)]));
        assert!(pace
            .trial(Time(750_000))
            .is_some_and(|(_, bps)| bps > 175_000));
        assert!(pace.trial(Time(950_001)).is_none());
        assert!(pace.report(Time(1_090_000), &[packet(1_040_000, 10_000)]));
        assert!(pace.trial.is_none(), "同帧不得再次重启");
    }

    #[test]
    fn jitter_and_coalesced_receipt_cannot_authorize_a_ramp() {
        let mut pace = congested();
        for i in 0..24 {
            let s = 400_000 + i * 65_000;
            let delay = if i % 2 == 0 { 91_000 } else { 109_000 };
            assert!(pace.report(Time(s + delay + 20_000), &[packet(s, delay)]));
            assert!(pace.trial(Time(s + delay + 20_000)).is_none());
        }
        let mut loss = packet(2_000_000, 50_000);
        loss.recv_time = None;
        assert!(!pace.report(Time(2_100_000), &[packet(1_990_000, 30_000), loss]));
    }
}
