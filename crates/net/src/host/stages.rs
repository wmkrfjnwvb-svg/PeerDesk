//! 只在会话线程记录调度耗时。每段等待以两次观察之间的时间近似，
//! 合并的变化共用第一处阻塞起点。取图、编码与交网用同一个本地时钟。
use peerdesk_core::media::admission::{Block, Decision};
use peerdesk_core::stage_feedback::{DecodeResult, Observation, Record};
use peerdesk_core::time::Time;
use std::fmt::Write as _;

const LIMIT: usize = 128;

#[derive(Default)]
struct Wait {
    last: Option<(Time, Decision)>,
    encoding: u64,
    cadence: u64,
    reference: u64,
    flight: u64,
    pacer: u64,
}

impl Wait {
    fn observe(&mut self, at: Time, next: Decision) {
        if let Some((from, reason)) = self.last.take() {
            let total = match reason {
                Decision::Encoding => &mut self.encoding,
                Decision::Cadence => &mut self.cadence,
                Decision::Network(Block::Reference) => &mut self.reference,
                Decision::Network(Block::InFlight) => &mut self.flight,
                Decision::Network(Block::Pacer) => &mut self.pacer,
                Decision::Start | Decision::Unchanged => return,
            };
            *total = total.saturating_add(at.since(from));
        }
        if !matches!(next, Decision::Start | Decision::Unchanged) {
            self.last = Some((at, next));
        }
    }
}

struct Job {
    wait: Wait,
    read_us: u64,
    captured: Time,
    submitted: Time,
    queued_bytes: u64,
}

#[derive(Default)]
pub(super) struct Stages {
    pending: Wait,
    running: Option<Job>,
    rows: Vec<Row>,
    omitted: u32,
    peer: Vec<Observation>,
    peer_omitted: u32,
}

struct Row {
    job: Job,
    frame: u32,
    kind: char,
    returned: Time,
    worker_us: u64,
    encode_us: u64,
    finish_us: u64,
}

impl Stages {
    pub fn blocked(&mut self, at: Time, reason: Decision) {
        self.pending.observe(at, reason);
    }

    pub fn start(&mut self, reading: Time, captured: Time, submitted: Time, queued_bytes: u64) {
        let mut wait = std::mem::take(&mut self.pending);
        wait.observe(captured, Decision::Start);
        self.running = Some(Job {
            wait,
            read_us: captured.since(reading),
            captured,
            submitted,
            queued_bytes,
        });
    }

    pub fn finish(
        &mut self,
        frame: u32,
        kind: char,
        returned: Time,
        worker_us: u64,
        encode_us: u64,
        finished: Time,
    ) {
        let Some(job) = self.running.take() else {
            return;
        };
        if self.rows.len() == LIMIT {
            self.omitted = self.omitted.saturating_add(1);
            return;
        }
        self.rows.push(Row {
            job,
            frame,
            kind,
            returned,
            worker_us,
            encode_us,
            finish_us: finished.since(returned),
        });
    }

    // Latest 已核验身份并去重。单独到达的解码回执同样记录，不能依赖网络反馈。
    pub fn received(&mut self, sample: Observation) {
        if self.peer.len() < LIMIT {
            self.peer.push(sample);
        } else {
            self.peer_omitted = self.peer_omitted.saturating_add(1);
        }
    }

    fn lines(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        append(
            &mut lines,
            "host_stages_us",
            &mut self.rows,
            &mut self.omitted,
            |s, row| {
                let j = &row.job;
                let w = &j.wait;
                let _ = write!(
                    s,
                    "{}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}",
                    row.frame,
                    row.kind,
                    j.captured.micros(),
                    j.read_us,
                    w.encoding,
                    w.cadence,
                    w.reference,
                    w.flight,
                    w.pacer,
                    j.submitted.since(j.captured),
                    row.returned.since(j.submitted),
                    row.worker_us,
                    row.encode_us,
                    row.finish_us,
                    j.queued_bytes
                );
            },
        );
        append(
            &mut lines,
            "peer_stages_us",
            &mut self.peer,
            &mut self.peer_omitted,
            |s, sample| {
                if let Record::ReceiveDone {
                    identity,
                    result,
                    assembly,
                    queue,
                    service,
                } = sample.record
                {
                    let status = match result {
                        DecodeResult::Picture => 'p',
                        DecodeResult::NoPicture => 'n',
                        DecodeResult::Failed => 'e',
                    };
                    let _ = write!(
                        s,
                        "{}/{}/{}",
                        identity.frame,
                        status,
                        sample.received_at.micros()
                    );
                    for value in [assembly, queue, service, sample.report_age] {
                        match value.get() {
                            Some(us) => {
                                let _ = write!(s, "/{us}");
                            }
                            None => s.push_str("/-"),
                        }
                    }
                }
            },
        );
        lines
    }

