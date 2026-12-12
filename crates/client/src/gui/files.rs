//! 文件管理窗口的状态（不画界面）：一栏的路径、列表、选择、上一级、进入文件夹；大小和时间的显示。
//!
//! 对方的路径用对方系统的分隔符：路径里有反斜杠（例如 `C:\Users`）就当 Windows，否则用 `/`。

use peerdesk_core::browse::{Place, Reply};

use super::explorer::{Landed, RenameEdit, Row, Selection, Tree, TypeAhead};

/// 一栏（本机或对方）。
#[derive(Debug, Default, Clone)]
pub struct Pane {
    /// 当前路径。
    pub path: String,
    /// 位置栏里正在输入的文字；`None` 时位置栏显示当前路径。输入要存在这里（每帧从 `path` 复制一份会把打的字丢掉）。
    pub addr: Option<String>,
    /// 目录树（根目录和展开的文件夹）。
    pub tree: Tree,
    /// 选择。
    pub selection: Selection,
    /// 出错原因（列不出来、新建失败……）。
    pub error: Option<String>,
    /// 预置位置。
    pub places: Vec<Place>,
    /// 正在等对方回答。
    pub loading: bool,
    /// 正在行内重命名。
    pub rename: Option<RenameEdit>,
    /// 按字母跳转的输入。
    pub ahead: TypeAhead,
    /// 列表回来后要定位到的项（刚新建的文件夹、文件进入重命名；粘贴、传完的东西选中）。
    pub reveal: Option<super::explorer::Reveal>,
}

/// 路径用哪个分隔符。
fn separator(path: &str) -> char {
    if path.contains('\\') && !path.starts_with('/') {
        '\\'
    } else {
        '/'
    }
}

/// 文件管理窗口的标题：`base`、对方的名字、系统、设备码（或地址）。例：`文件管理 - 办公室电脑（Windows）123 456 789`。
/// 名字不知道（还没握手，或和设备码一样）时只写设备码，系统放在码后面；`open`、`close` 是系统两边的括号（各语言不同）。
#[must_use]
pub fn window_title(
    base: &str,
    name: &str,
    os: Option<&str>,
    code: &str,
    (open, close): (&str, &str),
) -> String {
    let os = os
        .map(|os| format!("{open}{os}{close}"))
        .unwrap_or_default();
    if name.is_empty() || name == code {
        format!("{base} - {code}{os}")
    } else {
        format!("{base} - {name}{os}{code}")
    }
}

/// `path` 下的 `name`。
#[must_use]
pub fn child(path: &str, name: &str) -> String {
    let sep = separator(path);
    if path.ends_with(sep) {
        format!("{path}{name}")
    } else {
        format!("{path}{sep}{name}")
    }
}

/// 上一级；已经是根（`/`、`C:\`）时为 `None`。
#[must_use]
pub fn parent(path: &str) -> Option<String> {
    let sep = separator(path);
    let trimmed = path.trim_end_matches(sep);
    if trimmed.is_empty() || (sep == '\\' && trimmed.ends_with(':') && !trimmed.contains('\\')) {
        return None;
    }
    let cut = trimmed.rfind(sep)?;
    let up = trimmed.get(..cut).unwrap_or_default();
    Some(if up.is_empty() {
        sep.to_string()
    } else if sep == '\\' && up.ends_with(':') && !up.contains('\\') {
        format!("{up}\\")
    } else {
        up.to_owned()
    })
}

