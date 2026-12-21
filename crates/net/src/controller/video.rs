//! 桌面版唯一的视频路径。原生接收时钟已完成播放调度，这里直接交给界面。
//! 输入到 GUI 提交在控制端同一时钟测量，与实际取图日志用 frame_id 对齐。

use std::sync::Arc;
use std::time::Instant;

use peerdesk_core::frame::Picture;
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Caps;
use peerdesk_core::video::VideoDecoder;
use peerdesk_core::Time;

use super::{
    reaction_summary, LinkQuality, Output, RealtimePicture, ScreenSink, Submission, Totals,
};
use crate::rtc::{FrameBatch, Received};
use crate::{Link, NetError};

pub(super) struct Receipt {
    // Only the newest candidate contributes to submission statistics.
    older: Option<Received>,
    stamped: bool,
    source: Option<u64>,
    inputs: Option<u32>,
    bytes: u64,
    received: Instant,
    burst: bool,
}

impl Receipt {
    pub(super) fn deliver(
        &self,
        sink: &mut dyn ScreenSink,
        id: u32,
        ready: bool,
        picture: &Picture,
    ) {
        // 新源帧统计仍可独立使用 source。显示调度只采用协商过的完整水位。
        let stamp = |id: u32, source: Option<u64>, inputs: Option<u32>| {
            source
                .zip(inputs)
                .filter(|_| self.stamped && id != 0)
                .unzip()
        };
        let older = self.older.as_ref().map(|old| {
            let frame = &old.frame;
            let (source, inputs) = stamp(frame.frame_id, frame.source, frame.inputs);
            RealtimePicture {
                frame_id: frame.frame_id,
                picture: &frame.picture,
                source,
                inputs,
                received: old.received,
                burst: false,
            }
        });
        let (source, inputs) = stamp(id, self.source, self.inputs);
        let latest = RealtimePicture {
            frame_id: id,
            picture,
            source,
            inputs,
            received: self.received,
            burst: self.burst,
        };
        sink.deliver_realtime(older, latest, ready);
    }
}

#[derive(Default)]
struct Window {
    submitted: u32,
    distinct: u32,
    unknown: u32,
    // 两次 GUI 提交的实际间隔，含静止停留，不作为卡顿判定。
    max_gap: u64,
    max_decode: u64,
    max_submit: u64,
    bytes: u64,
}

pub(super) struct Video {
    viewer: crate::rtc::Viewer,
    stamped: bool,
    backend: String,
    inputs: InputTimes,
    last_source: Option<u64>,
    last_submission: Option<Time>,
    window_at: Time,
    window: Window,
    totals: Totals,
}

/// 相同来源的重发、补清、请求关键帧不增加新源帧率，乱序回调也不倒退水位。
fn advance(last: &mut Option<u64>, source: Option<u64>) -> bool {
    if source.is_some_and(|id| last.is_none_or(|prev| id > prev)) {
        *last = source;
        true
    } else {
        false
    }
}

fn per_second(count: u64, elapsed_us: u64) -> u32 {
    let value = count
        .saturating_mul(1_000_000)
        .saturating_add(elapsed_us / 2)
        .checked_div(elapsed_us)
        .unwrap_or(0);
    u32::try_from(value).unwrap_or(u32::MAX)
}

impl Video {
    pub async fn open(
        link: &Arc<Link>,
        caps: Caps,
        decoder: Box<dyn VideoDecoder>,
    ) -> Result<Self, NetError> {
        let backend = decoder.backend();
        let viewer = crate::rtc::start_viewer(link, decoder).await?;
        Ok(Self {
            viewer,
            stamped: caps.has(Caps::INPUT_STAMP),
            backend,
            inputs: InputTimes::default(),
            last_source: None,
            last_submission: None,
            window_at: link.now(),
            window: Window::default(),
            totals: Totals::default(),
        })
    }

    pub async fn recv(&mut self) -> Result<Output, NetError> {
        let FrameBatch {
            older,
            latest: Received { frame, received },
            burst,
        } = self.viewer.recv().await?;
        self.backend = frame.backend;
        Ok(Output {
            id: frame.frame_id,
            ready: true,
            result: Ok(Some(frame.picture)),
            decode_us: frame.decode_us,
            first_packet: None,
            receipt: Receipt {
                older,
                stamped: self.stamped,
                source: frame.source,
                inputs: frame.inputs,
                bytes: u64::try_from(frame.bytes).unwrap_or(u64::MAX),
                received,
                burst,
            },
        })
    }

