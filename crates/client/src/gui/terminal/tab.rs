//! 一个终端标签的状态机（不画界面、不碰网络）。
//!
//! 状态和出口（每个状态都有出口、每次尝试都有结论）：
//!
//! | 状态 | 意思 | 出口 |
//! |---|---|---|
//! | 连接中 | 发了 `Open`/`Attach`，等回音 | 收到 `Opened`/输出 → 在线；`Refused` → 被拒；流断了：接回 → 重连中，新开 → 断开 |
//! | 在线 | 正常收发 | 流断了 → 重连中；`Exit` → 已退出；`Refused`（权限被收回）→ 被拒 |
//! | 重连中 | 内容留着、变暗、不能输入 | 接上 → 在线；试了 [`MAX_ATTEMPTS`] 次 → 断开；远程会话结束 → 断开 |
//! | 断开 | 放弃了（原因写清） | 用户点“重新接入” → 连接中 |
//! | 被拒 | 被控端说不行（原因是它给的） | 用户点“重试” → 连接中 |
//! | 已退出 | shell 退出了 | 用户按回车 → 新开一个（连接中） |
//!
//! 重连等远程会话（观看窗口的连接）回来：连接不在时只等、不算次数；连接回来（换了一条）马上试，
//! 同一条连接上失败了按 0.3、1、2、4、5 秒退避。收到输出说明真的接上了，次数清零。

use std::time::{Duration, Instant};

use peerdesk_net::reason::Reason;
use peerdesk_term::proto::RefuseCode;

/// 被控端的拒绝：种类（界面按它说话）和原文（放进详情）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// 种类。
    pub code: RefuseCode,
    /// 原文。
    pub reason: String,
}

/// 重新接入最多试几次。
pub const MAX_ATTEMPTS: u32 = 8;

/// 第 `attempt` 次（从 1 起）失败后，同一条连接上等多久再试。
#[must_use]
pub fn backoff(attempt: u32) -> Duration {
    match attempt {
        0 | 1 => Duration::from_millis(300),
        2 => Duration::from_secs(1),
        3 => Duration::from_secs(2),
        4 => Duration::from_secs(4),
        _ => Duration::from_secs(5),
    }
}

/// 为什么断开了（放弃重连）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lost {
    /// 远程会话（观看窗口的连接）结束了；有分类的原因时带上。
    RemoteEnded(Option<Reason>),
    /// 试了这么多次都没接上。
    GaveUp(u32),
    /// 新开的终端还没建好流就断了（多半是对方不支持终端的旧版本）；原文。
    StreamClosed(String),
    /// 开流本身失败了；原文。
    OpenFailed(String),
    /// 对方的版本太旧，远程会话里没有能开终端的连接。
    Unsupported,
}

/// 标签现在的状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// 发了请求，等回音。
    Connecting,
    /// 在线。
    Live,
    /// 断了，正在重新接入。
    Reconnecting {
        /// 已经试了几次。
        attempt: u32,
        /// 远程会话的连接不在，正在等它回来（期间不算次数）。
        waiting_link: bool,
        /// 断开的原文（放进详情）。
        why: String,
    },
    /// 放弃了。
    Disconnected(Lost),
    /// 被控端拒绝（界面按种类说人话，原文放进详情）。
    Refused(Refusal),
    /// shell 退出了。
    Exited(i32),
}

/// 远程会话（观看窗口）的连接现在怎样。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// 连着；`key` 区分是不是换了一条连接。
    Up(usize),
    /// 断了，观看窗口在重连。
    Down,
    /// 远程会话结束了。
    Gone(Option<Reason>),
    /// 远程会话连着，但对方不支持终端（老版本）。
    Unsupported,
}

/// 要窗口去做的请求。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// 新开一个会话。
    Open,
    /// 接回会话 `id`。
    Attach(u32),
}

/// 会话流上来的、标签关心的事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// 新会话建好了。
    Opened(u32),
    /// 收到了输出或快照。
    Data,
    /// shell 退出了。
    Exit(i32),
    /// 被控端拒绝。
    Refused(Refusal),
    /// 流断了（原文）。
    Closed(String),
}

