//! 设备在线状态的显示逻辑：订阅收到的事件怎么变成设备行上的“在线”“离线 · 2 小时前”“状态未知”。
//! 不依赖界面，全是纯函数和小状态，好测。订阅本身（连服务器、重连、限频）在 `peerdesk_net::watch`。
//!
//! 几条规矩：
//! - **不假装知道**：订阅断了、服务器太老、设备没有指纹、直连地址，都显示“状态未知”并说原因，
//!   绝不显示成“离线”（用户会以为对方关机了）；
//! - **状态不只靠颜色**：每个状态都有文字（见 [`Presence::text`]）；
//! - **在线状态只是提示**：连接时服务器的回答才算数（可能刚上线或刚下线），所以离线的设备照样能点连接；
//! - **最后在线时间存在客户端**：看到设备下线的那一刻，或者看到它在线的最近一次，由调用方存进设备簿。

use std::collections::{BTreeMap, BTreeSet};

use peerdesk_core::signal::DeviceId;
use peerdesk_net::watch::WatchEvent;

use super::book::Device;
use super::home::ago;
use super::i18n::Strings;
use super::theme::Signal;

/// 设备一直在线时，隔多久把“最后在线”往后推一次（也是存盘的最小间隔：不为这个天天写文件）。
pub const SEEN_REFRESH: u64 = 300;

/// 订阅本身的状态。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Feed {
    /// 还没收到服务器的第一份现状。
    Starting,
    /// 订阅生效，收到的状态可信。
    Live,
    /// 服务器版本太老，不支持订阅。
    Unsupported,
    /// 订阅断了（原因），正在重连。
    Lost(String),
    /// 服务器设置有误，没有订阅（原因）。
    NoServer(String),
}

/// 为什么不知道在线还是离线。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// 订阅刚开始（或者刚换了关注的设备），现状还没到。
    Starting,
    /// 直连地址（`IP:端口`）不经过服务器，服务器不知道它在不在线。
    Direct,
    /// 还没连上过这台设备，不知道它的指纹，服务器没法查。
    NoFingerprint,
    /// 关注的设备太多，这台排在上限之外。
    TooMany,
    /// 服务器版本较旧，不支持订阅。
    OldServer,
    /// 和服务器的订阅断了（原因）。
    Lost(String),
    /// 服务器设置有误（原因），没有订阅。
    NoServer(String),
}

/// 一台设备现在的状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Presence {
    /// 在线。
    Online,
    /// 离线；`last_seen` 是最后一次看到它在线的时间（Unix 秒），没看到过为 0。
    Offline {
        /// 最后在线。
        last_seen: u64,
    },
    /// 不知道。
    Unknown(Why),
}

impl Presence {
    /// 圆点的颜色：在线是青绿，离线是灰，不知道是琥珀。
    #[must_use]
    pub const fn signal(&self) -> Signal {
        match self {
            Self::Online => Signal::Direct,
            Self::Offline { .. } => Signal::Idle,
            Self::Unknown(_) => Signal::Relay,
        }
    }

    /// 状态那一行的字：“在线”“离线 · 2 小时前”“状态未知 · 原因”。
    #[must_use]
    pub fn text(&self, now: u64, s: &Strings) -> String {
        match self {
            Self::Online => s.presence_online.to_owned(),
            Self::Offline { last_seen: 0 } => s.presence_offline.to_owned(),
            Self::Offline { last_seen } => s
                .presence_offline_ago
                .replace("{ago}", &ago(now, *last_seen, s)),
            Self::Unknown(why) => format!("{} · {}", s.presence_unknown, why.text(s)),
        }
    }
}

impl Why {
    /// 原因（一句）。
    #[must_use]
    pub fn text(&self, s: &Strings) -> String {
        match self {
            Self::Starting => s.presence_why_starting.to_owned(),
            Self::Direct => s.presence_why_direct.to_owned(),
            Self::NoFingerprint => s.presence_why_no_id.to_owned(),
            Self::TooMany => s.presence_why_too_many.to_owned(),
            Self::OldServer => s.presence_why_old_server.to_owned(),
            Self::Lost(why) => s.presence_why_lost.replace("{why}", why),
            Self::NoServer(why) => s.presence_why_no_server.replace("{why}", why),
        }
    }
}

/// 连接对方失败、服务器说对方不在线时，说明里的“最后在线”：`last_seen` 是设备簿里记的。
/// 返回（原因，办法）。
#[must_use]
pub fn offline_note(last_seen: u64, now: u64, s: &Strings) -> (String, String) {
    let cause = if last_seen == 0 {
        s.offline_cause_unknown.to_owned()
    } else {
        s.offline_cause.replace("{ago}", &ago(now, last_seen, s))
    };
    (cause, s.offline_fix.to_owned())
}

