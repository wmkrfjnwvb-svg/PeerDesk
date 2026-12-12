//! 首页“最近连接”背后的逻辑：搜索、按在线状态筛选、每一行要说的话、清空和删除的撤销。
//! 只算不画，`app.rs` 拿结果去画（设计见 `docs/design/peerdesk/pages/home.md`）。
//!
//! 数据来自设备簿（[`super::book::Book::recent`]：连成功过的设备，按最近一次连接成功的时间排，
//! 同一台只有一条）。搜索和筛选只过滤，不改顺序。

use std::time::{Duration, Instant};

use super::book::{Device, Id};
use super::home::{ago, os_name};
use super::i18n::Strings;
use peerdesk_core::proto::PeerOs;

use super::presence::{Presence, Why};

/// 清空、删除之后多长时间内可以撤销。
pub const UNDO_WINDOW: Duration = Duration::from_secs(5);

/// 按在线状态筛选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    /// 全部。
    #[default]
    All,
    /// 确认在线的。
    Online,
    /// 不在线：离线的和状态未知的（不能确认在线就不算在线）。
    NotOnline,
}

impl Filter {
    /// 全部选项，按显示顺序。
    pub const ALL: [Self; 3] = [Self::All, Self::Online, Self::NotOnline];

    /// 分段按钮上的字。
    #[must_use]
    pub const fn label(self, s: &Strings) -> &'static str {
        match self {
            Self::All => s.recent_filter_all,
            Self::Online => s.recent_filter_online,
            Self::NotOnline => s.recent_filter_offline,
        }
    }

    /// 这个状态的设备能不能留下。
    #[must_use]
    pub const fn keeps(self, status: &Presence) -> bool {
        match self {
            Self::All => true,
            Self::Online => matches!(status, Presence::Online),
            Self::NotOnline => !matches!(status, Presence::Online),
        }
    }
}

/// 设备能不能被搜索词找到：名字（别名、电脑名）、设备码（忽略空格，“482913” 能找到 “482 913 076”）、
/// IP 或地址，不分大小写。搜索词是空的（或全是空格）时都能找到。
#[must_use]
pub fn matches_query(device: &Device, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    // 设备码和地址按“去掉空格”比：用户可能照着屏幕上三位一组的样子输
    let compact: String = query.split_whitespace().collect();
    let addr = device.addr.to_lowercase();
    let (code, _) = device.code();
    let code: String = code.split_whitespace().collect();
    [&device.alias, &device.name]
        .iter()
        .any(|name| name.to_lowercase().contains(&query))
        || addr.contains(&compact)
        || code.contains(&compact)
}

/// 搜索加筛选之后留下的行（顺序不变），每行带着这台设备现在的状态。
#[must_use]
pub fn filter_rows<'a>(
    recent: &[&'a Device],
    query: &str,
    filter: Filter,
    status: impl Fn(&Device) -> Presence,
) -> Vec<(&'a Device, Presence)> {
    recent
        .iter()
        .filter(|d| matches_query(d, query))
        .map(|d| (*d, status(d)))
        .filter(|(_, presence)| filter.keeps(presence))
        .collect()
}

/// 列表区域现在显示什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    /// 一条记录都没有：空状态，不显示搜索和筛选。
    Empty,
    /// 有记录，但搜索和筛选之后一条也不剩。
    NoMatch,
    /// 显示列表。
    List,
}

/// 按总数（筛选前）和显示数（筛选后）决定显示什么。
#[must_use]
pub const fn content(total: usize, shown: usize) -> Content {
    if total == 0 {
        Content::Empty
    } else if shown == 0 {
        Content::NoMatch
    } else {
        Content::List
    }
}

/// 标题行上的数量：“12 台”；筛选之后“3 / 12 台”。
#[must_use]
pub fn count_text(total: usize, shown: usize, s: &Strings) -> String {
    if shown == total {
        s.recent_count.replace("{n}", &total.to_string())
    } else {
        s.recent_count_of
            .replace("{shown}", &shown.to_string())
            .replace("{total}", &total.to_string())
    }
}

/// 状态点的样子。每一种旁边都有字，不单靠颜色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dot {
    /// 在线：绿色实心。
    Online,
    /// 离线：灰色空心。
    Offline,
    /// 状态未知：灰色圈里带问号。
    Unknown,
    /// 检查中（在线状态还没回来）：灰色实心。
    Checking,
}

