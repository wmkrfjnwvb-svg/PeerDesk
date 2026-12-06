//! 文件管理的“资源管理器 / 访达”逻辑（不画界面）：目录树的展开和懒加载、排序、选择、按字母跳转、
//! 右键菜单有哪些项、哪些能用、拖放能不能放、重命名和删除确认的文字、属性。
//!
//! 画控件的接线在 [`super::files_window`]（要有窗口系统才能跑，不计入覆盖率）；这里的东西都能在没有窗口的环境里测。
//! 路径一律是“这一栏所在系统”的路径：对方是 Windows 时用反斜杠，见 [`super::files::child`]。

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use peerdesk_core::browse::{name_problem, Entry, Reply};
use peerdesk_core::proto::PeerOs;

use super::files::{child, size_text, time_text};

/// 哪一栏。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// 本机。
    Local,
    /// 对方。
    Remote,
}

impl Side {
    /// 另一栏。
    #[must_use]
    pub fn other(self) -> Side {
        match self {
            Side::Local => Side::Remote,
            Side::Remote => Side::Local,
        }
    }
}

// ───────────────────────────── 排序 ─────────────────────────────

/// 按哪一列排序。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    /// 名称。
    Name,
    /// 大小。
    Size,
    /// 修改时间。
    Modified,
}

/// 排序方式。文件夹永远在文件前面（和资源管理器、访达一样），不随升降序翻转。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    /// 列。
    pub key: SortKey,
    /// 升序。
    pub ascending: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            ascending: true,
        }
    }
}

impl Sort {
    /// 点了列标题：同一列翻转升降序；换一列时名称先升序，大小和时间先降序（最大、最新的在前，更常用）。
    pub fn click(&mut self, key: SortKey) {
        if self.key == key {
            self.ascending = !self.ascending;
        } else {
            self.key = key;
            self.ascending = key == SortKey::Name;
        }
    }

    /// 这一列的排序标记：`Some(true)` 升序、`Some(false)` 降序、`None` 不是排序列。
    #[must_use]
    pub fn mark(&self, key: SortKey) -> Option<bool> {
        (self.key == key).then_some(self.ascending)
    }

    /// 两项的先后：文件夹在前；再按列；相同时按名字（不分大小写）定顺序，结果稳定。
    #[must_use]
    pub fn order(&self, a: &Entry, b: &Entry) -> Ordering {
        let by_name = || {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        };
        let by_key = match self.key {
            SortKey::Name => by_name(),
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Modified => a.modified.cmp(&b.modified),
        };
        let by_key = if self.ascending {
            by_key
        } else {
            by_key.reverse()
        };
        b.dir
            .cmp(&a.dir)
            .then(by_key)
            // 大小、时间相同的按名字升序，不随升降序翻转：列表不会因为再点一次而乱跳
            .then_with(by_name)
    }
}

// ───────────────────────────── 目录树 ─────────────────────────────

/// 展开的文件夹的加载状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Load {
    /// 已经请求，等回答。
    Loading,
    /// 列出来了。
    Ready,
    /// 列不出来（原因给用户看）。
    Failed(String),
}

/// 列表里的一个条目行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// 完整路径。
    pub path: String,
    /// 所在目录。
    pub dir: String,
    /// 缩进层数（根目录下的是 0）。
    pub depth: usize,
    /// 条目。
    pub entry: Entry,
    /// 是展开着的文件夹。
    pub open: bool,
}

/// 展开的文件夹下面的提示行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// 正在读。
    Loading,
    /// 空文件夹。
    Empty,
    /// 读不了：原因。
    Failed(String),
}

/// 列表里的一行：条目，或展开的文件夹下面的提示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// 文件或文件夹。
    Item(Item),
    /// 提示（不能选）。
    Note {
        /// 缩进层数。
        depth: usize,
        /// 内容。
        note: Note,
    },
}

impl Row {
    /// 条目行；提示行为 `None`。
    #[must_use]
    pub fn item(&self) -> Option<&Item> {
        match self {
            Row::Item(item) => Some(item),
            Row::Note { .. } => None,
        }
    }
}

/// `path` 是不是在 `ancestor` 里面（不含它自己）。路径分隔符按路径自己的写法。
#[must_use]
pub fn is_inside(path: &str, ancestor: &str) -> bool {
    let Some(rest) = path.strip_prefix(ancestor) else {
        return false;
    };
    !rest.is_empty() && (ancestor.ends_with(['/', '\\']) || rest.starts_with(['/', '\\']))
}

/// 一栏的目录树：根目录和它下面展开的文件夹。展开时才去列子目录（懒加载），列出来的结果留着，
/// 折叠再展开立刻能看到，同时重新列一遍核对。
#[derive(Debug, Default, Clone)]
pub struct Tree {
    /// 根目录（当前路径）。
    pub root: String,
    /// 根目录列表被截断了。
    pub truncated: bool,
    sort: Sort,
    /// 列过的目录（已排序）。
    dirs: BTreeMap<String, Vec<Entry>>,
    /// 展开的文件夹（不含根）。
    open: BTreeMap<String, Load>,
}

