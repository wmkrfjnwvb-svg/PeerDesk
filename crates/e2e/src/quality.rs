//! 真实 H.264 的源变化和实际显示序列。保留同刻事件的会话顺序，离线按显示区间积分。
use peerdesk_core::time::Time;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Source {
        source: usize,
        at_us: u64,
    },
    Shown {
        source: usize,
        at_us: u64,
        frame_id: u32,
        captured_source: usize,
        captured_us: u64,
        psnr: f64,
    },
    End {
        source: usize,
        at_us: u64,
    },
}

#[derive(Default)]
pub(crate) struct Trace {
    changes: Vec<Time>,
    events: Vec<Event>,
}

impl Trace {
    pub(crate) fn step(&mut self, now: Time, moved: bool) {
        if moved || self.changes.is_empty() {
            self.changes.push(now);
            self.events.push(Event::Source {
                source: self.changes.len(),
                at_us: now.micros(),
            });
        }
    }

    pub(crate) fn shown(&mut self, now: Time, frame_id: u32, captured: Time, psnr: f64) {
        // 每次采集都在本帧 step 之后。使用实际交付帧的采集时刻，编码期间可能已经切窗。
        self.events.push(Event::Shown {
            source: self.changes.len(),
            at_us: now.micros(),
            frame_id,
            captured_source: self.changes.partition_point(|t| *t <= captured),
            captured_us: captured.micros(),
            psnr,
        });
    }

    pub(crate) fn finish(mut self, now: Time) -> Vec<Event> {
        self.events.push(Event::End {
            source: self.changes.len(),
            at_us: now.micros(),
        });
        self.events
    }
}
