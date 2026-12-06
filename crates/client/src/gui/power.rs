//! 控制端的“重启、关机对方电脑”流程（见 `docs/research/O-preview-1.0.md` P6）：不依赖界面的状态机。
//!
//! 每个状态都有出口，没有“停在那儿没人管”的状态：
//!
//! ```text
//! Idle ──ask──▶ Confirm ──confirm──▶ Asking ──Accepted(重启，会回来)──▶ Restarting ──回来了──▶ Idle
//!                  │cancel               │Accepted(关机)      ─▶ Done(已关机)      │5 分钟没回来 ─▶ Done(放弃)
//!                  ▼                     │Accepted(重启，不回来) ─▶ Done(要有人登录)  │对方报告执行失败 ─▶ Done(失败)
//!                Idle                    │Refused / 出错      ─▶ Done(原因)
//! ```
//!
//! 重启后的等待（`Restarting`）：
//! - 判断“对方回来了”靠设备在线状态订阅（`peerdesk_net::watch`，状态板见 `presence.rs`），不是靠一直盲连；
//! - 刚接受时对方还在线（要等几秒才执行、关机要十几秒、服务器要等连接超时才判离线），这时在线不算“回来了”：
//!   要先看到它**离线**，再看到它在线，才去连；
//! - 万一一直没看到离线（订阅晚了、对方很快就重启完），[`FALLBACK`] 秒后也开始试；
//! - 看不到在线状态（直连地址、老服务器、订阅断了）：同样等 [`FALLBACK`] 秒后，每 [`RETRY`] 秒试连一次，并在提示里说明；
//! - 每次试连都有结论：连上了（[`PowerFlow::on_connected`]，流程结束）、没连上（[`PowerFlow::on_attempt_failed`]，
//!   过 [`RETRY`] 秒再试）；
//! - 总共最多等 [`TIMEOUT`] 秒（5 分钟），到了明说放弃和可能的原因。

use peerdesk_core::proto::{PowerAction, PowerOutcome};

use super::i18n::Strings;
use super::theme::Signal;

/// 最多等对方回来多久（秒）。
pub const TIMEOUT: u64 = 300;
/// 没看到对方离线时，接受后等多久才开始试连（秒）。
pub const FALLBACK: u64 = 60;
/// 两次试连的最小间隔（秒）。
pub const RETRY: u64 = 10;

/// 订阅看到的对方现在的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Peer {
    /// 在线。
    Online,
    /// 离线。
    Offline,
    /// 不知道（没订阅、订阅断了、服务器太老、直连地址）。
    Unknown,
}

/// 订阅板上的状态换成流程用的三种。
#[must_use]
pub const fn peer_of(presence: &super::presence::Presence) -> Peer {
    match presence {
        super::presence::Presence::Online => Peer::Online,
        super::presence::Presence::Offline { .. } => Peer::Offline,
        super::presence::Presence::Unknown(_) => Peer::Unknown,
    }
}

/// 后台发请求的任务交回来的消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Msg {
    /// 对方的一条答复。
    Outcome(PowerOutcome),
    /// 请求没发出去或没等到答复（原因）。
    Error(String),
}

/// 流程结束时的结论（界面一直显示，直到用户点“知道了”）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    /// 已经关机。
    ShutDown,
    /// 已经重启，但对方不会自己上线，要有人登录。
    NoComeback,
    /// 等了 5 分钟没回来。
    GaveUp,
    /// 对方拒绝（原因）。
    Refused(String),
    /// 没成功（原因）：对方执行失败，或者请求没发出去。
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Idle,
    Confirm(PowerAction),
    Asking(PowerAction),
    Restarting {
        since: u64,
        saw_offline: bool,
        next_try: u64,
        trying: bool,
        blind: bool,
    },
    Done(Done),
}

/// 一步的结果：要不要去重连。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// 没有要做的事。
    None,
    /// 现在去重新连接对方（用保存的密码）。
    Reconnect,
}

/// 提示条的内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    /// 文字。
    pub text: String,
    /// 颜色。
    pub signal: Signal,
    /// 有没有“知道了”按钮（结论）；等待中没有，只能断开窗口。
    pub dismissible: bool,
    /// 还在进行（显示转圈）。
    pub busy: bool,
}