impl Tree {
    /// 换到另一个根目录：展开状态和缓存都清掉。
    pub fn reset(&mut self, root: &str) {
        root.clone_into(&mut self.root);
        self.truncated = false;
        self.dirs.clear();
        self.open.clear();
    }

    /// 当前排序。
    #[must_use]
    pub fn sort(&self) -> Sort {
        self.sort
    }

    /// 换排序方式（已经列出的目录重新排）。
    pub fn set_sort(&mut self, sort: Sort) {
        self.sort = sort;
        for entries in self.dirs.values_mut() {
            entries.sort_by(|a, b| sort.order(a, b));
        }
    }

    /// 根目录列出来了没有。
    #[must_use]
    pub fn has_root(&self) -> bool {
        self.dirs.contains_key(&self.root)
    }

    /// 根目录下的条目（已排序）。
    #[must_use]
    pub fn root_entries(&self) -> &[Entry] {
        self.dirs.get(&self.root).map_or(&[], Vec::as_slice)
    }

    /// 收到 `dir` 的列表（或失败）。返回这个结果对哪一层有用：根、展开的文件夹，还是已经折叠了（只缓存）。
    pub fn set_listing(&mut self, dir: &str, reply: Reply) -> Landed {
        let is_root = dir == self.root;
        match reply {
            Reply::List { entries, truncated } => {
                let mut entries = entries;
                entries.sort_by(|a, b| self.sort.order(a, b));
                if is_root {
                    self.truncated = truncated;
                }
                self.dirs.insert(dir.to_owned(), entries);
                if let Some(load) = self.open.get_mut(dir) {
                    *load = Load::Ready;
                }
                if is_root {
                    Landed::Root
                } else {
                    Landed::Child
                }
            }
            Reply::Failed(why) => self.failed(dir, why, is_root),
            Reply::Places(_) | Reply::Done | Reply::Ready | Reply::Dir(_) => {
                self.failed(dir, "对方的答复不对".into(), is_root)
            }
        }
    }

    /// 列 `dir` 失败。根目录交给调用方（保留原来的列表、显示原因）；展开的文件夹下面显示原因。
    pub fn failed(&mut self, dir: &str, why: String, is_root: bool) -> Landed {
        if is_root {
            return Landed::RootFailed(why);
        }
        if let Some(load) = self.open.get_mut(dir) {
            *load = Load::Failed(why);
        }
        Landed::Child
    }

    /// 文件夹展开着吗。
    #[must_use]
    pub fn is_open(&self, path: &str) -> bool {
        self.open.contains_key(path)
    }

    /// 展开文件夹。返回要不要去列它：总是要（缓存的先显示，列出来再更新）。
    /// 没有缓存时状态是“加载中”，行下面显示转圈。
    pub fn expand(&mut self, path: &str) -> bool {
        if path == self.root {
            return false;
        }
        let load = if self.dirs.contains_key(path) {
            Load::Ready
        } else {
            Load::Loading
        };
        // 已经展开着且在加载：不重复请求
        if self.open.get(path) == Some(&Load::Loading) {
            return false;
        }
        self.open.insert(path.to_owned(), load);
        true
    }

    /// 折叠文件夹（它下面展开的也一起折叠；列过的缓存留着）。
    pub fn collapse(&mut self, path: &str) {
        self.open.retain(|p, _| p != path && !is_inside(p, path));
    }

    /// 刷新时要重新列的目录：根和所有展开的文件夹。
    #[must_use]
    pub fn refresh_paths(&self) -> Vec<String> {
        let mut paths = vec![self.root.clone()];
        paths.extend(self.open.keys().cloned());
        paths
    }

    /// 这个目录列过吗（`Some` 的条目已排序）。
    #[must_use]
    pub fn listing(&self, dir: &str) -> Option<&[Entry]> {
        self.dirs.get(dir).map(Vec::as_slice)
    }

    /// 平铺成一行行：根目录的条目，展开的文件夹下面接着它的子项（缩进一层）或提示。
    #[must_use]
    pub fn rows(&self) -> Vec<Row> {
        let mut out = Vec::new();
        self.walk(&self.root, 0, &mut out);
        out
    }

    fn walk(&self, dir: &str, depth: usize, out: &mut Vec<Row>) {
        let Some(entries) = self.dirs.get(dir) else {
            return;
        };
        for entry in entries {
            let path = child(dir, &entry.name);
            let load = if entry.dir {
                self.open.get(&path)
            } else {
                None
            };
            out.push(Row::Item(Item {
                path: path.clone(),
                dir: dir.to_owned(),
                depth,
                entry: entry.clone(),
                open: load.is_some(),
            }));
            let Some(load) = load else { continue };
            let below = depth + 1;
            match (load, self.dirs.get(&path)) {
                (Load::Failed(why), _) => out.push(Row::Note {
                    depth: below,
                    note: Note::Failed(why.clone()),
                }),
                (Load::Loading | Load::Ready, None) => out.push(Row::Note {
                    depth: below,
                    note: Note::Loading,
                }),
                (Load::Loading | Load::Ready, Some(children)) if children.is_empty() => {
                    out.push(Row::Note {
                        depth: below,
                        note: Note::Empty,
                    });
                }
                (Load::Loading | Load::Ready, Some(_)) => self.walk(&path, below, out),
            }
        }
    }
}

