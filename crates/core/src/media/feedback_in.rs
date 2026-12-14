//! 只按协商结果解析。校验完成之前没有发送端可写状态，也不推进媒体时钟。
use super::{
    decode_feedback, decode_feedback_ids, decode_feedback_v2, ArrivalReport, Error, Extension,
    Feedback,
};

pub(super) struct FeedbackIn {
    pub feedback: Feedback,
    pub extension: Extension,
    pub requests: Vec<(u32, u16)>,
    pub arrivals: Option<ArrivalReport>,
}

impl FeedbackIn {
    pub fn decode(buf: &[u8], reports: bool, probe_ids: bool) -> Result<Self, Error> {
        if reports {
            let (feedback, requests, arrivals) = decode_feedback_v2(buf)?;
            return Ok(Self {
                feedback,
                extension: Extension::default(),
                requests,
                arrivals,
            });
        }
        // 兼容旧格式。带组号的运行中探测已经停发，仍要验证完整尾部。
        let (feedback, extension, requests) = if probe_ids {
            decode_feedback_ids(buf)?.0
        } else {
            decode_feedback(buf)?
        };
        Ok(Self {
            feedback,
            extension,
            requests,
            arrivals: None,
        })
    }
}
