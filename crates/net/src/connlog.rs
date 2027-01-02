//! 连接状态日志：每次拨号、认证、重连、登记、采集各写一行 `conn v=1 ev=… key=value`，
//! 只看两端上传的日志就能说清“谁断了谁、票据还剩多久、对方为什么拒绝、界面显示了什么”。
//!
//! 实机测试一轮很贵，而断线、重新登记多半发生在会话窗口以外：这些行有固定的开头 [`MARK`]，
//! 上传日志时窗口以前的也带上最近一段（见客户端的 `sessionlog`）。
//!
//! 不写密码、票据和它们的摘要。同账号票据只写轮次和 4 位短编号（票据是 256 位随机数，16 位反推不出来），
//! 用来对照两端手里是不是同一张；用户设的密码连短编号也不写。连接用会话号前 8 位对照，
//! 它由 TLS 密钥导出，两端相同就说明通道绑定一致。

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Mutex, MutexGuard, Once, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::reason::Reason;
use crate::{Link, NetError};

/// 每一行的开头。
pub const MARK: &str = "conn v=1 ev=";
/// 每分钟一行的本机状态。
pub const STATUS: &str = "conn v=1 ev=status ";
/// 隔多久写一行本机状态。
const STATUS_EVERY: Duration = Duration::from_secs(60);
/// 一段原文最多写多少个字。
const MAX_TEXT: usize = 160;
/// 时钟差变化超过这么多才再写一行。
const SKEW_STEP_MS: i64 = 2_000;

/// 上传日志时，窗口以前的连接状态行最多带多少行；每分钟一行的状态另算。
const EARLIER: usize = 400;
const EARLIER_STATUS: usize = 60;

/// 会话窗口以前（`is_before`）最近的连接状态行，给日志上传用。断线、重新登记、采集恢复多半发生在
/// 两次会话之间，只取窗口就全丢了。
#[must_use]
pub fn earlier_lines(text: &str, is_before: impl Fn(&str) -> bool) -> String {
    let (mut events, mut status) = (EARLIER, EARLIER_STATUS);
    let mut kept: Vec<&str> = text
        .split_inclusive('\n')
        .rev()
        .filter(|line| line.contains(MARK) && is_before(line))
        .filter(|line| {
            let left = if line.contains(STATUS) {
                &mut status
            } else {
                &mut events
            };
            let keep = *left > 0;
            *left = left.saturating_sub(1);
            keep
        })
        .collect();
    kept.reverse();
    kept.concat()
}

/// 写一行连接状态日志：`conn!("dial", "ok=1 path={}", …)`。
#[macro_export]
macro_rules! conn {
    ($ev:literal, $($arg:tt)+) => {
        $crate::note!(info, "conn v=1 ev={} {}", $ev, format_args!($($arg)+))
    };
}

/// 一段原文写成一个值：加引号，去掉换行和引号，太长就截断。
#[must_use]
pub fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for (i, c) in text.chars().enumerate() {
        if i == MAX_TEXT {
            out.push('…');
            break;
        }
        out.push(match c {
            '"' => '\'',
            c if c.is_control() => ' ',
            c => c,
        });
    }
    out.push('"');
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 一条连接的编号：会话号前 8 位，两端相同。
#[must_use]
pub fn link_id(link: &Link) -> String {
    link.session_id().map_or_else(
        |_| "none".to_owned(),
        |id| hex(&id).chars().take(8).collect(),
    )
}

/// 被控端一条连接的结束行（控制端那边是 `side=controller`，用 `link` 对照）。
pub fn host_end(link: &str, took: Duration, result: Result<&str, &NetError>) {
    let (ok, reason, why) = match result {
        Ok(end) => (1, Reason::of_text(end), end.to_owned()),
        Err(e) => (0, Reason::of_error(e), e.to_string()),
    };
    crate::conn!(
        "end",
        "side=host link={link} ok={ok} reason={} total_ms={} why={}",
        reason.code(),
        ms(took),
        quote(&why)
    );
}