/// 一个目录的列表结果落在了哪里。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Landed {
    /// 根目录。
    Root,
    /// 展开的（或已折叠、只缓存了的）子文件夹。
    Child,
    /// 根目录读不了：原因。
    RootFailed(String),
}

// ───────────────────────────── 选择 ─────────────────────────────

/// 点击时按着的修饰键（Windows、Linux 的 Ctrl，macOS 的 Cmd 都算 `ctrl`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    /// Ctrl 或 Cmd：加选、取消。
    pub ctrl: bool,
    /// Shift：从锚点选到这里。
    pub shift: bool,
}

/// 方向键等移动选择的方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// 上一项。
    Up,
    /// 下一项。
    Down,
    /// 第一项。
    First,
    /// 最后一项。
    Last,
    /// 翻页（正数往下，负数往上，单位是项数）。
    Page(isize),
}

/// 选出来的一项（操作时用，不依赖列表还在不在）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picked {
    /// 所在目录。
    pub dir: String,
    /// 名字。
    pub name: String,
    /// 是文件夹。
    pub is_dir: bool,
}

impl Picked {
    /// 完整路径。
    #[must_use]
    pub fn path(&self) -> String {
        child(&self.dir, &self.name)
    }
}

/// 把选中的项按所在目录分组（目录按首次出现的顺序）：展开的子文件夹里的项和根目录里的项不在同一个目录。
#[must_use]
pub fn group_by_dir(items: &[Picked]) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for item in items {
        match groups.iter_mut().find(|(dir, _)| *dir == item.dir) {
            Some((_, names)) => names.push(item.name.clone()),
            None => groups.push((item.dir.clone(), vec![item.name.clone()])),
        }
    }
    groups
}

/// 选择状态：选中的路径、范围选择的锚点、键盘光标。
#[derive(Debug, Default, Clone)]
pub struct Selection {
    paths: BTreeSet<String>,
    anchor: Option<String>,
    cursor: Option<String>,
}

fn items(rows: &[Row]) -> Vec<&Item> {
    rows.iter().filter_map(Row::item).collect()
}

fn position(list: &[&Item], path: &str) -> Option<usize> {
    list.iter().position(|i| i.path == path)
}

impl Selection {
    /// 选中了这一项吗。
    #[must_use]
    pub fn contains(&self, path: &str) -> bool {
        self.paths.contains(path)
    }

    /// 选中了几项。
    #[must_use]
    pub fn len(&self) -> usize {
        self.paths.len()
    }

    /// 一项都没选。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    /// 键盘光标所在的项。
    #[must_use]
    pub fn cursor(&self) -> Option<&str> {
        self.cursor.as_deref()
    }

    /// 全不选。
    pub fn clear(&mut self) {
        self.paths.clear();
        self.anchor = None;
        self.cursor = None;
    }

    /// 只选这一项（也是新的锚点和光标）。
    pub fn select_only(&mut self, path: &str) {
        self.paths.clear();
        self.paths.insert(path.to_owned());
        self.anchor = Some(path.to_owned());
        self.cursor = Some(path.to_owned());
    }

    /// 点了一项。Ctrl/Cmd：加选或取消；Shift：从锚点到这里（Ctrl+Shift 在原来的基础上加）；都没按：只选它。
    pub fn click(&mut self, rows: &[Row], path: &str, mods: Mods) {
        let list = items(rows);
        let Some(to) = position(&list, path) else {
            return;
        };
        let from = self.anchor.as_deref().and_then(|a| position(&list, a));
        match (mods.shift, from) {
            (true, Some(from)) => {
                if !mods.ctrl {
                    self.paths.clear();
                }
                let (lo, hi) = (from.min(to), from.max(to));
                for item in list.iter().skip(lo).take(hi - lo + 1) {
                    self.paths.insert(item.path.clone());
                }
                self.cursor = Some(path.to_owned());
            }
            (_, _) if mods.ctrl => {
                if !self.paths.remove(path) {
                    self.paths.insert(path.to_owned());
                }
                self.anchor = Some(path.to_owned());
                self.cursor = Some(path.to_owned());
            }
            (_, _) => self.select_only(path),
        }
    }

    /// 全选（Ctrl/Cmd+A）：当前能看到的所有条目。
    pub fn select_all(&mut self, rows: &[Row]) {
        let list = items(rows);
        self.paths = list.iter().map(|i| i.path.clone()).collect();
        if self.anchor.is_none() {
            self.anchor = list.first().map(|i| i.path.clone());
        }
        if self.cursor.is_none() {
            self.cursor = list.last().map(|i| i.path.clone());
        }
    }