/// 一行的主按钮。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Primary {
    /// 远程控制。
    Connect,
    /// 离线：查看原因。
    ViewReason,
}

/// 一行要显示的内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// 设备。
    pub id: Id,
    /// 对方的系统（行首的图标用）。
    pub os: PeerOs,
    /// 名称：别名、电脑名，都没有时是设备码或地址。
    pub title: String,
    /// 宽表的设备标识，在线状态另起一列。
    pub identity: String,
    /// 第二行：“设备码 482 913 076 · macOS · 在线”。
    pub second: String,
    /// 首页卡片里的设备码或地址，标题已经用它时留空。
    pub address: String,
    /// 简短的在线状态，详情另放在提示中。
    pub status: &'static str,
    /// 状态的完整说明（鼠标停在第二行上时显示；状态未知时带原因）。
    pub status_detail: String,
    /// 状态点。
    pub dot: Dot,
    /// 右侧的“上次连接”：多久以前。
    pub last: String,
    /// 鼠标停在“上次连接”上时的说明。
    pub last_tip: String,
    /// 主按钮。
    pub primary: Primary,
    /// 终端、文件能不能点（离线时不能）。
    pub side_enabled: bool,
}

/// 状态点的样子。
#[must_use]
pub const fn dot_of(status: &Presence) -> Dot {
    match status {
        Presence::Online => Dot::Online,
        Presence::Offline { .. } => Dot::Offline,
        Presence::Unknown(Why::Starting) => Dot::Checking,
        Presence::Unknown(_) => Dot::Unknown,
    }
}

/// 状态的一个词（第二行里用）。
#[must_use]
fn status_word(status: &Presence, s: &Strings) -> &'static str {
    match status {
        Presence::Online => s.presence_online,
        Presence::Offline { .. } => s.presence_offline,
        Presence::Unknown(Why::Starting) => s.presence_checking,
        Presence::Unknown(_) => s.presence_unknown,
    }
}

/// 一台设备在“最近连接”里的一行。离线的设备主按钮是“查看原因”，终端、文件不能点；
/// 在线、状态未知（可以试着连）、检查中都是“远程控制”。
#[must_use]
pub fn row(device: &Device, status: &Presence, now: u64, s: &Strings) -> Row {
    let (code, is_code) = device.code();
    let kind = if is_code { s.kind_code } else { s.kind_ip };
    // 没有名字时标题就是设备码或地址，第二行不再重复一遍
    let titled_by_name = !device.alias.is_empty() || !device.name.is_empty();
    let label = if titled_by_name { code.as_str() } else { kind };
    let identity = match os_name(device.os) {
        "" => label.to_owned(),
        os => format!("{label} · {os}"),
    };
    let word = status_word(status, s);
    let second = if titled_by_name {
        format!("{kind} {identity} · {word}")
    } else {
        format!("{identity} · {word}")
    };
    let offline = matches!(status, Presence::Offline { .. });
    let last = ago(now, device.last_used, s);
    Row {
        id: device.id,
        os: device.os,
        title: device.title(),
        second,
        identity,
        address: if titled_by_name { code } else { String::new() },
        status: word,
        status_detail: status.text(now, s),
        dot: dot_of(status),
        last_tip: s.recent_last.replace("{ago}", &last),
        last,
        primary: if offline {
            Primary::ViewReason
        } else {
            Primary::Connect
        },
        side_enabled: !offline,
    }
}

/// 清空或删除之后的撤销：记着清空前的“上次连接”，在 [`UNDO_WINDOW`] 内可以放回去。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undo {
    saved: Vec<(Id, u64)>,
    since: Instant,
    /// 提示条上的话。
    pub message: String,
}

impl Undo {
    /// 记下一次清空或删除（`saved` 是之前的（设备，上次连接））。
    #[must_use]
    pub const fn new(saved: Vec<(Id, u64)>, message: String, now: Instant) -> Self {
        Self {
            saved,
            since: now,
            message,
        }
    }

    /// 还能撤销吗。
    #[must_use]
    pub fn live(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.since) < UNDO_WINDOW
    }

    /// 离撤销失效还有多久（给界面决定什么时候再画一次）。
    #[must_use]
    pub fn remaining(&self, now: Instant) -> Duration {
        UNDO_WINDOW.saturating_sub(now.saturating_duration_since(self.since))
    }

    /// 要放回去的（设备，上次连接）。
    #[must_use]
    pub fn saved(&self) -> &[(Id, u64)] {
        &self.saved
    }
}

