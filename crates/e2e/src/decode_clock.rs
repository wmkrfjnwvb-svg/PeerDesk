//! 单个接收端解码 worker。RGB 适配器保留 L1 观察像素；耗时按 [`crate::decode_time`] 计费。
use crate::decode_time::{Charge, DecodeRecord, DecodeStep};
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
    fn decode(&mut self, header: &FrameHeader, data: &[u8]) -> Result<Option<&Screen>, Error> {
        self.0.decode(header, data)
    }
    fn screen(&self) -> Option<&Screen> {
        self.0.screen()
    }
    fn backend(&self) -> String {
        self.0.backend()
    }
    // 保留 RGB 输出，即使产品路径支持 NV12。共享所有权不改变参考帧。
    fn decode_shared_rgb(
        &mut self,
        header: &FrameHeader,
        data: &[u8],
    ) -> Result<Option<std::sync::Arc<Screen>>, Error> {
        self.0.decode_shared_rgb(header, data)
    }
}

struct Waiting {
    job: DecodeJob,
    enqueued: Time,
}
struct Pending {
    frame_id: u32,
    ready: Time,
    /// 产品的解码线程交回这一帧时附带的计时。
    stage: Record,
    result: Result<Option<Picture>, Error>,
}
/// 解完的一帧：帧号、结果、计时记录。
pub(crate) type Completed = (u32, Result<Option<Picture>, Error>, Record);

pub(crate) struct Decoder {
    worker: DecodeWorker,
    charge: Charge,
    steps: Vec<DecodeStep>,
    waiting: VecDeque<Waiting>,
    pending: Option<Pending>,
}
impl Decoder {
    pub(crate) fn new(
        decoder: Box<dyn VideoDecoder>,
        charge: Charge,
        steps: Vec<DecodeStep>,
    ) -> Self {
        Self {
            worker: DecodeWorker::new(Box::new(L1Rgb(decoder))),
            charge,
            steps,
            waiting: VecDeque::new(),
            pending: None,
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
        let percent = DecodeStep::percent_at(&self.steps, now);
        let charged_us = self.charge.next_us(wall_us).saturating_mul(percent) / 100;
        let outcome = match &result {
            Ok(Some(_)) => DecodeResult::Picture,
            Ok(None) => DecodeResult::NoPicture,
            Err(_) => DecodeResult::Failed,
        };
        let stage = Record::receive_done(
            Identity {
                frame: job.frame_id,
                reference: job.ref_frame,
                header: job.header,
            },
            outcome,
            Some(job.assembled_at.since(job.first_seen)),
            Some(now.since(enqueued)),
            Some(charged_us),
        );
        let ready = now.plus(charged_us);
        self.pending = Some(Pending {
            frame_id: job.frame_id,
            ready,
            stage,
            result,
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
    pub(crate) fn complete(&mut self, now: Time) -> Option<Completed> {
        if !self.pending.as_ref().is_some_and(|p| p.ready <= now) {
            return None;
        }
        let pending = self.pending.take()?;
        Some((pending.frame_id, pending.result, pending.stage))
    }
    pub(crate) fn unfinished(&self) -> Vec<u32> {
        self.pending
            .iter()
            .map(|p| p.frame_id)
            .chain(self.waiting.iter().map(|w| w.job.frame_id))
            .collect()
    }
}
