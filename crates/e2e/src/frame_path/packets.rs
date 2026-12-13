//! 单会话的双向数据报元数据。序号按方向独立，两个端各用自己的单调时钟。
//! 解开的是已经生成的到达报告，未抵达发送端的反馈不能充当决策证据。
use std::collections::BTreeMap;
use std::io::{self, Write};

use peerdesk_core::media::{decode_feedback_v2, Outgoing};
use peerdesk_core::proto::HEADER_LEN;
use peerdesk_core::transport::{PROGRESS, WHOLE_FRAME};
use peerdesk_core::Time;

use super::number;

#[derive(Debug, Clone)]
struct Datagram {
    sent: Time,
    arrived: Option<Time>,
    bytes: u64,
    kind: &'static str,
    fragment: Option<(u32, u16)>,
}

#[derive(Debug, Clone)]
struct Control {
    generated: Time,
    bytes: usize,
    reports: String,
    processed: Option<(Time, Option<u32>, String)>,
}

/// 同一个方向按数据报序号关联发送和抵达，帧号与片号只标识内容。
#[derive(Debug, Clone, Default)]
pub struct PacketTrace {
    video: BTreeMap<u32, Datagram>,
    feedback: BTreeMap<u32, Control>,
}

fn pairs(values: impl Iterator<Item = (u32, u16)>) -> String {
    values
        .map(|(f, n)| format!("{f}:{n}"))
        .collect::<Vec<_>>()
        .join("|")
}

impl PacketTrace {
    pub(super) fn sent(
        &mut self,
        now: Time,
        seq: u32,
        fragment: Option<(u32, u16)>,
        kind: &'static str,
        bytes: u64,
    ) {
        self.video.insert(
            seq,
            Datagram {
                sent: now,
                arrived: None,
                bytes,
                kind,
                fragment,
            },
        );
    }

    pub(crate) fn arrived(&mut self, now: Time, seq: u32) {
        if let Some(p) = self.video.get_mut(&seq) {
            p.arrived.get_or_insert(now);
        }
    }