/// 地址族，不写地址。
#[must_use]
pub fn family(addr: &SocketAddr) -> &'static str {
    if addr.ip().to_canonical().is_ipv4() {
        "ipv4"
    } else {
        "ipv6"
    }
}

/// 设备码只写最后 3 位。
#[must_use]
pub fn code_tail(code: u32) -> String {
    format!("***{:03}", code % 1000)
}

pub(crate) fn ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// 同账号票据的轮次（`p0` / `p1`）和短编号；不是票据（用户设的密码）为 `None`，什么都不写。
#[must_use]
pub fn ticket_tag(secret: &str) -> Option<String> {
    let slot = u8::from(peerdesk_core::auth::peer_slot(secret)?);
    let sum = ring::digest::digest(
        &ring::digest::SHA256,
        format!("peerdesk log ticket id:{secret}").as_bytes(),
    );
    let short: String = hex(sum.as_ref()).chars().take(4).collect();
    Some(format!("p{slot}:{short}"))
}

/// 服务器每 120 秒换一轮票据，提前 10 秒换；被控端再多认 5 秒。
const SLOT_S: i64 = 120;
const SLOT_EARLY_S: i64 = 10;
const SLOT_GRACE_S: i64 = 5;

/// 这张票据估计还能用多久（毫秒，负数是已经过期）：由轮次的奇偶和拿到它的时间推算，
/// `skew` 是本机时钟比服务器快多少，没量到时当作 0。
fn ticket_left_ms(odd: bool, got_ms: i64, now_ms: i64, skew_ms: i64) -> i64 {
    let (got, now) = (got_ms - skew_ms, now_ms - skew_ms);
    let guess = (got / 1000 + SLOT_EARLY_S).div_euclid(SLOT_S);
    // 时钟有误差时奇偶可能对不上：取更近的那一轮
    let slot = if guess.rem_euclid(2) == i64::from(odd) {
        guess
    } else if (got / 1000 + SLOT_EARLY_S).rem_euclid(SLOT_S) < SLOT_S / 2 {
        guess - 1
    } else {
        guess + 1
    };
    ((slot + 1) * SLOT_S - SLOT_EARLY_S + SLOT_GRACE_S) * 1000 - now
}

