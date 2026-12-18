//! 固定一条限速 FIFO，在真实的开编、交网与反馈入口核对持续满队列和消退。
//! 只替代编码时间、输出长度和链路。不覆盖真实像素、丢包、解码和显示。
use super::*;

const TICK: u64 = 6945;
const RTT: u64 = 30_000;

#[derive(Default)]
struct Link {
    free: Time,
    pending: VecDeque<(Time, Vec<u8>)>,
    seq: u32,
    wire: u64,
}

impl Link {
    fn deliver(&mut self, tx: &mut MediaSender, until: Time) {
        while self.pending.front().is_some_and(|(at, _)| *at <= until) {
            let (at, msg) = self.pending.pop_front().unwrap();
            tx.on_feedback_datagram(at, &msg).unwrap();
        }
    }

    fn send(
        &mut self,
        tx: &mut MediaSender,
        release: Time,
        id: u32,
        packets: &[Outgoing],
        us_per_byte: u64,
    ) -> (u64, Time) {
        let wait = self.free.since(release);
        let mut report = ArrivalReport {
            base_seq: self.seq + 1,
            arrivals: Vec::new(),
        };
        let mut last_data = Time::ZERO;
        for packet in packets {
            self.seq += 1;
            tx.on_packet_sent(release, self.seq, packet);
            let bytes = u64::try_from(packet.body.len() + HEADER_LEN).unwrap();
            self.wire += bytes;
            self.free = self.free.max(release).plus(bytes * us_per_byte);
            let arrival = self.free.plus(RTT / 2);
            report.arrivals.push(Some(arrival));
            if packet.flags & FLAG_PARITY == 0 {
                last_data = arrival;
            }
        }
        let ack = Feedback {
            floor: id,
            delivered: u32::MAX >> 32u32.saturating_sub(id),
            queue_delay_us: u32::try_from(wait).unwrap(),
            ..Default::default()
        };
        let msg = encode_feedback_v2(&ack, &[], Some(&report));
        self.pending.push_back((self.free.plus(RTT), msg));
        (wait, last_data)
    }
}

#[test]
fn bottleneck_recovers_after_a_burst() {
    // 固定码率估计，避免把估计器的反应误算成帧率调节的效果。
    let mut tx = MediaSender::detached(
        SenderConfig {
            fps: 144,
            min_bps: 1_000_000,
            max_bps: 1_000_000,
            start_bps: 1_000_000,
            profile: Profile::WIRELESS,
            policy: ContentPolicy::GAME,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    tx.set_fec(Fec::Rs);
    tx.set_reports(true);
    let mut link = Link::default();
    let mut changes = Vec::new();
    let mut waits = Vec::new();
    let mut frames = 0;
    let mut burst = Vec::new();
    for step in 0..1300 {
        let now = Time(step * TICK);
        link.deliver(&mut tx, now);
        tx.screen_changed(now);
        if !tx.frame_gate(now, true, false) {
            continue;
        }
        let job = tx.start_frame(now, RTT);
        let id = job.frame_id;
        // 约一秒内每字节串行 12 微秒，之后降到 2 微秒，小幅更新也回到低 QP。
        let busy = step < 144;
        let bytes = if id == 1 {
            512
        } else if busy {
            1853
        } else {
            400
        };
        let frame = closed_service_payload(bytes, id == 1, if busy { 51 } else { 26 });
        let release = now.plus(1000);
        link.deliver(&mut tx, release);
        tx.set_encode_time(1000, false);
        let before = tx.fps();
        let packets = tx.finish_frame(release, &job, Some(frame), false).unwrap();
        let (wait, arrival) = link.send(&mut tx, release, id, &packets, if busy { 12 } else { 2 });
        if tx.fps() != before {
            changes.push((step, tx.fps()));
        }
        frames += 1;
        if busy {
            waits.push(wait);
            burst.push((arrival, link.wire));
        }
        println!(
            "frame,{id},{step},{wait},{},{},{},{}",
            job.budget,
            tx.fps(),
            arrival.micros(),
            link.wire
        );
    }
    waits.sort_unstable();
    println!(
        "trace count {frames} peak {:?} wire {} {changes:?}",
        waits.last(),
        link.wire
    );
    assert_eq!(waits.len(), 29);
    // 固定输入在限速段不能靠少发或增加传输量换取更短的等待。
    assert_eq!(burst.last(), Some(&(Time(1_097_527), 88_370)));
    assert!(waits[27] <= 100_000);
    assert!(waits[28] <= 110_000);
    assert_eq!(
        changes.iter().map(|&(_, fps)| fps).collect::<Vec<_>>(),
        [120, 60, 30, 60, 120, 144]
    );
    assert!(changes.last().unwrap().0 * TICK < 6_000_000);
    assert!(frames >= 800);
}