    pub(crate) fn generated(&mut self, now: Time, seq: u32, body: &[u8], progress_enabled: bool) {
        // E2E 媒体会话始终打开到达报告。只保存协议字段，不留媒体内容或原始包。
        let reports = match decode_feedback_v2(body) {
            Ok((fb, requests, report)) => {
                let mark = |n: u16| progress_enabled && n != WHOLE_FRAME && n & PROGRESS != 0;
                let progress = pairs(
                    requests
                        .iter()
                        .filter(|(_, n)| mark(*n))
                        .map(|(f, n)| (*f, n & !PROGRESS)),
                );
                let nacks = pairs(requests.into_iter().filter(|(_, n)| !mark(*n)));
                let arrivals = report.map_or_else(String::new, |r| {
                    (0u32..)
                        .zip(r.arrivals)
                        .map(|(s, t)| {
                            format!(
                                "{}:{}",
                                r.base_seq.wrapping_add(s),
                                number(t.map(Time::micros))
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("|")
                });
                format!(
                    "{},{},{},{arrivals},{progress},{nacks}",
                    fb.floor, fb.delivered, fb.recv_bytes_per_s
                )
            }
            Err(_) => "NA,NA,NA,NA,NA,NA".to_owned(),
        };
        self.feedback.insert(
            seq,
            Control {
                generated: now,
                bytes: HEADER_LEN + body.len(),
                reports,
                processed: None,
            },
        );
    }

    pub(crate) fn processed(
        &mut self,
        now: Time,
        seq: u32,
        oldest: Option<u32>,
        again: &[Outgoing],
    ) {
        if let Some(fb) = self.feedback.get_mut(&seq) {
            fb.processed.get_or_insert_with(|| {
                (now, oldest, pairs(again.iter().filter_map(|p| p.fragment)))
            });
        }
    }

    /// sent_us 是发送端交出数据报的时刻，arrived_us 是接收端实际读到时刻。
    pub fn write_video(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(
            out,
            "seq,frame_id,fragment,kind,wire_bytes,sent_us,arrived_us"
        )?;
        for (seq, p) in &self.video {
            writeln!(
                out,
                "{seq},{},{},{},{},{},{}",
                number(p.fragment.map(|a| a.0)),
                number(p.fragment.map(|a| a.1)),
                p.kind,
                p.bytes,
                p.sent.micros(),
                number(p.arrived.map(Time::micros))
            )?;
        }
        out.flush()
    }

    /// oldest_before 是处理反馈前最早未结算帧。scheduled 只记准许补发的片，实发另看视频表。
    pub fn write_feedback(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out,"seq,generated_us,processed_us,floor,delivered,recv_Bps,arrivals,progress,nacks,oldest_before,scheduled,wire_bytes")?;
        for (seq, f) in &self.feedback {
            let p = f.processed.as_ref();
            writeln!(
                out,
                "{seq},{},{},{},{},{},{}",
                f.generated.micros(),
                number(p.map(|e| e.0.micros())),
                f.reports,
                number(p.and_then(|e| e.1)),
                p.map_or("NA", |e| e.2.as_str()),
                f.bytes
            )?;
        }
        out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::adaptive::Feedback;
    use peerdesk_core::cc::report::{ArrivalReport, PacketKind};
    use peerdesk_core::media::encode_feedback_v2;
    use peerdesk_core::media::FLAG_PARITY;

    #[test]
    fn report_holes_and_progress_are_not_retransmissions() -> io::Result<()> {
        let mut t = PacketTrace::default();
        // 到达报告按 250 µs 向下量化；5 µs 仍是正向收包证据，不能等同于缺片。
        let body = encode_feedback_v2(
            &Feedback::default(),
            &[(7, PROGRESS | 2), (8, WHOLE_FRAME), (7, 0)],
            Some(&ArrivalReport {
                base_seq: u32::MAX,
                arrivals: vec![Some(Time(5)), None],
            }),
        );
        t.generated(Time(10), 0, &body, true);
        t.generated(Time(15), 1, &body, true);
        t.processed(Time(20), 1, Some(9), &[]);
        let mut out = Vec::new();
        t.write_feedback(&mut out)?;
        let csv = String::from_utf8_lossy(&out);
        assert!(csv.contains("0,10,NA,0,0,0,4294967295:0|0:NA,7:2,8:65535|7:0,NA,NA,74\n"));
        assert!(csv.contains("1,15,20,0,0,0,4294967295:0|0:NA,7:2,8:65535|7:0,9,,74\n"));
        Ok(())
    }

    #[test]
    fn original_parity_and_retry_keep_separate_arrivals() -> io::Result<()> {
        let mut path = super::super::FramePath::new(true);
        let mut p = Outgoing {
            fragment: Some((4, 0)),
            body: vec![],
            flags: 0,
            kind: PacketKind::Media,
        };
        path.sent(Time(2), 0, &p, 50, false, false);
        p.flags = FLAG_PARITY;
        path.sent(Time(3), 1, &p, 56, false, false);
        p.kind = PacketKind::Retransmit;
        p.flags = 0;
        path.sent(Time(4), 2, &p, 50, false, false);
        let mut t = path
            .packets
            .ok_or_else(|| io::Error::other("缺少逐包记录"))?;
        t.arrived(Time(8), 2);
        t.arrived(Time(9), 0);
        t.arrived(Time(10), 0);
        let mut out = Vec::new();
        t.write_video(&mut out)?;
        let csv = String::from_utf8_lossy(&out);
        assert!(csv.contains("0,4,0,media,50,2,9\n1,4,0,parity,56,3,NA\n2,4,0,retry,50,4,8\n"));
        Ok(())
    }

    // 04694 前向最小重放。只保留进入串行队列的两份旧原片、以及 #11 原片和校验。
    // 省略传播、抖动、反向回路和未能入队的包，只比较队列丢弃和末片离队时刻。
    // 离线测量允许使用线路真值；任何时刻和速率均不回送给会话。
    #[test]
    fn earlier_publication_can_lose_the_end_of_the_startup_frame() {
        use peerdesk_core::sim::{Link, Net};

        fn drain(release: u64) -> (u64, u64) {
            let mut wire = Net::new(1);
            let link = |bps| Link {
                rate_bps: Some(bps),
                max_queue_us: 200_000,
                ..Link::ideal()
            };
            wire.set_link(0, 1, link(2_000));
            for t in [112_650, 4_877_802] {
                wire.advance_to(Time(t));
                wire.send(0, 1, 1_194, ());
            }
            wire.advance_to(Time(6_000_000));
            wire.set_link(0, 1, link(335_336));
            assert_eq!(wire.backlog_us(0, 1), 3_664_650);
            wire.advance_to(Time(9_433_239));
            wire.set_link(0, 1, link(333_000));
            for (offset, size) in [(0, 1194); 5]
                .into_iter()
                .chain([(4896, 202), (5728, 1200)])
            {
                wire.advance_to(Time(release + offset));
                wire.send(0, 1, size, ());
            }
            (
                wire.stats().queue_dropped,
                wire.now().plus(wire.backlog_us(0, 1)).micros(),
            )
        }

        // 编码实际完成时，与恰好排空上一包时入队，最大可省 24,438 µs。
        assert_eq!(drain(9_689_088), (0, 9_866_188));
        assert_eq!(drain(9_664_650), (0, 9_841_750));
        // 整批无丢包的最早发布时刻。再提前 1 µs 就会丢校验。
        assert_eq!(drain(9_607_194), (0, 9_841_750));
        assert_eq!(drain(9_607_193).0, 1);
        // 假定判丢当时已有可发的完整 IDR，立即发反而只能进去 3 片。
        assert_eq!(drain(9_533_238).0, 4);
    }
}