    pub fn submitted(&mut self, receipt: Receipt, event: Submission) {
        if !event.ready || !event.delivered {
            return;
        }
        let window = &mut self.window;
        window.submitted = window.submitted.saturating_add(1);
        if let Some(last) = self.last_submission.replace(event.submitted) {
            window.max_gap = window.max_gap.max(event.submitted.since(last));
        }
        window.max_decode = window.max_decode.max(event.decode_us);
        window.max_submit = window.max_submit.max(event.present_us);
        window.bytes = window.bytes.saturating_add(receipt.bytes);
        self.totals.frames_delivered = self.totals.frames_delivered.saturating_add(1);
        self.totals.video_bytes = self.totals.video_bytes.saturating_add(receipt.bytes);
        if advance(&mut self.last_source, receipt.source) {
            window.distinct = window.distinct.saturating_add(1);
            if let Some(high_water) = receipt.inputs.filter(|_| self.stamped && event.id != 0) {
                self.inputs.delivered(event.id, high_water, event.submitted);
            }
        } else if receipt.source.is_none() {
            window.unknown = window.unknown.saturating_add(1);
        }
    }

    pub fn input(&mut self, now: Time, seq: u32, event: &InputEvent) {
        if self.stamped && peerdesk_core::reaction::counts(event) {
            self.inputs.sent(seq, now);
        }
    }

    pub fn snapshot(&mut self, now: Time, _link: &Link, pending: usize) -> (LinkQuality, Vec<u64>) {
        let reactions = self.inputs.finish_window(now, false);
        let elapsed = now.since(std::mem::replace(&mut self.window_at, now));
        let window = std::mem::take(&mut self.window);
        let stats = self.viewer.stats();
        let fps = per_second(u64::from(window.distinct), elapsed);
        let rtt = stats.rtt_ms.and_then(|v| u32::try_from(v).ok());
        let quality = LinkQuality {
            rtt_ms: rtt.unwrap_or(u32::MAX),
            loss_permille: stats.loss_permille.unwrap_or(u16::MAX),
            queue_ms: u32::MAX,
            fps,
            reaction_ms: (!reactions.is_empty())
                .then(|| u32::try_from(reaction_summary(&reactions).0).unwrap_or(u32::MAX)),
            recv_kbps: per_second(window.bytes.saturating_mul(8) / 1000, elapsed),
            video_bytes: self.totals.video_bytes,
            decode_ms: u32::try_from(window.max_decode / 1000).unwrap_or(u32::MAX),
            decoder: self.backend.clone(),
            fec: "WebRTC",
            ..LinkQuality::default()
        };
        crate::note!(info, target: "peerdesk::stats",
            "rtc_view window_us={} submitted={} distinct={} unknown={} distinct_fps={} max_submit_gap_us={} max_decode_us={} max_submit_us={} tx_bytes={} rx_bytes={} input_pending={} input_to_sink_samples={}",
            elapsed, window.submitted, window.distinct, window.unknown, fps, window.max_gap,
            window.max_decode, window.max_submit, stats.tx_bytes, stats.rx_bytes, pending, reactions.len());
        (quality, reactions)
    }

    pub fn finish(mut self, now: Time) -> Totals {
        self.totals.reactions = self.inputs.finish_window(now, true);
        self.totals
    }
}

/// 控制端的同钟测量。仅已证实新源的输入水位可结算待测事件。
/// 终点是交给 GUI，未测量屏幕亮起，亦不推测首包时刻。
#[derive(Default)]
struct InputTimes {
    pending: std::collections::VecDeque<(u32, Time)>,
    missing: u32,
    samples: Vec<(u32, u64)>,
}

impl InputTimes {
    pub fn sent(&mut self, seq: u32, at: Time) {
        if self.pending.len() == 256 {
            let _ = self.pending.pop_front();
            self.missing = self.missing.saturating_add(1);
        }
        self.pending.push_back((seq, at));
    }

    pub fn delivered(&mut self, id: u32, inputs: u32, now: Time) {
        while let Some(&(seq, at)) = self.pending.front() {
            if !peerdesk_core::reaction::includes(inputs, seq) {
                break;
            }
            let _ = self.pending.pop_front();
            let elapsed = now.since(at);
            if elapsed > super::REACTION_LIMIT_US {
                self.missing = self.missing.saturating_add(1);
            } else {
                self.samples.push((id, elapsed));
            }
        }
    }