    /// 方向键：光标移动一步。`extend`（Shift）时从锚点选到新位置，否则只选新位置。
    /// 返回新位置（界面据此滚动到可见）。没有条目时为 `None`。
    pub fn move_by(&mut self, rows: &[Row], step: Step, extend: bool) -> Option<String> {
        let list = items(rows);
        let last = list.len().checked_sub(1)?;
        let now = self.cursor.as_deref().and_then(|c| position(&list, c));
        let target = match (step, now) {
            (Step::First, _) => 0,
            (Step::Last, _) => last,
            // 还没有光标：向下从第一项开始，向上从最后一项开始
            (Step::Down, None) => 0,
            (Step::Up, None) => last,
            (Step::Page(n), None) => {
                if n > 0 {
                    0
                } else {
                    last
                }
            }
            (Step::Down, Some(i)) => (i + 1).min(last),
            (Step::Up, Some(i)) => i.saturating_sub(1),
            (Step::Page(n), Some(i)) => {
                let moved = i.saturating_add_signed(n);
                moved.min(last)
            }
        };
        let path = list.get(target)?.path.clone();
        if extend {
            let from = self
                .anchor
                .as_deref()
                .and_then(|a| position(&list, a))
                .or(now)
                .unwrap_or(target);
            let (lo, hi) = (from.min(target), from.max(target));
            self.paths = list
                .iter()
                .skip(lo)
                .take(hi - lo + 1)
                .map(|i| i.path.clone())
                .collect();
            if self.anchor.is_none() {
                self.anchor = list.get(from).map(|i| i.path.clone());
            }
            self.cursor = Some(path.clone());
        } else {
            self.select_only(&path);
        }
        Some(path)
    }

    /// 列表变了（折叠、刷新、换目录）：去掉已经看不到的选择。
    pub fn prune(&mut self, rows: &[Row]) {
        let visible: BTreeSet<&str> = items(rows).iter().map(|i| i.path.as_str()).collect();
        self.paths.retain(|p| visible.contains(p.as_str()));
        if self.anchor.as_deref().is_some_and(|a| !visible.contains(a)) {
            self.anchor = None;
        }
        if self.cursor.as_deref().is_some_and(|c| !visible.contains(c)) {
            self.cursor = None;
        }
    }

    /// 选中的项（按列表里的顺序）。
    #[must_use]
    pub fn picked(&self, rows: &[Row]) -> Vec<Picked> {
        items(rows)
            .into_iter()
            .filter(|i| self.paths.contains(&i.path))
            .map(|i| Picked {
                dir: i.dir.clone(),
                name: i.entry.name.clone(),
                is_dir: i.entry.dir,
            })
            .collect()
    }

    /// 框选：按住拖出矩形时，选中和矩形相交的行（`hit` 是各行的下标）。
    /// `base` 是开始框选时已选中的（按着 Ctrl/Cmd 时保留）。
    pub fn set_from_hits(&mut self, rows: &[Row], hits: &[usize], base: &BTreeSet<String>) {
        let mut paths = base.clone();
        for index in hits {
            if let Some(item) = rows.get(*index).and_then(Row::item) {
                paths.insert(item.path.clone());
            }
        }
        self.paths = paths;
    }

    /// 当前选中的路径集合（框选开始时留一份）。
    #[must_use]
    pub fn snapshot(&self) -> BTreeSet<String> {
        self.paths.clone()
    }
}

// ───────────────────────────── 按字母跳转 ─────────────────────────────

/// 按字母跳到名字开头匹配的第一项。连续输入（间隔不超过 [`TypeAhead::WINDOW`] 秒）拼成前缀；
/// 只输入一个字母时，再按同一个字母跳到下一个匹配的（循环）。
#[derive(Debug, Default, Clone)]
pub struct TypeAhead {
    buf: String,
    at: f64,
}

impl TypeAhead {
    /// 两次按键最多隔多少秒还算同一次输入。
    pub const WINDOW: f64 = 1.0;

    /// 输入一个字符（`now` 是单调递增的秒数）。返回当前的前缀。
    pub fn push(&mut self, ch: char, now: f64) -> &str {
        if now - self.at > Self::WINDOW {
            self.buf.clear();
        }
        self.at = now;
        self.buf.extend(ch.to_lowercase());
        &self.buf
    }

    /// 前缀对应的第一项：从光标（只有一个字母时从光标的下一项）开始往后找，到末尾回到开头。
    #[must_use]
    pub fn find(&self, rows: &[Row], cursor: Option<&str>) -> Option<String> {
        if self.buf.is_empty() {
            return None;
        }
        let list = items(rows);
        let now = cursor.and_then(|c| position(&list, c));
        let single = self.buf.chars().count() == 1;
        let start = match now {
            Some(i) if single => i + 1,
            Some(i) => i,
            None => 0,
        };
        let hit = |i: &&&Item| i.entry.name.to_lowercase().starts_with(&self.buf);
        list.iter()
            .skip(start)
            .find(hit)
            .or_else(|| list.iter().take(start).find(hit))
            .map(|i| i.path.clone())
    }
}

// ───────────────────────────── 右键菜单 ─────────────────────────────

/// 右键菜单（和工具栏、快捷键）能做的事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// 打开（文件夹：进入；本机文件：用系统默认程序）。
    Open,
    /// 发到另一边（本机栏是上传，对方栏是下载）。
    SendToOther,
    /// 复制（到“剪贴板”，在另一栏粘贴时开始传输）。
    Copy,
    /// 粘贴（把另一栏复制的传到这里）。
    Paste,
    /// 重命名（F2）。
    Rename,
    /// 删除（Delete），移到回收站。
    Delete,
    /// 新建文件夹。
    NewFolder,
    /// 新建文件。
    NewFile,
    /// 刷新。
    Refresh,
    /// 复制路径。
    CopyPath,
    /// 属性。
    Properties,
}

