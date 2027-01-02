//! 清晰起步提前编的那一帧（见 [`peerdesk_core::media::MediaSender::take_sharp_rehearsal`]）。
//! 首帧一发布就在另一个线程上、用另一个编码器编好清晰关键帧，接收端说要等就马上发，省掉整个编码时间；
//! 说不用等就扔掉，原来的编码器和参考链都没动过。软件编码和 Mac 的硬件编码有第二个编码器；
//! 别的硬件没有（[`VideoEncoder::spare`]），退回等结论再编。
//!
//! Mac 上不只是省时间：首帧超出了它的码控，原来的会话接着必定丢 15 帧，清晰帧也在里面
//! （2027-01-02 真机 19 场，结论之后 147–313 毫秒才编出来）。新会话没有这笔账。
//!
//! 每次提前编都有结果，也都写日志：编好（[`Ready`]）或编不了（`None`），会话据此发布、扔掉或退回。
use peerdesk_core::frame::Frame;
use peerdesk_core::media::{encode_job, FrameJob};
use peerdesk_core::time::Time;
use peerdesk_core::video::{EncodedFrame, RefineStatus, VideoEncoder};
use tokio::sync::mpsc;

use super::EncodeJob;

/// 交给编码线程的事。
pub(super) enum Task {
    Frame(EncodeJob),
    /// 提前编这一帧，不占编码线程。
    Rehearse(Rehearse),
    /// 换用提前编的编码器，这一帧照常交回。
    Adopt(Box<Ready>),
}

/// 一次提前编：任务、画面、采集时刻、采集代号，结果交到哪。
pub(super) struct Rehearse {
    pub job: FrameJob,
    pub frame: Frame,
    pub captured_at: Time,
    pub generation: u64,
    pub done: mpsc::UnboundedSender<Option<Box<Ready>>>,
}

/// 编好了的清晰帧和编出它的编码器。
pub(super) struct Ready {
    pub encoder: Box<dyn VideoEncoder>,
    pub input: EncodeJob,
    pub result: Result<(Option<EncodedFrame>, RefineStatus), peerdesk_core::Error>,
    pub took: u64,
}

impl Rehearse {
    /// 在编码线程上调用：只取出第二个编码器，编码另开线程。
    pub fn start(self, encoder: &dyn VideoEncoder) {
        let Some(mut spare) = encoder.spare() else {
            drop(self.done.send(None));
            return;
        };
        let backend = encoder.backend();
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let result = encode_job(spare.as_mut(), &self.job, &self.frame, true);
            let took = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            // 第二个编码器中途换成了别的（硬件打不开、出错）：不能跟着换过去，退回原来的
            let same = spare.backend() == backend;
            let key = match &result {
                Ok((Some(f), _)) if f.key && same => Some((f.payload.len(), f.qp)),
                Ok(_) | Err(_) => None,
            };
            let timing = spare.timing();
            match key {
                Some((bytes, qp)) => crate::note!(
                    info,
                    "清晰起步：清晰帧提前编好（{backend}），{bytes} 字节、QP {:?}，用了 {} ms，其中打开 {} ms、等它出来 {} ms",
                    timing.qp.or(qp),
                    took / 1000,
                    timing.open_us / 1000,
                    timing.wait_us / 1000
                ),
                None => crate::note!(
                    info,
                    "清晰起步：清晰帧没能提前编（{backend}，第二个是 {}），用了 {} ms，其中打开 {} ms，编码器丢了它 {}；等结论再编",
                    spare.backend(),
                    took / 1000,
                    timing.open_us / 1000,
                    u8::from(timing.dropped)
                ),
            }
            let ready = key.map(|_| {
                Box::new(Ready {
                    encoder: spare,
                    input: (
                        self.job,
                        self.frame,
                        true,
                        self.captured_at,
                        self.generation,
                        None,
                    ),
                    result,
                    took,
                })
            });
            drop(self.done.send(ready));
        });
    }
}

/// 关掉一个不用了的编码器。硬件会话关起来要等系统，放到别的线程上，不耽误清晰帧和会话。
pub(super) fn retire(encoder: Box<dyn VideoEncoder>) {
    std::thread::spawn(move || drop(encoder));
}

/// 编码线程的任务通道。
pub(super) struct Jobs(pub std::sync::mpsc::Sender<Task>);

impl Jobs {
    /// 编一帧。编码线程已经退出时返回错误。
    pub fn send(&self, job: EncodeJob) -> Result<(), ()> {
        self.task(Task::Frame(job))
    }

    pub fn task(&self, task: Task) -> Result<(), ()> {
        self.0.send(task).map_err(|_| ())
    }
}