    pub fn flush(&mut self) {
        for line in self.lines() {
            crate::note!(info, target: "peerdesk::stats", "{line}");
        }
    }
}

fn append<T>(
    lines: &mut Vec<String>,
    key: &str,
    rows: &mut Vec<T>,
    omitted: &mut u32,
    write: impl Fn(&mut String, &T),
) {
    let mut chunks = rows.chunks(24);
    while let Some(chunk) = chunks.next() {
        let mut line = format!("{key}=");
        for (index, row) in chunk.iter().enumerate() {
            if index != 0 {
                line.push(',');
            }
            write(&mut line, row);
        }
        let skipped = if chunks.len() == 0 {
            std::mem::take(omitted)
        } else {
            0
        };
        let _ = write!(line, " omitted={skipped}");
        lines.push(line);
    }
    rows.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_changes_during_encoding_belong_to_next_job() {
        let mut s = Stages::default();
        s.start(Time(3), Time(5), Time(6), 123);
        s.blocked(Time(8), Decision::Encoding);
        s.finish(7, 'r', Time(12), 5, 4, Time(13));
        let first = s.lines().join(" ");
        assert_eq!(
            first,
            "host_stages_us=7/r/5/2/0/0/0/0/0/1/6/5/4/1/123 omitted=0"
        );
        s.blocked(Time(15), Decision::Cadence);
        s.blocked(Time(19), Decision::Network(Block::Reference));
        s.blocked(Time(20), Decision::Network(Block::InFlight));
        s.blocked(Time(23), Decision::Network(Block::Pacer));
        s.start(Time(28), Time(29), Time(31), 0);
        s.finish(8, 'c', Time(40), 7, 6, Time(42));
        assert_eq!(
            s.lines().join(" "),
            "host_stages_us=8/c/29/1/7/4/1/3/6/2/9/7/6/2/0 omitted=0"
        );
        assert!(s.lines().is_empty());
    }

    #[test]
    fn batch_is_bounded_and_failed_jobs_do_not_pollute_next_frame() {
        let mut s = Stages::default();
        for _ in 0..=LIMIT {
            s.start(Time(1), Time(2), Time(3), 4);
            s.finish(7, 'n', Time(5), 1, 0, Time(6));
        }
        let line = s.lines().join(" ");
        assert_eq!(line.matches("7/n/").count(), LIMIT);
        assert!(line.ends_with(" omitted=1"));
        assert!(s.lines().is_empty());
    }

    #[test]
    fn separate_peer_feedback_distinguishes_zero_from_unknown() {
        use peerdesk_core::stage_feedback::{DurationUs, Identity};
        use peerdesk_core::video::{Codec, FrameHeader};
        let id = Identity {
            frame: 19,
            reference: 17,
            header: FrameHeader {
                codec: Codec::H264,
                key: false,
                width: 1920,
                height: 1080,
            },
        };
        let mut s = Stages::default();
        let sample = Observation {
            record: Record::receive_done(id, DecodeResult::Picture, Some(123), None, Some(0)),
            report_age: DurationUs::measured(45),
            received_at: Time(900),
        };
        s.received(sample);
        assert_eq!(s.lines(), ["peer_stages_us=19/p/900/123/-/0/45 omitted=0"]);
        for _ in 0..=LIMIT {
            s.received(sample);
        }
        let lines = s.lines();
        assert_eq!(lines.len(), 6);
        assert!(lines
            .last()
            .is_some_and(|line| line.ends_with(" omitted=1")));
        assert!(s.lines().is_empty());
    }
}
