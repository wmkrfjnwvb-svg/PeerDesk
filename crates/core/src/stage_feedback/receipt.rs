//! 本次认证会话末次发布的画面有没有得到同帧的远端解码声明。
//! 只问解码，不推断呈现、输入响应或链路容量。旧报告可能属于另一幅画。
use super::{DecodeResult, Identity, IdentityRing, Record};
use crate::Time;

/// 只在发送端本机求时间差。真实解码完成在发布之后、收报之前。
/// 上界随本地重传缓存释放而失效；没有上界时仍可证实过期。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Age {
    pub since_received_us: u64,
    pub since_publish_us: Option<u64>,
}

impl Age {
    /// 报告描述的完成事件是否在最近指定的时间窗内。跨越边界则未知。
    #[must_use]
    pub fn within(self, window_us: u64) -> Option<bool> {
        if self.since_received_us > window_us {
            Some(false)
        } else if self.since_publish_us.is_some_and(|age| age <= window_us) {
            Some(true)
        } else {
            None
        }
    }
}

/// 以最后发布的帧为问题的对象。未知不表示解码失败，出图不表示已显示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastDecode {
    NotNegotiated,
    NoFrame,
    /// 发送身份已撤销或缺失，不能退回到环中上一帧。
    UnknownIdentity(u32),
    NotSubmitted(Identity),
    NoReport {
        identity: Identity,
        /// 本会话接受过其他帧的报告，不据此推测这帧的结果。
        other: Option<Identity>,
    },
    Reported {
        identity: Identity,
        result: DecodeResult,
        /// 传入时钟早于接报时刻时，年龄未知。
        age: Option<Age>,
    },
}

/// 只留本环亲自验过的结果。即使另一会话复用了帧号、参考和帧头，也不采信外部快照。
#[derive(Debug)]
pub(super) struct Accepted {
    identity: Identity,
    result: DecodeResult,
    received_at: Time,
    work: Option<DecodeWork>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct DecodeWork {
    queue_us: u64,
    service_us: u64,
}

impl DecodeWork {
    pub(crate) fn completion_us(self) -> u64 {
        self.queue_us.saturating_add(self.service_us)
    }

    pub(crate) fn backlogged(self, interval_us: u64) -> bool {
        self.queue_us >= interval_us && self.service_us >= interval_us
    }
}

impl IdentityRing {
    pub(crate) fn accepted(&mut self, record: Record, received_at: Time) {
        if let Record::ReceiveDone {
            identity,
            result,
            queue,
            service,
            ..
        } = record
        {
            self.accepted = Some(Accepted {
                identity,
                result,
                received_at,
                work: queue.get().zip(service.get()).map(|(q, s)| DecodeWork {
                    queue_us: u64::from(q),
                    service_us: u64::from(s),
                }),
            });
        }
    }

    pub(crate) fn decode_work(&self, frame: u32, now: Time, ttl_us: u64) -> Option<DecodeWork> {
        let latest = self.frames.back().filter(|p| p.identity.frame == frame)?;
        let submitted = latest.first_submit?;
        let accepted = self
            .accepted
            .as_ref()
            .filter(|a| a.identity == latest.identity && a.result == DecodeResult::Picture)?;
        let work = accepted.work?;
        let at = accepted.received_at;
        // 对端只能报告本机相对时长。即使两端时钟完全不同，排队与解码之和
        // 也不能超过原片首次提交到本端收到结果的总时间。
        (submitted <= at
            && at <= now
            && now.since(submitted) <= ttl_us
            && work.queue_us + work.service_us <= at.since(submitted))
        .then_some(work)
    }

    pub(crate) fn last_decode(&self, frame: u32, published: Option<Time>, now: Time) -> LastDecode {
        if frame == 0 {
            return LastDecode::NoFrame;
        }
        let Some(sent) = self.frames.back().filter(|v| v.identity.frame == frame) else {
            return LastDecode::UnknownIdentity(frame);
        };
        let identity = sent.identity;
        let Some(submitted) = sent.first_submit else {
            return LastDecode::NotSubmitted(identity);
        };
        // 首次真正提交原始媒体分片之后才有资格匹配。帧号回绕也不能借用上轮同号报告。
        let Some(report) = self
            .accepted
            .as_ref()
            .filter(|r| r.identity == identity && r.received_at >= submitted)
        else {
            return LastDecode::NoReport {
                identity,
                other: self.accepted.as_ref().map(|r| r.identity),
            };
        };
        let age = (now >= report.received_at).then(|| Age {
            since_received_us: now.since(report.received_at),
            since_publish_us: published.filter(|t| *t <= submitted).map(|t| now.since(t)),
        });
        LastDecode::Reported {
            identity,
            result: report.result,
            age,
        }
    }
}
