//! 标签状态、会话列表给用户看的话（原因加办法，最多一个按钮），以及远程会话的连接状态怎么换算。

use std::time::{Duration, Instant};

use peerdesk_term::proto::SessionInfo;

use super::tab::{Link, Lost, Phase};
use crate::gui::home::ago;
use crate::gui::i18n::Strings;
use crate::gui::reasons::{reason_text, term_refusal_text};
use crate::gui::state::ViewPhase;
use peerdesk_term::proto::RefuseCode;

/// 状态条上的按钮。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateAction {
    /// 再试一次同样的请求。
    Retry,
    /// 重新接入（会话还在）。
    Reattach,
    /// 新开一个会话（这个已经没了）。
    NewSession,
}

/// 状态的轻重：决定状态条的颜色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// 进行中（连接中）。
    Progress,
    /// 要等一等（重连中）。
    Warning,
    /// 停住了，要用户处理。
    Problem,
    /// 正常结束（进程退出）。
    Info,
}

/// 一个状态要说的话。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateText {
    /// 发生了什么（一句）。
    pub cause: String,
    /// 怎么办（一句）；没有要做的时为 `None`。
    pub fix: Option<String>,
    /// 按钮。
    pub action: Option<StateAction>,
    /// 原文（可以复制给开发者）。
    pub details: Option<String>,
    /// 轻重。
    pub severity: Severity,
}

fn text(cause: impl Into<String>, severity: Severity) -> StateText {
    StateText {
        cause: cause.into(),
        fix: None,
        action: None,
        details: None,
        severity,
    }
}

/// 标签现在的状态怎么说；在线时为 `None`（不显示状态条）。
#[must_use]
pub fn state_text(phase: &Phase, s: &Strings) -> Option<StateText> {
    let problem = |cause: &str, fix: &str, action, details: Option<&String>| StateText {
        cause: cause.to_owned(),
        fix: Some(fix.to_owned()),
        action,
        details: details.cloned(),
        severity: Severity::Problem,
    };
    Some(match phase {
        Phase::Live => return None,
        Phase::Connecting => text(s.term_connecting, Severity::Progress),
        Phase::Reconnecting {
            attempt,
            waiting_link,
            why,
        } => {
            let cause = if *waiting_link {
                s.term_waiting_link.to_owned()
            } else {
                s.term_reconnecting
                    .replace("{n}", &(*attempt).max(1).to_string())
            };
            StateText {
                details: Some(why.clone()).filter(|w| !w.is_empty()),
                ..text(cause, Severity::Warning)
            }
        }
        Phase::Disconnected(Lost::GaveUp(n)) => problem(
            &s.term_gave_up.replace("{n}", &n.to_string()),
            s.term_gave_up_fix,
            Some(StateAction::Reattach),
            None,
        ),
        Phase::Disconnected(Lost::RemoteEnded(reason)) => {
            let cause = reason.map_or(s.term_no_remote, |r| reason_text(r, s.lang).cause);
            problem(
                cause,
                s.term_remote_ended_fix,
                Some(StateAction::Reattach),
                None,
            )
        }
        Phase::Disconnected(Lost::StreamClosed(why)) => problem(
            s.term_stream_closed,
            s.term_stream_closed_fix,
            Some(StateAction::Retry),
            Some(why),
        ),
        Phase::Disconnected(Lost::OpenFailed(why)) => problem(
            s.term_open_failed,
            s.term_open_failed_fix,
            Some(StateAction::Retry),
            Some(why),
        ),
        Phase::Disconnected(Lost::Unsupported) => {
            problem(s.term_unsupported, s.term_unsupported_fix, None, None)
        }
        Phase::Refused(refusal) => {
            let t = term_refusal_text(refusal.code, s.lang);
            let action = match refusal.code {
                RefuseCode::Revoked | RefuseCode::NoSuchSession => StateAction::NewSession,
                RefuseCode::NoPermission
                | RefuseCode::Unavailable
                | RefuseCode::ServiceMode
                | RefuseCode::TooManySessions
                | RefuseCode::ShellFailed
                | RefuseCode::Other => StateAction::Retry,
            };
            problem(t.cause, t.fix, Some(action), Some(&refusal.reason))
        }
        Phase::Exited(code) => StateText {
            action: Some(StateAction::NewSession),
            ..text(
                s.term_exited.replace("{code}", &code.to_string()),
                Severity::Info,
            )
        },
    })
}

/// 状态条按钮上的字。
#[must_use]
pub const fn action_label(action: StateAction, s: &Strings) -> &'static str {
    match action {
        StateAction::Retry => s.term_retry,
        StateAction::Reattach => s.term_reattach,
        StateAction::NewSession => s.term_pick_new,
    }
}

/// 会话在列表、标签上的名字：程序设的标题，没有时“会话 N”。
#[must_use]
pub fn session_label(info: &SessionInfo, s: &Strings) -> String {
    if info.title.trim().is_empty() {
        s.term_session_n.replace("{id}", &info.id.to_string())
    } else {
        info.title.clone()
    }
}