/// 流程。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerFlow {
    state: State,
}

impl Default for PowerFlow {
    fn default() -> Self {
        Self::new()
    }
}

impl PowerFlow {
    /// 空闲的流程。
    #[must_use]
    pub const fn new() -> Self {
        Self { state: State::Idle }
    }

    /// 用户从菜单点了“重启对方电脑”或“关闭对方电脑”：弹确认框。进行中的流程不接新请求。
    pub fn ask(&mut self, action: PowerAction) {
        if matches!(self.state, State::Idle | State::Done(_)) {
            self.state = State::Confirm(action);
        }
    }

    /// 确认框正在问的操作。
    #[must_use]
    pub const fn confirming(&self) -> Option<PowerAction> {
        match self.state {
            State::Confirm(action) => Some(action),
            State::Idle | State::Asking(_) | State::Restarting { .. } | State::Done(_) => None,
        }
    }

    /// 现在能不能发起新的请求（空闲，或者上一次的结论已经摆在那儿）。
    #[must_use]
    pub const fn can_ask(&self) -> bool {
        matches!(self.state, State::Idle | State::Done(_))
    }

    /// 用户点了确认框的“取消”。
    pub fn cancel(&mut self) {
        if matches!(self.state, State::Confirm(_)) {
            self.state = State::Idle;
        }
    }

    /// 用户点了确认框的“重启”或“关机”：返回要发给对方的操作。
    pub fn confirm(&mut self) -> Option<PowerAction> {
        match self.state {
            State::Confirm(action) => {
                self.state = State::Asking(action);
                Some(action)
            }
            State::Idle | State::Asking(_) | State::Restarting { .. } | State::Done(_) => None,
        }
    }

    /// 收到对方的一条答复。`now` 是现在的时间（秒）。
    pub fn on_outcome(&mut self, outcome: PowerOutcome, now: u64) {
        match (&self.state, outcome) {
            (State::Asking(PowerAction::Shutdown), PowerOutcome::Accepted { .. }) => {
                self.state = State::Done(Done::ShutDown);
            }
            (State::Asking(PowerAction::Restart), PowerOutcome::Accepted { returns: true }) => {
                self.state = State::Restarting {
                    since: now,
                    saw_offline: false,
                    next_try: now.saturating_add(FALLBACK),
                    trying: false,
                    blind: false,
                };
            }
            (State::Asking(PowerAction::Restart), PowerOutcome::Accepted { returns: false }) => {
                self.state = State::Done(Done::NoComeback);
            }
            (State::Asking(_), PowerOutcome::Refused { reason }) => {
                self.state = State::Done(Done::Refused(reason));
            }
            // 接受之后对方执行失败（等待的几秒里没权限、被关了开关……）：不要接着等了
            (State::Asking(_) | State::Restarting { .. }, PowerOutcome::Failed { reason }) => {
                self.state = State::Done(Done::Failed(reason));
            }
            // 其他组合（不该发生：没有请求时来了答复、Refused 出现在等待中）：忽略，不改变状态
            (
                State::Idle | State::Confirm(_) | State::Restarting { .. } | State::Done(_),
                PowerOutcome::Accepted { .. } | PowerOutcome::Refused { .. },
            )
            | (State::Idle | State::Confirm(_) | State::Done(_), PowerOutcome::Failed { .. }) => {}
        }
    }

    /// 请求没发出去或没等到答复（连接断了、超时、对方版本不支持）。已经在等对方回来时，流断掉是正常的，不算失败。
    pub fn on_request_error(&mut self, why: String) {
        if matches!(self.state, State::Asking(_)) {
            self.state = State::Done(Done::Failed(why));
        }
    }

