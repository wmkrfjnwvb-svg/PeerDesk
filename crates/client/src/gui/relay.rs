//! 中继：“打不通时”的设置接到网络层、打不通时的弹框、远程工具条和主窗口左下角说什么
//! （规则见 `docs/design/peerdesk/pages/relay.md`）。这里只有逻辑和文字，画在 `viewer.rs`、`app.rs`。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use peerdesk_core::signal::PunchPlan;
use peerdesk_net::meter::Counts;
use peerdesk_net::reason::Reason;
use peerdesk_net::rendezvous::{
    AskRelay, Path as Route, PathPolicy, RelayAnswer, RelayConsent, RelayQuestion, OFFICIAL_SERVER,
};
use tokio::sync::oneshot;

use super::files::size_text;
use super::form::Target;
use super::i18n::Strings;
use super::reasons::reason_text;
use super::settings::RelayPolicy;
use super::state::Status;

/// 按“打不通时”的设置决定这次怎么连：
/// - 每次询问：打不通时通过 `ask` 问用户；
/// - 自动用中继：打不通时直接用；
/// - 不用中继：只走直连，不碰中继（不管原来的路径策略是什么）。
///
/// 直接连地址的会话不经过服务器，没有中继，原样返回。
#[must_use]
pub fn plan(setting: RelayPolicy, target: Target, ask: AskRelay) -> (Target, RelayConsent) {
    match (setting, target) {
        (
            RelayPolicy::Never,
            Target::Device {
                server,
                device,
                account,
                policy: _,
            },
        ) => (
            Target::Device {
                server,
                device,
                policy: PathPolicy::DirectOnly,
                account,
            },
            RelayConsent::Allow,
        ),
        (RelayPolicy::Ask, target @ Target::Device { .. }) => (target, RelayConsent::Ask(ask)),
        (RelayPolicy::Auto | RelayPolicy::Ask | RelayPolicy::Never, target) => {
            (target, RelayConsent::Allow)
        }
    }
}

/// 连的是哪种服务器：官方的（显示预览版额度）、自建的（中继是用户自己的，不提计费），
/// 或者直接连地址（没有服务器，也没有中继）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerKind {
    /// 官方服务器。
    Official,
    /// 自建服务器。
    SelfHosted,
    /// 直接连地址，不经过服务器。
    None,
}

impl ServerKind {
    /// 这次连接用的服务器。
    #[must_use]
    pub fn of(target: &Target) -> Self {
        match target {
            Target::Device { server, .. } if *server == OFFICIAL_SERVER => Self::Official,
            Target::Device { .. } => Self::SelfHosted,
            Target::Addr { .. } => Self::None,
        }
    }

    /// 有没有别的路径可换（经过服务器才有中继）。
    #[must_use]
    pub const fn can_switch(self) -> bool {
        match self {
            Self::Official | Self::SelfHosted => true,
            Self::None => false,
        }
    }

    /// 额度行：官方服务器是“预览版中继不计费”；自建服务器、直接连地址不提计费。
    #[must_use]
    pub const fn quota(self, s: &Strings) -> Option<&'static str> {
        match self {
            Self::Official => Some(s.relay_quota_preview),
            Self::SelfHosted | Self::None => None,
        }
    }
}

/// 主窗口左下角（语言、外观那一行上面）：官方服务器是“预览版 · 中继不计费”，自建服务器写“自建服务器”。
#[must_use]
pub const fn sidebar_line(custom_server: bool, s: &Strings) -> &'static str {
    if custom_server {
        s.relay_own_server
    } else {
        s.relay_preview_short
    }
}

/// 打不通时等用户回答的问题。会话线程通过 [`AskSlot::asker`] 放进来，界面每帧看 [`AskSlot::pending`]。
#[derive(Debug, Default)]
pub struct AskSlot {
    waiting: Mutex<Option<Waiting>>,
    /// 上一个问题没人回答，网络层不等了（60 秒到了）。
    expired: AtomicBool,
}

#[derive(Debug)]
struct Waiting {
    question: RelayQuestion,
    since: Instant,
    reply: oneshot::Sender<RelayAnswer>,
}

/// 正在问的问题，和还剩多久按取消处理。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    /// 问题。
    pub question: RelayQuestion,
    /// 还剩多久（到 0 时网络层按取消处理）。
    pub left: Duration,
}