#[cfg(test)]
mod tests {
    use super::super::i18n::{EN, ZH};
    use super::*;

    fn id(n: u64) -> Id {
        Id::parse(&format!("{n:x}")).unwrap()
    }

    fn device(addr: &str, name: &str, alias: &str, os: PeerOs, last_used: u64) -> Device {
        Device {
            id: id(last_used),
            addr: addr.to_owned(),
            pin: String::new(),
            os,
            name: name.to_owned(),
            alias: alias.to_owned(),
            favorite: false,
            group: None,
            last_used,
            modified: 0,
            fingerprint: String::new(),
            last_seen: 0,
        }
    }

    fn mini() -> Device {
        device("482913076", "Mac mini", "", PeerOs::Mac, 900)
    }

    #[test]
    fn search_matches_name_code_and_address_ignoring_case_and_spaces() {
        let d = mini();
        for query in [
            "",
            "   ",
            "mac",
            "MINI",
            "mac mini",
            "482913",
            "482 913",
            "913 076",
            " 482 913 076 ",
        ] {
            assert!(matches_query(&d, query), "{query:?}");
        }
        for query in ["windows", "482 914", "mini mac", "9999"] {
            assert!(!matches_query(&d, query), "{query:?}");
        }
        // 别名也能搜
        let named = device("1", "pc", "Office Box", PeerOs::Windows, 1);
        assert!(matches_query(&named, "office"));
        // IP 地址和端口
        let ip = device("192.168.1.40:4433", "", "", PeerOs::Unknown, 2);
        assert!(matches_query(&ip, "192.168.1"));
        assert!(matches_query(&ip, "1.40:44"));
        assert!(!matches_query(&ip, "10.0.0"));
    }

    #[test]
    fn filter_keeps_only_confirmed_online_for_online_and_the_rest_for_not_online() {
        let unknown = Presence::Unknown(Why::Direct);
        let checking = Presence::Unknown(Why::Starting);
        let offline = Presence::Offline { last_seen: 5 };
        for (filter, online, off, unk, chk) in [
            (Filter::All, true, true, true, true),
            (Filter::Online, true, false, false, false),
            (Filter::NotOnline, false, true, true, true),
        ] {
            assert_eq!(filter.keeps(&Presence::Online), online, "{filter:?}");
            assert_eq!(filter.keeps(&offline), off, "{filter:?}");
            assert_eq!(filter.keeps(&unknown), unk, "{filter:?}");
            assert_eq!(filter.keeps(&checking), chk, "{filter:?}");
        }
        assert_eq!(Filter::default(), Filter::All);
        assert_eq!(Filter::ALL.len(), 3);
        assert_eq!(Filter::NotOnline.label(&ZH), "不在线");
        assert_eq!(Filter::Online.label(&EN), "Online");
        assert_eq!(Filter::All.label(&ZH), "全部");
    }

    /// 搜索和筛选只过滤，不改顺序。
    #[test]
    fn rows_keep_their_order_when_filtered() {
        let a = device("111111111", "Alpha", "", PeerOs::Linux, 300);
        let b = device("222222222", "Beta", "", PeerOs::Mac, 200);
        let c = device("333333333", "Alpine", "", PeerOs::Windows, 100);
        let recent = [&a, &b, &c];
        let status = |d: &Device| {
            if d.addr == "222222222" {
                Presence::Offline { last_seen: 0 }
            } else {
                Presence::Online
            }
        };
        let names = |rows: Vec<(&Device, Presence)>| {
            rows.iter().map(|(d, _)| d.name.clone()).collect::<Vec<_>>()
        };
        assert_eq!(
            names(filter_rows(&recent, "", Filter::All, status)),
            ["Alpha", "Beta", "Alpine"]
        );
        assert_eq!(
            names(filter_rows(&recent, "al", Filter::All, status)),
            ["Alpha", "Alpine"]
        );
        assert_eq!(
            names(filter_rows(&recent, "", Filter::NotOnline, status)),
            ["Beta"]
        );
        assert_eq!(
            names(filter_rows(&recent, "alp", Filter::Online, status)),
            ["Alpha", "Alpine"]
        );
        assert!(filter_rows(&recent, "zzz", Filter::All, status).is_empty());
    }

