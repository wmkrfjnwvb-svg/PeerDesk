//! 单个接收端解码 worker。RGB 适配器保留 L1 观察像素；不代表产品 NV12 性能
//! 或经过校准的设备耗时分布。
use crate::decode_time::DecodeRecord;
use peerdesk_core::{
    frame::Picture,
    media::{DecodeJob, DecodeWorker},
    screen::Screen,
    stage_feedback::{DecodeResult, Identity, Record},
    video::{FrameHeader, VideoDecoder},
    Error, Time,
};
use std::collections::VecDeque;

struct L1Rgb(Box<dyn VideoDecoder>);
impl VideoDecoder for L1Rgb {
    fn synchronous_pixels(&self) -> bool {
        // 只延迟提交，不改变实际解码器对帧和像素归属的保证。
        self.0.synchronous_pixels()
    }
    fn decode(&mut self, header: &FrameHeader, data: &[u8]) -> Result<Option<&Screen>, Error> {
        self.0.decode(header, data)
    }
    fn screen(&self) -> Option<&Screen> {
        self.0.screen()
    }
    fn backend(&self) -> String {
        self.0.backend()
    }
    // 默认的 decode_picture 使用原 RGB 解码路径，并负责持有像素副本。
}

struct Waiting {
    job: DecodeJob,
    enqueued: Time,
}
struct Pending {
    frame_id: u32,
    ready: Time,
    result: Result<Option<Picture>, Error>,
    stage: Record,
}
pub(crate) struct Decoder {
    worker: DecodeWorker,
    floor_us: std::num::NonZeroU64,
    waiting: VecDeque<Waiting>,
    pending: Option<Pending>,
    pub(crate) virtual_time: bool,
    pub(crate) stage_feedback: bool,
}
impl Decoder {
    pub(crate) fn new(decoder: Box<dyn VideoDecoder>, floor_us: std::num::NonZeroU64) -> Self {
        Self {
            worker: DecodeWorker::new(Box::new(L1Rgb(decoder))),
            floor_us,
            waiting: VecDeque::new(),
            pending: None,
            virtual_time: false,
            stage_feedback: false,
        }
    }
    pub(crate) fn enqueue(&mut self, now: Time, jobs: Vec<DecodeJob>) {
        self.waiting
            .extend(jobs.into_iter().map(|job| Waiting { job, enqueued: now }));
    }
    pub(crate) fn start(&mut self, now: Time) -> Option<DecodeRecord> {
        if self.pending.is_some() {
            return None;
        }
        let Waiting { job, enqueued } = self.waiting.pop_front()?;
        let wall = std::time::Instant::now();
        let result = self.worker.decode(&job);
        let wall_us = u64::try_from(wall.elapsed().as_micros()).unwrap_or(u64::MAX);
        // 复放时按输入的服务时间扣费，主机负载只记诊断，不改变网络事件顺序。
        let charged_us = if self.virtual_time {
            self.floor_us.get()
        } else {
            self.floor_us.get().max(wall_us)
        };
        let stage = Record::receive_done(
            Identity {
                frame: job.frame_id,
                reference: job.ref_frame,
                header: job.header,
            },
            match &result {
                Ok(Some(_)) => DecodeResult::Picture,
                Ok(None) => DecodeResult::NoPicture,
                Err(_) => DecodeResult::Failed,
            },
            Some(job.assembled_at.since(job.first_seen)),
            Some(now.since(enqueued)),
            Some(charged_us),
        );
        let ready = now.plus(charged_us);
        self.pending = Some(Pending {
            frame_id: job.frame_id,
            ready,
            result,
            stage,
        });
        Some(DecodeRecord {
            frame_id: job.frame_id,
            enqueued,
            started: now,
            ready,
            wall_us,
            charged_us,
            completed: false,
            shown: false,
        })
    }
    pub(crate) fn ready(&self) -> Option<Time> {
        self.pending.as_ref().map(|p| p.ready)
    }
    pub(crate) fn complete(
        &mut self,
        now: Time,
        outbox: &mut peerdesk_core::stage_feedback::Outbox,
    ) -> Option<(u32, Result<Option<Picture>, Error>)> {
        if !self.pending.as_ref().is_some_and(|p| p.ready <= now) {
            return None;
        }
        let pending = self.pending.take()?;
        if self.stage_feedback {
            outbox.offer(pending.stage, pending.ready);
        }
        Some((pending.frame_id, pending.result))
    }
    pub(crate) fn unfinished(&self) -> Vec<u32> {
        self.pending
            .iter()
            .map(|p| p.frame_id)
            .chain(self.waiting.iter().map(|w| w.job.frame_id))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::{
        stage_feedback::Outbox,
        temporal::{Filter, Source},
        video::{Codec, EncodedFrame},
    };
    use std::sync::Arc;

    // 固定两次解码的像素，单独核对延时 worker 是否恰好做了一次同源恢复。
    struct Pixels(Screen);
    impl VideoDecoder for Pixels {
        fn synchronous_pixels(&self) -> bool {
            true
        }

        fn decode(&mut self, _: &FrameHeader, data: &[u8]) -> Result<Option<&Screen>, Error> {
            let value = u32::from(data[0]);
            self.0 = Screen::new(8, 8, value * 0x010101);
            Ok(Some(&self.0))
        }

        fn screen(&self) -> Option<&Screen> {
            Some(&self.0)
        }
    }

    #[test]
    fn temporal_virtual_decode_restores_only_the_same_source() {
        let header = FrameHeader {
            codec: Codec::H264,
            key: true,
            width: 8,
            height: 8,
        };
        let source = Arc::new(Screen::new(8, 8, 0x646464));
        let mut proof = Source::default();
        let mut inline = Filter::default();
        let mut worker = Decoder::new(
            Box::new(Pixels((*source).clone())),
            std::num::NonZeroU64::new(4_000).unwrap(),
        );
        worker.virtual_time = true;
        let mut outbox = Outbox::default();
        for (id, qp, value, capture) in [
            (1, 12, 100, source.clone()),
            (2, 48, 190, source),
            (3, 48, 150, Arc::new(Screen::new(8, 8, 0x969696))),
        ] {
            let encoded = EncodedFrame {
                payload: header.frame(&[value]),
                key: true,
                qp: Some(qp),
            };
            let hint = proof.for_frame(id, &capture, Some(&encoded)).unwrap();
            let raw = Screen::new(8, 8, u32::from(value) * 0x010101);
            let expected = inline.present(id, true, Some(hint), &raw);
            assert_eq!(*expected != raw, id == 2);
            let now = Time(u64::from(id) * 33_333);
            worker.enqueue(
                now,
                vec![DecodeJob {
                    frame_id: id,
                    ref_frame: id,
                    header,
                    data: vec![value],
                    first_seen: now,
                    assembled_at: now,
                    hint: Some(hint),
                }],
            );
            worker.start(now).unwrap();
            assert!(worker.complete(now.plus(3_999), &mut outbox).is_none());
            let (shown, picture) = worker.complete(now.plus(4_000), &mut outbox).unwrap();
            assert_eq!(shown, id);
            assert_eq!(picture.unwrap().unwrap().to_screen().unwrap(), *expected);
        }
    }
}