/// 标签的状态机。
#[derive(Debug, Clone)]
pub struct Tab {
    phase: Phase,
    id: Option<u32>,
    /// 有一个请求在路上（等结果）。
    inflight: bool,
    /// 要发请求（新标签、用户点了重试）。
    want: bool,
    /// 同一条连接上下一次可以试的时间。
    next_try: Option<Instant>,
    /// 上一次请求用的连接。
    last_key: Option<usize>,
    /// 连着试了几次还没收到数据（刚接上又断的不清零，退避才不会一直从头来）。
    streak: u32,
    /// 进入在线的时刻。
    live_since: Option<Instant>,
}

/// 在线多久算稳定（之后再断开，重连的次数从头算）。
const STABLE: Duration = Duration::from_secs(10);

impl Tab {
    /// 新开一个会话的标签。
    #[must_use]
    pub const fn open() -> Self {
        Self {
            phase: Phase::Connecting,
            id: None,
            inflight: false,
            want: true,
            next_try: None,
            last_key: None,
            streak: 0,
            live_since: None,
        }
    }

    /// 接回会话 `id` 的标签。
    #[must_use]
    pub const fn attach(id: u32) -> Self {
        let mut t = Self::open();
        t.id = Some(id);
        t
    }

    /// 截图和演示用：直接定在某个状态，不发请求。
    #[must_use]
    pub fn forced(phase: Phase, id: Option<u32>) -> Self {
        let mut t = Self::open();
        t.phase = phase;
        t.id = id;
        t.want = false;
        t
    }

    /// 现在的状态。
    #[must_use]
    pub const fn phase(&self) -> &Phase {
        &self.phase
    }

    /// 会话号（新开的在 `Opened` 之前没有）。
    #[must_use]
    pub const fn id(&self) -> Option<u32> {
        self.id
    }

    /// 能不能输入（只有在线时）。
    #[must_use]
    pub const fn can_type(&self) -> bool {
        matches!(self.phase, Phase::Live)
    }

    /// 内容要不要变暗（重连中、断开）。
    #[must_use]
    pub const fn dimmed(&self) -> bool {
        matches!(
            self.phase,
            Phase::Reconnecting { .. } | Phase::Disconnected(_)
        )
    }

    /// 定时调用：该发请求时返回请求（窗口执行后用 [`Tab::started`] 告诉结果）。
    pub fn poll(&mut self, now: Instant, link: Link) -> Option<Request> {
        if self.can_type()
            && self
                .live_since
                .is_some_and(|t| now.duration_since(t) >= STABLE)
        {
            self.streak = 0;
        }
        match (&mut self.phase, link) {
            (Phase::Reconnecting { waiting_link, .. }, Link::Down) => {
                *waiting_link = true;
                None
            }
            (Phase::Reconnecting { .. } | Phase::Connecting | Phase::Live, Link::Gone(reason)) => {
                self.phase = Phase::Disconnected(Lost::RemoteEnded(reason));
                self.inflight = false;
                self.want = false;
                None
            }
            (Phase::Reconnecting { .. } | Phase::Connecting | Phase::Live, Link::Unsupported) => {
                self.phase = Phase::Disconnected(Lost::Unsupported);
                self.inflight = false;
                self.want = false;
                None
            }
            (
                Phase::Reconnecting {
                    attempt,
                    waiting_link,
                    ..
                },
                Link::Up(key),
            ) => {
                *waiting_link = false;
                // 换了一条连接：马上试；同一条连接：等退避
                let fresh = self.last_key != Some(key);
                if self.inflight || (!fresh && self.next_try.is_some_and(|t| now < t)) {
                    return None;
                }
                if *attempt >= MAX_ATTEMPTS {
                    self.phase = Phase::Disconnected(Lost::GaveUp(*attempt));
                    return None;
                }
                *attempt += 1;
                self.streak = *attempt;
                self.inflight = true;
                self.last_key = Some(key);
                self.id.map(Request::Attach)
            }
            (_, Link::Up(key)) if self.want && !self.inflight => {
                self.want = false;
                self.inflight = true;
                self.last_key = Some(key);
                Some(self.id.map_or(Request::Open, Request::Attach))
            }
            _ => None,
        }
    }