impl AskSlot {
    /// 给网络层的回调：把问题放进来，调 `wake` 让界面重画（弹框），返回等回答的通道。
    #[must_use]
    pub fn asker(self: &Arc<Self>, wake: Arc<dyn Fn() + Send + Sync>) -> AskRelay {
        let slot = Arc::clone(self);
        AskRelay(Arc::new(move |question| {
            let (reply, answer) = oneshot::channel();
            slot.put(question, reply, Instant::now());
            wake();
            answer
        }))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Waiting>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn put(&self, question: RelayQuestion, reply: oneshot::Sender<RelayAnswer>, now: Instant) {
        self.expired.store(false, Ordering::Relaxed);
        *self.lock() = Some(Waiting {
            question,
            since: now,
            reply,
        });
    }

    /// 网络层已经不等了（60 秒到了，或者会话结束）：清掉问题，记下没人回答（[`Self::expired`]）。
    fn sweep(&self) -> std::sync::MutexGuard<'_, Option<Waiting>> {
        let mut waiting = self.lock();
        if waiting.as_ref().is_some_and(|w| w.reply.is_closed()) {
            *waiting = None;
            self.expired.store(true, Ordering::Relaxed);
        }
        waiting
    }

    /// 现在要问的问题和还剩多久；网络层已经不等了时为 `None`。
    #[must_use]
    pub fn pending(&self, now: Instant) -> Option<Asked> {
        self.sweep().as_ref().map(|w| Asked {
            question: w.question.clone(),
            left: peerdesk_net::rendezvous::RELAY_ASK_WAIT
                .saturating_sub(now.saturating_duration_since(w.since)),
        })
    }

    /// 用户点了按钮（或者按 Esc）。没有在问的问题时返回 `false`。
    pub fn answer(&self, answer: RelayAnswer) -> bool {
        self.lock()
            .take()
            .is_some_and(|w| w.reply.send(answer).is_ok())
    }

    /// 上一个问题没人回答、按取消处理了（结束页据此说明原因）。
    #[must_use]
    pub fn expired(&self) -> bool {
        drop(self.sweep());
        self.expired.load(Ordering::Relaxed)
    }
}

/// 弹框里的文字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    /// 标题：无法直连「设备名」。
    pub title: String,
    /// 原因（按两端的网络说）。
    pub reason: &'static str,
    /// 直连失败的原文（悬停原因时显示）。
    pub details: String,
    /// 改用中继会怎样：经服务器转发、延迟约多少、用不用额度。
    pub relay: String,
    /// 额度行（自建服务器没有）。
    pub quota: Option<&'static str>,
    /// 还剩多久按取消处理。
    pub countdown: String,
}

/// 往返（微秒）换成整毫秒，四舍五入。
const fn ms(us: u64) -> u64 {
    us.saturating_add(500) / 1000
}

/// 打不通时弹框的文字。`device` 是设备名，`kind` 是连的哪种服务器。
#[must_use]
pub fn dialog(asked: &Asked, device: &str, kind: ServerKind, s: &Strings) -> Dialog {
    let q = &asked.question;
    let reason = match q.plan {
        PunchPlan::Skip => s.relay_why_both_hard,
        PunchPlan::Sockets => s.relay_why_mine_hard,
        PunchPlan::Spray => s.relay_why_peer_hard,
        PunchPlan::Plain => s.relay_why_plain,
    };
    let own = kind == ServerKind::SelfHosted;
    let relay = match (q.relay_rtt_us, own) {
        (Some(us), false) => s.relay_line.replace("{ms}", &ms(us).to_string()),
        (Some(us), true) => s.relay_line_own.replace("{ms}", &ms(us).to_string()),
        (None, false) => s.relay_line_no_rtt.to_owned(),
        (None, true) => s.relay_line_own_no_rtt.to_owned(),
    };
    // 不到 1 秒时显示 1，到 0 时网络层已经按取消处理
    let left = asked.left.as_secs() + u64::from(asked.left.subsec_nanos() > 0);
    Dialog {
        title: s.relay_dialog_title.replace("{name}", device),
        reason,
        details: q.direct_error.clone(),
        relay,
        quota: kind.quota(s),
        countdown: s.relay_countdown.replace("{n}", &left.to_string()),
    }
}

/// 弹框没人点、按取消处理之后，结束页上的说明。
#[must_use]
pub fn timed_out(s: &Strings) -> String {
    s.relay_timed_out.replace(
        "{n}",
        &peerdesk_net::rendezvous::RELAY_ASK_WAIT
            .as_secs()
            .to_string(),
    )
}

/// 弹框没人点、60 秒到了按取消处理：结束的原因前面加一句说明。用户自己点了取消、
/// 别的原因结束时不加。
pub fn explain_timeout(status: &mut Status, expired: bool, s: &Strings) {
    let declined = status
        .failure
        .as_ref()
        .is_some_and(|f| f.reason == Reason::RelayDeclined);
    if expired && declined {
        status.text = format!("{}{}{}", timed_out(s), gap(s), status.text);
    }
}