impl Pane {
    /// 去了一个新目录（输入路径、双击进入、上一级）：收到它的列表（或失败）。
    /// 成功就换掉整棵树、清掉选择、位置栏回到显示当前路径，返回真；
    /// 失败保留原来的内容（位置栏里打的字也留着，让用户改），显示原因，返回假。
    pub fn navigate(&mut self, path: &str, reply: Reply) -> bool {
        self.loading = false;
        match reply {
            Reply::List { .. } => {
                path.clone_into(&mut self.path);
                self.addr = None;
                self.tree.reset(path);
                self.selection.clear();
                self.rename = None;
                self.error = None;
                let _ = self.tree.set_listing(path, reply);
                true
            }
            Reply::Failed(why) => {
                self.error = Some(why);
                false
            }
            Reply::Places(_) | Reply::Dirs(_) | Reply::Done | Reply::Ready => {
                self.error = Some(super::explorer::ODD_REPLY.into());
                false
            }
        }
    }

    /// 位置栏里现在该显示的文字：正在输入的，否则是当前路径。
    #[must_use]
    pub fn addr_text(&self) -> &str {
        self.addr.as_deref().unwrap_or(&self.path)
    }

    /// 用户在位置栏里改了文字。
    pub fn edit_addr(&mut self, text: String) {
        self.addr = Some(text);
    }

    /// 按了 Esc：放弃输入，回到当前路径，输入引出的错误也一起清掉。
    pub fn cancel_addr(&mut self) {
        self.addr = None;
        self.error = None;
    }

    /// 位置栏没有焦点了（点到别处）：没输错、不在等对方回答时，放弃没提交的输入，回到当前路径。
    /// 输错了或还在等，输入留着，用户回来接着改。
    pub fn addr_blurred(&mut self) {
        if self.error.is_none() && !self.loading {
            self.addr = None;
        }
    }

    /// 收到当前树里某个目录的列表（刷新根目录，或展开的文件夹）。
    pub fn listed(&mut self, dir: &str, reply: Reply) {
        match self.tree.set_listing(dir, reply) {
            Landed::Root => {
                self.loading = false;
                self.error = None;
            }
            Landed::RootFailed(why) => {
                self.loading = false;
                self.error = Some(why);
            }
            Landed::Child => {}
        }
        let rows = self.tree.rows();
        self.selection.prune(&rows);
    }

    /// 列表更新后兑现 `reveal`：它要的项都出现在列表里了，就选中（新建的进入重命名），返回要滚动到的路径。
    /// 项还没出现（列表是更早发出的请求的回答）就继续等；文件夹没展开、看不到时也只能等它展开。
    pub fn apply_reveal(&mut self) -> Option<String> {
        let reveal = self.reveal.clone()?;
        let listing = self.tree.listing(&reveal.dir)?;
        let found: Vec<String> = reveal
            .names
            .iter()
            .filter(|n| listing.iter().any(|e| &e.name == *n))
            .cloned()
            .collect();
        if found.is_empty() || (reveal.rename && found.len() != reveal.names.len()) {
            return None;
        }
        let paths: Vec<String> = found.iter().map(|n| child(&reveal.dir, n)).collect();
        // 在折叠着的文件夹里，选了也看不到：等它展开（行里有这一项才算兑现）
        let rows = self.tree.rows();
        let visible = |p: &String| rows.iter().filter_map(Row::item).any(|i| i.path == *p);
        if !paths.iter().all(visible) {
            return None;
        }
        self.reveal = None;
        self.selection.select_many(&paths);
        if reveal.rename {
            if let Some(name) = found.first() {
                self.rename = Some(RenameEdit::new(&reveal.dir, name));
            }
        }
        paths.into_iter().next()
    }

    /// 当前的所有行。
    #[must_use]
    pub fn rows(&self) -> Vec<Row> {
        self.tree.rows()
    }

    /// 选中的项（按列表里的顺序）。
    #[must_use]
    pub fn picked(&self) -> Vec<super::explorer::Picked> {
        self.selection.picked(&self.rows())
    }
}

/// 剪贴板和文件管理共用同一份任务标题。先替换数量，避免改写文件名中的占位符。
pub(super) fn transfer_title(names: &[String], s: &super::i18n::Strings) -> String {
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [first, ..] => s
            .xfer_and_more
            .replace("{n}", &names.len().to_string())
            .replace("{first}", first),
    }
}