/// 所有设备的在线状态。
#[derive(Debug)]
pub struct Board {
    feed: Feed,
    /// 订阅收到的现状：设备是否在线。
    state: BTreeMap<DeviceId, bool>,
    /// 正在关注的设备（订阅集合）。
    watched: BTreeSet<DeviceId>,
    /// 上一次要求存盘“最后在线”的时间。
    stamped: BTreeMap<DeviceId, u64>,
}

impl Default for Board {
    fn default() -> Self {
        Self::new()
    }
}

impl Board {
    /// 新的、什么都不知道的状态板。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            feed: Feed::Starting,
            state: BTreeMap::new(),
            watched: BTreeSet::new(),
            stamped: BTreeMap::new(),
        }
    }

    /// 订阅连着服务器。
    #[must_use]
    pub const fn live(&self) -> bool {
        matches!(self.feed, Feed::Live)
    }

    /// 换了服务器、重开订阅：之前收到的现状作废。
    pub fn restart(&mut self) {
        self.feed = Feed::Starting;
        self.state.clear();
    }

    /// 服务器设置有误（`Some` 是原因）：没有订阅，所有设备状态未知；改好了（`None`）回到刚开始。
    pub fn set_no_server(&mut self, why: Option<String>) {
        match why {
            Some(why) => {
                self.feed = Feed::NoServer(why);
                self.state.clear();
            }
            None => {
                if matches!(self.feed, Feed::NoServer(_)) {
                    self.feed = Feed::Starting;
                }
            }
        }
    }

    /// 告诉状态板现在关注哪些设备（要和交给订阅的一致）；不在里面的设备显示“状态未知”。
    pub fn set_watched(&mut self, ids: &[DeviceId]) {
        self.watched = ids.iter().copied().collect();
        self.state.retain(|id, _| self.watched.contains(id));
    }

    /// 截图台（`PEERDESK_GUI_PRESENCE_DEMO`）：不连服务器，直接把这些设备摆成在线或离线。
    /// 只有关注着的设备才有状态；订阅当作已经连上。
    pub fn demo(&mut self, states: &[(DeviceId, bool)]) {
        self.feed = Feed::Live;
        for (id, online) in states {
            if self.watched.contains(id) {
                self.state.insert(*id, *online);
            }
        }
    }

    /// 订阅发来了事件。返回要存进设备簿的“最后在线”（设备，时间）。
    pub fn apply(&mut self, event: WatchEvent, now: u64) -> Vec<(DeviceId, u64)> {
        let mut seen = Vec::new();
        match event {
            WatchEvent::Live => self.feed = Feed::Live,
            WatchEvent::Unsupported => {
                self.feed = Feed::Unsupported;
                self.state.clear();
            }
            WatchEvent::Lost(why) => {
                self.feed = Feed::Lost(why);
                self.state.clear();
            }
            WatchEvent::Presence(items) => {
                for (id, online) in items {
                    let before = self.state.insert(id, online);
                    if online {
                        self.stamp(id, now, &mut seen);
                    } else if before == Some(true) {
                        // 看着它下线：这一刻就是最后在线的时间。
                        self.stamped.insert(id, now);
                        seen.push((id, now));
                    }
                }
            }
        }
        seen
    }

    /// 在线的设备隔一阵子往后推一次“最后在线”。每帧调用也行：没到时间什么都不做。
    pub fn tick(&mut self, now: u64) -> Vec<(DeviceId, u64)> {
        let online: Vec<DeviceId> = self
            .state
            .iter()
            .filter(|(_, on)| **on)
            .map(|(id, _)| *id)
            .collect();
        let mut seen = Vec::new();
        for id in online {
            self.stamp(id, now, &mut seen);
        }
        seen
    }

    fn stamp(&mut self, id: DeviceId, now: u64, out: &mut Vec<(DeviceId, u64)>) {
        let due = self
            .stamped
            .get(&id)
            .is_none_or(|at| now.saturating_sub(*at) >= SEEN_REFRESH);
        if due {
            self.stamped.insert(id, now);
            out.push((id, now));
        }
    }

    /// 一台设备现在的状态。
    #[must_use]
    pub fn status(&self, device: &Device) -> Presence {
        if !device.via_server() {
            return Presence::Unknown(Why::Direct);
        }
        let Some(id) = device.presence_id() else {
            return Presence::Unknown(Why::NoFingerprint);
        };
        match &self.feed {
            Feed::Unsupported => Presence::Unknown(Why::OldServer),
            Feed::Lost(why) => Presence::Unknown(Why::Lost(why.clone())),
            Feed::NoServer(why) => Presence::Unknown(Why::NoServer(why.clone())),
            Feed::Starting => Presence::Unknown(Why::Starting),
            Feed::Live => {
                if !self.watched.contains(&id) {
                    return Presence::Unknown(Why::TooMany);
                }
                match self.state.get(&id) {
                    Some(true) => Presence::Online,
                    Some(false) => Presence::Offline {
                        last_seen: device.last_seen,
                    },
                    None => Presence::Unknown(Why::Starting),
                }
            }
        }
    }

    /// 在线的排前面，其余保持原来的顺序。
    #[must_use]
    pub fn online_first<'a>(&self, devices: Vec<&'a Device>) -> Vec<&'a Device> {
        let (online, rest): (Vec<_>, Vec<_>) = devices
            .into_iter()
            .partition(|d| self.status(d) == Presence::Online);
        online.into_iter().chain(rest).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::i18n::{EN, ZH};
    use peerdesk_core::proto::PeerOs;

    const A: DeviceId = [0xaa; 32];
    const B: DeviceId = [0xbb; 32];

    fn hex(id: &DeviceId) -> String {
        id.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn device(addr: &str, id: Option<DeviceId>, last_seen: u64) -> Device {
        // 每次调用一个新目录：几个测试同时用同一个地址时，一个删目录会让另一个读写失败（CI 上出过）
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // 地址可能带端口，Windows 文件名不能包含冒号。进程和序号已能隔离各用例。
        let dir =
            std::env::temp_dir().join(format!("peerdesk-presence-{}-{n}", std::process::id()));
        let mut book = crate::gui::book::Book::load(&dir, 0);
        let book_id = book.remember(addr, "", PeerOs::Unknown, "", 1).unwrap();
        let mut device = book.device(book_id).unwrap().clone();
        let _ = std::fs::remove_dir_all(&dir);
        device.fingerprint = id.map(|i| hex(&i)).unwrap_or_default();
        device.last_seen = last_seen;
        device
    }

    fn live(items: &[(DeviceId, bool)], now: u64) -> (Board, Vec<(DeviceId, u64)>) {
        let mut board = Board::new();
        board.set_watched(&[A, B]);
        board.apply(WatchEvent::Live, now);
        let seen = board.apply(WatchEvent::Presence(items.to_vec()), now);
        (board, seen)
    }

    #[test]
    fn states_come_from_the_subscription() {
        let (board, _) = live(&[(A, true), (B, false)], 1000);
        let a = device("123456789", Some(A), 0);
        let b = device("987654321", Some(B), 400);
        assert_eq!(board.status(&a), Presence::Online);
        assert_eq!(board.status(&b), Presence::Offline { last_seen: 400 });
        assert_eq!(board.status(&a).text(1000, &ZH), "在线");
        assert_eq!(board.status(&b).text(400 + 7300, &ZH), "离线 · 2 小时前");
        assert_eq!(board.status(&b).text(400 + 7300, &EN), "Offline · 2 h ago");
        assert_eq!(Presence::Offline { last_seen: 0 }.text(5, &ZH), "离线");
        assert_eq!(board.status(&a).signal(), Signal::Direct);
        assert_eq!(board.status(&b).signal(), Signal::Idle);
    }

    /// 截图台：只摆关注着的设备，其余不动。
    #[test]
    fn the_screenshot_demo_sets_watched_devices_only() {
        let a = device("123456789", Some(A), 0);
        let b = device("987654321", Some(B), 400);
        let mut board = Board::new();
        board.set_watched(&[A]);
        board.demo(&[(A, true), (B, false)]);
        assert_eq!(board.status(&a), Presence::Online);
        assert_eq!(board.status(&b), Presence::Unknown(Why::TooMany));
    }

    #[test]
    fn unknown_always_says_why_and_never_looks_offline() {
        let a = device("123456789", Some(A), 0);
        let mut board = Board::new();
        board.set_watched(&[A]);
        assert_eq!(board.status(&a), Presence::Unknown(Why::Starting));
        // 直连地址、没连过的设备
        assert_eq!(
            board.status(&device("192.168.1.5:4433", Some(A), 0)),
            Presence::Unknown(Why::Direct)
        );
        assert_eq!(
            board.status(&device("123456789", None, 0)),
            Presence::Unknown(Why::NoFingerprint)
        );
        // 服务器太老：不是“都离线”
        board.apply(WatchEvent::Unsupported, 1);
        let old = board.status(&a);
        assert_eq!(old, Presence::Unknown(Why::OldServer));
        assert_eq!(old.signal(), Signal::Relay);
        assert_eq!(
            old.text(1, &ZH),
            "状态未知 · 服务器版本较旧，看不到在线状态"
        );
        assert!(old.text(1, &EN).starts_with("Status unknown · "));
        // 订阅断了：之前在线的也变成未知，不能还显示在线
        let (mut board, _) = live(&[(A, true)], 10);
        board.apply(WatchEvent::Lost("连不上".into()), 11);
        assert_eq!(
            board.status(&a),
            Presence::Unknown(Why::Lost("连不上".into()))
        );
        assert!(board.status(&a).text(11, &ZH).contains("连不上"));
        // 重连后现状回来
        board.apply(WatchEvent::Live, 12);
        board.apply(WatchEvent::Presence(vec![(A, false)]), 12);
        assert!(matches!(board.status(&a), Presence::Offline { .. }));
        // 服务器设置有误
        board.set_no_server(Some("地址不对".into()));
        assert!(board.status(&a).text(1, &ZH).contains("地址不对"));
        board.set_no_server(None);
        assert_eq!(board.status(&a), Presence::Unknown(Why::Starting));
        board.set_no_server(None);
        assert_eq!(board.status(&a), Presence::Unknown(Why::Starting));
        board.restart();
        assert_eq!(board.status(&a), Presence::Unknown(Why::Starting));
        for why in [Why::Starting, Why::TooMany, Why::NoFingerprint, Why::Direct] {
            assert!(!why.text(&ZH).is_empty() && !why.text(&EN).is_empty());
        }
    }

    #[test]
    fn a_new_board_knows_nothing() {
        let board = Board::default();
        let a = device("123456789", Some(A), 0);
        assert_eq!(board.status(&a), Presence::Unknown(Why::Starting));
    }

    #[test]
    fn devices_outside_the_watch_set_say_so() {
        let (mut board, _) = live(&[(A, true)], 1);
        board.set_watched(&[B]);
        let a = device("123456789", Some(A), 0);
        assert_eq!(board.status(&a), Presence::Unknown(Why::TooMany));
        // 新加进关注集合、现状还没到
        board.set_watched(&[A, B]);
        assert_eq!(board.status(&a), Presence::Unknown(Why::Starting));
    }

    #[test]
    fn last_seen_is_stamped_when_we_see_it_online_or_go_offline() {
        let (mut board, seen) = live(&[(A, true), (B, false)], 1000);
        assert_eq!(
            seen,
            vec![(A, 1000)],
            "第一次看到在线记一次；第一次就是离线的不知道什么时候下线的"
        );
        // 一直在线：没到间隔不重复存
        assert!(board.tick(1000 + SEEN_REFRESH - 1).is_empty());
        assert_eq!(
            board.tick(1000 + SEEN_REFRESH),
            vec![(A, 1000 + SEEN_REFRESH)]
        );
        // 看着它下线：记下线的这一刻
        let seen = board.apply(WatchEvent::Presence(vec![(A, false)]), 2000);
        assert_eq!(seen, vec![(A, 2000)]);
        // 重复的离线消息不再记；刚上线又在间隔内不记
        assert!(board
            .apply(WatchEvent::Presence(vec![(A, false)]), 2001)
            .is_empty());
        assert!(board
            .apply(WatchEvent::Presence(vec![(A, true)]), 2002)
            .is_empty());
        // 时钟倒退不会出问题
        assert!(board.tick(1).is_empty());
    }

    #[test]
    fn online_devices_sort_first_and_keep_their_order() {
        let (board, _) = live(&[(A, false), (B, true)], 1);
        let a = device("111111111", Some(A), 0);
        let b = device("222222222", Some(B), 0);
        let c = device("333333333", None, 0);
        let sorted = board.online_first(vec![&a, &c, &b]);
        let addrs: Vec<&str> = sorted.iter().map(|d| d.addr.as_str()).collect();
        assert_eq!(addrs, ["222222222", "111111111", "333333333"]);
    }

    #[test]
    fn offline_note_names_the_last_seen_time() {
        let (cause, fix) = offline_note(1000, 1000 + 7300, &ZH);
        assert_eq!(cause, "对方不在线（最后在线 2 小时前）。");
        assert_eq!(fix, "等对方开机、打开 PeerDesk 后再连。");
        assert_eq!(offline_note(0, 5, &ZH).0, "对方不在线。");
        assert!(offline_note(1000, 1000 + 7300, &EN).0.contains("2 h ago"));
        assert!(!offline_note(0, 5, &EN).0.contains("ago"));
    }
}