/// 控制端用的凭证：种类，票据另有轮次、短编号、拿到多久、估计还剩多久。
#[must_use]
pub(crate) fn credential(auth: &peerdesk_core::auth::Auth, age: Duration) -> String {
    use peerdesk_core::auth::Auth;
    let secret = match auth {
        Auth::Open => return "cred=none".to_owned(),
        Auth::Password(secret) => secret,
        Auth::Either { .. } => return "cred=either".to_owned(),
    };
    let (Some(tag), Some(odd)) = (ticket_tag(secret), peerdesk_core::auth::peer_slot(secret))
    else {
        return "cred=password".to_owned();
    };
    let now = now_ms();
    let age_ms = i64::try_from(age.as_millis()).unwrap_or(i64::MAX);
    format!(
        "cred=ticket issuer=account ticket={tag} age_ms={age_ms} left_ms_est={} skew_ms={}",
        ticket_left_ms(odd, now.saturating_sub(age_ms), now, skew().unwrap_or(0)),
        skew_text()
    )
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// 一台服务器上的登记。
struct Seat {
    link: Weak<Link>,
    up: bool,
    /// 现在这个状态从什么时候开始。
    since: Instant,
    why: String,
    /// 连续失败了几次。
    failures: u32,
    ever: bool,
}

#[derive(Default)]
struct State {
    seats: BTreeMap<String, Seat>,
    /// 被控端开着没有；关着时是原因。没开过为空。
    hosting: Option<Result<(), String>>,
    capture: Option<Result<(), String>>,
    /// 本机时钟比服务器快多少毫秒。
    skew_ms: Option<i64>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut state: MutexGuard<'_, Option<State>> =
        STATE.lock().unwrap_or_else(PoisonError::into_inner);
    f(state.get_or_insert_with(State::default))
}

/// 登记上了。
pub(crate) fn registered(
    server: &str,
    link: &std::sync::Arc<Link>,
    local_port: u16,
    code: u32,
    took: Duration,
) {
    let (again, down, tries) = with(|s| {
        let old = s.seats.insert(
            server.to_owned(),
            Seat {
                link: std::sync::Arc::downgrade(link),
                up: true,
                since: Instant::now(),
                why: String::new(),
                failures: 0,
                ever: true,
            },
        );
        old.map_or((false, 0, 0), |o| {
            (
                o.ever,
                if o.up { 0 } else { ms(o.since.elapsed()) },
                o.failures,
            )
        })
    });
    crate::conn!(
        "register",
        "ok=1 server={server} again={} down_ms={down} failed_tries={tries} took_ms={} family={} local_port={local_port} signal_rtt_ms={} code={} skew_ms={}",
        u8::from(again),
        ms(took),
        family(&link.remote_addr()),
        ms(link.rtt()),
        code_tail(code),
        skew_text()
    );
}

/// 没登记上。连着失败时第 1、2、4、8……次才写，断网一整晚也不会刷满日志。
pub(crate) fn register_failed(server: &str, why: &NetError, took: Duration) {
    let why = why.to_string();
    let n = with(|s| {
        let seat = s.seats.entry(server.to_owned()).or_insert_with(|| Seat {
            link: Weak::new(),
            up: false,
            since: Instant::now(),
            why: String::new(),
            failures: 0,
            ever: false,
        });
        seat.up = false;
        seat.failures = seat.failures.saturating_add(1);
        seat.why.clone_from(&why);
        seat.failures
    });
    if n.is_power_of_two() {
        crate::conn!(
            "register",
            "ok=0 server={server} failed_tries={n} took_ms={} why={}",
            ms(took),
            quote(&why)
        );
    }
}

/// 登记断了（`why`），或者本机主动放开。旧登记的收尾不能盖掉已经重新登记的新状态。
pub(crate) fn unregistered(server: &str, link: &std::sync::Arc<Link>, why: &str) {
    let held = with(|s| {
        let seat = s.seats.get_mut(server)?;
        if !seat.up || !std::ptr::eq(seat.link.as_ptr(), std::sync::Arc::as_ptr(link)) {
            return None;
        }
        let held = seat.since.elapsed();
        seat.up = false;
        seat.since = Instant::now();
        why.clone_into(&mut seat.why);
        Some(held)
    });
    if let Some(held) = held {
        crate::conn!(
            "unregister",
            "server={server} held_ms={} why={}",
            ms(held),
            quote(why)
        );
    }
}

/// 被控端开了（`Ok`）或者关着（原因）。变了才写一行。
pub fn set_hosting(now: Result<(), String>) {
    if with(|s| s.hosting.replace(now.clone()) != Some(now.clone())) {
        crate::conn!("hosting", "on={}", flag(&now));
    }
}

/// 被控端开着；丢弃时（不论哪条路结束）记成关了，之后的状态行要说明为什么连不进来。
#[must_use]
#[derive(Debug)]
pub struct Hosting(());

/// 被控端开了。
pub fn hosting() -> Hosting {
    set_hosting(Ok(()));
    Hosting(())
}

impl Drop for Hosting {
    fn drop(&mut self) {
        set_hosting(Err("本机关掉了允许被控制".to_owned()));
    }
}

/// 本机屏幕能不能采集。变了才写一行。
pub fn set_capture(now: Result<(), String>) {
    if with(|s| s.capture.replace(now.clone()) != Some(now.clone())) {
        crate::conn!("capture_state", "ok={}", flag(&now));
    }
}

fn flag(state: &Result<(), String>) -> String {
    match state {
        Ok(()) => "1".to_owned(),
        Err(why) => format!("0 why={}", quote(why)),
    }
}

fn skew() -> Option<i64> {
    with(|s| s.skew_ms)
}

pub(crate) fn skew_text() -> String {
    skew().map_or_else(|| "unknown".to_owned(), |v| v.to_string())
}

/// HTTP 的时间（`Tue, 15 Nov 1994 08:12:31 GMT`）→ Unix 毫秒。
fn http_date_ms(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = text.split_once(", ")?.1.split(' ');
    let day: u32 = parts.next()?.parse().ok()?;
    let name = parts.next()?;
    let month = MONTHS.iter().position(|m| *m == name)? + 1;
    let year: u32 = parts.next()?.parse().ok()?;
    let mut clock = parts.next()?.split(':').map(str::parse::<i64>);
    let (h, m, s) = (
        clock.next()?.ok()?,
        clock.next()?.ok()?,
        clock.next()?.ok()?,
    );
    let days = crate::logstore::days_of(&format!("{year:04}-{month:02}-{day:02}"))?;
    Some((i64::try_from(days).ok()? * 86_400 + h * 3600 + m * 60 + s) * 1000)
}

/// 账号服务器（和信令同一家）应答里的时间：量本机时钟差多少。信令协议里没有时间，只能从这里量；
/// 精度是一秒加半个往返。
pub fn server_date(date: Option<&str>, took: Duration) {
    let Some(server) = date.and_then(http_date_ms) else {
        return;
    };
    let half = i64::try_from(took.as_millis() / 2).unwrap_or(0);
    // 应答只精确到秒，取中间
    let skew = now_ms() - half - (server + 500);
    let changed = with(|s| {
        let changed = s
            .skew_ms
            .is_none_or(|old| old.abs_diff(skew) > SKEW_STEP_MS.unsigned_abs());
        if changed {
            s.skew_ms = Some(skew);
        }
        changed
    });
    if changed {
        crate::conn!(
            "clock",
            "skew_ms={skew} err_ms={} src=https_date",
            500 + half
        );
    }
}

/// 本机现在的状态：登记了没有、能不能采集、别人能不能连进来，以及为什么不能。
fn status_line() -> String {
    with(|s| {
        let up = s.seats.values().filter(|seat| seat.up).count();
        let down = s.seats.values().find(|seat| !seat.up);
        let rtt = s
            .seats
            .values()
            .filter(|seat| seat.up)
            .filter_map(|seat| seat.link.upgrade())
            .map(|link| ms(link.rtt()))
            .min();
        let registered = match (up, down, &s.hosting) {
            (0, Some(seat), _) => format!(
                "0 reg_why={} down_ms={}",
                quote(&seat.why),
                ms(seat.since.elapsed())
            ),
            (0, None, _) => "0 reg_why=\"没有登记过\"".to_owned(),
            (_, _, _) => "1".to_owned(),
        };
        let part = |state: &Option<Result<(), String>>, name: &str| match state {
            None => "unknown".to_owned(),
            Some(Ok(())) => "1".to_owned(),
            Some(Err(why)) => format!("0 {name}={}", quote(why)),
        };
        let on = matches!(s.hosting, Some(Ok(())));
        let capture = !matches!(s.capture, Some(Err(_)));
        format!(
            "registered={registered} servers_up={up}/{} hosting={} capture={} reachable={} signal_rtt_ms={} skew_ms={}",
            s.seats.len(),
            part(&s.hosting, "host_why"),
            part(&s.capture, "capture_why"),
            u8::from(up > 0 && on && capture),
            rtt.map_or_else(|| "none".to_owned(), |v| v.to_string()),
            s.skew_ms.map_or_else(|| "unknown".to_owned(), |v| v.to_string()),
        )
    })
}

/// 从现在起每分钟写一行本机状态，直到程序退出。重复调用不起作用。
pub fn start_status() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("peerdesk-status".into())
            .spawn(|| {
                // 第一行早一点：启动后很快就退出的也有一行
                std::thread::sleep(STATUS_EVERY / 4);
                loop {
                    crate::conn!("status", "{}", status_line());
                    std::thread::sleep(STATUS_EVERY);
                }
            });
    });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use peerdesk_core::auth::Auth;

    #[test]
    fn secrets_never_reach_a_line() {
        let ticket = format!("p1.{}", "c".repeat(64));
        let line = credential(&Auth::Password(ticket.clone()), Duration::from_secs(9));
        assert!(
            line.starts_with("cred=ticket issuer=account ticket=p1:"),
            "{line}"
        );
        assert!(line.contains("age_ms=9000"), "{line}");
        assert!(!line.contains("cccc"), "{line}");
        assert_eq!(ticket_tag(&ticket).unwrap().len(), "p1:0000".len());
        assert_ne!(
            ticket_tag(&ticket),
            ticket_tag(&format!("p1.{}", "d".repeat(64)))
        );
        // 用户设的密码只写种类
        let line = credential(&Auth::Password("hunter2-hunter2".into()), Duration::ZERO);
        assert_eq!(line, "cred=password");
        assert_eq!(ticket_tag("hunter2-hunter2"), None);
        assert_eq!(code_tail(123_456_789), "***789");
    }

    /// 服务器按 `(现在 + 10) / 120` 分轮：同一张票据拿到得晚，剩得就少；时钟偏了要扣掉。
    #[test]
    fn remaining_life_follows_the_server_slots() {
        let at = |s: i64| s * 1000;
        // 第 2 轮（偶）：第 230–350 秒签发，被控端认到第 355 秒
        assert_eq!(ticket_left_ms(false, at(240), at(240), 0), at(115));
        assert_eq!(ticket_left_ms(false, at(240), at(360), 0), at(-5));
        // 本机快 1000 秒
        assert_eq!(ticket_left_ms(false, at(1240), at(1240), at(1000)), at(115));
        // 差一两秒、奇偶对不上：按更近的一轮
        assert_eq!(ticket_left_ms(true, at(231), at(231), 0), at(4));
        assert_eq!(ticket_left_ms(true, at(349), at(349), 0), at(126));
    }

    #[test]
    fn earlier_lines_are_the_latest_ones_and_bounded() {
        let mut text = String::new();
        for m in 0..600 {
            text +=
                &format!("{m:03} {STATUS}registered=1\n{m:03} 无关\n{m:03} {MARK}register ok=1\n");
        }
        let kept = earlier_lines(&text, |line| line < "590");
        assert_eq!(kept.matches(STATUS).count(), EARLIER_STATUS);
        assert_eq!(kept.matches("ev=register").count(), EARLIER);
        assert!(!kept.contains("无关") && !kept.contains("590 "));
        // 顺序不变
        assert!(
            kept.starts_with("190 ") && kept.trim_end().ends_with("589 conn v=1 ev=register ok=1")
        );
    }

    #[test]
    fn http_dates_and_quotes() {
        assert_eq!(
            http_date_ms("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777_000)
        );
        assert_eq!(http_date_ms("garbage"), None);
        assert_eq!(quote("a\"b\nc"), "\"a'b c\"");
        assert!(quote(&"长".repeat(500)).chars().count() < 170);
    }

    /// 实机问题（2027-01-01）：老 Mac 显示“未连接”却能控制别人。一行里要看得出是没登记还是采集不了。
    #[test]
    fn the_status_line_says_why_others_cannot_connect() {
        register_failed(
            "connlog-test.invalid",
            &NetError::Timeout("握手"),
            Duration::ZERO,
        );
        set_hosting(Ok(()));
        set_capture(Err("ScreenCaptureKit：5 秒没有画面".into()));
        let line = status_line();
        assert!(
            line.contains("registered=") && line.contains("hosting="),
            "{line}"
        );
        assert!(
            line.contains("capture=0 capture_why=\"ScreenCaptureKit：5 秒没有画面\" reachable=0"),
            "{line}"
        );
        set_capture(Ok(()));
    }
}
