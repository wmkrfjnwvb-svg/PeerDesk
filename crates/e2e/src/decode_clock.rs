//! 单个接收端解码 worker。RGB 适配器保留 L1 观察像素；不代表产品 NV12 性能
//! 或经过校准的设备耗时分布。
use crate::decode_time::DecodeRecord;
use peerdesk_core::{
    frame::Picture,
    media::{DecodeJob, DecodeWorker, DECODE_QUEUE_CAPACITY},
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
    recovering: bool,
    resume_at: u32,
    pub(crate) bounded: bool,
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
            recovering: false,
            resume_at: 0,
            bounded: false,
            virtual_time: false,
            stage_feedback: false,
        }
    }
    // 与实机通道一致，已交给解码线程的任务不占用等待槽。
    pub(crate) fn available(&self) -> usize {
        if self.bounded {
            DECODE_QUEUE_CAPACITY - self.waiting.len()
        } else {
            usize::MAX
        }
    }
    pub(crate) fn enqueue(&mut self, now: Time, jobs: Vec<DecodeJob>, overflow: bool) {
        assert!(jobs.len() <= self.available());
        for job in jobs {
            // 此时只处理 L1 H.264。必须在溢出后的新关键帧确实入队后才能放弃旧链。
            if self.recovering && job.header.key {
                self.resume_at = job.frame_id;
                self.recovering = false;
            }
            self.waiting.push_back(Waiting { job, enqueued: now });
        }
        self.recovering |= overflow;
    }
    pub(crate) fn start(
        &mut self,
        now: Time,
        mut superseded: impl FnMut(u32),
    ) -> Option<DecodeRecord> {
        if self.pending.is_some() {
            return None;
        }
        // 实机在取任务时才跳过旧链。不能提前释放槽位，也不打断正在解码的帧。
        while let Some(w) = self
            .waiting
            .front()
            .filter(|w| w.job.frame_id < self.resume_at)
        {
            superseded(w.job.frame_id);
            self.waiting.pop_front();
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
    fn decode_clock_recovers_only_after_an_independent_task_can_enter() {
        let mut worker = Decoder::new(
            Box::new(Pixels(Screen::new(8, 8, 0))),
            std::num::NonZeroU64::new(4_000).unwrap(),
        );
        worker.virtual_time = true;
        assert_eq!(worker.available(), usize::MAX);
        worker.bounded = true;
        let job = |frame_id: u32, key| DecodeJob {
            header: FrameHeader {
                codec: Codec::H264,
                key,
                width: 8,
                height: 8,
            },
            hint: None,
            frame_id,
            ref_frame: if key { frame_id } else { frame_id - 1 },
            first_seen: Time::ZERO,
            assembled_at: Time::ZERO,
            data: vec![100],
        };
        let mut outbox = Outbox::default();
        let mut skipped = vec![];
        worker.enqueue(Time::ZERO, vec![job(1, true)], false);
        worker.start(Time::ZERO, |_| panic!("first frame")).unwrap();
        let capacity = u32::try_from(worker.available()).unwrap();
        assert_eq!(capacity, 16);
        worker.enqueue(
            Time(1),
            (2..=capacity + 1).map(|i| job(i, i == 3)).collect(),
            true,
        );
        assert_eq!(worker.available(), 0);
        worker.enqueue(Time(2), vec![], true);
        let (id, _) = worker.complete(Time(4_000), &mut outbox).unwrap();
        assert_eq!(id, 1);
        assert_eq!(
            worker
                .start(Time(4_000), |i| skipped.push(i))
                .unwrap()
                .frame_id,
            2
        );
        assert!(skipped.is_empty());
        assert_eq!(worker.available(), 1);
        let recovery = capacity + 4;
        worker.enqueue(Time(4_001), vec![job(recovery, true)], false);
        assert!(worker.start(Time(4_002), |i| skipped.push(i)).is_none());
        assert_eq!(worker.available(), 0);
        assert!(skipped.is_empty());
        let (id, _) = worker.complete(Time(8_000), &mut outbox).unwrap();
        assert_eq!(id, 2);
        let record = worker.start(Time(8_000), |i| skipped.push(i)).unwrap();
        assert_eq!(skipped, (3..=capacity + 1).collect::<Vec<_>>());
        assert_eq!(record.frame_id, recovery);
        assert_eq!(record.ready, Time(12_000));
        assert_eq!(worker.available(), DECODE_QUEUE_CAPACITY);
        assert_eq!(worker.unfinished(), vec![recovery]);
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
                false,
            );
            worker.start(now, |_| panic!("unexpected skip")).unwrap();
            assert!(worker.complete(now.plus(3_999), &mut outbox).is_none());
            let (shown, picture) = worker.complete(now.plus(4_000), &mut outbox).unwrap();
            assert_eq!(shown, id);
            assert_eq!(picture.unwrap().unwrap().to_screen().unwrap(), *expected);
        }
    }
}
