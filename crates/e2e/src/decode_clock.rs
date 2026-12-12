//! 单个接收端解码 worker。RGB 适配器保留 L1 观察像素；不代表产品 NV12 性能
//! 或经过校准的设备耗时分布。
use crate::decode_time::{DecodeRecord, DecodeTime};
use peerdesk_core::{
    frame::Picture,
    media::{DecodeJob, DecodeWorker},
    screen::Screen,
    stage_feedback::Record,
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
    // 默认的 decode_picture 使用原 RGB 解码路径，并负责持有像素副本。
}

struct Waiting {
    job: DecodeJob,
    enqueued: Time,
}
struct Pending {
    snapshot: Record,
    frame_id: u32,
    ready: Time,
    result: Result<Option<Picture>, Error>,
}
pub(crate) struct Decoder {
    worker: DecodeWorker,
    service: DecodeTime,
    waiting: VecDeque<Waiting>,
    pending: Option<Pending>,
}
impl Decoder {
    pub(crate) fn new(decoder: Box<dyn VideoDecoder>, service: DecodeTime) -> Self {
        Self {
            worker: DecodeWorker::new(Box::new(L1Rgb(decoder))),
            service,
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
        let charged_us = self.service.charge(wall_us);
        let ready = now.plus(charged_us);
        self.pending = Some(Pending {
            snapshot: job.completion(&result, now.since(enqueued), charged_us),
            frame_id: job.frame_id,
            ready,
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
            display: None,
        })
    }
    pub(crate) fn ready(&self) -> Option<Time> {
        self.pending.as_ref().map(|p| p.ready)
    }
    /// 已执行真实解码并不表示虚拟时钟已经走完。回报和画面遵守同一就绪时刻。
    pub(crate) fn snapshot(&self, now: Time) -> Option<(Time, Record)> {
        let pending = self.pending.as_ref().filter(|job| job.ready <= now)?;
        Some((pending.ready, pending.snapshot))
    }
    pub(crate) fn complete(&mut self, now: Time) -> Option<(u32, Result<Option<Picture>, Error>)> {
        if !self.pending.as_ref().is_some_and(|p| p.ready <= now) {
            return None;
        }
        let pending = self.pending.take()?;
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
