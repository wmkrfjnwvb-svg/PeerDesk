//! 将首包到交回画面的时间拆开。只用控制端已有的完成记录，不增加线上反馈。
//! 戳可能比画面晚到、跨统计窗口到达，或匹配到比戳更晚的画面。
use peerdesk_core::stage_feedback::{DecodeResult, Record, IDENTITIES};
use std::collections::VecDeque;
use std::fmt::Write;

#[derive(Clone, Copy, Debug)]
struct Times {
    frame: u32,
    assembly: u32,
    queue: u32,
    service: u32,
    handoff: u64,
}

#[derive(Default)]
pub(super) struct History(VecDeque<Times>);

impl History {
    pub(super) fn shown(&mut self, frame: u32, stage: Record, handoff: u64) {
        if let Record::ReceiveDone {
            identity,
            result: DecodeResult::Picture,
            assembly,
            queue,
            service,
        } = stage
        {
            if identity.frame != frame {
                return;
            }
            if let (Some(assembly), Some(queue), Some(service)) =
                (assembly.get(), queue.get(), service.get())
            {
                if self.0.len() >= IDENTITIES {
                    self.0.pop_front();
                }
                self.0.push_back(Times {
                    frame,
                    assembly,
                    queue,
                    service,
                    handoff,
                });
            }
        }
    }
}

// 只在匹配时复制一条，长窗口内即使旧帧被淘汰也不丢掉已经匹配的时长。
#[derive(Default, Debug)]
pub(super) struct Details(Vec<(u32, Times)>);

impl Details {
    pub(super) fn add(&mut self, history: &History, index: usize, seq: u32, shown: u32) {
        // 与 ReactionWindow::line 的 response_ids 采用相同顺序和条数限制。
        if index < 24 {
            if let Some(&sample) = history.0.iter().rev().find(|s| s.frame == shown) {
                self.0.push((seq, sample));
            }
        }
    }

    pub(super) fn line(&self) -> String {
        let mut text = String::new();
        for (seq, t) in &self.0 {
            text.push_str(if text.is_empty() {
                " response_rx_us="
            } else {
                ","
            });
            let _ = write!(
                text,
                "{seq}/{}/{}/{}/{}/{}",
                t.frame, t.assembly, t.queue, t.service, t.handoff
            );
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::stage_feedback::Identity;
    use peerdesk_core::video::{Codec, FrameHeader};

    fn sample(frame: u32, queue: Option<u64>) -> Record {
        let header = FrameHeader {
            codec: Codec::H264,
            key: true,
            width: 320,
            height: 240,
        };
        Record::receive_done(
            Identity {
                frame,
                reference: frame,
                header,
            },
            DecodeResult::Picture,
            Some(0),
            queue,
            Some(400),
        )
    }

    #[test]
    fn late_and_shared_stamps_retain_actual_shown_frame_across_windows() {
        let mut history = History::default();
        history.shown(42, sample(42, Some(1250)), 70);
        history.shown(43, sample(43, Some(0)), 20);
        let mut details = Details::default();
        details.add(&history, 0, 15, 42);
        details.add(&history, 1, 16, 42);
        details.add(&history, 24, 17, 43);
        let mut next = Details::default();
        next.add(&history, 0, 18, 42);
        for frame in 44..144 {
            history.shown(frame, sample(frame, Some(0)), 10);
        }
        next.add(&history, 1, 19, 43);
        next.add(&history, 2, 20, 143);
        assert_eq!(history.0.len(), IDENTITIES);
        assert_eq!(
            details.line(),
            " response_rx_us=15/42/0/1250/400/70,16/42/0/1250/400/70"
        );
        assert_eq!(
            next.line(),
            " response_rx_us=18/42/0/1250/400/70,20/143/0/0/400/10"
        );
    }

    #[test]
    fn missing_queue_and_wrong_frame_are_not_zero_measurements() {
        let mut history = History::default();
        history.shown(7, sample(7, None), 70);
        history.shown(8, sample(7, Some(0)), 70);
        let mut details = Details::default();
        details.add(&history, 0, 2, 7);
        details.add(&history, 1, 3, 8);
        assert!(details.line().is_empty());
    }
}