/// 会话列表里的第二行：开始于多久以前、最后输出多久以前（已退出的直接说已退出）。
#[must_use]
pub fn session_meta(info: &SessionInfo, now_unix: u64, s: &Strings) -> String {
    if info.exited {
        return s.term_pick_exited.to_owned();
    }
    s.term_pick_meta
        .replace("{started}", &ago(now_unix, info.started_ms / 1000, s))
        .replace("{output}", &ago(now_unix, info.last_output_ms / 1000, s))
}

/// 可以接回的会话：去掉已经在标签里开着的，最近有输出的排前面。
#[must_use]
pub fn reattachable(list: &[SessionInfo], open: &[u32]) -> Vec<SessionInfo> {
    let mut out: Vec<SessionInfo> = list
        .iter()
        .filter(|i| !open.contains(&i.id))
        .cloned()
        .collect();
    out.sort_by_key(|i| (i.exited, std::cmp::Reverse(i.last_output_ms)));
    out
}

/// 远程会话连上之后多久还拿不到连接，就当作对方不支持终端。
pub const UNSUPPORTED_AFTER: Duration = Duration::from_secs(5);

/// 远程会话（观看窗口）的状态 → 标签看到的连接状态。
#[derive(Debug, Clone, Default)]
pub struct RemoteWatch {
    connected_without_link: Option<Instant>,
}