/// 菜单里的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    /// 分隔线。
    Separator,
    /// 一项：能不能点；不能点时的原因（悬停显示，也说怎么办）。
    Item {
        /// 动作。
        act: Act,
        /// 能点。
        enabled: bool,
        /// 不能点的原因。
        why_not: Option<String>,
    },
}

/// 另一栏复制过来的内容的情况（决定“粘贴”能不能点）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipState {
    /// 什么都没复制。
    Empty,
    /// 复制的是另一栏的东西：可以粘贴到这一栏。
    FromOther,
    /// 复制的是这一栏自己的东西：同一边内的复制暂不支持。
    FromSame,
}

/// 菜单要用到的上下文。
#[derive(Debug, Clone, Copy)]
pub struct MenuCtx {
    /// 点在哪一栏。
    pub side: Side,
    /// 点在条目上（否则是空白处）。
    pub on_item: bool,
    /// 选中了几项（点在条目上时是包含它的选择）。
    pub count: usize,
    /// 选中的只有一个，而且是文件夹。
    pub single_dir: bool,
    /// 选中的只有一个，而且是文件。
    pub single_file: bool,
    /// 和对方连着（能传输）。
    pub connected: bool,
    /// 对方支持删除、重命名、移动（本机栏恒为真）。
    pub ops: bool,
    /// 剪贴板情况。
    pub clip: ClipState,
}

impl MenuCtx {
    fn item(&self, act: Act) -> MenuEntry {
        let (enabled, why) = self.check(act);
        MenuEntry::Item {
            act,
            enabled,
            why_not: why.map(str::to_owned),
        }
    }

    /// 动作能不能做；不能时说原因和办法。
    #[must_use]
    pub fn check(&self, act: Act) -> (bool, Option<&'static str>) {
        const OLD: &str = "对方的版本太旧，不支持这个操作。升级对方的 PeerDesk 后可用";
        const NONE: &str = "先选中文件或文件夹";
        const OFFLINE: &str = "还没连上对方。等连接好再试";
        let no = |why| (false, Some(why));
        let remote_op = || {
            if self.side == Side::Remote && !self.connected {
                no(OFFLINE)
            } else if self.side == Side::Remote && !self.ops {
                no(OLD)
            } else {
                (true, None)
            }
        };
        match act {
            Act::Open => {
                if self.count != 1 {
                    no("一次只能打开一项")
                } else if self.single_file && self.side == Side::Remote {
                    no("对方的文件不能直接打开：用“下载到本机”再打开")
                } else {
                    (true, None)
                }
            }
            Act::SendToOther | Act::Copy => {
                if self.count == 0 {
                    no(NONE)
                } else if !self.connected {
                    no(OFFLINE)
                } else {
                    (true, None)
                }
            }
            Act::Paste => {
                if !self.connected {
                    return no(OFFLINE);
                }
                match self.clip {
                    ClipState::Empty => no("先在另一栏选中文件，复制一下"),
                    ClipState::FromSame => no(
                        "同一栏里暂不支持复制。拖到文件夹上是移动；要复制到另一边，请到另一栏粘贴",
                    ),
                    ClipState::FromOther => (true, None),
                }
            }
            Act::Rename => {
                if self.count != 1 {
                    no("一次只能重命名一项")
                } else {
                    remote_op()
                }
            }
            Act::Delete => {
                if self.count == 0 {
                    no(NONE)
                } else {
                    remote_op()
                }
            }
            Act::NewFolder | Act::NewFile | Act::Refresh => {
                if self.side == Side::Remote && !self.connected {
                    no(OFFLINE)
                } else {
                    (true, None)
                }
            }
            Act::CopyPath => (true, None),
            Act::Properties => {
                if self.count == 0 {
                    no(NONE)
                } else {
                    (true, None)
                }
            }
        }
    }
}

/// 右键菜单：点在条目上和点在空白处的项不一样。
#[must_use]
pub fn menu(ctx: &MenuCtx) -> Vec<MenuEntry> {
    let mut out = Vec::new();
    let groups: &[&[Act]] = if ctx.on_item {
        &[
            &[Act::Open, Act::SendToOther],
            &[Act::Copy, Act::Paste],
            &[Act::Rename, Act::Delete],
            &[Act::NewFolder, Act::Refresh, Act::CopyPath],
            &[Act::Properties],
        ]
    } else {
        &[
            &[Act::Paste],
            &[Act::NewFolder, Act::NewFile],
            &[Act::Refresh, Act::CopyPath],
        ]
    };
    for (n, group) in groups.iter().enumerate() {
        if n > 0 {
            out.push(MenuEntry::Separator);
        }
        out.extend(group.iter().map(|act| ctx.item(*act)));
    }
    out
}