/// 字节数给人看：B、KB、MB、GB、TB。
#[must_use]
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let name = UNITS.get(unit).copied().unwrap_or("B");
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {name}")
    }
}

/// 秒数给人看：1:05、1:02:03。
#[must_use]
pub fn duration_text(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Unix 秒给人看（本地时区不好取，用 UTC 日期和时间，够区分新旧）。
#[must_use]
pub fn time_text(unix: u64) -> String {
    if unix == 0 {
        return String::new();
    }
    let days = unix / 86_400;
    let (y, m, d) = civil(i64::try_from(days).unwrap_or(0));
    let secs = unix % 86_400;
    format!("{y}-{m:02}-{d:02} {:02}:{:02}", secs / 3600, secs / 60 % 60)
}

/// 从 1970-01-01 起的天数 → 公历年月日（Howard Hinnant 的算法）。
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        y,
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::gui::explorer::Reveal;
    use peerdesk_core::browse::Entry;

    #[test]
    fn transfer_title_counts_the_first_file_once_and_keeps_literal_names() {
        use crate::gui::i18n::{EN, ZH};
        let files = ["title-{n}.pdf".to_owned(), "assets".to_owned()];
        assert_eq!(transfer_title(&[], &EN), "");
        assert_eq!(transfer_title(&files[..1], &ZH), "title-{n}.pdf");
        assert_eq!(transfer_title(&files, &ZH), "title-{n}.pdf 等 2 项");
        assert_eq!(transfer_title(&files, &EN), "title-{n}.pdf · 2 items");
    }

    #[test]
    fn paths_in_both_styles() {
        assert_eq!(child("/home/u", "a"), "/home/u/a");
        assert_eq!(child("/", "a"), "/a");
        assert_eq!(child("C:\\Users", "李"), "C:\\Users\\李");
        assert_eq!(child("C:\\", "x"), "C:\\x");
        assert_eq!(parent("/home/u"), Some("/home".into()));
        assert_eq!(parent("/home"), Some("/".into()));
        assert_eq!(parent("/home/u/"), Some("/home".into()));
        assert_eq!(parent("/"), None);
        assert_eq!(parent("C:\\Users\\李"), Some("C:\\Users".into()));
        assert_eq!(parent("C:\\Users"), Some("C:\\".into()));
        assert_eq!(parent("C:\\"), None);
        assert_eq!(parent("relative"), None);
    }

    #[test]
    fn title_names_the_device_its_system_and_code() {
        let zh = ("（", "）");
        assert_eq!(
            window_title("文件管理", "办公室电脑", Some("Windows"), "123 456 789", zh),
            "文件管理 - 办公室电脑（Windows）123 456 789"
        );
        let en = (" (", ") ");
        assert_eq!(
            window_title("File manager", "Mac mini", Some("macOS"), "1 2 3", en),
            "File manager - Mac mini (macOS) 1 2 3"
        );
        // 不知道系统、不知道名字
        assert_eq!(
            window_title("文件管理", "办公室电脑", None, "123 456 789", zh),
            "文件管理 - 办公室电脑123 456 789"
        );
        assert_eq!(
            window_title("文件管理", "", Some("Linux"), "127.0.0.1:24433", zh),
            "文件管理 - 127.0.0.1:24433（Linux）"
        );
        assert_eq!(
            window_title("文件管理", "123", None, "123", zh),
            "文件管理 - 123"
        );
    }

    #[test]
    fn location_bar_keeps_typing_and_handles_enter_esc() {
        let list = Reply::List {
            entries: vec![],
            truncated: false,
        };
        let mut pane = Pane::default();
        assert!(pane.navigate("/home/u", list.clone()));
        assert_eq!(pane.addr_text(), "/home/u");
        // 打字：存在栏里，不会被当前路径冲掉
        pane.edit_addr("/home/u/Doc".into());
        assert_eq!(pane.addr_text(), "/home/u/Doc");
        // 回车去了不存在的路径：报错，输入留着，当前路径不变
        assert!(!pane.navigate("/home/u/Doc", Reply::Failed("不存在".into())));
        assert_eq!(pane.error.as_deref(), Some("不存在"));
        assert_eq!(pane.addr_text(), "/home/u/Doc");
        assert_eq!(pane.path, "/home/u");
        // 点到别处：输错了就留着
        pane.addr_blurred();
        assert_eq!(pane.addr_text(), "/home/u/Doc");
        // Esc：回到原来的路径，错误也清掉
        pane.cancel_addr();
        assert_eq!(pane.addr_text(), "/home/u");
        assert!(pane.error.is_none());
        // 没出错时点到别处：放弃没提交的输入
        pane.edit_addr("/tmp".into());
        pane.addr_blurred();
        assert_eq!(pane.addr_text(), "/home/u");
        // 在等对方回答（远程）：输入留着
        pane.edit_addr("/tmp".into());
        pane.loading = true;
        pane.addr_blurred();
        assert_eq!(pane.addr_text(), "/tmp");
        // 成功跳过去：栏里显示新路径
        assert!(pane.navigate("/tmp", list));
        assert_eq!(pane.addr_text(), "/tmp");
        assert!(pane.addr.is_none() && !pane.loading);
        // 对方的答复不对也算失败
        assert!(!pane.navigate("/x", Reply::Done));
    }

    #[test]
    fn navigate_and_refresh() {
        let e = |name: &str, dir| Entry {
            name: name.into(),
            dir,
            size: 1,
            modified: 0,
        };
        let list = |entries| Reply::List {
            entries,
            truncated: false,
        };
        let mut pane = Pane {
            loading: true,
            ..Pane::default()
        };
        pane.navigate(
            "/d",
            list(vec![e("夹", true), e("a", false), e("b", false)]),
        );
        assert_eq!(pane.path, "/d");
        assert!(!pane.loading);
        assert_eq!(pane.rows().len(), 3);
        pane.selection.select_only("/d/a");
        assert_eq!(pane.picked().len(), 1);
        // 刷新：选择保留，消失的项从选择里去掉
        pane.listed("/d", list(vec![e("夹", true), e("a", false)]));
        assert_eq!(pane.picked().len(), 1);
        pane.listed("/d", list(vec![e("夹", true)]));
        assert!(pane.picked().is_empty());
        // 失败：保留原来的列表，显示原因
        pane.navigate("/x", Reply::Failed("没有权限".into()));
        assert_eq!(pane.path, "/d");
        assert_eq!(pane.error.as_deref(), Some("没有权限"));
        pane.navigate("/x", Reply::Done);
        assert!(pane.error.is_some());
        // 刷新根目录失败：显示原因，列表还在
        pane.listed("/d", Reply::Failed("磁盘不在了".into()));
        assert_eq!(pane.error.as_deref(), Some("磁盘不在了"));
        assert_eq!(pane.rows().len(), 1);
        // 展开的文件夹读完不动根目录的状态
        assert!(pane.tree.expand("/d/夹"));
        pane.listed("/d/夹", list(vec![e("里", false)]));
        assert_eq!(pane.rows().len(), 2);
        // 去新目录：展开状态、选择、重命名都清掉
        pane.selection.select_only("/d/夹/里");
        pane.rename = Some(RenameEdit::new("/d", "夹"));
        pane.navigate("/e", list(vec![]));
        assert!(pane.rows().is_empty() && pane.selection.is_empty() && pane.rename.is_none());
        assert!(!pane.tree.is_open("/d/夹"));
    }

    fn named(name: &str, dir: bool) -> Entry {
        Entry {
            name: name.into(),
            dir,
            size: 0,
            modified: 0,
        }
    }

    fn list(entries: Vec<Entry>) -> Reply {
        Reply::List {
            entries,
            truncated: false,
        }
    }

    fn two_level_pane() -> Pane {
        let mut pane = Pane::default();
        pane.navigate("/d", list(vec![named("夹", true), named("a", false)]));
        assert!(pane.tree.expand("/d/夹"));
        pane.listed("/d/夹", list(vec![named("里", false)]));
        pane
    }

    fn reveal(dir: &str, names: &[&str], rename: bool) -> Option<Reveal> {
        Some(Reveal {
            dir: dir.into(),
            names: names.iter().map(|n| (*n).to_owned()).collect(),
            rename,
        })
    }

    #[test]
    fn new_item_in_a_subfolder_is_selected_and_renamed() {
        let mut pane = two_level_pane();
        pane.reveal = reveal("/d/夹", &["新建文件夹"], true);
        // 列表还是旧的：继续等
        assert_eq!(pane.apply_reveal(), None);
        assert!(pane.reveal.is_some());
        pane.listed(
            "/d/夹",
            list(vec![named("里", false), named("新建文件夹", true)]),
        );
        assert_eq!(pane.apply_reveal(), Some("/d/夹/新建文件夹".into()));
        assert!(pane.reveal.is_none());
        assert_eq!(pane.picked().len(), 1);
        assert_eq!(pane.rename.as_ref().map(|r| r.dir.as_str()), Some("/d/夹"));
        assert_eq!(
            pane.rename.as_ref().map(|r| r.from.as_str()),
            Some("新建文件夹")
        );
    }

    #[test]
    fn pasted_items_are_selected_without_rename() {
        let mut pane = two_level_pane();
        pane.listed(
            "/d",
            list(vec![
                named("夹", true),
                named("a", false),
                named("b", false),
            ]),
        );
        pane.reveal = reveal("/d", &["a", "b", "还没到"], false);
        // 到了的先选中，没到的不挡着
        assert_eq!(pane.apply_reveal(), Some("/d/a".into()));
        assert_eq!(pane.picked().len(), 2);
        assert!(pane.rename.is_none());
    }

    #[test]
    fn reveal_waits_for_a_collapsed_folder_and_an_unlisted_dir() {
        let mut pane = two_level_pane();
        // 夹被折叠了：里面的项看不到，等展开
        pane.tree.collapse("/d/夹");
        pane.reveal = reveal("/d/夹", &["里"], false);
        assert_eq!(pane.apply_reveal(), None);
        assert!(pane.tree.expand("/d/夹"));
        assert_eq!(pane.apply_reveal(), Some("/d/夹/里".into()));
        // 目录根本没列过：等
        pane.reveal = reveal("/没列过", &["x"], false);
        assert_eq!(pane.apply_reveal(), None);
        // 没有要定位的：什么都不做
        pane.reveal = None;
        assert_eq!(pane.apply_reveal(), None);
    }

    #[test]
    fn new_item_rename_needs_the_item_itself() {
        let mut pane = two_level_pane();
        pane.reveal = reveal("/d", &["新的"], true);
        assert_eq!(pane.apply_reveal(), None);
        assert!(pane.rename.is_none() && pane.selection.is_empty());
    }

    #[test]
    fn human_readable() {
        assert_eq!(size_text(0), "0 B");
        assert_eq!(size_text(1023), "1023 B");
        assert_eq!(size_text(1536), "1.5 KB");
        assert_eq!(size_text(5 * 1024 * 1024 * 1024), "5.0 GB");
        assert_eq!(size_text(u64::MAX), "16777216.0 TB");
        assert_eq!(duration_text(65), "1:05");
        assert_eq!(duration_text(3723), "1:02:03");
        assert_eq!(time_text(0), "");
        assert_eq!(time_text(1_700_000_000), "2023-11-14 22:13");
        assert_eq!(time_text(951_782_400), "2000-02-29 00:00");
    }
}
