//! 清晰起步提前编的那一帧（见 [`peerdesk_core::media::MediaSender::take_sharp_rehearsal`]）。
//! 首帧一发布就在另一个线程上、用另一个软件编码器编好清晰关键帧，接收端说要等就马上发，省掉整个编码时间；
//! 说不用等就扔掉，原来的编码器和参考链都没动过。用硬件编码时没有第二个编码器，退回等结论再编。
//!
//! 每次提前编都有结果：编好（[`Ready`]）或编不了（`None`），会话据此发布、扔掉或退回。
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
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let result = encode_job(spare.as_mut(), &self.job, &self.frame, true);
            let took = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            let ready = matches!(&result, Ok((Some(f), _)) if f.key).then(|| {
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