    /// 请求执行完了：`Ok` 是流开好了，`Err` 是开不了（原文）。
    pub fn started(&mut self, now: Instant, result: Result<(), String>) {
        self.inflight = false;
        match (result, &mut self.phase) {
            // 接回（精确续传时可能没有新输出）：流开好就能用；新开的等 `Opened`
            (Ok(()), Phase::Reconnecting { .. }) | (Ok(()), Phase::Connecting)
                if self.id.is_some() =>
            {
                self.phase = Phase::Live;
                self.live_since = Some(now);
            }
            (Ok(()), _) => {}
            (
                Err(why),
                Phase::Reconnecting {
                    attempt, why: w, ..
                },
            ) => {
                self.next_try = Some(now + backoff(*attempt));
                *w = why;
            }
            (Err(why), _) => self.phase = Phase::Disconnected(Lost::OpenFailed(why)),
        }
    }

    /// 会话流上来了一件事。
    pub fn on_event(&mut self, now: Instant, event: Event) {
        match event {
            Event::Opened(id) => {
                self.id = Some(id);
                self.go_live(now);
            }
            Event::Data => {
                if matches!(self.phase, Phase::Connecting | Phase::Reconnecting { .. }) {
                    self.go_live(now);
                }
                // 真的收到了东西：重连的次数清零
                self.streak = 0;
            }
            Event::Exit(code) => self.phase = Phase::Exited(code),
            Event::Refused(reason) => self.phase = Phase::Refused(reason),
            Event::Closed(why) => self.closed(now, why),
        }
    }

    fn go_live(&mut self, now: Instant) {
        if !self.can_type() {
            self.live_since = Some(now);
        }
        self.phase = Phase::Live;
    }

    fn closed(&mut self, now: Instant, why: String) {
        match &mut self.phase {
            // 退出、被拒之后流本来就会结束
            Phase::Exited(_) | Phase::Refused(_) | Phase::Disconnected(_) => {}
            Phase::Reconnecting {
                attempt, why: w, ..
            } => {
                self.next_try = Some(now + backoff(*attempt));
                *w = why;
            }
            Phase::Connecting if self.id.is_none() => {
                self.phase = Phase::Disconnected(Lost::StreamClosed(why));
            }
            Phase::Connecting | Phase::Live => {
                self.next_try = Some(now + backoff(self.streak));
                self.phase = Phase::Reconnecting {
                    attempt: self.streak,
                    waiting_link: false,
                    why,
                };
            }
        }
    }