    /// 每帧调一次：`now` 是现在的时间（秒），`peer` 是订阅看到的对方状态。返回要不要去重连。
    pub fn tick(&mut self, now: u64, peer: Peer) -> Step {
        let State::Restarting {
            since,
            saw_offline,
            next_try,
            trying,
            blind,
        } = &mut self.state
        else {
            return Step::None;
        };
        if now.saturating_sub(*since) >= TIMEOUT {
            self.state = State::Done(Done::GaveUp);
            return Step::None;
        }
        *blind = peer == Peer::Unknown;
        if peer == Peer::Offline {
            if !*saw_offline {
                // 刚看到离线：在线之后立刻就能试，不用等 FALLBACK
                *next_try = now;
            }
            *saw_offline = true;
            return Step::None;
        }
        // 在线或不知道：看到过离线、或者等够了 FALLBACK 才算“可能回来了”
        let waited = now.saturating_sub(*since) >= FALLBACK;
        if !*trying && (*saw_offline || waited) && now >= *next_try {
            *trying = true;
            *next_try = now.saturating_add(RETRY);
            return Step::Reconnect;
        }
        Step::None
    }

    /// 试连没连上（有结论了）：过 [`RETRY`] 秒再试。
    pub fn on_attempt_failed(&mut self) {
        if let State::Restarting { trying, .. } = &mut self.state {
            *trying = false;
        }
    }

    /// 连上了：流程结束。返回 `true` 表示这是等对方回来的那次重连（界面可以提示“回来了”）。
    pub fn on_connected(&mut self) -> bool {
        if matches!(self.state, State::Restarting { .. }) {
            self.state = State::Idle;
            true
        } else {
            false
        }
    }

    /// 用户点了“知道了”。
    pub fn dismiss(&mut self) {
        if matches!(self.state, State::Done(_)) {
            self.state = State::Idle;
        }
    }

    /// 是否在等对方回来（界面据此不把断开当错误、窗口不自己关）。
    #[must_use]
    pub const fn waiting(&self) -> bool {
        matches!(self.state, State::Restarting { .. })
    }

    /// 请求发出后到现在有没有结论（发请求的任务用它判断要不要再报错）。
    #[must_use]
    pub const fn asking(&self) -> bool {
        matches!(self.state, State::Asking(_))
    }

    /// 要显示的提示条；空闲和确认中没有（确认框另画）。
    #[must_use]
    pub fn banner(&self, now: u64, s: &Strings) -> Option<Banner> {
        let done = |text: String, signal| {
            Some(Banner {
                text,
                signal,
                dismissible: true,
                busy: false,
            })
        };
        match &self.state {
            State::Idle | State::Confirm(_) => None,
            State::Asking(_) => Some(Banner {
                text: s.power_asking.to_owned(),
                signal: Signal::Relay,
                dismissible: false,
                busy: true,
            }),
            State::Restarting { since, blind, .. } => {
                let mut text = s
                    .power_waiting
                    .replace("{elapsed}", &elapsed(now.saturating_sub(*since)));
                if *blind {
                    text.push(' ');
                    text.push_str(s.power_waiting_blind);
                }
                Some(Banner {
                    text,
                    signal: Signal::Relay,
                    dismissible: false,
                    busy: true,
                })
            }
            State::Done(Done::ShutDown) => done(s.power_shut_down.to_owned(), Signal::Idle),
            State::Done(Done::NoComeback) => done(s.power_no_comeback.to_owned(), Signal::Relay),
            State::Done(Done::GaveUp) => done(s.power_gave_up.to_owned(), Signal::Problem),
            State::Done(Done::Refused(why)) => {
                done(s.power_refused.replace("{why}", why), Signal::Problem)
            }
            State::Done(Done::Failed(why)) => {
                done(s.power_failed.replace("{why}", why), Signal::Problem)
            }
        }
    }
}