    pub fn finish_window(&mut self, now: Time, end: bool) -> Vec<u64> {
        while self
            .pending
            .front()
            .is_some_and(|(_, at)| end || now.since(*at) > super::REACTION_LIMIT_US)
        {
            let _ = self.pending.pop_front();
            self.missing = self.missing.saturating_add(1);
        }
        if !self.samples.is_empty() || self.missing > 0 {
            let by_id = self
                .samples
                .iter()
                .take(128)
                .map(|(id, us)| format!("{id}/{us}"))
                .collect::<Vec<_>>()
                .join(",");
            crate::note!(info, target: "peerdesk::stats",
                "rtc_input_to_sink missing={} response_frame_us={by_id} omitted={}",
                self.missing, self.samples.len().saturating_sub(128));
        }
        self.missing = 0;
        self.samples.drain(..).map(|(_, us)| us).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        advance, per_second, InputTimes, Instant, Picture, RealtimePicture, Receipt, Received,
        ScreenSink, Time,
    };

    #[test]
    fn a_pair_is_offered_once_and_default_sinks_only_draw_the_latest() {
        struct Latest(Vec<u32>);
        impl ScreenSink for Latest {
            fn present(&mut self, _: &Picture) {}
            fn deliver(&mut self, id: u32, ready: bool, _: &Picture) {
                assert!(ready);
                self.0.push(id);
            }
        }
        struct Display {
            calls: usize,
            stamped: bool,
        }
        impl ScreenSink for Display {
            fn present(&mut self, _: &Picture) {}
            fn deliver_realtime(
                &mut self,
                older: Option<RealtimePicture<'_>>,
                latest: RealtimePicture<'_>,
                ready: bool,
            ) {
                self.calls += 1;
                assert!(ready && !latest.burst);
                assert_eq!(latest.frame_id, 2);
                assert_eq!(latest.source, self.stamped.then_some(12));
                assert_eq!(latest.inputs, self.stamped.then_some(4));
                assert!(older.is_some_and(|old| old.frame_id == 1
                    && old.received < latest.received
                    && old.source == self.stamped.then_some(11)
                    && old.inputs == self.stamped.then_some(3)));
            }
        }
        let at = Instant::now();
        let picture = Picture::Presented {
            width: 16,
            height: 16,
        };
        let mut receipt = Receipt {
            older: Some(Received {
                frame: peerdesk_rtc::Decoded {
                    rtp_timestamp: 10,
                    picture: picture.clone(),
                    frame_id: 1,
                    source: Some(11),
                    inputs: Some(3),
                    decode_us: 1,
                    bytes: 8,
                    backend: String::new(),
                    render_ms: 0,
                },
                received: at,
            }),
            stamped: true,
            source: Some(12),
            inputs: Some(4),
            bytes: 8,
            received: at + std::time::Duration::from_millis(1),
            burst: false,
        };
        let mut latest = Latest(Vec::new());
        receipt.deliver(&mut latest, 2, true, &picture);
        assert_eq!(latest.0, [2]);
        for stamped in [true, false] {
            receipt.stamped = stamped;
            let mut display = Display { calls: 0, stamped };
            receipt.deliver(&mut display, 2, true, &picture);
            assert_eq!(display.calls, 1);
        }
    }

    #[test]
    fn fresh_fps_excludes_unknown_duplicate_and_reordered_sources() {
        let mut last = None;
        assert!(advance(&mut last, Some(5)));
        for source in [None, Some(5), Some(4)] {
            assert!(!advance(&mut last, source));
        }
        assert!(advance(&mut last, Some(6)));
        assert_eq!(per_second(31, 1_033_333), 30);
        assert_eq!(per_second(1, 0), 0);
    }

    #[test]
    fn input_watermark_excludes_equal_sequence_and_tolerates_wrap() {
        let mut observations = InputTimes::default();
        observations.sent(u32::MAX, Time(10));
        observations.sent(0, Time(20));
        observations.delivered(1, 0, Time(45));
        assert_eq!(observations.finish_window(Time(50), false), vec![35]);
        observations.delivered(2, 0, Time(55));
        observations.delivered(3, 1, Time(80));
        assert_eq!(observations.finish_window(Time(81), false), vec![60]);
    }

    #[test]
    fn missed_inputs_are_never_matched_to_later_unrelated_frames() {
        let mut observations = InputTimes::default();
        observations.sent(0, Time(1));
        observations.delivered(2, 1, Time(super::super::REACTION_LIMIT_US + 2));
        assert!(observations.samples.is_empty());
        assert_eq!(observations.missing, 1);
        observations.sent(1, Time(1));
        assert!(observations.finish_window(Time(2), true).is_empty());
        assert!(observations.pending.is_empty());
    }
}