/// 回收站叫什么：macOS 叫废纸篓。
#[must_use]
pub fn trash_name(os: PeerOs) -> &'static str {
    match os {
        PeerOs::Mac => "废纸篓",
        PeerOs::Windows | PeerOs::Linux | PeerOs::Unknown => "回收站",
    }
}

/// 菜单项的文字。`os` 是这一栏所在系统（删除那一项说“移到回收站”还是“废纸篓”）。
#[must_use]
pub fn label(act: Act, side: Side, os: PeerOs) -> String {
    match act {
        Act::Open => "打开".into(),
        Act::SendToOther => match side {
            Side::Local => "上传到对方".into(),
            Side::Remote => "下载到本机".into(),
        },
        Act::Copy => "复制".into(),
        Act::Paste => "粘贴".into(),
        Act::Rename => "重命名".into(),
        Act::Delete => format!("删除（移到{}）", trash_name(os)),
        Act::NewFolder => "新建文件夹".into(),
        Act::NewFile => "新建文件".into(),
        Act::Refresh => "刷新".into(),
        Act::CopyPath => "复制路径".into(),
        Act::Properties => "属性".into(),
    }
}

/// 菜单项右边显示的快捷键。`mac` 时 Ctrl 换成 ⌘。
#[must_use]
pub fn shortcut(act: Act, mac: bool) -> &'static str {
    match (act, mac) {
        (Act::Open, _) => "Enter",
        (Act::Copy, false) => "Ctrl+C",
        (Act::Copy, true) => "⌘C",
        (Act::Paste, false) => "Ctrl+V",
        (Act::Paste, true) => "⌘V",
        (Act::Rename, _) => "F2",
        (Act::Delete, false) => "Delete",
        (Act::Delete, true) => "⌘⌫",
        (Act::Refresh, _) => "F5",
        (Act::SendToOther | Act::NewFolder | Act::NewFile | Act::CopyPath | Act::Properties, _) => {
            ""
        }
    }
}

// ───────────────────────────── 拖放 ─────────────────────────────

/// 正在拖的东西。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dragged {
    /// 从哪一栏拖起的。
    pub side: Side,
    /// 拖的项。
    pub items: Vec<Picked>,
}

impl Dragged {
    /// 拖动时跟着鼠标的“拖影”文字：第一项的名字，多于一项时带个数。
    #[must_use]
    pub fn image_text(&self) -> String {
        let first = self
            .items
            .first()
            .map(|i| i.name.as_str())
            .unwrap_or_default();
        match self.items.len() {
            0 | 1 => first.to_owned(),
            n => format!("{first} 等 {n} 项"),
        }
    }
}

/// 放下的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropPlan {
    /// 另一栏放过来：传输到目标目录（按所在目录分组）。
    Transfer {
        /// 目标目录。
        to_dir: String,
        /// 各个来源目录和其中的名字。
        groups: Vec<(String, Vec<String>)>,
    },
    /// 同一栏里放到文件夹上：移动。
    Move {
        /// 目标目录。
        to_dir: String,
        /// 各个来源目录和其中的名字。
        groups: Vec<(String, Vec<String>)>,
    },
    /// 放不下：原因（没有原因时是“什么也不用做”，例如本来就在这个文件夹里，目标不高亮）。
    No(Option<&'static str>),
}

/// 把 `dragged` 放到 `target_side` 栏的 `target_dir` 目录上会怎样。`target_dir` 是被指的文件夹，
/// 指在空白处时是这一栏的根目录。`ops` 是这一栏所在的设备支持移动。
#[must_use]
pub fn drop_on(dragged: &Dragged, target_side: Side, target_dir: &str, ops: bool) -> DropPlan {
    if dragged.items.is_empty() {
        return DropPlan::No(None);
    }
    if dragged.side != target_side {
        return DropPlan::Transfer {
            to_dir: target_dir.to_owned(),
            groups: group_by_dir(&dragged.items),
        };
    }
    // 同一栏：不能放到自己或自己里面
    if dragged
        .items
        .iter()
        .any(|i| i.is_dir && (i.path() == target_dir || is_inside(target_dir, &i.path())))
    {
        return DropPlan::No(Some("不能把文件夹移到它自己里面"));
    }
    let moving: Vec<Picked> = dragged
        .items
        .iter()
        .filter(|i| i.dir != target_dir)
        .cloned()
        .collect();
    if moving.is_empty() {
        return DropPlan::No(None);
    }
    if !ops {
        return DropPlan::No(Some(
            "对方的版本太旧，不支持移动。升级对方的 PeerDesk 后可用",
        ));
    }
    DropPlan::Move {
        to_dir: target_dir.to_owned(),
        groups: group_by_dir(&moving),
    }
}

// ───────────────────────────── 重命名、新建 ─────────────────────────────

/// 行内重命名的输入状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameEdit {
    /// 所在目录。
    pub dir: String,
    /// 原名字。
    pub from: String,
    /// 正在输入的名字。
    pub text: String,
    /// 校验没通过的原因（显示在输入框下面，不关闭输入框）。
    pub error: Option<String>,
    /// 还没把键盘焦点交给输入框（第一帧要抢焦点并全选）。
    pub fresh: bool,
}