/// 连接徽标：直连 · 58 ms / 中继 · 22 ms（还没量到往返时只写路径）。
#[must_use]
pub fn badge(route: Route, rtt: Option<Duration>, s: &Strings) -> String {
    let name = match route {
        Route::Direct => s.badge_direct,
        Route::Relay => s.badge_relay,
    };
    match rtt {
        Some(rtt) => format!(
            "{name} · {} ms",
            ms(u64::try_from(rtt.as_micros()).unwrap_or(u64::MAX))
        ),
        None => name.to_owned(),
    }
}

/// 正在走中继时：本次中继 120 MB（整次访问经过中继的流量）。
#[must_use]
pub fn relay_used(counts: &Counts, s: &Strings) -> Option<String> {
    (counts.route == Some(Route::Relay)).then(|| {
        s.relay_used
            .replace("{size}", &size_text(counts.relay_bytes))
    })
}

/// 工具条上的建议。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Suggestion {
    /// 中继比直连快 15 ms 以上（连接时实测）：可以改用中继。
    UseRelay {
        /// 直连往返（毫秒）。
        direct_ms: u64,
        /// 中继往返（毫秒）。
        relay_ms: u64,
    },
    /// 正在走中继，直连也通：可以改回直连。
    BackToDirect {
        /// 直连往返（毫秒）。
        direct_ms: u64,
    },
}

impl Suggestion {
    /// 按当前路径和连接时测得的往返给建议；直接连地址的会话（没有别的路径）、正在换路径时不给。
    #[must_use]
    pub fn of(counts: &Counts, kind: ServerKind, moving: bool) -> Option<Self> {
        if !kind.can_switch() || moving {
            return None;
        }
        let rtts = counts.rtts;
        match counts.route? {
            Route::Direct => rtts
                .direct_us
                .zip(rtts.relay_us)
                .filter(|_| rtts.relay_faster())
                .map(|(direct, relay)| Self::UseRelay {
                    direct_ms: ms(direct),
                    relay_ms: ms(relay),
                }),
            Route::Relay => rtts.direct_us.map(|direct| Self::BackToDirect {
                direct_ms: ms(direct),
            }),
        }
    }

    /// 要换到的路径。
    #[must_use]
    pub const fn to(self) -> Route {
        match self {
            Self::UseRelay { .. } => Route::Relay,
            Self::BackToDirect { .. } => Route::Direct,
        }
    }

    /// 工具条上的短标签。
    #[must_use]
    pub const fn chip(self, s: &Strings) -> &'static str {
        match self {
            Self::UseRelay { .. } => s.suggest_relay_chip,
            Self::BackToDirect { .. } => s.suggest_direct_chip,
        }
    }

    /// 建议弹层的第一句（带实测的往返）。
    #[must_use]
    pub fn headline(self, s: &Strings) -> String {
        match self {
            Self::UseRelay {
                direct_ms,
                relay_ms,
            } => s
                .suggest_relay_text
                .replace("{direct}", &direct_ms.to_string())
                .replace("{relay}", &relay_ms.to_string()),
            Self::BackToDirect { direct_ms } => s
                .suggest_direct_text
                .replace("{direct}", &direct_ms.to_string()),
        }
    }
}

/// 换到 `to` 的按钮文字。
#[must_use]
pub const fn switch_label(to: Route, s: &Strings) -> &'static str {
    match to {
        Route::Relay => s.switch_to_relay,
        Route::Direct => s.switch_to_direct,
    }
}

/// 换路径按钮旁的说明：改用官方服务器的中继要用额度；其余只说画面会停一下。
#[must_use]
pub const fn switch_note(to: Route, kind: ServerKind, s: &Strings) -> &'static str {
    match (to, kind) {
        (Route::Relay, ServerKind::Official) => s.switch_note_quota,
        (Route::Relay, ServerKind::SelfHosted | ServerKind::None)
        | (Route::Direct, ServerKind::Official | ServerKind::SelfHosted | ServerKind::None) => {
            s.switch_note
        }
    }
}

/// 换路径的要求发出去之后最多等多久：拨号自己有时限，到这时还没有结论（例如要求在会话重连时被换掉了），
/// 工具条不再显示“正在切换”，可以再点。
pub const MOVE_LIMIT: Duration = Duration::from_secs(45);

/// 换不成的提示显示多久。
pub const FAILED_SHOWN: Duration = Duration::from_secs(10);

/// 工具条上换路径的进度：发出要求 → 新路径连上（成功）/ 网络层说换不成（失败）/ 超过 [`MOVE_LIMIT`]（不再等）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mover {
    /// 正在换到哪条路径、什么时候发出的要求。
    moving: Option<(Route, Instant)>,
    /// 上一次换不成：要换到哪、原因的分类、原文、什么时候。
    failed: Option<(Route, Reason, String, Instant)>,
}