    /// 用户点了“重试”“重新接入”，或者在已退出的标签里按了回车（`new_session` 为真：开一个新的）。
    pub fn restart(&mut self, new_session: bool) {
        if new_session {
            self.id = None;
        }
        self.phase = Phase::Connecting;
        self.want = true;
        self.inflight = false;
        self.next_try = None;
        self.streak = 0;
        self.live_since = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn a_new_tab_opens_then_goes_live() {
        let t0 = Instant::now();
        let mut t = Tab::open();
        assert_eq!(t.phase(), &Phase::Connecting);
        assert!(!t.can_type() && !t.dimmed());
        // 没有连接时等着
        assert_eq!(t.poll(t0, Link::Down), None);
        assert_eq!(t.poll(t0, Link::Up(1)), Some(Request::Open));
        // 请求只发一次
        assert_eq!(t.poll(t0, Link::Up(1)), None);
        t.started(t0, Ok(()));
        assert_eq!(t.poll(t0, Link::Up(1)), None);
        t.on_event(t0, Event::Opened(7));
        assert_eq!(t.id(), Some(7));
        assert!(t.can_type());
        assert_eq!(t.phase(), &Phase::Live);
    }

    #[test]
    fn attach_tab_goes_live_on_data() {
        let t0 = Instant::now();
        let mut t = Tab::attach(3);
        assert_eq!(t.poll(t0, Link::Up(1)), Some(Request::Attach(3)));
        // 接回：流开好就在线（精确续传时可能一个字节都没有）
        t.started(t0, Ok(()));
        assert_eq!(t.phase(), &Phase::Live);
        t.on_event(t0, Event::Data);
        assert_eq!(t.phase(), &Phase::Live);
        // 没有流时收到数据也在线
        let mut t = Tab::attach(3);
        t.on_event(t0, Event::Data);
        assert_eq!(t.phase(), &Phase::Live);
        // 在线时再来数据不变
        t.on_event(t0, Event::Data);
        assert_eq!(t.phase(), &Phase::Live);
    }

    #[test]
    fn opening_failures_are_final_with_the_reason() {
        let t0 = Instant::now();
        let mut t = Tab::open();
        t.poll(t0, Link::Up(1));
        t.started(t0, Err("没有可用的流".into()));
        assert_eq!(
            t.phase(),
            &Phase::Disconnected(Lost::OpenFailed("没有可用的流".into()))
        );
        assert!(t.dimmed());
        // 新开的流在 Opened 之前就断了：多半是旧版本的被控端
        let mut t = Tab::open();
        t.poll(t0, Link::Up(1));
        t.started(t0, Ok(()));
        t.on_event(t0, Event::Closed("流结束".into()));
        assert_eq!(
            t.phase(),
            &Phase::Disconnected(Lost::StreamClosed("流结束".into()))
        );
        // 断开之后再来的流结束不改状态
        t.on_event(t0, Event::Closed("x".into()));
        assert!(matches!(
            t.phase(),
            Phase::Disconnected(Lost::StreamClosed(_))
        ));
    }

    #[test]
    fn refusal_exit_and_restart() {
        let t0 = Instant::now();
        let mut t = Tab::open();
        t.poll(t0, Link::Up(1));
        t.started(t0, Ok(()));
        let no = Refusal {
            code: RefuseCode::NoPermission,
            reason: "被控端没有允许终端".into(),
        };
        t.on_event(t0, Event::Refused(no.clone()));
        assert_eq!(t.phase(), &Phase::Refused(no));
        t.on_event(t0, Event::Closed("流结束".into()));
        assert!(
            matches!(t.phase(), Phase::Refused(_)),
            "被拒之后流本来就会断"
        );
        assert_eq!(t.poll(t0, Link::Up(1)), None);
        // 重试：重新发请求
        t.restart(false);
        assert_eq!(t.poll(t0, Link::Up(1)), Some(Request::Open));
        t.started(t0, Ok(()));
        t.on_event(t0, Event::Opened(2));
        t.on_event(t0, Event::Exit(3));
        assert_eq!(t.phase(), &Phase::Exited(3));
        assert!(!t.can_type());
        t.on_event(t0, Event::Closed("流结束".into()));
        assert_eq!(t.phase(), &Phase::Exited(3));
        // 按回车开一个新的：不再接回旧的号
        t.restart(true);
        assert_eq!(t.id(), None);
        assert_eq!(t.poll(t0, Link::Up(1)), Some(Request::Open));
    }

    #[test]
    fn reconnects_when_the_link_comes_back_and_counts_attempts() {
        let t0 = Instant::now();
        let mut t = Tab::attach(5);
        t.poll(t0, Link::Up(1));
        t.started(t0, Ok(()));
        t.on_event(t0, Event::Data);
        t.on_event(at(t0, 100), Event::Closed("连接断开".into()));
        assert!(t.dimmed() && !t.can_type());
        assert!(matches!(
            t.phase(),
            Phase::Reconnecting {
                attempt: 0,
                waiting_link: false,
                ..
            }
        ));
        // 远程会话在重连：等着，不算次数
        assert_eq!(t.poll(at(t0, 200), Link::Down), None);
        assert!(matches!(
            t.phase(),
            Phase::Reconnecting {
                waiting_link: true,
                attempt: 0,
                ..
            }
        ));
        // 换了一条连接：马上试
        assert_eq!(t.poll(at(t0, 250), Link::Up(2)), Some(Request::Attach(5)));
        assert!(matches!(
            t.phase(),
            Phase::Reconnecting {
                attempt: 1,
                waiting_link: false,
                ..
            }
        ));
        // 在路上时不重复发
        assert_eq!(t.poll(at(t0, 260), Link::Up(2)), None);
        // 开不了流：同一条连接上退避，原文记下
        t.started(at(t0, 300), Err("打不开".into()));
        assert!(matches!(t.phase(), Phase::Reconnecting { ref why, .. } if why == "打不开"));
        assert_eq!(t.poll(at(t0, 400), Link::Up(2)), None);
        assert_eq!(t.poll(at(t0, 700), Link::Up(2)), Some(Request::Attach(5)));
        t.started(at(t0, 700), Ok(()));
        assert_eq!(t.phase(), &Phase::Live);
        // 刚接上（还没收到数据）又断了：次数接着算，退避不会从头来
        t.on_event(at(t0, 710), Event::Closed("又断了".into()));
        assert!(matches!(t.phase(), Phase::Reconnecting { attempt: 2, .. }));
        assert_eq!(t.poll(at(t0, 1100), Link::Up(2)), None);
        assert_eq!(t.poll(at(t0, 1800), Link::Up(2)), Some(Request::Attach(5)));
        // 接回的流在请求结果之前就断了：在重连状态里退避
        t.on_event(at(t0, 1850), Event::Closed("第三次".into()));
        assert!(
            matches!(t.phase(), Phase::Reconnecting { attempt: 3, ref why, .. } if why == "第三次")
        );
        t.started(at(t0, 1860), Ok(()));
        // 收到了数据：真的接上了，次数清零
        t.on_event(at(t0, 1900), Event::Data);
        assert_eq!(t.phase(), &Phase::Live);
        t.on_event(at(t0, 2000), Event::Closed("x".into()));
        assert!(matches!(t.phase(), Phase::Reconnecting { attempt: 0, .. }));
        // 稳定在线 10 秒以上之后断开，也从头算
        assert_eq!(t.poll(at(t0, 2400), Link::Up(3)), Some(Request::Attach(5)));
        t.started(at(t0, 2400), Ok(()));
        t.poll(at(t0, 20_000), Link::Up(3));
        t.on_event(at(t0, 20_100), Event::Closed("y".into()));
        assert!(matches!(t.phase(), Phase::Reconnecting { attempt: 0, .. }));
    }

    #[test]
    fn gives_up_after_max_attempts_and_when_the_remote_session_ends() {
        let t0 = Instant::now();
        let mut t = Tab::attach(1);
        t.poll(t0, Link::Up(1));
        t.started(t0, Ok(()));
        t.on_event(t0, Event::Data);
        t.on_event(t0, Event::Closed("断".into()));
        let mut now = t0;
        for _ in 0..MAX_ATTEMPTS {
            now += Duration::from_secs(6);
            assert_eq!(t.poll(now, Link::Up(1)), Some(Request::Attach(1)));
            t.started(now, Err("打不开".into()));
        }
        now += Duration::from_secs(6);
        assert_eq!(t.poll(now, Link::Up(1)), None);
        assert_eq!(t.phase(), &Phase::Disconnected(Lost::GaveUp(MAX_ATTEMPTS)));
        // 重新接入
        t.restart(false);
        assert_eq!(t.poll(now, Link::Up(1)), Some(Request::Attach(1)));
        // 远程会话结束：断开，带上原因
        let mut t = Tab::attach(1);
        t.poll(t0, Link::Up(1));
        t.on_event(t0, Event::Data);
        t.poll(t0, Link::Gone(Some(Reason::PeerQuit)));
        assert_eq!(
            t.phase(),
            &Phase::Disconnected(Lost::RemoteEnded(Some(Reason::PeerQuit)))
        );
        // 断开之后连接状态怎么变都不动
        assert_eq!(t.poll(t0, Link::Up(1)), None);
        assert_eq!(t.poll(t0, Link::Gone(None)), None);
        let mut t = Tab::attach(1);
        t.on_event(t0, Event::Data);
        t.on_event(t0, Event::Closed("断".into()));
        t.poll(t0, Link::Gone(None));
        assert_eq!(t.phase(), &Phase::Disconnected(Lost::RemoteEnded(None)));
        // 对方不支持终端
        let mut t = Tab::open();
        t.poll(t0, Link::Unsupported);
        assert_eq!(t.phase(), &Phase::Disconnected(Lost::Unsupported));
        assert_eq!(t.poll(t0, Link::Unsupported), None);
    }

    #[test]
    fn forced_tabs_send_nothing() {
        let mut t = Tab::forced(Phase::Exited(1), Some(4));
        assert_eq!(t.phase(), &Phase::Exited(1));
        assert_eq!(t.id(), Some(4));
        assert_eq!(t.poll(Instant::now(), Link::Up(1)), None);
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff(0), Duration::from_millis(300));
        assert_eq!(backoff(1), Duration::from_millis(300));
        assert_eq!(backoff(2), Duration::from_secs(1));
        assert_eq!(backoff(3), Duration::from_secs(2));
        assert_eq!(backoff(4), Duration::from_secs(4));
        assert_eq!(backoff(9), Duration::from_secs(5));
    }
}