/// 提交重命名的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Commit {
    /// 名字没变：直接结束。
    Unchanged,
    /// 名字不合格：输入框留着，原因在 [`RenameEdit::error`]。
    Invalid,
    /// 去重命名。
    Do {
        /// 所在目录。
        dir: String,
        /// 原名字。
        from: String,
        /// 新名字。
        to: String,
    },
}

impl RenameEdit {
    /// 开始重命名 `dir` 下的 `from`。
    #[must_use]
    pub fn new(dir: &str, from: &str) -> Self {
        Self {
            dir: dir.to_owned(),
            from: from.to_owned(),
            text: from.to_owned(),
            error: None,
            fresh: true,
        }
    }

    /// 输入框里默认选中的字数：不含扩展名（改 `报告.docx` 先选中 `报告`）。文件夹、没有扩展名的全选。
    #[must_use]
    pub fn select_len(&self, is_dir: bool) -> usize {
        let total = self.text.chars().count();
        if is_dir {
            return total;
        }
        match self.text.rfind('.') {
            Some(dot) if dot > 0 => self.text.get(..dot).map_or(total, |s| s.chars().count()),
            Some(_) | None => total,
        }
    }

    /// 输入时就检查：不合格的立刻写上原因（回车时再查一遍）。`windows` 是这个名字所在的系统。
    pub fn check(&mut self, windows: bool, exists: &dyn Fn(&str) -> bool) {
        self.error = if self.text == self.from {
            None
        } else if let Some(why) = name_problem(&self.text, windows) {
            Some(why)
        } else if exists(&self.text) && !(windows && self.text.eq_ignore_ascii_case(&self.from)) {
            Some(format!("这里已经有叫 {} 的项目，请换一个名字", self.text))
        } else {
            None
        };
    }

    /// 回车：能提交就给出要做的事，不能就保留输入框并写上原因。
    pub fn commit(&mut self, windows: bool, exists: &dyn Fn(&str) -> bool) -> Commit {
        if self.text == self.from {
            return Commit::Unchanged;
        }
        self.check(windows, exists);
        if self.error.is_some() {
            return Commit::Invalid;
        }
        Commit::Do {
            dir: self.dir.clone(),
            from: self.from.clone(),
            to: self.text.clone(),
        }
    }
}

/// 新建时的默认名字：`base`，已经有了就加 ` (2)`、` (3)`……（扩展名前面）。
#[must_use]
pub fn unique_name(base: &str, exists: &dyn Fn(&str) -> bool) -> String {
    if !exists(base) {
        return base.to_owned();
    }
    let (stem, ext) = match base.rfind('.') {
        Some(dot) if dot > 0 => (
            base.get(..dot).unwrap_or(base),
            base.get(dot..).unwrap_or(""),
        ),
        Some(_) | None => (base, ""),
    };
    (2..)
        .map(|n| format!("{stem} ({n}){ext}"))
        .find(|name| !exists(name))
        .unwrap_or_else(|| base.to_owned())
}

// ───────────────────────────── 删除确认、属性 ─────────────────────────────

/// 删除确认框的阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteStage {
    /// 移到回收站（默认）。
    Trash,
    /// 永久删除：用户在第一阶段点了“永久删除…”，要再确认一次。
    Permanent,
}

/// 删除确认框。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletePrompt {
    /// 哪一栏的东西。
    pub side: Side,
    /// 要删的。
    pub items: Vec<Picked>,
    /// 阶段。
    pub stage: DeleteStage,
    /// 这一栏所在的系统（回收站叫什么）。
    pub os: PeerOs,
}

impl DeletePrompt {
    /// 新的确认框（先是“移到回收站”）。
    #[must_use]
    pub fn new(side: Side, items: Vec<Picked>, os: PeerOs) -> Self {
        Self {
            side,
            items,
            stage: DeleteStage::Trash,
            os,
        }
    }

    fn names(&self) -> String {
        let names: Vec<&str> = self.items.iter().take(3).map(|i| i.name.as_str()).collect();
        let joined = names.join("、");
        if self.items.len() > 3 {
            format!("{joined} 等 {} 项", self.items.len())
        } else {
            joined
        }
    }

    fn whose(&self) -> &'static str {
        match self.side {
            Side::Local => "本机",
            Side::Remote => "对方电脑",
        }
    }

    /// 标题。
    #[must_use]
    pub fn title(&self) -> String {
        match self.stage {
            DeleteStage::Trash => format!("删除 {}？", self.names()),
            DeleteStage::Permanent => format!("永久删除 {}？", self.names()),
        }
    }

    /// 正文：东西会去哪、找不找得回来。
    #[must_use]
    pub fn body(&self) -> String {
        let trash = trash_name(self.os);
        match self.stage {
            DeleteStage::Trash => match self.side {
                Side::Local => format!("将移到本机的{trash}，需要时可以从{trash}里找回。"),
                Side::Remote => {
                    format!("将移到对方电脑的{trash}，需要时可以在对方电脑的{trash}里找回。")
                }
            },
            DeleteStage::Permanent => format!(
                "将直接从{}上永久删除，不经过{trash}，删除后找不回来。文件夹里的内容也会一起删除。",
                self.whose()
            ),
        }
    }

    /// 确认按钮的字。
    #[must_use]
    pub fn confirm_label(&self) -> String {
        match self.stage {
            DeleteStage::Trash => format!("移到{}", trash_name(self.os)),
            DeleteStage::Permanent => "永久删除".into(),
        }
    }

    /// 要不要永久删除（给协议的 `permanent`）。
    #[must_use]
    pub fn permanent(&self) -> bool {
        self.stage == DeleteStage::Permanent
    }

    /// 点“永久删除…”：进第二阶段。
    pub fn escalate(&mut self) {
        self.stage = DeleteStage::Permanent;
    }
}

