//! 控制端收帧分段，只用本端时间。交给界面不代表屏幕已经刷新。
use peerdesk_core::stage_feedback::{DecodeResult, DurationUs, Record};
use peerdesk_core::Time;
use std::fmt::{self, Write as _};

const LIMIT: usize = 128;
const PER_LINE: usize = 24;

#[derive(Debug, Default)]
pub(super) struct Window {
    samples: Vec<Sample>,
    omitted: usize,
}

#[derive(Debug, Copy, Clone)]
pub(super) struct Completion {
    pub stage: Record,
    pub dispatch_us: u64,
    pub completed: Time,
}

#[derive(Debug)]
struct Sample {
    frame: u32,
    status: char,
    end: Time,
    assembly: DurationUs,
    dispatch_us: u64,
    queue: DurationUs,
    decode: DurationUs,
    return_us: u64,
    delivery_us: Option<u64>,
}

struct Micros(Option<u64>);

impl fmt::Display for Micros {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(us) => write!(f, "{us}"),
            None => f.write_str("-"),
        }
    }
}

impl Sample {
    fn append(&self, line: &mut String) {
        let _ = write!(
            line,
            "{}/{}/{}/{}/{}/{}/{}/{}/{}",
            self.frame,
            self.status,
            self.end.micros(),
            Micros(self.assembly.get().map(u64::from)),
            self.dispatch_us,
            Micros(self.queue.get().map(u64::from)),
            Micros(self.decode.get().map(u64::from)),
            self.return_us,
            Micros(self.delivery_us)
        );
    }
}

impl Window {
    pub fn add(&mut self, task: Completion, end: Time, delivery: Option<(bool, u64)>) {
        let Record::ReceiveDone {
            identity,
            result,
            assembly,
            queue,
            service,
        } = task.stage
        else {
            return;
        };
        if self.samples.len() >= LIMIT {
            self.omitted = self.omitted.saturating_add(1);
            return;
        }
        let status = match result {
            DecodeResult::Picture if delivery.is_some_and(|(ready, _)| ready) => 'r',
            DecodeResult::Picture => 'p',
            DecodeResult::NoPicture => 'n',
            DecodeResult::Failed => 'e',
        };
        let delivery_us = delivery.map(|(_, us)| us);
        // 解码完成后还有首屏检查和回到会话循环的调度，扣掉界面回调自身。
        self.samples.push(Sample {
            frame: identity.frame,
            status,
            end,
            assembly,
            dispatch_us: task.dispatch_us,
            queue,
            decode: service,
            return_us: end
                .since(task.completed)
                .saturating_sub(delivery_us.unwrap_or_default()),
            delivery_us,
        });
    }

    fn lines(&self) -> Vec<String> {
        let mut chunks = self.samples.chunks(PER_LINE);
        let mut lines = Vec::with_capacity(chunks.len());
        while let Some(batch) = chunks.next() {
            let mut line = String::from("view_stages_us=");
            for (index, sample) in batch.iter().enumerate() {
                if index > 0 {
                    line.push(',');
                }
                sample.append(&mut line);
            }
            let omitted = if chunks.len() == 0 { self.omitted } else { 0 };
            let _ = write!(line, " omitted={omitted}");
            lines.push(line);
        }
        lines
    }

    pub fn log(&self) {
        for line in self.lines() {
            crate::note!(info, target: "peerdesk::stats", "{line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::stage_feedback::Identity;
    use peerdesk_core::video::{Codec, FrameHeader};

    fn task(frame: u32, result: DecodeResult) -> Completion {
        let identity = Identity {
            frame,
            reference: 0,
            header: FrameHeader {
                codec: Codec::H264,
                key: true,
                width: 640,
                height: 480,
            },
        };
        Completion {
            stage: Record::receive_done(identity, result, Some(30), Some(4), Some(25)),
            dispatch_us: 3,
            completed: Time(100),
        }
    }

    #[test]
    fn stages_distinguish_ready_preview_and_no_picture() {
        let mut w = Window::default();
        assert!(w.lines().is_empty());
        w.add(task(7, DecodeResult::Picture), Time(114), Some((false, 5)));
        w.add(task(8, DecodeResult::Picture), Time(109), Some((true, 6)));
        w.add(task(9, DecodeResult::NoPicture), Time(109), None);
        w.add(task(10, DecodeResult::Failed), Time(108), None);
        assert_eq!(w.lines(), ["view_stages_us=7/p/114/30/3/4/25/9/5,8/r/109/30/3/4/25/3/6,9/n/109/30/3/4/25/9/-,10/e/108/30/3/4/25/8/- omitted=0"]);
    }

    #[test]
    fn stages_bound_busy_windows_and_report_omissions_once() {
        let mut w = Window::default();
        for i in 1..=130 {
            w.add(task(i, DecodeResult::Picture), Time(100), Some((true, 0)));
        }
        let lines = w.lines().join(" ");
        assert_eq!(lines.matches("/r/").count(), 128);
        assert_eq!(lines.matches("omitted=2").count(), 1);
    }
}