impl RemoteWatch {
    /// `link` 是远程会话现在给出的连接（的标识）。
    pub fn link(&mut self, phase: &ViewPhase, link: Option<usize>, now: Instant) -> Link {
        match (phase, link) {
            (ViewPhase::Connected { .. }, Some(key)) => {
                self.connected_without_link = None;
                Link::Up(key)
            }
            (ViewPhase::Connected { .. }, None) => {
                let since = *self.connected_without_link.get_or_insert(now);
                if now.duration_since(since) >= UNSUPPORTED_AFTER {
                    Link::Unsupported
                } else {
                    Link::Down
                }
            }
            (ViewPhase::Connecting | ViewPhase::Reconnecting { .. }, _) => {
                self.connected_without_link = None;
                Link::Down
            }
            (ViewPhase::Ended { status, .. }, _) => {
                Link::Gone(status.failure.as_ref().map(|f| f.reason))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::i18n::{EN, ZH};
    use crate::gui::state::Status;
    use peerdesk_net::reason::{Failure, Reason};

    fn refusal(code: RefuseCode, reason: &str) -> crate::gui::terminal::tab::Refusal {
        crate::gui::terminal::tab::Refusal {
            code,
            reason: reason.into(),
        }
    }

    #[test]
    fn every_state_has_a_reason_and_a_way_out() {
        let s = &ZH;
        assert_eq!(state_text(&Phase::Live, s), None);
        let c = state_text(&Phase::Connecting, s).unwrap_or_else(|| text("", Severity::Info));
        assert_eq!(
            (c.cause.as_str(), c.severity),
            (s.term_connecting, Severity::Progress)
        );
        let r = state_text(
            &Phase::Reconnecting {
                attempt: 3,
                waiting_link: false,
                why: "超时".into(),
            },
            s,
        )
        .unwrap_or_else(|| text("", Severity::Info));
        assert!(r.cause.contains("第 3 次"), "{}", r.cause);
        assert_eq!(r.details.as_deref(), Some("超时"));
        assert_eq!(r.severity, Severity::Warning);
        let w = state_text(
            &Phase::Reconnecting {
                attempt: 0,
                waiting_link: true,
                why: String::new(),
            },
            s,
        )
        .unwrap_or_else(|| text("", Severity::Info));
        assert_eq!(w.cause, s.term_waiting_link);
        assert_eq!(w.details, None);
        // 第 0 次也说“第 1 次”
        let first = state_text(
            &Phase::Reconnecting {
                attempt: 0,
                waiting_link: false,
                why: String::new(),
            },
            &EN,
        )
        .unwrap_or_else(|| text("", Severity::Info));
        assert!(first.cause.contains("attempt 1"), "{}", first.cause);
        // 停住的状态都有原因、办法；多数有按钮
        let stuck = [
            (
                Phase::Disconnected(Lost::GaveUp(8)),
                Some(StateAction::Reattach),
            ),
            (
                Phase::Disconnected(Lost::RemoteEnded(Some(Reason::PeerQuit))),
                Some(StateAction::Reattach),
            ),
            (
                Phase::Disconnected(Lost::RemoteEnded(None)),
                Some(StateAction::Reattach),
            ),
            (
                Phase::Disconnected(Lost::StreamClosed("流结束".into())),
                Some(StateAction::Retry),
            ),
            (
                Phase::Disconnected(Lost::OpenFailed("x".into())),
                Some(StateAction::Retry),
            ),
            (Phase::Disconnected(Lost::Unsupported), None),
            (
                Phase::Refused(refusal(
                    RefuseCode::NoPermission,
                    peerdesk_net::term::NOT_ALLOWED,
                )),
                Some(StateAction::Retry),
            ),
            (
                Phase::Refused(refusal(RefuseCode::Revoked, peerdesk_net::term::REVOKED)),
                Some(StateAction::NewSession),
            ),
            (Phase::Exited(130), Some(StateAction::NewSession)),
        ];
        for lang in [&ZH, &EN] {
            for (phase, action) in &stuck {
                let t = state_text(phase, lang).unwrap_or_else(|| text("", Severity::Info));
                assert!(!t.cause.is_empty(), "{phase:?}");
                assert_eq!(t.action, *action, "{phase:?}");
                if let Some(a) = t.action {
                    assert!(!action_label(a, lang).is_empty());
                }
                if !matches!(phase, Phase::Exited(_)) {
                    assert!(t.fix.is_some(), "{phase:?}");
                    assert_eq!(t.severity, Severity::Problem);
                }
            }
        }
        let gone = state_text(
            &Phase::Disconnected(Lost::RemoteEnded(Some(Reason::PeerQuit))),
            s,
        )
        .unwrap_or_else(|| text("", Severity::Info));
        assert_eq!(gone.cause, reason_text(Reason::PeerQuit, s.lang).cause);
        let refused = state_text(
            &Phase::Refused(refusal(
                RefuseCode::NoPermission,
                peerdesk_net::term::NOT_ALLOWED,
            )),
            s,
        )
        .unwrap_or_else(|| text("", Severity::Info));
        assert_eq!(refused.cause, "对方没有打开终端权限。");
        assert_eq!(
            refused.details.as_deref(),
            Some(peerdesk_net::term::NOT_ALLOWED)
        );
        let exited =
            state_text(&Phase::Exited(130), s).unwrap_or_else(|| text("", Severity::Problem));
        assert_eq!(exited.cause, "进程已退出（代码 130）。按回车开一个新的。");
        assert_eq!(exited.severity, Severity::Info);
        let other = state_text(&Phase::Refused(refusal(RefuseCode::Other, "新原因")), &EN)
            .unwrap_or_else(|| text("", Severity::Info));
        assert_eq!(other.action, Some(StateAction::Retry));
    }

    #[test]
    fn session_list() {
        let s = &ZH;
        let info = |id, title: &str, last: u64, exited| SessionInfo {
            id,
            title: title.into(),
            started_ms: 1_000_000,
            last_output_ms: last,
            exited,
        };
        assert_eq!(session_label(&info(3, "  ", 0, false), s), "会话 3");
        assert_eq!(session_label(&info(3, "vim", 0, false), s), "vim");
        let meta = session_meta(&info(1, "", 1_000_000 + 120_000, false), 1000 + 180, s);
        assert!(
            meta.contains("开始于") && meta.contains("最后输出"),
            "{meta}"
        );
        assert_eq!(
            session_meta(&info(1, "", 0, true), 0, s),
            s.term_pick_exited
        );
        let list = vec![
            info(1, "", 10, false),
            info(2, "", 30, true),
            info(3, "", 20, false),
            info(4, "", 40, false),
        ];
        let ids: Vec<u32> = reattachable(&list, &[4]).iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![3, 1, 2], "开着的不列；活的、最近有输出的在前");
    }

    #[test]
    fn remote_session_state_maps_to_the_tab_link() {
        let t0 = Instant::now();
        let mut w = RemoteWatch::default();
        let connected = ViewPhase::Connected {
            peer: String::new(),
            remote: ([127, 0, 0, 1], 1).into(),
            route: peerdesk_net::rendezvous::Path::Direct,
            detail: String::new(),
        };
        assert_eq!(w.link(&ViewPhase::Connecting, None, t0), Link::Down);
        assert_eq!(w.link(&connected, Some(7), t0), Link::Up(7));
        // 连上了但一直没有连接：先等，过一会儿算对方不支持
        assert_eq!(w.link(&connected, None, t0), Link::Down);
        assert_eq!(
            w.link(&connected, None, t0 + Duration::from_secs(2)),
            Link::Down
        );
        assert_eq!(
            w.link(&connected, None, t0 + UNSUPPORTED_AFTER),
            Link::Unsupported
        );
        let reconnecting = ViewPhase::Reconnecting {
            attempt: 1,
            why: String::new(),
            reason: Reason::NetworkLost,
        };
        assert_eq!(w.link(&reconnecting, None, t0), Link::Down);
        let ended = |failure| ViewPhase::Ended {
            status: Status {
                text: String::new(),
                error: true,
                failure,
            },
            summary: None,
            route: None,
            notice: None,
        };
        assert_eq!(w.link(&ended(None), None, t0), Link::Gone(None));
        assert_eq!(
            w.link(&ended(Some(Failure::of_text("对端结束会话"))), None, t0),
            Link::Gone(Some(Reason::PeerClosed))
        );
    }
}