impl Mover {
    /// 发出换到 `to` 的要求。
    pub fn start(&mut self, to: Route, now: Instant) {
        self.moving = Some((to, now));
        self.failed = None;
    }

    /// 正在换到的路径（超过时限不算）。
    #[must_use]
    pub fn moving(&self, now: Instant) -> Option<Route> {
        self.moving
            .filter(|(_, since)| now.saturating_duration_since(*since) < MOVE_LIMIT)
            .map(|(to, _)| to)
    }

    /// 新会话连上了，走的是 `route`：换到这条路径的要求完成了。
    pub fn connected(&mut self, route: Route) {
        if self.moving.is_some_and(|(to, _)| to == route) {
            self.moving = None;
        }
    }

    /// 网络层说换不成：留在原来的路径上，提示原因。
    pub fn failed(&mut self, to: Route, reason: Reason, why: String, now: Instant) {
        self.moving = None;
        self.failed = Some((to, reason, why, now));
    }

    /// 换不成的提示（显示 [`FAILED_SHOWN`]）：一句结论加原因，以及原文（悬停时看）。
    #[must_use]
    pub fn failure(&self, now: Instant, s: &Strings) -> Option<(String, String)> {
        let (to, reason, why, at) = self.failed.as_ref()?;
        if now.saturating_duration_since(*at) >= FAILED_SHOWN {
            return None;
        }
        let head = match to {
            Route::Direct => s.switch_failed_direct,
            Route::Relay => s.switch_failed_relay,
        };
        let cause = reason_text(*reason, s.lang).cause;
        Some((format!("{head}{}{cause}", gap(s)), why.clone()))
    }

    /// “正在改用中继…”（没在换时为 `None`）。
    #[must_use]
    pub fn progress(&self, now: Instant, s: &Strings) -> Option<&'static str> {
        self.moving(now).map(|to| match to {
            Route::Relay => s.switching_relay,
            Route::Direct => s.switching_direct,
        })
    }
}

/// 徽标弹层、建议里能换到哪条路径。直接连地址的会话没有服务器可问，不能换；设置是“不用中继”时
/// 不碰中继，所以不给“改用中继”（已经在中继上的，改回直连照常给）。
#[must_use]
pub const fn switch_to(route: Route, kind: ServerKind, setting: RelayPolicy) -> Option<Route> {
    if !kind.can_switch() {
        return None;
    }
    match (route, setting) {
        (Route::Direct, RelayPolicy::Never) => None,
        (Route::Direct, RelayPolicy::Ask | RelayPolicy::Auto) => Some(Route::Relay),
        (Route::Relay, _) => Some(Route::Direct),
    }
}

/// 两句话之间：中文直接接上，英文空一格。
const fn gap(s: &Strings) -> &'static str {
    match s.lang {
        super::i18n::Lang::Zh => "",
        super::i18n::Lang::En => " ",
    }
}

/// 工具条上徽标后面可以放的几项，按重要程度排在前面的先放。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extra {
    /// 建议（改用中继、改回直连）或者换路径的进度。
    Suggest,
    /// 本次中继多少流量。
    Used,
    /// 额度（预览版 · 中继不计费）。
    Quota,
}

/// 工具条上一项占多宽：完整的样子，和放不下时的紧凑样子（只留图标，文字在它自己的悬停提示里）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Width {
    /// 完整显示（图标加文字）的宽度。
    pub full: f32,
    /// 只留图标时的宽度；没有紧凑样子的项是 `None`。
    pub compact: Option<f32>,
}

/// 一项在工具条上怎么显示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    /// 完整显示。
    Full,
    /// 只留图标。
    Compact,
}

/// 工具条最宽 760，放不下的项不截断：按重要程度依次放，每项占自己的宽度加 `gap`；完整的放不下先试紧凑的，
/// 还放不下就挪进徽标的悬停提示（后面更窄的还能放）。返回放得下的（和怎么显示）、放不下的。
#[must_use]
pub fn fit(room: f32, items: &[(Extra, Width)], gap: f32) -> (Vec<(Extra, Shown)>, Vec<Extra>) {
    let mut left = room;
    let mut shown = Vec::new();
    let mut hidden = Vec::new();
    for &(extra, width) in items {
        let full = width.full + gap;
        let compact = width.compact.map(|w| w + gap);
        if full <= left {
            left -= full;
            shown.push((extra, Shown::Full));
        } else if let Some(need) = compact.filter(|&need| need <= left) {
            left -= need;
            shown.push((extra, Shown::Compact));
        } else {
            hidden.push(extra);
        }
    }
    (shown, hidden)
}

#[cfg(test)]
mod tests;