/// 已等的时间，“1:05”。
fn elapsed(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::i18n::{EN, ZH};

    fn restarting() -> PowerFlow {
        let mut f = PowerFlow::new();
        f.ask(PowerAction::Restart);
        assert_eq!(f.confirm(), Some(PowerAction::Restart));
        f.on_outcome(PowerOutcome::Accepted { returns: true }, 1000);
        assert!(f.waiting());
        f
    }

    #[test]
    fn presence_maps_to_the_three_peer_states() {
        use crate::gui::presence::{Presence, Why};
        assert_eq!(peer_of(&Presence::Online), Peer::Online);
        assert_eq!(peer_of(&Presence::Offline { last_seen: 3 }), Peer::Offline);
        assert_eq!(peer_of(&Presence::Unknown(Why::Direct)), Peer::Unknown);
        assert_eq!(Msg::Error("x".into()), Msg::Error("x".into()));
    }

    #[test]
    fn confirm_and_cancel() {
        let mut f = PowerFlow::new();
        assert_eq!(f.confirm(), None);
        assert!(f.can_ask());
        f.ask(PowerAction::Shutdown);
        assert_eq!(f.confirming(), Some(PowerAction::Shutdown));
        assert!(!f.can_ask());
        f.cancel();
        assert_eq!(f.confirming(), None);
        assert!(f.banner(0, &ZH).is_none());
        // 取消不影响别的状态
        f.cancel();
        f.ask(PowerAction::Restart);
        assert_eq!(f.confirm(), Some(PowerAction::Restart));
        assert!(f.asking() && !f.can_ask());
        assert!(f.banner(0, &ZH).unwrap().busy);
        // 进行中不接新的请求
        f.ask(PowerAction::Shutdown);
        assert_eq!(f.confirming(), None);
        f.cancel();
        assert!(f.asking());
    }

    #[test]
    fn waits_for_offline_then_online_before_reconnecting() {
        let mut f = restarting();
        // 刚接受：对方还在线，不能连（连上的是正在关的那台）
        assert_eq!(f.tick(1002, Peer::Online), Step::None);
        assert_eq!(f.tick(1020, Peer::Online), Step::None);
        // 看到离线
        assert_eq!(f.tick(1030, Peer::Offline), Step::None);
        // 回来了：马上连
        assert_eq!(f.tick(1075, Peer::Online), Step::Reconnect);
        // 试连期间不重复连
        assert_eq!(f.tick(1076, Peer::Online), Step::None);
        assert!(f.on_connected());
        assert!(!f.waiting());
        assert!(f.banner(1080, &ZH).is_none());
        assert!(!f.on_connected());
    }

    #[test]
    fn a_failed_attempt_is_retried_after_the_gap() {
        let mut f = restarting();
        assert_eq!(f.tick(1030, Peer::Offline), Step::None);
        assert_eq!(f.tick(1050, Peer::Online), Step::Reconnect);
        f.on_attempt_failed();
        assert_eq!(f.tick(1055, Peer::Online), Step::None, "间隔没到");
        assert_eq!(f.tick(1060, Peer::Online), Step::Reconnect);
        // 试连没结论（没调 on_attempt_failed）时不会再发
        assert_eq!(f.tick(1100, Peer::Online), Step::None);
    }

    #[test]
    fn without_seeing_offline_it_still_tries_after_the_fallback() {
        let mut f = restarting();
        assert_eq!(f.tick(1000 + FALLBACK - 1, Peer::Online), Step::None);
        assert_eq!(f.tick(1000 + FALLBACK, Peer::Online), Step::Reconnect);
    }

    #[test]
    fn blind_presence_probes_periodically_and_says_so() {
        let mut f = restarting();
        assert_eq!(f.tick(1030, Peer::Unknown), Step::None);
        let text = f.banner(1030, &ZH).unwrap().text;
        assert!(text.contains("0:30") && text.contains("每 10 秒"), "{text}");
        assert_eq!(f.tick(1000 + FALLBACK, Peer::Unknown), Step::Reconnect);
        f.on_attempt_failed();
        assert_eq!(
            f.tick(1000 + FALLBACK + RETRY, Peer::Unknown),
            Step::Reconnect
        );
        // 能看到状态之后提示里不再有“看不到”
        f.on_attempt_failed();
        assert_eq!(
            f.tick(1000 + FALLBACK + RETRY + 1, Peer::Offline),
            Step::None
        );
        assert!(!f.banner(1100, &ZH).unwrap().text.contains("每 10 秒"));
    }

    #[test]
    fn gives_up_after_five_minutes_with_a_clear_message() {
        let mut f = restarting();
        assert_eq!(f.tick(1030, Peer::Offline), Step::None);
        assert_eq!(f.tick(1000 + TIMEOUT - 1, Peer::Offline), Step::None);
        assert!(f.waiting());
        assert_eq!(f.tick(1000 + TIMEOUT, Peer::Offline), Step::None);
        assert!(!f.waiting());
        let b = f.banner(1000 + TIMEOUT, &ZH).unwrap();
        assert!(b.text.contains("5 分钟") && b.dismissible && !b.busy);
        assert_eq!(b.signal, Signal::Problem);
        // 到点时就算对方在线也不再连（已经放弃）
        assert_eq!(f.tick(1000 + TIMEOUT + 1, Peer::Online), Step::None);
        f.dismiss();
        assert!(f.banner(0, &ZH).is_none());
    }

    #[test]
    fn a_host_that_will_not_come_back_is_said_so_instead_of_waiting() {
        let mut f = PowerFlow::new();
        f.ask(PowerAction::Restart);
        let _ = f.confirm();
        f.on_outcome(PowerOutcome::Accepted { returns: false }, 5);
        assert!(!f.waiting());
        let b = f.banner(6, &ZH).unwrap();
        assert!(b.text.contains("重启后要有人登录"), "{}", b.text);
        assert!(f.banner(6, &EN).unwrap().text.contains("logs in"));
        assert_eq!(f.tick(10_000, Peer::Online), Step::None);
    }

    #[test]
    fn shutdown_says_to_press_the_power_button() {
        let mut f = PowerFlow::new();
        f.ask(PowerAction::Shutdown);
        let _ = f.confirm();
        f.on_outcome(PowerOutcome::Accepted { returns: false }, 5);
        let b = f.banner(6, &ZH).unwrap();
        assert!(
            b.text.contains("已关机") && b.text.contains("电源键"),
            "{}",
            b.text
        );
        assert!(!b.text.contains("唤醒"), "不承诺网络唤醒");
        f.dismiss();
        assert!(f.banner(7, &ZH).is_none());
    }

    #[test]
    fn refusals_and_failures_show_the_reason_and_stop_waiting() {
        let mut f = PowerFlow::new();
        f.ask(PowerAction::Restart);
        let _ = f.confirm();
        f.on_outcome(
            PowerOutcome::Refused {
                reason: "没开开关".into(),
            },
            5,
        );
        assert!(f.banner(6, &ZH).unwrap().text.contains("没开开关"));
        // 结论之后可以再发起
        f.ask(PowerAction::Restart);
        assert_eq!(f.confirming(), Some(PowerAction::Restart));
        // 请求没发出去
        let _ = f.confirm();
        f.on_request_error("连接断了".into());
        assert!(f.banner(6, &ZH).unwrap().text.contains("连接断了"));
        // 接受之后对方执行失败：不再等
        let mut f = restarting();
        f.on_outcome(
            PowerOutcome::Failed {
                reason: "Access denied".into(),
            },
            1003,
        );
        assert!(!f.waiting());
        assert!(f.banner(1004, &ZH).unwrap().text.contains("Access denied"));
        // 等待中流断开不算失败
        let mut f = restarting();
        f.on_request_error("断开".into());
        assert!(f.waiting());
    }

    #[test]
    fn stray_messages_change_nothing() {
        let mut f = PowerFlow::new();
        f.on_outcome(PowerOutcome::Accepted { returns: true }, 1);
        f.on_outcome(PowerOutcome::Refused { reason: "x".into() }, 1);
        assert_eq!(f, PowerFlow::new());
        f.dismiss();
        f.on_attempt_failed();
        assert_eq!(f.tick(1, Peer::Online), Step::None);
        let mut f = restarting();
        f.on_outcome(PowerOutcome::Refused { reason: "x".into() }, 1001);
        assert!(f.waiting());
        f.on_attempt_failed();
        assert_eq!(f, f.clone());
    }

    #[test]
    fn waiting_banner_counts_the_time() {
        let f = restarting();
        let b = f.banner(1000 + 65, &ZH).unwrap();
        assert!(
            b.text.contains("1:05") && b.busy && !b.dismissible,
            "{}",
            b.text
        );
        assert!(f.banner(1000, &EN).unwrap().text.contains("0:00"));
        assert_eq!(f.clone(), f);
        assert_eq!(PowerFlow::default(), PowerFlow::new());
    }
}