/// 属性：（名称，值）若干行。选一项时给名称、位置、类型、大小、修改时间；多项时给个数和总大小。
#[must_use]
pub fn properties(rows: &[Row], selection: &Selection) -> Vec<(String, String)> {
    let picked: Vec<&Item> = items(rows)
        .into_iter()
        .filter(|i| selection.contains(&i.path))
        .collect();
    match picked.as_slice() {
        [] => Vec::new(),
        [one] => {
            let e = &one.entry;
            let kind = if e.dir {
                "文件夹".to_owned()
            } else {
                match e.name.rsplit_once('.') {
                    Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
                        format!("{} 文件", ext.to_uppercase())
                    }
                    Some(_) | None => "文件".to_owned(),
                }
            };
            let mut out = vec![
                ("名称".to_owned(), e.name.clone()),
                ("位置".to_owned(), one.dir.clone()),
                ("类型".to_owned(), kind),
            ];
            if !e.dir {
                out.push((
                    "大小".to_owned(),
                    format!("{}（{} 字节）", size_text(e.size), e.size),
                ));
            }
            let when = time_text(e.modified);
            out.push((
                "修改时间".to_owned(),
                if when.is_empty() {
                    "未知".to_owned()
                } else {
                    format!("{when}（UTC）")
                },
            ));
            out
        }
        many => {
            let folders = many.iter().filter(|i| i.entry.dir).count();
            let files = many.len() - folders;
            let total: u64 = many
                .iter()
                .filter(|i| !i.entry.dir)
                .fold(0u64, |sum, i| sum.saturating_add(i.entry.size));
            vec![
                (
                    "已选".to_owned(),
                    format!("{} 项（{folders} 个文件夹，{files} 个文件）", many.len()),
                ),
                (
                    "文件总大小".to_owned(),
                    format!("{}（不含文件夹里的内容）", size_text(total)),
                ),
            ]
        }
    }
}

// ───────────────────────────── 方向键展开、折叠 ─────────────────────────────

/// 左右方向键要做的事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Nav {
    /// 展开这个文件夹。
    Expand(String),
    /// 折叠这个文件夹。
    Collapse(String),
    /// 把光标挪到这一项。
    MoveTo(String),
    /// 什么也不做。
    Nothing,
}

fn row_of<'a>(rows: &'a [Row], path: &str) -> Option<(usize, &'a Item)> {
    rows.iter()
        .enumerate()
        .find_map(|(n, r)| r.item().filter(|i| i.path == path).map(|i| (n, i)))
}

/// 右方向键（Finder 列表视图的做法）：折叠着的文件夹展开；已经展开的，光标进到第一个子项；文件不动。
#[must_use]
pub fn arrow_right(rows: &[Row], cursor: &str) -> Nav {
    let Some((at, item)) = row_of(rows, cursor) else {
        return Nav::Nothing;
    };
    if !item.entry.dir {
        return Nav::Nothing;
    }
    if !item.open {
        return Nav::Expand(item.path.clone());
    }
    match rows.get(at + 1) {
        Some(Row::Item(next)) if next.dir == item.path => Nav::MoveTo(next.path.clone()),
        Some(Row::Item(_) | Row::Note { .. }) | None => Nav::Nothing,
    }
}

/// 左方向键：展开着的文件夹折叠；否则光标回到它所在的文件夹那一行（根目录下的不动）。
#[must_use]
pub fn arrow_left(rows: &[Row], cursor: &str) -> Nav {
    let Some((_, item)) = row_of(rows, cursor) else {
        return Nav::Nothing;
    };
    if item.entry.dir && item.open {
        return Nav::Collapse(item.path.clone());
    }
    match row_of(rows, &item.dir) {
        Some((_, parent)) => Nav::MoveTo(parent.path.clone()),
        None => Nav::Nothing,
    }
}

/// 列不出目录时给用户的办法（原因本身已经在前面）。
#[must_use]
pub fn error_hint(why: &str, side: Side) -> Option<&'static str> {
    if why.contains("没有权限") {
        Some(match side {
            Side::Local => "没有权限读这个文件夹：换一个位置，或在系统设置里给 PeerDesk 开“完全磁盘访问”",
            Side::Remote => "对方的系统不让 PeerDesk 读这个文件夹：换一个位置，或让对方在系统设置里给 PeerDesk 授权",
        })
    } else if why.contains("不存在") {
        Some("这个位置没有了：点“上一级”，或从“位置”里重新选")
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
