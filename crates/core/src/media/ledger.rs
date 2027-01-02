//! 会话诊断用的只读账：清晰起步每一步是什么时候发生的，各项新机制起了几次作用。
//!
//! 为什么：实机测一轮很贵，日志必须一次就说清楚。决定表里的文字给人读，时刻和次数要能直接取出来算，
//! 所以在事情发生的地方记下来，不从文字里反推。这里的数不参与任何决定。
use super::sharp_start;
use crate::time::Time;

/// 清晰起步的各个时刻（发送端时钟）。没走到的步是 `None`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SharpTimes {
    /// 首帧带着预告发布。
    pub offered: Option<Time>,
    /// 首帧的包串量出了链路速率（bit/s）。
    pub measured: Option<(Time, u64)>,
    /// 首帧的包串量得怎么样：`measured`、`too_small`（首帧包太少，没量）、`unmeasured`（发了，没量出来）。没有这一步是 `None`。
    /// 只有清晰起步的会话没量出来时也是 `None`，看结论。
    pub train: Option<&'static str>,
    /// 结论和它的名字：`confirmed`、`refuted`、`timed_out`、`aborted`。确认之后还可能再来一次（撤掉）。
    pub verdict: Option<(Time, &'static str)>,
    /// 清晰关键帧发布：时刻、帧号。
    pub published: Option<(Time, u32)>,
    /// 清晰关键帧有了定论：时刻、送到没有。
    pub settled: Option<(Time, bool)>,
}

impl sharp_start::Verdict {
    /// 日志里的名字。
    pub(super) const fn key(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Refuted => "refuted",
            Self::TimedOut => "timed_out",
            Self::Aborted => "aborted",
        }
    }
}

/// 各项新机制起作用的累计次数。小帧多发、探尾、催确认在 [`super::SenderStats`] 里。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mechanisms {
    /// 大帧要不要分段限速的判断：是限速器、随机丢包（不限速）、分不清（照旧限速）。
    pub limiter: u32,
    /// 见 [`Self::limiter`]。
    pub random: u32,
    /// 见 [`Self::limiter`]。
    pub unproven: u32,
    /// 帧太小，量到的慢没有当成链路变窄。
    pub size_proof: u32,
    /// 关键帧丢过包才送得慢，没有当成链路慢。
    pub key_loss_proof: u32,
    /// 催过确认之后等来了回音。
    pub ack_answered: u32,
    /// 控制端解码跟不上，开始留大帧间隔。
    pub decode_adapt: u32,
}

/// 接收端对首帧的处理：等没等，最后为什么显示。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StartOutcome {
    /// 结论是等清晰帧。没下过结论（对方没带预告）是 `None`。
    pub hold: Option<bool>,
    /// 下结论时量到的链路速率（bit/s）。
    pub bps: u64,
    /// 为什么不再等：`no_offer`、`verdict_show`、`sharp_late`（推算赶不上）、`newer_frame`（清晰帧来了）、
    /// `limit`（到时限）、`operation`（用户在操作）。还在等是空的。
    pub why: &'static str,
}