    #[test]
    fn content_and_count() {
        assert_eq!(content(0, 0), Content::Empty);
        assert_eq!(content(12, 0), Content::NoMatch);
        assert_eq!(content(12, 3), Content::List);
        assert_eq!(content(12, 12), Content::List);
        assert_eq!(count_text(12, 12, &ZH), "12 台");
        assert_eq!(count_text(12, 3, &ZH), "3 / 12 台");
        assert_eq!(count_text(12, 3, &EN), "3 of 12 devices");
        assert_eq!(count_text(1, 1, &EN), "1 devices");
    }

    #[test]
    fn rows_say_status_in_words_and_offline_rows_offer_the_reason() {
        let now = 900 + 3 * 3600;
        let d = mini();
        let on = row(&d, &Presence::Online, now, &ZH);
        assert_eq!(on.title, "Mac mini");
        assert_eq!(on.identity, "482 913 076 · macOS");
        assert_eq!(on.second, "设备码 482 913 076 · macOS · 在线");
        assert_eq!(on.dot, Dot::Online);
        assert_eq!(on.primary, Primary::Connect);
        assert!(on.side_enabled);
        assert_eq!(on.last, "3 小时前");
        assert_eq!(on.last_tip, "上次连接 3 小时前");

        let off = row(&d, &Presence::Offline { last_seen: 100 }, now, &ZH);
        assert_eq!(off.second, "设备码 482 913 076 · macOS · 离线");
        assert_eq!(off.dot, Dot::Offline);
        assert_eq!(off.primary, Primary::ViewReason);
        assert!(!off.side_enabled);
        assert!(off.status_detail.starts_with("离线"));

        // 状态未知可以试着连；原因在详情里
        let unknown = row(&d, &Presence::Unknown(Why::Direct), now, &ZH);
        assert_eq!(unknown.dot, Dot::Unknown);
        assert_eq!(unknown.primary, Primary::Connect);
        assert!(unknown.side_enabled);
        assert!(unknown.second.ends_with("状态未知"));
        assert!(unknown.status_detail.contains("直连地址不经过服务器"));

        let checking = row(&d, &Presence::Unknown(Why::Starting), now, &ZH);
        assert_eq!(checking.dot, Dot::Checking);
        assert!(checking.second.ends_with("检查中"));
        assert_eq!(checking.primary, Primary::Connect);
    }

    /// 没有名字时标题就是设备码或地址，第二行只写类型，不重复；没有系统时不留空的一段。
    #[test]
    fn unnamed_rows_do_not_repeat_the_address() {
        let ip = device("192.168.1.40:4433", "", "", PeerOs::Unknown, 5);
        let r = row(&ip, &Presence::Unknown(Why::Direct), 10, &ZH);
        assert!(r.address.is_empty());
        assert_eq!(r.title, "192.168.1.40:4433");
        assert_eq!(r.second, "IP 地址 · 状态未知");
        let code = device("735204118", "", "", PeerOs::Linux, 5);
        let r = row(&code, &Presence::Online, 10, &EN);
        assert_eq!(r.title, "735 204 118");
        assert_eq!(r.second, "Device code · Linux · Online");
        let alias = device("735204118", "box", "Build Server", PeerOs::Linux, 5);
        let labeled = row(&alias, &Presence::Online, 10, &ZH);
        assert_eq!(labeled.title, "Build Server");
        assert_eq!(labeled.address, "735 204 118");
        assert_eq!(labeled.status, "在线");
    }

    #[test]
    fn undo_expires_after_five_seconds() {
        let t0 = Instant::now();
        let undo = Undo::new(vec![(id(1), 5)], "已清空".to_owned(), t0);
        assert_eq!(undo.saved(), &[(id(1), 5)]);
        assert_eq!(undo.message, "已清空");
        assert!(undo.live(t0));
        assert!(undo.live(t0 + Duration::from_millis(4999)));
        assert!(!undo.live(t0 + UNDO_WINDOW));
        assert_eq!(undo.remaining(t0), UNDO_WINDOW);
        assert_eq!(
            undo.remaining(t0 + Duration::from_secs(2)),
            Duration::from_secs(3)
        );
        assert_eq!(undo.remaining(t0 + Duration::from_secs(9)), Duration::ZERO);
    }
}
