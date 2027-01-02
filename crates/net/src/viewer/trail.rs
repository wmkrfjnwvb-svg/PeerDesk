//! 一次访问的状态走到哪了：每次进出都写一行日志，写清原因和在上一个状态里待了多久。
//! 最后一定有一行 `ev=end`：正常结束、失败，或者界面把它停掉（丢弃）。

use super::{Arc, Duration, Instant, Mutex, PoisonError};
use crate::connlog::{ms, quote};
use crate::reason::Reason;
use crate::NetError;

/// 访问走到哪一步。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// 找服务器、打洞、连接、认证（第一次或者重连）。
    Dial,
    /// 认证通过，会话进行中。
    Live,
    /// 发现断了，等着再拨。
    Lost,
    /// 对方不认凭证，换一张再来。
    Rejected,
    /// 已经建好另一条路径，正在切过去。
    Move,
}

impl Step {
    const fn name(self) -> &'static str {
        match self {
            Self::Dial => "dial",
            Self::Live => "live",
            Self::Lost => "lost",
            Self::Rejected => "rejected",
            Self::Move => "move",
        }
    }
}

struct Inner {
    id: String,
    step: Step,
    since: Instant,
    started: Instant,
    /// 建过几条连接、重连过几次。
    dials: u32,
    losses: u32,
    /// 上一次为什么断（或者为什么没连上）。
    cause: String,
    over: bool,
}

/// 一次访问的状态；会话里的回调也要改它，所以可以共享。
#[derive(Clone)]
pub(super) struct Trail(Arc<Mutex<Inner>>);

impl Trail {
    pub(super) fn new(id: Option<[u8; 16]>) -> Self {
        let now = Instant::now();
        let id = id.map_or_else(
            || "none".to_owned(),
            |id| id.iter().take(3).map(|b| format!("{b:02x}")).collect(),
        );
        Self(Arc::new(Mutex::new(Inner {
            id,
            step: Step::Dial,
            since: now,
            started: now,
            dials: 0,
            losses: 0,
            cause: "first".to_owned(),
            over: false,
        })))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `visit=… n=…`：这次访问和它的第几条连接。
    pub(super) fn tag(&self) -> String {
        let t = self.lock();
        format!("visit={} n={}", t.id, t.dials)
    }

    /// 进入 `step`，`why` 是原因的原文，`reason` 是它的代号（界面按它说话）。
    pub(super) fn enter(&self, step: Step, why: &str, reason: Option<Reason>) {
        let mut t = self.lock();
        let from = t.step;
        let stayed = t.since.elapsed();
        t.step = step;
        t.since = Instant::now();
        match step {
            Step::Dial => t.dials = t.dials.saturating_add(1),
            Step::Lost => t.losses = t.losses.saturating_add(1),
            Step::Live | Step::Rejected | Step::Move => {}
        }
        // 再拨、连上都不改原因：结束行里要留着最近一次是怎么断的
        if !matches!(step, Step::Dial | Step::Live) {
            why.clone_into(&mut t.cause);
        }
        let why = if step == Step::Dial { &t.cause } else { why };
        crate::conn!(
            "state",
            "visit={} n={} from={} to={} after_ms={} total_ms={} retry={} reason={} why={}",
            t.id,
            t.dials,
            from.name(),
            step.name(),
            ms(stayed),
            ms(t.started.elapsed()),
            t.losses,
            reason.map_or("none", Reason::code),
            quote(why)
        );
    }

    /// 结束了。`retry_left` 说明为什么不再重连。
    pub(super) fn end(&self, result: Result<&str, &NetError>, lost: Duration) {
        let (ok, reason, why) = match result {
            Ok(end) => (1, Reason::of_text(end).code(), end.to_owned()),
            Err(e) => (0, Reason::of_error(e).code(), e.to_string()),
        };
        self.finish(ok, reason, &why, lost);
    }

    fn finish(&self, ok: u8, reason: &str, why: &str, lost: Duration) {
        let mut t = self.lock();
        if std::mem::replace(&mut t.over, true) {
            return;
        }
        crate::conn!(
            "end",
            "side=controller visit={} ok={ok} at={} reason={reason} dials={} losses={} total_ms={} since_lost_ms={} last_cause={} why={}",
            t.id,
            t.step.name(),
            t.dials,
            t.losses,
            ms(t.started.elapsed()),
            ms(lost),
            quote(&t.cause),
            quote(why)
        );
    }
}

/// 访问被丢弃（用户关窗口、断开）时也要有结束行。
pub(super) struct EndLine(pub(super) Trail);

impl Drop for EndLine {
    fn drop(&mut self) {
        self.0
            .finish(1, "stopped", "本机停止了这次访问", Duration::ZERO);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_visit_counts_its_dials_and_ends_once() {
        let trail = Trail::new(Some([0xab; 16]));
        let line = EndLine(trail.clone());
        trail.enter(Step::Dial, "", None);
        trail.enter(Step::Live, "认证通过", None);
        trail.enter(
            Step::Lost,
            "connection lost: media feedback timeout",
            Some(Reason::NetworkLost),
        );
        trail.enter(Step::Dial, "", None);
        assert_eq!(trail.tag(), "visit=ababab n=2");
        // 再拨时带着上一次断开的原因
        assert!(trail.lock().cause.contains("media feedback"));
        trail.end(Err(&NetError::Timeout("握手")), Duration::ZERO);
        assert!(trail.lock().over);
        drop(line);
        assert_eq!(trail.lock().losses, 1);
    }
}
