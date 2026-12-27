//! 文件管理窗口（egui 接线）：左栏本机、右栏对方，下面是传输列表。
//!
//! 像资源管理器、访达那样用：目录树就地展开、右键菜单、Ctrl/Shift 多选、框选、方向键和按字母跳转、
//! F2 行内重命名、Delete 进回收站（先确认）、拖到文件夹是移动、拖到另一栏是传输、按列排序。
//!
//! 状态和逻辑在 [`super::explorer`]（树、选择、菜单、拖放规则、重命名和删除的文字）、[`super::files`]（两栏）
//! 和 [`super::transfers`]（队列、后台执行），这里只画控件、把点击转成那边的操作。
//! 和 `app.rs`、`viewer.rs` 一样不计入覆盖率（要有窗口系统才能跑）。

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, CursorIcon, Key, Modifiers, RichText, ViewportBuilder, ViewportId,
};
use num_traits::ToPrimitive;
use peerdesk_core::browse::{Reply, Request};
use peerdesk_core::proto::PeerOs;
use peerdesk_net::Link;

use super::explorer::{
    self, arrow_left, arrow_right, drop_on, focus_dir, group_by_dir, label, landed_names, menu,
    shortcut, target_dir, unique_name, Act, ClipState, Commit, DeletePrompt, DeleteStage, Dragged,
    DropPlan, MenuCtx, MenuEntry, Mods, Nav, Note, Picked, RenameEdit, Reveal, Row, Side, SortKey,
    Step,
};
use super::files::{child, parent, size_text, time_text, window_title, Pane};
use super::files_paths::{self, Fallback, FilePaths};
use super::i18n::Strings;
use super::paste::{self, CloseChoice, Job};
use super::paste_window;
use super::theme::{font, icon, pad, radius, secondary_button, size, space, ControlSize, Palette};
use super::transfers::{Direction, Queue, Runner, State};
use super::{launch::Tool, session_nav};

/// 一行的高度。
const ROW_H: f32 = 46.0;
/// 大小、修改时间两列的宽度。
const SIZE_W: f32 = 84.0;
const TIME_W: f32 = 148.0;
/// 每一层缩进。
const INDENT: f32 = 16.0;

/// 旧版和当前的 browse::list 返回的是原文。只翻译已知的完整错误格式，详细信息仍显示原文。
fn folder_error(err: &str, s: &Strings) -> String {
    match err
        .strip_prefix("打不开 ")
        .and_then(|rest| rest.rsplit_once('：'))
    {
        Some((path, "不存在")) => s.fm_folder_missing.replace("{path}", path),
        Some((path, "没有权限")) => s.fm_folder_denied.replace("{path}", path),
        _ => err.to_owned(),
    }
}

/// 图标、动作和键位在同一个命中区域，禁用时保留原因提示。
fn file_action_row(ui: &mut egui::Ui, p: &Palette, act: Act, name: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), explorer::MENU_ROW_H),
        egui::Sense::click(),
    );
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));
    let painter = ui.painter();
    let active = response.hovered() || response.has_focus();
    let danger = act == Act::Delete;
    let intensity = super::theme::transition(ui, response.id.with("menu-highlight"), active);
    let fill = if danger {
        p.problem.soft
    } else {
        p.accent.soft
    };
    painter.rect_filled(rect, radius::CONTROL, fill.gamma_multiply(intensity));
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            radius::CONTROL,
            egui::Stroke::new(size::LINE_STRONG, p.ring),
            egui::StrokeKind::Inside,
        );
    }
    let primary = if !ui.is_enabled() {
        p.muted
    } else if danger {
        p.problem.text
    } else if active {
        p.accent.text
    } else {
        p.ink
    };
    let secondary = if active || danger { primary } else { p.muted };
    let icon = match act {
        Act::Open => icon::FOLDER_OPEN,
        Act::SendToOther => icon::ARROWS_LEFT_RIGHT,
        Act::Copy => icon::COPY,
        Act::Paste => icon::FILE_PLUS,
        Act::Rename => icon::FILE,
        Act::Delete => icon::TRASH,
        Act::NewFolder => icon::FOLDER_PLUS,
        Act::NewFile => icon::FILE_PLUS,
        Act::Refresh => icon::ARROWS_CLOCKWISE,
        Act::CopyPath => icon::COPY,
        Act::Properties => icon::INFO,
    };
    let at = |dx| rect.left_center() + egui::vec2(dx, 0.0);
    painter.text(
        at(17.0),
        Align2::CENTER_CENTER,
        icon,
        egui::FontId::proportional(font::ICON),
        secondary,
    );
    painter.text(
        at(36.0),
        Align2::LEFT_CENTER,
        name,
        egui::FontId::proportional(font::BODY),
        primary,
    );
    painter.text(
        rect.right_center() - egui::vec2(10.0, 0.0),
        Align2::RIGHT_CENTER,
        shortcut(act, mac()),
        egui::FontId::proportional(font::SMALL),
        p.muted,
    );
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// 等对方回答的请求。
enum Pending {
    Places(Receiver<Result<Reply, String>>),
    /// 列目录：`nav` 为真是用户去了新目录，否则是刷新或展开子文件夹。
    List {
        path: String,
        nav: bool,
        rx: Receiver<Result<Reply, String>>,
    },
    /// 新建文件夹或文件：成功后让新建的项进入重命名。
    Made {
        dir: String,
        name: String,
        rx: Receiver<Result<Reply, String>>,
    },
    /// 删除、重命名、移动：不管成败都重新列一遍（可能只做成了一部分）。
    Edit(Receiver<Result<Reply, String>>),
}

/// 截图台：`PEERDESK_GUI_XFER_DEMO=paste|connecting|failed|close` 摆好传输场景（只给截图用）。
const DEMO_ENV: &str = "PEERDESK_GUI_XFER_DEMO";
/// 截图台场景里的那台设备。
const DEMO_DEVICE: &str = "demo-mac-mini";

/// 一个会话在窗口里的样子。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seat {
    title: String,
    name: String,
    os: PeerOs,
}

#[derive(Debug)]
/// 一个可以连的会话：标题和连接（对方不支持文件管理或还没连上时为 `None`）。
pub struct Session {
    /// 窗口标题（设备码或地址）。
    pub title: String,
    /// 连接。
    pub link: Option<Arc<Link>>,
    /// 对方的电脑名（握手后才知道；不知道时是设备码）。
    pub name: String,
    /// 会话的状态：窗口自己说连接进度和没连上的原因（点“文件”不弹远程画面窗口）。
    pub phase: super::state::ViewPhase,
}

/// “复制”了的东西：在另一栏粘贴时开始传输。
#[derive(Debug, Clone)]
struct FileClip {
    side: Side,
    items: Vec<Picked>,
    /// 同时放进系统剪贴板的路径文字：粘贴事件带回来的文字和它相同，才算是“粘贴我们复制的文件”。
    text: String,
}

/// 打开着的右键菜单。
#[derive(Debug, Clone)]
struct MenuState {
    side: Side,
    pos: egui::Pos2,
    /// 右键点的条目（空白处为 `None`）。
    target: Option<String>,
    /// 刚打开的那一帧：不因为同一次点击关掉。
    fresh: bool,
    cursor: Option<Act>,
}

impl MenuState {
    fn keyboard(&mut self, ctx: &egui::Context, entries: &[MenuEntry]) -> Option<Act> {
        let enabled: Vec<_> = entries
            .iter()
            .filter_map(|entry| match entry {
                MenuEntry::Item {
                    act, enabled: true, ..
                } => Some(*act),
                MenuEntry::Item { enabled: false, .. } | MenuEntry::Separator => None,
            })
            .collect();
        let count = enabled.len();
        if count == 0 {
            return None;
        }
        let current = enabled.iter().position(|act| Some(*act) == self.cursor);
        ctx.input_mut(|i| {
            let next = if i.consume_key(Modifiers::NONE, Key::ArrowUp)
                || i.consume_key(Modifiers::SHIFT, Key::Tab)
            {
                Some((current.unwrap_or(0) + count - 1) % count)
            } else if i.consume_key(Modifiers::NONE, Key::ArrowDown)
                || i.consume_key(Modifiers::NONE, Key::Tab)
            {
                Some(current.map_or(0, |n| (n + 1) % count))
            } else {
                current
            };
            self.cursor = next.and_then(|index| enabled.get(index)).copied();
            if i.consume_key(Modifiers::NONE, Key::Enter)
                || i.consume_key(Modifiers::NONE, Key::Space)
            {
                self.cursor
            } else {
                None
            }
        })
    }
}

/// 一次传输的落点：任务传完后，在 `side` 栏的 `dir` 里选中 `names`。
#[derive(Debug, Clone)]
struct Landing {
    task: u64,
    side: Side,
    dir: String,
    names: Vec<String>,
}

/// 框选。
#[derive(Debug, Clone)]
struct Band {
    /// 起点（x 是屏幕坐标，y 相对列表内容顶部，滚动时跟着内容走）。
    start: egui::Pos2,
    /// 开始时已经选中的（按着 Ctrl/Cmd 时保留）。
    base: BTreeSet<String>,
}

/// 一栏界面上的临时状态。
#[derive(Debug, Default)]
struct PaneUi {
    scroll_y: f32,
    view_h: f32,
    focus_address: bool,
    band: Option<Band>,
    /// 下一帧滚动到这一项。
    scroll_to: Option<String>,
}

/// 一帧里这一栏发生的事（画完再处理，避免边画边改状态）。
#[derive(Debug)]
enum RowEvent {
    Click(String, Mods),
    Toggle(String),
    Open(String),
    Menu(Option<String>, egui::Pos2),
    DragStart(String),
    Sort(SortKey),
    ClearSelection,
    Focus,
}

/// 文件管理窗口。
pub struct FilesWindow {
    /// 是否显示。
    pub open: bool,
    switch: Option<(String, &'static str)>,
    session_tools: bool,
    history: Option<bool>,
    id: ViewportId,
    local: Pane,
    remote: Pane,
    queue: Queue,
    runner: Result<Runner, String>,
    /// 在远程画面里粘贴文件的几次传输（和文件管理共用上面的队列）。
    jobs: Vec<Job>,
    /// 展开了详情的传输任务。
    expanded: BTreeSet<u64>,
    /// 向对方要“放哪里”的请求（任务编号，回答）。
    job_asks: Vec<(u64, Receiver<Result<Reply, String>>)>,
    /// 文件连接还连着的设备（会话标题），每帧更新：传输列表据此说“等待连接恢复”。
    up: Vec<String>,
    /// 设备名（标题 → 电脑名），粘贴时记下，列表里用。
    names: Vec<(String, String)>,
    /// 关窗口时正在问“还在传，继续在后台吗”。
    closing: bool,
    /// 截图台：摆好的传输场景（见 [`DEMO_ENV`]）；只有截图时有值。
    demo: Option<String>,
    data_dir: PathBuf,
    /// 选中的会话（标题）。
    session: Option<String>,
    /// 记住的路径（本机一个，对方每台设备一个）。
    paths: FilePaths,
    /// 对方栏起点（记的路径）打不开时退回哪里。
    fallback: Option<Fallback>,
    /// 现有的会话（标题、电脑名、系统）：窗口标题和换设备的下拉用，每帧更新。
    roster: Vec<Seat>,
    /// 窗口标题现在是什么（变了才发给系统）。
    title_shown: String,
    /// 这个会话的连接（换了连接要重新列对方的目录）。
    link_seen: Option<usize>,
    pending: Vec<Pending>,
    note: Option<String>,
    /// 在传的东西落到哪一栏哪个文件夹：传完后选中（粘贴、上传、下载后看得到结果）。
    landing: Vec<Landing>,
    /// 键盘操作的是哪一栏（最后点过的）。
    focus: Side,
    clip: Option<FileClip>,
    menu: Option<MenuState>,
    delete: Option<DeletePrompt>,
    props: Option<Vec<(String, String)>>,
    local_ui: PaneUi,
    remote_ui: PaneUi,
    /// 拖到不能放的地方时的原因（拖影旁边显示）。
    drop_why: Option<&'static str>,
    /// 界面文字（传输失败的原因按语言说）。
    s: &'static Strings,
}

impl std::fmt::Debug for FilesWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FilesWindow")
            .field("open", &self.open)
            .finish_non_exhaustive()
    }
}

/// 会话标题里的设备码（或地址）：`PeerDesk — 123 456 789` → `123 456 789`。记路径时用它认设备。
fn device_code(title: &str) -> &str {
    title.trim_start_matches("PeerDesk — ")
}

fn mac() -> bool {
    cfg!(target_os = "macos")
}

impl FilesWindow {
    /// 创建（读回上次的传输记录，本机栏打开主目录）。
    #[must_use]
    pub fn new(data_dir: PathBuf, s: &'static Strings) -> Self {
        let paths = FilePaths::load(&data_dir);
        let mut local = Pane {
            places: peerdesk_net::browse::places(),
            ..Pane::default()
        };
        // 起点：上次的路径（还在就去），否则桌面（没有桌面用主目录）
        let start = [
            paths.local().map(str::to_owned),
            files_paths::default_start(&local.places).map(|p| p.path.clone()),
            local.places.first().map(|p| p.path.clone()),
        ];
        for path in start.into_iter().flatten() {
            let reply = peerdesk_net::browse::list(&path);
            if local.navigate(&path, reply) {
                break;
            }
        }
        let mut window = Self {
            open: false,
            switch: None,
            session_tools: false,
            history: None,
            id: ViewportId::from_hash_of("peerdesk-files"),
            local,
            remote: Pane::default(),
            queue: Queue::load(&data_dir),
            runner: Runner::new().map_err(|e| format!("起不了传输线程：{e}")),
            jobs: Vec::new(),
            expanded: BTreeSet::new(),
            job_asks: Vec::new(),
            up: Vec::new(),
            names: Vec::new(),
            closing: false,
            demo: None,
            data_dir,
            session: None,
            paths,
            fallback: None,
            roster: Vec::new(),
            title_shown: String::new(),
            link_seen: None,
            pending: Vec::new(),
            note: None,
            landing: Vec::new(),
            focus: Side::Local,
            clip: None,
            menu: None,
            delete: None,
            props: None,
            local_ui: PaneUi::default(),
            remote_ui: PaneUi::default(),
            drop_why: None,
            s,
        };
        // 截图用：PEERDESK_GUI_FILES_DEMO=tree|menu|rename|delete 让本机栏直接停在对应的状态
        if let Ok(mode) = std::env::var("PEERDESK_GUI_FILES_DEMO") {
            window.demo(&mode);
        }
        if let Ok(mode) = std::env::var(DEMO_ENV) {
            window.demo_transfers(&mode);
        }
        window
    }

    /// 截图台：摆好传输场景。`paste` 一次粘贴在传（有在传的、排队的、完成的、失败的、取消的）、
    /// `connecting` 第一次粘贴正在连文件通道、`failed` 连不上的失败、`close` 文件管理窗口里问“继续在后台传吗”。
    fn demo_transfers(&mut self, mode: &str) {
        use super::transfers::{FileProblem, TransferFailure};
        use std::sync::atomic::Ordering::Relaxed;
        const GB: u64 = 1024 * 1024 * 1024;
        const MB: u64 = 1024 * 1024;
        self.demo = Some(mode.to_owned());
        let device = DEMO_DEVICE;
        self.names
            .push((device.to_owned(), "Mac mini (Office)".to_owned()));
        let now = Instant::now();
        let mut job = Job::new(
            1,
            device,
            "Mac mini (Office)",
            vec![PathBuf::from("/home/me/Projects/Archive-2026.zip")],
            5,
            now,
        );
        if mode == "connecting" {
            self.jobs.push(job);
            return;
        }
        if mode == "failed" {
            job.stage = paste::Stage::Failed(paste::Why::Timeout(60));
            self.jobs.push(job);
            return;
        }
        let add = |q: &mut Queue, up: bool, names: &[&str], remote: &str, done: u64, total: u64| {
            let id = q.add(
                if up {
                    Direction::Upload
                } else {
                    Direction::Download
                },
                PathBuf::from("/home/me/Projects"),
                remote.to_owned(),
                names.iter().map(|n| (*n).to_owned()).collect(),
            );
            q.set_device(id, device);
            if let Some(t) = q.get(id) {
                t.progress.done.store(done, Relaxed);
                t.progress.total.store(total, Relaxed);
            }
            id
        };
        let q = &mut self.queue;
        let running = add(
            q,
            true,
            &["Archive-2026.zip"],
            "/Users/ops/Downloads",
            1229 * MB,
            3 * GB + 400 * MB,
        );
        let _ = q.start(
            running,
            now.checked_sub(Duration::from_secs(31)).unwrap_or(now),
        );
        let queued = add(
            q,
            true,
            &["design-assets", "notes.md", "logo.png"],
            "/Users/ops/Downloads",
            0,
            640 * MB,
        );
        let done = add(
            q,
            true,
            &["build.log"],
            "/Users/ops/Downloads",
            48 * MB,
            48 * MB,
        );
        let failed = add(q, true, &["backup.tar"], "/Users/ops/Downloads", 0, 6 * GB);
        let cancelled = add(
            q,
            true,
            &["video-draft.mov"],
            "/Users/ops/Downloads",
            300 * MB,
            2 * GB,
        );
        q.finish(done, State::Done(1));
        q.finish(
            failed,
            State::Failed(TransferFailure {
                file: "backup.tar".to_owned(),
                problem: FileProblem::DiskFull,
                details: "backup.tar：对方磁盘已满".to_owned(),
            }),
        );
        q.finish(cancelled, State::Cancelled);
        job.stage = paste::Stage::Queued;
        job.dest = Some("/Users/ops/Downloads".to_owned());
        job.tasks = vec![running, queued];
        if mode != "close" {
            self.jobs.push(job);
        }
        if mode == "close" {
            self.open = true;
            self.closing = true;
            self.session = Some(device.to_owned());
        }
    }

    /// 截图台：把本机栏摆成某个状态（展开了子文件夹、右键菜单开着、正在重命名、删除确认）。
    fn demo(&mut self, mode: &str) {
        let rows = self.local.rows();
        let items: Vec<_> = rows.iter().filter_map(Row::item).collect();
        let dirs: Vec<String> = items
            .iter()
            .filter(|i| i.entry.dir)
            .map(|i| i.path.clone())
            .collect();
        let file = items.iter().find(|i| !i.entry.dir).map(|i| i.path.clone());
        match mode {
            "tree" => {
                for dir in dirs.iter().take(2) {
                    self.expand(Side::Local, dir, None);
                }
                if let Some(second) = dirs.get(1) {
                    self.local.selection.select_only(second);
                }
            }
            "menu" | "rename" | "delete" => {
                let Some(path) = file else { return };
                self.local.selection.select_only(&path);
                match mode {
                    "menu" => {
                        self.menu = Some(MenuState {
                            side: Side::Local,
                            pos: egui::pos2(220.0, 150.0),
                            target: Some(path),
                            fresh: true,
                            cursor: None,
                        });
                    }
                    "rename" => self.start_rename(Side::Local),
                    _ => {
                        if let Some(dir) = dirs.first() {
                            self.local.selection.click(
                                &rows,
                                dir,
                                Mods {
                                    ctrl: true,
                                    shift: false,
                                },
                            );
                        }
                        self.ask_delete(Side::Local, None);
                    }
                }
            }
            _ => {}
        }
    }

    /// 文件管理窗口的视口编号（设备行点“已打开”的文件时把它切到前台）。
    #[must_use]
    pub const fn viewport_id(&self) -> ViewportId {
        self.id
    }

    pub(super) fn take_switch(&mut self) -> Option<(String, &'static str)> {
        self.switch.take()
    }

    /// 打开，并选中这个会话（助手上的“文件”按钮）。
    pub fn open_for(&mut self, title: &str) {
        self.session_tools = false;
        self.open = true;
        if self.session.as_deref() != Some(title) {
            self.session = Some(title.to_owned());
            self.link_seen = None;
        }
    }

    /// 还用着文件连接的设备（会话标题）：窗口开着时选中的、还有传输没结束的、正在准备粘贴的。
    /// 只开了文件的会话据此判断还要不要留着：窗口关了但还在传，连接不能断。
    #[must_use]
    pub fn devices(&self) -> Vec<String> {
        let mut out = self.queue.devices_in_use();
        let others = self
            .jobs
            .iter()
            .filter(|j| j.preparing())
            .map(|j| j.device.clone())
            .chain(self.open.then(|| self.session.clone()).flatten());
        for device in others {
            if !out.contains(&device) {
                out.push(device);
            }
        }
        out
    }

    /// `device` 上还没传完的任务数（关远程画面窗口时问要不要后台继续）。
    #[must_use]
    pub fn active_on(&self, device: &str) -> usize {
        self.queue.active_on(device)
            + self
                .jobs
                .iter()
                .filter(|j| j.device == device && j.preparing())
                .count()
    }

    fn link<'a>(&self, sessions: &'a [Session]) -> Option<&'a Arc<Link>> {
        let title = self.session.as_deref()?;
        sessions.iter().find(|s| s.title == title)?.link.as_ref()
    }

    fn ask(
        &mut self,
        link: Option<&Arc<Link>>,
        request: Request,
    ) -> Option<Receiver<Result<Reply, String>>> {
        let (Some(link), Ok(runner)) = (link, &self.runner) else {
            return None;
        };
        Some(runner.request(link, request))
    }

    fn pane(&mut self, side: Side) -> &mut Pane {
        match side {
            Side::Local => &mut self.local,
            Side::Remote => &mut self.remote,
        }
    }

    fn pane_ref(&self, side: Side) -> &Pane {
        match side {
            Side::Local => &self.local,
            Side::Remote => &self.remote,
        }
    }

    fn pane_ui_state(&mut self, side: Side) -> &mut PaneUi {
        match side {
            Side::Local => &mut self.local_ui,
            Side::Remote => &mut self.remote_ui,
        }
    }

    /// 这一栏所在的设备支持删除、重命名、移动吗（本机总是支持；对方看协商出的能力）。
    fn ops(side: Side, link: Option<&Arc<Link>>) -> bool {
        match side {
            Side::Local => true,
            Side::Remote => link.is_some_and(|l| peerdesk_net::browse::file_ops_supported(l)),
        }
    }

    /// 这一栏所在的系统（回收站叫什么、名字按谁的规则查）。
    fn os(side: Side, link: Option<&Arc<Link>>) -> PeerOs {
        match side {
            Side::Local => PeerOs::current(),
            Side::Remote => link.map_or(PeerOs::Unknown, |l| l.peer_caps().os()),
        }
    }

    fn is_windows(&self, side: Side, link: Option<&Arc<Link>>) -> bool {
        match Self::os(side, link) {
            PeerOs::Windows => true,
            PeerOs::Unknown => {
                let path = &self.pane_ref(side).path;
                path.contains('\\') && !path.starts_with('/')
            }
            PeerOs::Mac | PeerOs::Linux => false,
        }
    }

    // ───────────────────────── 列目录 ─────────────────────────

    /// 列 `path`。`nav` 为真是去了新目录（换掉整棵树），否则是刷新或展开子文件夹。
    fn list_dir(&mut self, side: Side, path: String, nav: bool, link: Option<&Arc<Link>>) {
        match side {
            Side::Local => {
                let reply = peerdesk_net::browse::list(&path);
                if nav {
                    if self.local.navigate(&path, reply) && self.paths.set_local(&path) {
                        self.save_paths();
                    }
                } else {
                    self.local.listed(&path, reply);
                }
                self.after_listed(Side::Local);
            }
            Side::Remote => {
                if let Some(rx) = self.ask(link, Request::List { path: path.clone() }) {
                    if nav || path == self.remote.path {
                        self.remote.loading = true;
                    }
                    self.pending.push(Pending::List { path, nav, rx });
                } else {
                    self.remote.error = Some(self.s.fm_not_connected_retry.into());
                }
            }
        }
    }

    fn go(&mut self, side: Side, path: String, link: Option<&Arc<Link>>) {
        self.list_dir(side, path, true, link);
    }

    /// 刷新：根目录和所有展开的文件夹重新列一遍（展开状态保留）。
    fn refresh(&mut self, side: Side, link: Option<&Arc<Link>>) {
        let paths = self.pane_ref(side).tree.refresh_paths();
        if self.pane_ref(side).tree.has_root() {
            for path in paths {
                self.list_dir(side, path, false, link);
            }
        } else {
            let path = self.pane_ref(side).path.clone();
            if !path.is_empty() {
                self.go(side, path, link);
            }
        }
    }

    /// 列表更新后：兑现要定位的项（新建的进入重命名，粘贴的选中），并滚动到它。
    fn after_listed(&mut self, side: Side) {
        if let Some(path) = self.pane(side).apply_reveal() {
            self.pane_ui_state(side).scroll_to = Some(path);
        }
    }

    /// 之后列表里出现 `dir` 下的这些名字时选中它们（`rename`：新建的，选中后进入重命名）。
    /// `dir` 在子文件夹里就先把它展开，不然选中了也看不到。
    fn reveal(
        &mut self,
        side: Side,
        dir: &str,
        names: Vec<String>,
        rename: bool,
        link: Option<&Arc<Link>>,
    ) {
        self.pane(side).reveal = Some(Reveal {
            dir: dir.to_owned(),
            names,
            rename,
        });
        if dir != self.pane_ref(side).tree.root {
            self.expand(side, dir, link);
        }
        // 列表可能已经是最新的（本机新建、缓存里就有）：先试一次
        self.after_listed(side);
    }

    fn expand(&mut self, side: Side, path: &str, link: Option<&Arc<Link>>) {
        if self.pane(side).tree.expand(path) {
            self.list_dir(side, path.to_owned(), false, link);
        }
    }

    fn collapse(&mut self, side: Side, path: &str) {
        let pane = self.pane(side);
        pane.tree.collapse(path);
        let rows = pane.rows();
        pane.selection.prune(&rows);
    }

    /// 把记住的路径存进数据目录（存不了只记日志：记路径只是方便）。
    fn save_paths(&self) {
        if let Err(e) = self.paths.save(&self.data_dir) {
            log::warn!("保存文件管理的路径失败：{e}");
        }
    }

    /// 收对方的回答。
    fn collect(&mut self, link: Option<&Arc<Link>>) {
        use std::sync::mpsc::TryRecvError::{Disconnected, Empty};
        let mut still = Vec::new();
        let mut relist = false;
        let mut go_to = None;
        for p in std::mem::take(&mut self.pending) {
            match p {
                Pending::Places(rx) => match rx.try_recv() {
                    Ok(Ok(Reply::Places(places))) => {
                        // 起点：这台设备上次的路径，没有（或已经没了）就是对方说的桌面
                        let saved = self
                            .session
                            .as_deref()
                            .and_then(|t| self.paths.remote(device_code(t)));
                        if let Some((path, fallback)) = files_paths::remote_start(saved, &places) {
                            go_to = Some(path);
                            self.fallback = fallback;
                        }
                        self.remote.places = places;
                    }
                    Ok(Ok(other)) => {
                        self.remote.error = Some(format!("{}: {other:?}", explorer::ODD_REPLY))
                    }
                    Ok(Err(why)) => self.remote.error = Some(why),
                    Err(Empty) => still.push(Pending::Places(rx)),
                    Err(Disconnected) => {}
                },
                Pending::List { path, nav, rx } => match rx.try_recv() {
                    Ok(Ok(reply)) => {
                        if nav {
                            // 记的路径打不开（删了、改名了）：退回桌面，不报错
                            let failed = !matches!(reply, Reply::List { .. });
                            if let Some(then) = Fallback::settle(&mut self.fallback, &path, failed)
                            {
                                self.remote.loading = false;
                                go_to = Some(then);
                            } else if self.remote.navigate(&path, reply) {
                                let key =
                                    self.session.as_deref().map(device_code).unwrap_or_default();
                                if self.paths.set_remote(key, &path) {
                                    self.save_paths();
                                }
                            }
                        } else {
                            self.remote.listed(&path, reply);
                        }
                        self.after_listed(Side::Remote);
                    }
                    Ok(Err(why)) => {
                        self.remote.loading = false;
                        self.remote.error = Some(why);
                    }
                    Err(Empty) => still.push(Pending::List { path, nav, rx }),
                    Err(Disconnected) => {
                        self.remote.loading = false;
                        self.remote.error = Some(self.s.fm_no_answer.into());
                    }
                },
                Pending::Made { dir, name, rx } => match rx.try_recv() {
                    Ok(Ok(Reply::Done)) => {
                        self.reveal(Side::Remote, &dir, vec![name], true, link);
                        relist = true;
                    }
                    Ok(Ok(Reply::Failed(why)) | Err(why)) => self.remote.error = Some(why),
                    Ok(Ok(_)) => {}
                    Err(Empty) => still.push(Pending::Made { dir, name, rx }),
                    Err(Disconnected) => {}
                },
                Pending::Edit(rx) => match rx.try_recv() {
                    Ok(Ok(Reply::Failed(why)) | Err(why)) => {
                        self.remote.error = Some(why);
                        relist = true;
                    }
                    Ok(Ok(_)) => relist = true,
                    Err(Empty) => still.push(Pending::Edit(rx)),
                    Err(Disconnected) => {}
                },
            }
        }
        self.pending.extend(still);
        if let Some(path) = go_to {
            self.go(Side::Remote, path, link);
        } else if relist {
            self.refresh(Side::Remote, link);
        }
    }

    // ───────────────────────── 操作 ─────────────────────────

    fn enqueue(
        &mut self,
        direction: Direction,
        local_dir: &str,
        remote_dir: &str,
        names: Vec<String>,
    ) -> Option<u64> {
        if names.is_empty() || remote_dir.is_empty() || local_dir.is_empty() {
            return None;
        }
        let id = self.queue.add(
            direction,
            PathBuf::from(local_dir),
            remote_dir.to_owned(),
            names,
        );
        // 拖放、粘贴、右键菜单和顶部按钮都要显示新任务和失败原因。
        self.history = None;
        // 记下走哪台设备：关了窗口、或者窗口换了设备，任务还是传给它
        if let Some(device) = self.session.clone() {
            self.queue.set_device(id, &device);
        }
        Some(id)
    }

    /// 把 `from` 栏的这些项（按所在目录分组）传到另一栏的 `to_dir`。传完后另一栏里选中落下来的东西。
    fn transfer(&mut self, from: Side, groups: Vec<(String, Vec<String>)>, to_dir: &str) {
        for (dir, names) in groups {
            let id = match from {
                Side::Local => self.enqueue(Direction::Upload, &dir, to_dir, names.clone()),
                Side::Remote => self.enqueue(Direction::Download, to_dir, &dir, names.clone()),
            };
            if let Some(task) = id {
                self.landing.push(Landing {
                    task,
                    side: from.other(),
                    dir: to_dir.to_owned(),
                    names,
                });
            }
        }
    }

    /// 传完了的任务：在目的栏选中落下来的东西（刷新由调用方做）；失败、取消的不管。
    fn settle_landings(&mut self, link: Option<&Arc<Link>>) {
        let mut waiting = Vec::new();
        for l in std::mem::take(&mut self.landing) {
            match self.queue.get(l.task).map(|t| (&t.state, t)) {
                Some((State::Done(_), task)) => {
                    let names = landed_names(&l.names, &task.saved_as);
                    self.reveal(l.side, &l.dir, names, false, link);
                }
                Some((State::Queued | State::Running, _)) => waiting.push(l),
                Some((State::Failed(_) | State::Cancelled, _)) | None => {}
            }
        }
        self.landing = waiting;
    }

    fn copy(&mut self, ctx: &egui::Context, side: Side) {
        let items = self.pane_ref(side).picked();
        if items.is_empty() {
            return;
        }
        let text = items
            .iter()
            .map(Picked::path)
            .collect::<Vec<_>>()
            .join("\n");
        // 同时放进系统剪贴板：Ctrl+V 的事件要有文字才会来（见 FileClip::text）
        ctx.copy_text(text.clone());
        self.clip = Some(FileClip { side, items, text });
    }

    fn clip_state(&self, side: Side) -> ClipState {
        match &self.clip {
            None => ClipState::Empty,
            Some(c) if c.side == side => ClipState::FromSame,
            Some(_) => ClipState::FromOther,
        }
    }

    /// 粘贴：把另一栏复制的传到 `side` 栏的 `into`。
    fn paste(&mut self, side: Side, into: &str) {
        let Some(clip) = self.clip.clone().filter(|c| c.side != side) else {
            return;
        };
        self.transfer(clip.side, group_by_dir(&clip.items), into);
    }

    /// 动作针对哪个文件夹：右键点了条目就按点的位置（见 [`target_dir`]），否则是这一栏当前所在的文件夹（见 [`focus_dir`]）。
    fn dir_for(&self, side: Side, target: Option<&str>) -> String {
        let pane = self.pane_ref(side);
        let rows = pane.rows();
        match target {
            Some(_) => target_dir(&rows, target, &pane.path),
            None => focus_dir(&rows, &pane.selection, &pane.path),
        }
    }

    /// 选中的发到另一栏当前所在的文件夹（工具条的上传、下载）。
    fn send_selection(&mut self, side: Side) {
        let items = self.pane_ref(side).picked();
        let to = self.dir_for(side.other(), None);
        self.transfer(side, group_by_dir(&items), &to);
    }

    fn start_rename(&mut self, side: Side) {
        let items = self.pane_ref(side).picked();
        if let [one] = items.as_slice() {
            self.pane(side).rename = Some(RenameEdit::new(&one.dir, &one.name));
            self.pane_ui_state(side).scroll_to = Some(one.path());
        }
    }

    /// 回车提交行内重命名。
    fn commit_rename(&mut self, side: Side, link: Option<&Arc<Link>>) {
        let windows = self.is_windows(side, link);
        let strings = self.s;
        let pane = self.pane(side);
        let Some(mut edit) = pane.rename.take() else {
            return;
        };
        let listing = pane
            .tree
            .listing(&edit.dir)
            .map(<[_]>::to_vec)
            .unwrap_or_default();
        let exists = |n: &str| listing.iter().any(|e| e.name == n);
        match edit.commit(windows, &exists, strings) {
            Commit::Unchanged => {}
            Commit::Invalid => pane.rename = Some(edit),
            Commit::Do { dir, from, to } => {
                let keep = child(&dir, &to);
                self.edit(side, Request::Rename { dir, from, to }, link);
                self.pane(side).selection.select_only(&keep);
            }
        }
    }

    /// 执行删除、重命名、移动：本机栏直接做，对方栏发请求。做完（不管成败）都刷新。
    fn edit(&mut self, side: Side, request: Request, link: Option<&Arc<Link>>) {
        match side {
            Side::Local => {
                let reply = match &request {
                    Request::Delete {
                        dir,
                        names,
                        permanent,
                    } => peerdesk_net::browse::delete(dir, names, *permanent),
                    Request::Rename { dir, from, to } => {
                        peerdesk_net::browse::rename(dir, from, to)
                    }
                    Request::Move {
                        from_dir,
                        names,
                        to_dir,
                    } => peerdesk_net::browse::move_items(from_dir, names, to_dir),
                    Request::Places
                    | Request::List { .. }
                    | Request::MakeDir { .. }
                    | Request::MakeFile { .. }
                    | Request::Put { .. }
                    | Request::EmptyDirs { .. }
                    | Request::Get { .. } => Reply::Done,
                };
                if let Reply::Failed(why) = reply {
                    self.local.error = Some(why);
                }
                self.refresh(Side::Local, link);
            }
            Side::Remote => {
                if let Some(rx) = self.ask(link, request) {
                    self.pending.push(Pending::Edit(rx));
                } else {
                    self.remote.error = Some(self.s.fm_not_connected_retry.into());
                }
            }
        }
    }

    fn ask_delete(&mut self, side: Side, link: Option<&Arc<Link>>) {
        let items = self.pane_ref(side).picked();
        if !items.is_empty() {
            self.delete = Some(DeletePrompt::new(side, items, Self::os(side, link)));
        }
    }

    fn do_delete(&mut self, prompt: &DeletePrompt, link: Option<&Arc<Link>>) {
        for (dir, names) in group_by_dir(&prompt.items) {
            self.edit(
                prompt.side,
                Request::Delete {
                    dir,
                    names,
                    permanent: prompt.permanent(),
                },
                link,
            );
        }
        self.pane(prompt.side).selection.clear();
    }

    fn do_move(
        &mut self,
        side: Side,
        to_dir: &str,
        groups: Vec<(String, Vec<String>)>,
        link: Option<&Arc<Link>>,
    ) {
        for (from_dir, names) in groups {
            self.edit(
                side,
                Request::Move {
                    from_dir,
                    names,
                    to_dir: to_dir.to_owned(),
                },
                link,
            );
        }
    }

    /// 新建文件夹或文件：在 `target`（右键点的）所在的文件夹里，没有就在这一栏当前所在的文件夹里。
    /// 先起一个不重名的名字建出来，列表更新后选中它并进入重命名（和资源管理器一样）。
    fn new_item(
        &mut self,
        side: Side,
        folder: bool,
        target: Option<&str>,
        link: Option<&Arc<Link>>,
    ) {
        let base = if folder {
            self.s.fm_new_folder
        } else {
            self.s.fm_new_file_txt
        };
        let dir = self.dir_for(side, target);
        let listing = self
            .pane_ref(side)
            .tree
            .listing(&dir)
            .map(<[_]>::to_vec)
            .unwrap_or_default();
        let name = unique_name(base, &|n| listing.iter().any(|e| e.name == n));
        match side {
            Side::Local => match peerdesk_net::browse::make(&dir, &name, folder) {
                Reply::Failed(why) => self.local.error = Some(why),
                Reply::Places(_)
                | Reply::Dirs(_)
                | Reply::List { .. }
                | Reply::Done
                | Reply::Ready => {
                    self.reveal(Side::Local, &dir, vec![name], true, link);
                    self.refresh(Side::Local, link);
                }
            },
            Side::Remote => {
                let request = if folder {
                    Request::MakeDir {
                        dir: dir.clone(),
                        name: name.clone(),
                    }
                } else {
                    Request::MakeFile {
                        dir: dir.clone(),
                        name: name.clone(),
                    }
                };
                if let Some(rx) = self.ask(link, request) {
                    self.pending.push(Pending::Made { dir, name, rx });
                } else {
                    self.remote.error = Some(self.s.fm_not_connected_retry.into());
                }
            }
        }
    }

    /// 打开一项：文件夹进入；本机文件交给系统默认程序。
    fn open_item(&mut self, side: Side, path: &str, is_dir: bool, link: Option<&Arc<Link>>) {
        if is_dir {
            self.go(side, path.to_owned(), link);
        } else if side == Side::Local {
            if let Err(why) = super::app::open_folder(std::path::Path::new(path)) {
                self.local.error = Some(
                    self.s
                        .fm_cant_open
                        .replace("{path}", path)
                        .replace("{why}", &why),
                );
            }
        } else {
            self.note = Some(self.s.fm_open_remote_hint.into());
        }
    }

    fn open_selection(&mut self, side: Side, link: Option<&Arc<Link>>) {
        if let [one] = self.pane_ref(side).picked().as_slice() {
            self.open_item(side, &one.path(), one.is_dir, link);
        }
    }

    fn go_parent(&mut self, side: Side, link: Option<&Arc<Link>>) {
        if let Some(up) = parent(&self.pane_ref(side).path) {
            self.go(side, up, link);
        }
    }

    /// 菜单项、工具栏和快捷键共用的动作入口。`target` 是右键点的条目路径。
    fn act(
        &mut self,
        ctx: &egui::Context,
        side: Side,
        act: Act,
        target: Option<&str>,
        link: Option<&Arc<Link>>,
    ) {
        match act {
            Act::Open => self.open_selection(side, link),
            Act::SendToOther => self.send_selection(side),
            Act::Copy => self.copy(ctx, side),
            Act::Paste => {
                let into = self.dir_for(side, target);
                self.paste(side, &into);
            }
            Act::Rename => self.start_rename(side),
            Act::Delete => self.ask_delete(side, link),
            Act::NewFolder => self.new_item(side, true, target, link),
            Act::NewFile => self.new_item(side, false, target, link),
            Act::Refresh => self.refresh(side, link),
            Act::CopyPath => {
                let items = self.pane_ref(side).picked();
                let text = if items.is_empty() {
                    self.pane_ref(side).path.clone()
                } else {
                    items
                        .iter()
                        .map(Picked::path)
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                ctx.copy_text(text);
            }
            Act::Properties => {
                let pane = self.pane_ref(side);
                self.props = Some(explorer::properties(&pane.rows(), &pane.selection, self.s));
            }
        }
    }

    // ───────────────────────── 键盘 ─────────────────────────

    /// 键盘：对最后点过的那一栏。文本框有焦点（重命名、地址栏）时不处理。
    fn keys(&mut self, ctx: &egui::Context, link: Option<&Arc<Link>>) {
        if ctx.wants_keyboard_input()
            || self.menu.is_some()
            || self.delete.is_some()
            || self.props.is_some()
            || self.closing
        {
            return;
        }
        enum Cmd {
            Move(Step, bool),
            Right,
            Left,
            Open,
            Parent,
            Delete,
            Rename,
            Refresh,
            SelectAll,
            Copy,
            Paste,
        }
        if ctx.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::L)) {
            if self.focus == Side::Local || link.is_some() {
                self.pane_ui_state(self.focus).focus_address = true;
            }
            return;
        }
        let count = (self.pane_ui_state(self.focus).view_h / ROW_H)
            .floor()
            .to_isize()
            .unwrap_or(1)
            .max(1);
        let mut cmds = Vec::new();
        ctx.input_mut(|i| {
            for (key, step) in [
                (Key::ArrowDown, Step::Down),
                (Key::ArrowUp, Step::Up),
                (Key::Home, Step::First),
                (Key::End, Step::Last),
                (Key::PageDown, Step::Page(count)),
                (Key::PageUp, Step::Page(-count)),
            ] {
                if i.consume_key(Modifiers::SHIFT, key) {
                    cmds.push(Cmd::Move(step, true));
                } else if i.consume_key(Modifiers::NONE, key) {
                    cmds.push(Cmd::Move(step, false));
                }
            }
            // Cmd+↑（Finder）、Alt+↑（资源管理器）：上一级
            if i.consume_key(Modifiers::COMMAND, Key::ArrowUp)
                || i.consume_key(Modifiers::ALT, Key::ArrowUp)
                || i.consume_key(Modifiers::NONE, Key::Backspace)
            {
                cmds.push(Cmd::Parent);
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                cmds.push(Cmd::Right);
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                cmds.push(Cmd::Left);
            }
            if i.consume_key(Modifiers::NONE, Key::Enter) {
                cmds.push(Cmd::Open);
            }
            if i.consume_key(Modifiers::NONE, Key::Delete)
                || i.consume_key(Modifiers::COMMAND, Key::Backspace)
            {
                cmds.push(Cmd::Delete);
            }
            if i.consume_key(Modifiers::NONE, Key::F2) {
                cmds.push(Cmd::Rename);
            }
            if i.consume_key(Modifiers::NONE, Key::F5) {
                cmds.push(Cmd::Refresh);
            }
            if i.consume_key(Modifiers::COMMAND, Key::A) {
                cmds.push(Cmd::SelectAll);
            }
            // Ctrl/Cmd+C、V 在 egui-winit 里变成复制、粘贴事件，不再有按键
            let copy_before = i.events.len();
            i.events.retain(|e| !matches!(e, egui::Event::Copy));
            if i.events.len() != copy_before {
                cmds.push(Cmd::Copy);
            }
        });
        // 粘贴：事件带回系统剪贴板的文字，和我们复制时放进去的一样才算
        let pasted = ctx.input(|i| {
            i.events.iter().any(|e| {
                if let egui::Event::Paste(text) = e {
                    self.clip.as_ref().is_some_and(|c| *text == c.text)
                } else {
                    false
                }
            })
        });
        if pasted {
            cmds.push(Cmd::Paste);
        }
        let side = self.focus;
        for cmd in cmds {
            let rows = self.pane_ref(side).rows();
            match cmd {
                Cmd::Move(step, extend) => {
                    if let Some(path) = self.pane(side).selection.move_by(&rows, step, extend) {
                        self.pane_ui_state(side).scroll_to = Some(path);
                    }
                }
                Cmd::Right | Cmd::Left => {
                    let Some(cursor) = self.pane_ref(side).selection.cursor().map(str::to_owned)
                    else {
                        continue;
                    };
                    let nav = if matches!(cmd, Cmd::Right) {
                        arrow_right(&rows, &cursor)
                    } else {
                        arrow_left(&rows, &cursor)
                    };
                    match nav {
                        Nav::Expand(path) => self.expand(side, &path, link),
                        Nav::Collapse(path) => self.collapse(side, &path),
                        Nav::MoveTo(path) => {
                            self.pane(side).selection.select_only(&path);
                            self.pane_ui_state(side).scroll_to = Some(path);
                        }
                        Nav::Nothing => {}
                    }
                }
                Cmd::Open => self.open_selection(side, link),
                Cmd::Parent => self.go_parent(side, link),
                Cmd::Delete => self.act(ctx, side, Act::Delete, None, link),
                Cmd::Rename => self.act(ctx, side, Act::Rename, None, link),
                Cmd::Refresh => self.refresh(side, link),
                Cmd::SelectAll => self.pane(side).selection.select_all(&rows),
                Cmd::Copy => self.copy(ctx, side),
                Cmd::Paste => self.act(ctx, side, Act::Paste, None, link),
            }
        }
        // 按字母跳到名字开头匹配的第一项
        let typed: String = ctx.input(|i| {
            if i.modifiers.command || i.modifiers.alt {
                return String::new();
            }
            i.events
                .iter()
                .filter_map(|e| {
                    if let egui::Event::Text(t) = e {
                        Some(t.as_str())
                    } else {
                        None
                    }
                })
                .collect()
        });
        let now = ctx.input(|i| i.time);
        for ch in typed.chars().filter(|c| !c.is_control()) {
            let rows = self.pane_ref(side).rows();
            let pane = self.pane(side);
            if ch == ' ' && pane.ahead.push(' ', now).trim().is_empty() {
                continue;
            }
            if ch != ' ' {
                pane.ahead.push(ch, now);
            }
            let cursor = pane.selection.cursor().map(str::to_owned);
            if let Some(path) = pane.ahead.find(&rows, cursor.as_deref()) {
                pane.selection.select_only(&path);
                self.pane_ui_state(side).scroll_to = Some(path);
            }
        }
    }

    // ───────────────────────── 窗口 ─────────────────────────

    pub(super) fn has_transfers(&self) -> bool {
        !self.queue.tasks().is_empty()
    }

    /// 还没结束的传输任务数（侧栏“传输”上的数字）。
    #[must_use]
    pub fn active_transfers(&self) -> usize {
        self.queue.active_count()
    }

    /// 每帧调用：窗口关着也要跑——传输、粘贴的连接和进度窗口都不依赖文件管理窗口开不开。
    /// `sessions` 是当前的远程会话。
    pub fn show(&mut self, ctx: &egui::Context, sessions: &[Session]) {
        // 开着窗口时，选中的会话没了（只开文件的会话在窗口关掉时断开）：换成第一个
        if self.open
            && self
                .session
                .as_ref()
                .is_none_or(|t| !sessions.iter().any(|s| &s.title == t))
        {
            self.session = sessions.first().map(|s| s.title.clone());
        }
        let link = self.link(sessions).cloned();
        self.roster = sessions
            .iter()
            .map(|s| Seat {
                title: s.title.clone(),
                name: s.name.clone(),
                os: s
                    .link
                    .as_ref()
                    .map_or(PeerOs::Unknown, |l| l.peer_caps().os()),
            })
            .collect();
        self.up = sessions
            .iter()
            .filter(|s| s.link.is_some())
            .map(|s| s.title.clone())
            .collect();
        if self.demo.is_some() {
            self.up.push(DEMO_DEVICE.to_owned());
        }
        if self.open {
            // 换了连接（新会话或重连）：重新取对方的位置
            let key = link.as_ref().map(|l| Arc::as_ptr(l) as usize);
            if key != self.link_seen {
                self.link_seen = key;
                // 上一台设备还没回的请求不能落到这台的栏里
                self.pending.clear();
                self.fallback = None;
                self.remote = Pane::default();
                self.remote_ui = PaneUi::default();
                self.clip = self.clip.take().filter(|c| c.side == Side::Local);
                if let Some(rx) = self.ask(link.as_ref(), Request::Places) {
                    self.pending.push(Pending::Places(rx));
                }
            }
            self.collect(link.as_ref());
        }
        let window_link = link.clone();
        let link_of = |device: &str| -> Option<Arc<Link>> {
            if device.is_empty() {
                window_link.clone()
            } else {
                sessions
                    .iter()
                    .find(|s| s.title == device)
                    .and_then(|s| s.link.clone())
            }
        };
        if let Ok(runner) = &mut self.runner {
            if runner.tick(&mut self.queue, &link_of) {
                if let Err(e) = self.queue.save(&self.data_dir) {
                    log::warn!("保存传输记录失败：{e}");
                }
                // 传完了：刷新两栏
                if self.open {
                    self.settle_landings(link.as_ref());
                    self.refresh(Side::Local, link.as_ref());
                    self.refresh(Side::Remote, link.as_ref());
                } else {
                    self.landing.clear();
                }
            }
        }
        self.step_jobs(sessions);
        self.show_jobs(ctx);
        let busy = self.runner.as_ref().is_ok_and(Runner::busy)
            || !self.pending.is_empty()
            || !self.job_asks.is_empty()
            || self.jobs.iter().any(Job::preparing);
        if self.open {
            let builder = ViewportBuilder::default()
                .with_title(self.window_title())
                .with_inner_size([1100.0, 760.0])
                .with_min_inner_size([640.0, 420.0]);
            ctx.show_viewport_immediate(self.id, builder, |ctx, _| {
                let active = self.queue.active_count();
                if ctx.input(|i| i.viewport().close_requested()) {
                    if paste::ask_on_close(active) {
                        // 还在传：先问继续在后台传，还是结束
                        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                        self.closing = true;
                    } else {
                        self.open = false;
                    }
                }
                self.ui(ctx, sessions, link.as_ref());
                if self.closing && !paste::ask_on_close(active) {
                    self.closing = false;
                }
                if self.closing {
                    let p = Palette::of(ctx);
                    match paste_window::close_dialog(ctx, &p, self.s, active) {
                        Some(CloseChoice::Keep) => {
                            self.closing = false;
                            self.open = false;
                        }
                        Some(CloseChoice::Stop) => {
                            self.closing = false;
                            self.open = false;
                            self.stop_all();
                        }
                        Some(CloseChoice::Back) => self.closing = false,
                        None => {}
                    }
                }
            });
        }
        if busy {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    // ───────────────────────── 粘贴文件、传输列表 ─────────────────────────

    fn step_jobs(&mut self, sessions: &[Session]) {
        // 截图台：摆好的粘贴不走真连接
        if self.demo.is_some() {
            return;
        }
        let now = Instant::now();
        let mut asks: Vec<(u64, Option<Arc<Link>>)> = Vec::new();
        for job in &mut self.jobs {
            let state = match sessions.iter().find(|s| s.title == job.device) {
                Some(session) => paste::link_state(
                    &session.phase,
                    session.link.is_some(),
                    true,
                    &job.name,
                    self.s,
                ),
                None => paste::LinkState::Ended(self.s.xfer_session_gone.to_owned()),
            };
            if job.step(now, &state) == paste::Step::AskPlaces {
                let link = sessions
                    .iter()
                    .find(|s| s.title == job.device)
                    .and_then(|s| s.link.clone());
                asks.push((job.id, link));
            }
        }
        for (id, link) in asks {
            match self.ask(link.as_ref(), Request::Places) {
                Some(rx) => self.job_asks.push((id, rx)),
                None => self.job_replied(id, Err("起不了传输线程".to_owned())),
            }
        }
        use std::sync::mpsc::TryRecvError::{Disconnected, Empty};
        for (id, rx) in std::mem::take(&mut self.job_asks) {
            match rx.try_recv() {
                Ok(Ok(Reply::Places(places))) => self.job_replied(id, Ok(places)),
                Ok(Ok(Reply::Failed(why)) | Err(why)) => self.job_replied(id, Err(why)),
                Ok(Ok(other)) => self.job_replied(id, Err(format!("对方的答复不对：{other:?}"))),
                Err(Empty) => self.job_asks.push((id, rx)),
                Err(Disconnected) => {
                    self.job_replied(id, Err("对方没有回答，连接可能断了".to_owned()));
                }
            }
        }
        // 窗口关了、任务也都结束的粘贴不用再留着
        let queue = &self.queue;
        self.jobs.retain(|j| {
            !(j.dismissed
                && !j.preparing()
                && j.tasks
                    .iter()
                    .all(|id| queue.get(*id).is_none_or(|t| t.state.finished())))
        });
    }

    /// 对方回答了位置：入队（每个文件夹一个上传任务，走这台设备）。
    fn job_replied(&mut self, id: u64, reply: Result<Vec<peerdesk_core::browse::Place>, String>) {
        let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) else {
            return;
        };
        let Some(groups) = job.on_places(reply) else {
            return;
        };
        let (device, dest) = (job.device.clone(), job.dest.clone().unwrap_or_default());
        let mut ids = Vec::new();
        for (dir, names) in groups {
            let task = self
                .queue
                .add(Direction::Upload, PathBuf::from(dir), dest.clone(), names);
            self.queue.set_device(task, &device);
            ids.push(task);
        }
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
            job.tasks = ids;
        }
    }

    /// 画粘贴的传输窗口（没关的）。
    fn show_jobs(&mut self, ctx: &egui::Context) {
        if self.jobs.iter().all(|j| j.dismissed) {
            return;
        }
        let p = Palette::of(ctx);
        let (up, names) = (self.up.clone(), self.names.clone());
        let is_up = |d: &str| d.is_empty() || up.iter().any(|u| u == d);
        let name_of = |d: &str| {
            names
                .iter()
                .find(|(t, _)| t == d)
                .map_or_else(|| d.to_owned(), |(_, n)| n.clone())
        };
        let view = paste_window::View {
            p: &p,
            s: self.s,
            now: Instant::now(),
            up: &is_up,
            name_of: &name_of,
            expanded: &self.expanded,
        };
        let mut acts = Vec::new();
        for job in self.jobs.iter().filter(|j| !j.dismissed) {
            // 视图顺序跟随队列，置顶和移动后不再显示最初的粘贴顺序。
            let tasks: Vec<_> = self
                .queue
                .tasks()
                .iter()
                .filter(|t| job.tasks.contains(&t.id))
                .collect();
            acts.extend(paste_window::job_window(ctx, &view, job, &tasks));
        }
        self.apply(acts);
    }

    /// 主窗口“传输”页：所有任务的列表（和粘贴窗口、文件管理底部是同一份数据）。
    pub fn transfers_list(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let (up, names) = (self.up.clone(), self.names.clone());
        let is_up = |d: &str| d.is_empty() || up.iter().any(|u| u == d);
        let name_of = |d: &str| {
            names
                .iter()
                .find(|(t, _)| t == d)
                .map_or_else(|| d.to_owned(), |(_, n)| n.clone())
        };
        let view = paste_window::View {
            p,
            s: self.s,
            now: Instant::now(),
            up: &is_up,
            name_of: &name_of,
            expanded: &self.expanded,
        };
        let tasks: Vec<&super::transfers::Task> = self.queue.tasks().iter().collect();
        let acts = paste_window::list(ui, &view, &tasks);
        self.apply(acts);
    }

    /// 界面上点的事：取消、重试、清除、打开文件夹、关粘贴窗口。
    fn apply(&mut self, acts: Vec<paste_window::Action>) {
        use paste_window::Action;
        for act in acts {
            match act {
                Action::Cancel(id) => {
                    if let Ok(r) = &mut self.runner {
                        r.cancel(&mut self.queue, id);
                    }
                }
                Action::ToTop(id) => self.queue.to_top(id),
                Action::MoveUp(id) => self.queue.move_up(id),
                Action::Toggle(id) => {
                    if !self.expanded.remove(&id) {
                        self.expanded.insert(id);
                    }
                }
                Action::CancelAll(ids) => {
                    if let Ok(r) = &mut self.runner {
                        for id in ids {
                            r.cancel(&mut self.queue, id);
                        }
                    }
                }
                Action::Retry(id) => {
                    if let Some(new) = self.queue.retry(id) {
                        for task in self.jobs.iter_mut().flat_map(|job| &mut job.tasks) {
                            if *task == id {
                                *task = new;
                            }
                        }
                        for landing in self.landing.iter_mut().filter(|item| item.task == id) {
                            landing.task = new;
                        }
                        if self.expanded.remove(&id) {
                            self.expanded.insert(new);
                        }
                    }
                }
                Action::ClearDone => {
                    self.queue.clear_finished();
                    self.expanded.retain(|id| self.queue.get(*id).is_some());
                    self.jobs.retain(|job| {
                        !matches!(job.stage, paste::Stage::Queued)
                            || job.tasks.iter().any(|id| self.queue.get(*id).is_some())
                    });
                    if let Err(e) = self.queue.save(&self.data_dir) {
                        log::warn!("保存传输记录失败：{e}");
                    }
                }
                Action::OpenFolder(path) => {
                    if let Err(why) = super::app::open_folder(&path) {
                        self.note = Some(why);
                    }
                }
                Action::CloseJob(id) => {
                    if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
                        job.dismissed = true;
                    }
                }
                Action::RetryJob(id) => {
                    if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
                        job.restart(Instant::now());
                    }
                }
            }
        }
    }

    /// 结束这台设备上没传完的任务（关远程画面窗口时选了“结束传输并关闭”）。
    pub fn stop_device(&mut self, device: &str) {
        let ids = self.queue.active_ids_on(device);
        self.apply(vec![paste_window::Action::CancelAll(ids)]);
        for job in self
            .jobs
            .iter_mut()
            .filter(|j| j.device == device && j.preparing())
        {
            job.stage = paste::Stage::Failed(paste::Why::Ended(self.s.xfer_cancelled.to_owned()));
        }
    }

    /// 结束全部没传完的任务（关窗口时选了“结束传输并关闭”）。
    pub fn stop_all(&mut self) {
        let ids = self.queue.active_ids();
        self.apply(vec![paste_window::Action::CancelAll(ids)]);
        for job in &mut self.jobs {
            if job.preparing() {
                job.stage =
                    paste::Stage::Failed(paste::Why::Ended(self.s.xfer_cancelled.to_owned()));
            }
        }
    }

    fn ui(&mut self, ctx: &egui::Context, sessions: &[Session], link: Option<&Arc<Link>>) {
        let p = Palette::of(ctx);
        // 从系统资源管理器 / 访达拖进来的文件：上传到对方当前目录
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        for path in dropped {
            if let (Some(dir), Some(name)) = (path.parent(), path.file_name()) {
                let remote = self.remote.path.clone();
                self.enqueue(
                    Direction::Upload,
                    &dir.display().to_string(),
                    &remote,
                    vec![name.to_string_lossy().into_owned()],
                );
            }
        }
        self.keys(ctx, link);

        // 窗口标题跟着当前会话：对方的名字、系统、设备码
        let title = self.window_title();
        if title != self.title_shown {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title_shown = title;
        }

        // 连接进度、没连上的原因：点“文件”不弹远程画面窗口，用户只能在这里看到
        if let Some(current) = self
            .session
            .as_deref()
            .and_then(|t| sessions.iter().find(|s| s.title == t))
            .filter(|s| !matches!(s.phase, super::state::ViewPhase::Connected { .. }))
        {
            let mut click = None;
            egui::TopBottomPanel::top("files-banner")
                .show_separator_line(false)
                .show(ctx, |ui| {
                    click =
                        super::tool_banner::show(ui, &p, self.s, &current.phase, &current.title);
                });
            if click.is_some() {
                self.open = false;
            }
        }

        let s = self.s;
        let pending = !self.queue.tasks().is_empty();

        let connected = self.session.is_some() && link.is_some();
        if let Some(target) = session_nav::rail(ctx, &p, s, Tool::Files, connected) {
            self.switch = self.session.clone().map(|device| (device, target));
            self.session_tools = false;
        }
        egui::TopBottomPanel::top("files-tools")
            .exact_height(54.)
            .show_separator_line(true)
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(14, 7)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    if super::theme::quiet_icon(
                        ui,
                        &p,
                        if self.session_tools {
                            icon::CARET_LEFT
                        } else {
                            icon::DOTS_THREE
                        },
                        s.more_menu,
                    )
                    .clicked()
                    {
                        self.session_tools = !self.session_tools;
                    }
                    ui.separator();
                    if self.session_tools {
                        for (target, glyph, label) in [
                            ("desktop", icon::DESKTOP, s.remote_control),
                            ("terminal", icon::TERMINAL_WINDOW, s.row_terminal),
                        ] {
                            if ui
                                .add_enabled(
                                    self.session.is_some() && link.is_some(),
                                    egui::Button::new(format!("{glyph}  {label}"))
                                        .frame_when_inactive(false),
                                )
                                .clicked()
                            {
                                self.switch = self.session.clone().map(|device| (device, target));
                                self.session_tools = false;
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(format!("{}  {}", icon::X, s.close))
                                            .color(p.problem.text),
                                    )
                                    .frame_when_inactive(false),
                                )
                                .clicked()
                            {
                                self.session_tools = false;
                                if paste::ask_on_close(self.queue.active_count()) {
                                    self.closing = true;
                                } else {
                                    self.open = false;
                                }
                            }
                        });
                        return;
                    }
                    if !session_nav::has_rail(ctx) {
                        if let Some(target) =
                            session_nav::shortcuts(ui, &p, s, Tool::Files, connected)
                        {
                            self.switch = self.session.clone().map(|device| (device, target));
                        }
                    }
                    let session = self.session.as_deref();
                    let label = session
                        .and_then(|title| {
                            self.roster
                                .iter()
                                .find(|item| item.title == title && !item.name.is_empty())
                        })
                        .map_or_else(
                            || session.map_or(s.fm_title_peer, device_code),
                            |item| item.name.as_str(),
                        );
                    let title_w = (ui.available_width() - 368.).clamp(118., 360.);
                    let weight = super::theme::Weight::Semibold;
                    let size = if title_w < 164. {
                        font::BODY
                    } else {
                        font::SUBTITLE
                    };
                    let shown = super::theme::middle_ellipsis(
                        ui,
                        label,
                        title_w,
                        super::theme::font_id(size, weight),
                    );
                    ui.scope(|ui| {
                        ui.set_max_width(title_w);
                        ui.add(
                            egui::Label::new(super::theme::text(shown, size, weight)).truncate(),
                        )
                        .on_hover_text(session.unwrap_or(label));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let side = self.focus;
                        let selected = self.pane_ref(side).picked();
                        let online = link.is_some() && !self.remote.path.is_empty();
                        let (arrow, caption, tip) = match side {
                            Side::Local => (icon::UPLOAD_SIMPLE, s.fm_send_file, s.fm_upload_tip),
                            Side::Remote => {
                                (icon::DOWNLOAD_SIMPLE, s.fm_receive_file, s.fm_download_tip)
                            }
                        };
                        if super::theme::primary_button(
                            ui,
                            &p,
                            &format!("{arrow}  {caption}"),
                            ControlSize::Medium,
                            online && !selected.is_empty(),
                        )
                        .on_disabled_hover_text(if online { s.fm_none } else { s.fm_offline })
                        .on_hover_text(tip)
                        .clicked()
                        {
                            self.send_selection(side);
                        }
                        let history = if s.lang == super::i18n::Lang::Zh {
                            "传输记录"
                        } else {
                            s.nav_transfers
                        };
                        if ui
                            .add(
                                egui::Button::new(format!(
                                    "{}  {history}",
                                    icon::CLOCK_COUNTER_CLOCKWISE
                                ))
                                .frame_when_inactive(false),
                            )
                            .clicked()
                        {
                            self.history = Some(!self.history.unwrap_or(pending));
                        }
                        let clear = !selected.is_empty();
                        let caption = if clear {
                            format!("{} {}  {}", s.fm_p_selected, selected.len(), icon::X)
                        } else {
                            s.sc_select_all.to_owned()
                        };
                        if ui
                            .add_enabled(
                                (side == Side::Local || link.is_some())
                                    && self.pane_ref(side).rename.is_none(),
                                egui::Button::new(caption)
                                    .frame_when_inactive(false)
                                    .min_size(egui::vec2(0., size::CONTROL_SMALL)),
                            )
                            .clicked()
                        {
                            if clear {
                                self.pane(side).selection.clear();
                            } else {
                                let rows = self.pane_ref(side).rows();
                                self.pane(side).selection.select_all(&rows);
                            }
                        }
                    });
                })
            });
        if self.history.unwrap_or(pending) || self.runner.is_err() {
            egui::TopBottomPanel::bottom("files-transfers")
                .resizable(true)
                .default_height((ctx.available_rect().height() * 0.32).clamp(108., 210.))
                // Preserve a complete row even with two lines of navigation.
                .height_range(100.0..=(ctx.available_rect().height() - 236.).max(100.0))
                .frame(
                    egui::Frame::new()
                        .fill(p.surface)
                        .stroke(egui::Stroke::new(size::LINE, p.line_strong))
                        .inner_margin(pad(space::S16, space::S10)),
                )
                .show(ctx, |ui| self.transfers_ui(ui, &p));
        }

        self.drop_why = None;
        // 两栏共用同一工作面，中央细线区分本机与远端。
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .inner_margin(pad(space::S4, space::S4)),
            )
            .show(ctx, |ui| {
                let bounds = ui.available_rect_before_wrap();
                ui.painter().vline(
                    bounds.center().x,
                    bounds.y_range(),
                    egui::Stroke::new(size::LINE, p.line),
                );
                ui.columns(2, |cols| {
                    if let [left, right] = cols {
                        for (col, side) in [(left, Side::Local), (right, Side::Remote)] {
                            let height = col.available_height();
                            egui::Frame::new()
                                .fill(p.surface)
                                .inner_margin(pad(space::S12, space::S12))
                                .show(col, |ui| {
                                    ui.set_min_height(height - 2.0 * space::S12);
                                    self.pane_ui(ui, &p, side, link);
                                });
                        }
                    }
                });
            });

        self.menu_ui(ctx, &p, link);
        self.delete_ui(ctx, &p, link);
        self.props_ui(ctx, &p);
        self.drag_image(ctx, &p);
    }

    /// 现在的窗口标题：选中了会话就带上对方的名字、系统和设备码，没有就是原来的“PeerDesk — 文件管理”。
    fn window_title(&self) -> String {
        let Some(title) = self.session.as_deref() else {
            return self.s.fm_title.to_owned();
        };
        let seat = self.roster.iter().find(|s| s.title == title);
        let os = seat
            .filter(|s| s.os != PeerOs::Unknown)
            .map(|s| super::assistant::os_label(s.os, self.s));
        window_title(
            self.s.fm_title_peer,
            seat.map_or("", |s| s.name.as_str()),
            os,
            device_code(title),
            (self.s.fm_os_open, self.s.fm_os_close),
        )
    }

    /// 拖动时跟着鼠标的“拖影”：图标、第一项的名字，多于一项时带个数。
    fn drag_image(&self, ctx: &egui::Context, p: &Palette) {
        let Some(dragged) = egui::DragAndDrop::payload::<Dragged>(ctx) else {
            return;
        };
        let Some(pos) = ctx.pointer_interact_pos() else {
            return;
        };
        egui::Area::new(egui::Id::new("files-drag-image"))
            .order(egui::Order::Tooltip)
            .fixed_pos(pos + egui::vec2(14.0, 14.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let first_dir = dragged.items.first().is_some_and(|i| i.is_dir);
                        ui.label(if first_dir { icon::FOLDER } else { icon::FILE });
                        ui.label(dragged.image_text(self.s));
                        if let Some(why) = self.drop_why {
                            ui.label(RichText::new(why).color(p.problem.text));
                        }
                        if dragged.items.len() > 1 {
                            ui.label(
                                RichText::new(format!(" {} ", dragged.items.len()))
                                    .color(p.on_ink)
                                    .background_color(p.ink)
                                    .strong(),
                            );
                        }
                    });
                });
            });
    }
}

impl FilesWindow {
    fn pane_header(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        side: Side,
        link: Option<&Arc<Link>>,
    ) {
        let title = match side {
            Side::Local => self.s.fm_local,
            Side::Remote => self.s.fm_remote,
        };
        let focused = self.focus == side;
        let connected = side == Side::Local || link.is_some();
        let device = if side == Side::Local {
            icon::DESKTOP
        } else {
            icon::MONITOR
        };
        ui.horizontal(|ui| {
            let (rect, _) = ui
                .allocate_exact_size(egui::Vec2::splat(size::CONTROL_SMALL), egui::Sense::hover());
            let t = super::theme::transition(ui, ui.id().with(("active-pane", title)), focused);
            ui.painter().rect_filled(
                rect,
                radius::CONTROL,
                super::theme::lerp(p.row_hover, p.accent.soft, t),
            );
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                device,
                egui::FontId::proportional(font::ICON),
                super::theme::lerp(p.muted, p.accent.text, t),
            );
            let heading = super::theme::text(title, font::SUBTITLE, super::theme::Weight::Semibold)
                .color(p.ink);
            if side == Side::Remote && self.roster.len() > 1 {
                // 连着好几台设备时，“对方”是个下拉：在这里换设备（窗口标题跟着变）
                self.peer_picker(ui, heading);
            } else {
                ui.add(egui::Label::new(heading).truncate())
                    .on_hover_text(title);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.pane_ref(side).loading {
                    ui.add(egui::Spinner::new());
                }
                if side == Side::Remote
                    && link.is_none()
                    && (self.remote.tree.has_root() || self.remote.error.is_some())
                {
                    self.remote_notice(ui, p, link);
                }
                // 长路径会在中间省略。把当前文件夹单独放在栏头，
                // 深目录、网络共享和两个同名上级路径都可以直接核对。
                if connected && !self.pane_ref(side).loading && ui.available_width() > 72. {
                    let path = &self.pane_ref(side).path;
                    let name = path
                        .trim_end_matches(['/', '\\'])
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or_default();
                    if !name.is_empty() && name != path {
                        let weight = super::theme::Weight::Regular;
                        let shown = super::theme::middle_ellipsis(
                            ui,
                            name,
                            ui.available_width() - space::S4,
                            super::theme::font_id(font::SMALL, weight),
                        );
                        ui.add(
                            egui::Label::new(
                                super::theme::text(shown, font::SMALL, weight).color(p.muted),
                            )
                            .truncate(),
                        )
                        .on_hover_text(path);
                    }
                }
            });
        });
        // 地址框与工具在宽栏合并，窄栏为可编辑路径单独留出一行。
        let mut typed = self.pane_ref(side).addr_text().to_owned();
        let compact = ui.available_width() < 430.;
        let address = |ui: &mut egui::Ui, value: &mut String, width| {
            let id = ui.make_persistent_id(("address", title));
            let font = egui::FontId::proportional(font::SMALL);
            let editing = ui.memory(|m| m.has_focus(id));
            let mut shortened = false;
            // 仅改变显示，路径本身仍完整交给 TextEdit。第一次点入被省略的
            // 路径时选中全文，避免把省略号的字形位置当成实际的插入点。
            let mut layout = |ui: &egui::Ui, buffer: &dyn egui::TextBuffer, available: f32| {
                let shown =
                    super::theme::middle_ellipsis(ui, buffer.as_str(), available, font.clone());
                shortened = shown != buffer.as_str();
                ui.painter().layout_no_wrap(shown, font.clone(), p.ink)
            };
            let field = egui::TextEdit::singleline(value)
                .font(font.clone())
                .background_color(if connected { p.bg } else { p.surface })
                .margin(pad(space::S8, space::S8))
                .id(id)
                .desired_width(width);
            let edit = ui.add_enabled(
                connected,
                if editing {
                    field
                } else {
                    field.layouter(&mut layout)
                },
            );
            let reveal = edit.gained_focus() && shortened;
            (edit, reveal)
        };
        let (edit, reveal) = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S4;
                // 预置位置
                let places = self.pane(side).places.clone();
                let compact_places = !compact && ui.available_width() < 530.;
                ui.add_enabled_ui(connected && !places.is_empty(), |ui| {
                    egui::ComboBox::from_id_salt(("places", title))
                        .width(if compact_places { space::S48 } else { 76. })
                        .selected_text(if compact_places {
                            icon::FOLDER_OPEN
                        } else {
                            self.s.fm_places
                        })
                        .show_ui(ui, |ui| {
                            for place in &places {
                                if ui
                                    .selectable_label(
                                        false,
                                        format!("{}  {}", place.label, place.path),
                                    )
                                    .clicked()
                                {
                                    self.go(side, place.path.clone(), link);
                                }
                            }
                        })
                        .response
                        .on_hover_text(self.s.fm_places);
                });
                let input = (!compact)
                    .then(|| address(ui, &mut typed, (ui.available_width() - 164.).max(120.)));
                if compact {
                    ui.add_space((ui.available_width() - 148.).max(0.));
                }
                ui.add_enabled_ui(connected, |ui| {
                    let button = |ui: &mut egui::Ui, icon, tip| {
                        super::theme::quiet_icon(ui, p, icon, tip).clicked()
                    };
                    if ui
                        .add_enabled_ui(parent(&self.pane_ref(side).path).is_some(), |ui| {
                            button(ui, icon::ARROW_UP, self.s.fm_up_tip)
                        })
                        .inner
                    {
                        self.go_parent(side, link);
                    }
                    if button(ui, icon::ARROWS_CLOCKWISE, self.s.fm_refresh_tip) {
                        self.refresh(side, link);
                    }
                    if button(ui, icon::FOLDER_PLUS, self.s.fm_new_folder) {
                        self.new_item(side, true, None, link);
                    }
                    if button(ui, icon::FILE_PLUS, self.s.fm_new_file) {
                        self.new_item(side, false, None, link);
                    }
                });
                input
            })
            .inner
            .unwrap_or_else(|| address(ui, &mut typed, f32::INFINITY));
        if (std::mem::take(&mut self.pane_ui_state(side).focus_address) || reveal) && connected {
            edit.request_focus();
            let mut state = egui::TextEdit::load_state(ui.ctx(), edit.id).unwrap_or_default();
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(typed.chars().count()),
                )));
            state.store(ui.ctx(), edit.id);
        }
        if edit.has_focus() {
            self.focus = side;
        }
        if connected {
            ui.painter().rect_stroke(
                edit.rect,
                radius::CONTROL,
                if edit.has_focus() {
                    egui::Stroke::new(size::LINE_STRONG, p.ring)
                } else {
                    egui::Stroke::new(size::LINE, p.line)
                },
                egui::StrokeKind::Inside,
            );
            let shortcut = ui
                .ctx()
                .format_shortcut(&egui::KeyboardShortcut::new(Modifiers::COMMAND, Key::L));
            edit.clone()
                .on_hover_text(format!("{}  ·  {shortcut}\n{typed}", self.s.fm_p_where));
        }
        if self.pane_ref(side).tree.truncated {
            ui.label(RichText::new(self.s.fm_too_many).color(p.relay.text));
        }
        if side == Side::Remote && link.is_some() {
            self.remote_notice(ui, p, link);
        }
        if edit.changed() {
            self.pane(side).edit_addr(typed.clone());
        }
        let (enter, esc) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        if esc && (edit.has_focus() || edit.lost_focus()) {
            self.pane(side).cancel_addr();
            edit.surrender_focus();
        } else if edit.lost_focus() && enter {
            let target = typed.trim().to_owned();
            if !target.is_empty() {
                self.go(side, target, link);
            }
            // 本机栏当场就知道结果：去不了就把光标留在栏里
            if self.pane(side).addr.is_some() && self.pane(side).error.is_some() {
                edit.request_focus();
            }
        } else if !edit.has_focus() {
            self.pane(side).addr_blurred();
        }
        if let Some(err) = self.pane(side).error.clone() {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if super::theme::quiet_icon(ui, p, icon::X, self.s.xfer_close).clicked() {
                        self.pane(side).error = None;
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = space::S4;
                        let shown = super::theme::middle_ellipsis(
                            ui,
                            &folder_error(&err, self.s).replace('\n', " "),
                            ui.available_width(),
                            egui::FontId::proportional(font::BODY),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(shown).size(font::BODY).color(p.problem.text),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&err);
                        if let Some(hint) = explorer::error_hint(&err, side, self.s) {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(hint).size(font::SMALL).color(p.muted),
                                )
                                .wrap(),
                            );
                        }
                    });
                });
            });
        }
    }

    /// 对方栏的提示：没有会话、连接还没好或对方不支持、对方版本旧（原来在窗口顶栏，现在跟着对方栏）。
    fn remote_notice(&self, ui: &mut egui::Ui, p: &Palette, link: Option<&Arc<Link>>) {
        let notice = if self.roster.is_empty() {
            Some((self.s.fm_need_session, p.muted))
        } else if link.is_none() {
            Some((self.s.fm_old_or_offline, p.relay.text))
        } else if !Self::ops(Side::Remote, link) {
            Some((self.s.fm_old_ops, p.relay.text))
        } else {
            None
        };
        if let Some((message, color)) = notice.filter(|_| {
            link.is_some() || self.remote.tree.has_root() || self.remote.error.is_some()
        }) {
            let shown = if link.is_none() {
                self.s.fm_not_connected_big
            } else {
                message
            };
            ui.add(
                egui::Label::new(RichText::new(shown).size(font::SMALL).color(color)).truncate(),
            )
            .on_hover_text(message);
        }
        if let Some(note) = &self.note {
            ui.add(egui::Label::new(RichText::new(note).color(p.relay.text)).truncate())
                .on_hover_text(note);
        }
    }

    /// 一台会话在下拉里的写法：名字（系统）设备码。
    fn seat_text(&self, seat: &Seat) -> String {
        let os = (seat.os != PeerOs::Unknown).then(|| super::assistant::os_label(seat.os, self.s));
        window_title(
            "",
            &seat.name,
            os,
            device_code(&seat.title),
            (self.s.fm_os_open, self.s.fm_os_close),
        )
        .trim_start_matches(" - ")
        .trim()
        .to_owned()
    }

    /// 对方栏标题上的下拉：连着好几台设备时在这里换。
    fn peer_picker(&mut self, ui: &mut egui::Ui, heading: RichText) {
        let current = self
            .roster
            .iter()
            .find(|s| Some(s.title.as_str()) == self.session.as_deref())
            .map(|s| self.seat_text(s))
            .unwrap_or_default();
        let mut chosen = None;
        egui::ComboBox::from_id_salt("files-session")
            .width(74.)
            .selected_text(heading)
            .show_ui(ui, |ui| {
                for seat in &self.roster {
                    let on = Some(seat.title.as_str()) == self.session.as_deref();
                    if ui.selectable_label(on, self.seat_text(seat)).clicked() {
                        chosen = Some(seat.title.clone());
                    }
                }
            })
            .response
            .on_hover_text(format!("{}：{current}", self.s.fm_peer_device));
        if let Some(title) = chosen {
            self.session = Some(title);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn pane_ui(&mut self, ui: &mut egui::Ui, p: &Palette, side: Side, link: Option<&Arc<Link>>) {
        let title = match side {
            Side::Local => self.s.fm_local,
            Side::Remote => self.s.fm_remote,
        };
        let pane_rect = ui.max_rect();
        if ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(pane_rect) {
            self.focus = side;
        }
        // 键盘文件操作作用于当前栏。整栏标线在路径很长时也能看清。
        let active = self.focus == side;
        ui.painter().hline(
            pane_rect.x_range(),
            pane_rect.top(),
            egui::Stroke::new(
                size::LINE_STRONG,
                if active { p.accent.solid } else { p.line },
            ),
        );
        ui.add_space(space::S4);
        self.pane_header(ui, p, side, link);

        let rows = self.pane_ref(side).rows();
        let sel = self.pane_ref(side).selection.clone();
        let root = self.pane_ref(side).path.clone();
        let loading = self.pane_ref(side).loading;
        let ops = Self::ops(side, link);
        let windows = self.is_windows(side, link);
        let focused = self.focus == side;
        let dragged = egui::DragAndDrop::payload::<Dragged>(ui.ctx());
        let sort = self.pane_ref(side).tree.sort();
        let width = ui.available_width();
        // Below this width the size and date move under the name. Column
        // buttons keep their existing sort actions in both arrangements.
        let stacked = width < 420.;
        let compact_time = width < 462.;
        let (size_w, time_w) = if width < 350. {
            (68.0, 72.0)
        } else if compact_time {
            (68.0, 102.0)
        } else {
            (SIZE_W, TIME_W)
        };
        let checkable = width >= 274.;
        let right_gap = if checkable { space::S28 } else { 0. };
        let name_w = (width - size_w - time_w - right_gap).max(72.0);
        let mut events: Vec<RowEvent> = Vec::new();

        // 列标题：点一下按这一列排，再点翻转
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (key, text, w) in [
                (SortKey::Name, self.s.fm_col_name, name_w),
                (SortKey::Size, self.s.fm_col_size, size_w),
                (SortKey::Modified, self.s.fm_col_modified, time_w),
            ] {
                let (rect, r) =
                    ui.allocate_exact_size(egui::vec2(w, space::S28), egui::Sense::click());
                let mark = sort.mark(key).map(|asc| {
                    if asc {
                        icon::CARET_UP
                    } else {
                        icon::CARET_DOWN
                    }
                });
                r.widget_info(|| {
                    egui::WidgetInfo::selected(egui::WidgetType::Button, true, mark.is_some(), text)
                });
                let h = super::theme::transition(ui, r.id.with("column"), r.hovered());
                ui.painter()
                    .rect_filled(rect, radius::CONTROL, p.hover.gamma_multiply(h));
                if r.has_focus() {
                    ui.painter().rect_stroke(
                        rect,
                        radius::CONTROL,
                        egui::Stroke::new(size::LINE_STRONG, p.ring),
                        egui::StrokeKind::Inside,
                    );
                }
                let (text, color) = match mark {
                    Some(m) => (format!("{text}  {m}"), p.accent.text),
                    None => (text.to_owned(), p.muted),
                };
                ui.painter().text(
                    rect.left_center() + egui::vec2(6.0, 0.0),
                    Align2::LEFT_CENTER,
                    text,
                    egui::FontId::proportional(font::SMALL),
                    color,
                );
                if r.on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(self.s.fm_sort_tip)
                    .clicked()
                {
                    events.push(RowEvent::Sort(key));
                }
            }
        });
        ui.painter().hline(
            pane_rect.x_range(),
            ui.cursor().top(),
            egui::Stroke::new(1.0_f32, p.line_soft),
        );

        // 列表
        let mut rename = self.pane(side).rename.take();
        let mut rename_act: Option<bool> = None; // Some(true) 提交 / Some(false) 取消
        let mut blurred = false;
        let mut content_top = 0.0f32;
        let mut hovered_folder: Option<(String, bool)> = None;
        let mut why_not: Option<&'static str> = None;
        let mut band_rect: Option<egui::Rect> = None;
        let listing_for_rename = rename
            .as_ref()
            .and_then(|r| self.pane_ref(side).tree.listing(&r.dir).map(<[_]>::to_vec))
            .unwrap_or_default();
        // 列表整块背景：先于行和滚动区注册，行在它上面；空白处的点击、右键、框选都落在它上
        let bg = ui.interact(
            ui.available_rect_before_wrap(),
            egui::Id::new(("list-bg", title)),
            egui::Sense::click_and_drag(),
        );
        let mut area = egui::ScrollArea::vertical()
            .id_salt(("list", title))
            .auto_shrink([false, false])
            // 拖动内容不滚动：空白处按住拖是框选（滚轮和滚动条照常）
            .scroll_source(
                egui::scroll_area::ScrollSource::MOUSE_WHEEL
                    | egui::scroll_area::ScrollSource::SCROLL_BAR,
            );
        // 方向键、按字母跳转选中的项要滚到看得见
        let h = ui.available_height().max(ROW_H);
        let st = self.pane_ui_state(side);
        let y = st.scroll_y;
        let resized = (st.view_h - h).abs() > 1.;
        // A smaller viewport may no longer contain the focused row, for
        // example after a window rotation while renaming a file.
        let want = st.scroll_to.take().or_else(|| {
            if !resized {
                return None;
            }
            if let Some(edit) = &rename {
                return Some(child(&edit.dir, &edit.from));
            }
            sel.cursor().map(str::to_owned)
        });
        if let Some(idx) = want.and_then(|path| {
            rows.iter()
                .position(|r| r.item().is_some_and(|item| item.path == path))
        }) {
            let top = idx.to_f32().unwrap_or(0.0) * ROW_H;
            if top < y {
                area = area.vertical_scroll_offset(top);
            } else if top + ROW_H > y + h {
                area = area.vertical_scroll_offset(top + ROW_H - h);
            }
        }
        let band_state = self.pane_ui_state(side).band.clone();
        let mut new_band: Option<Option<Band>> = None;
        let mut band_hits: Option<Vec<usize>> = None;
        // show_rows 在进入闭包前就用父级行距计算可见范围。键盘滚动、框选和绘制共用 ROW_H。
        let old_spacing = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = 0.;
        let out = area.show_rows(ui, ROW_H, rows.len(), |ui, range| {
            let row_w = ui.available_width();
            content_top = ui.cursor().top() - range.start.to_f32().unwrap_or(0.0) * ROW_H;
            for index in range.clone() {
                let Some(row) = rows.get(index) else { continue };
                let item = match row {
                    Row::Item(item) => item,
                    Row::Note { depth, note } => {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(row_w, ROW_H), egui::Sense::hover());
                        let (text, color) = match note {
                            Note::Loading => (self.s.fm_loading.to_owned(), p.muted),
                            Note::Empty => (self.s.fm_empty_folder.to_owned(), p.muted),
                            Note::Failed(why) => {
                                (self.s.fm_open_failed.replace("{why}", why), p.problem.text)
                            }
                        };
                        ui.painter().text(
                            egui::pos2(
                                rect.left() + 30.0 + depth.to_f32().unwrap_or(0.0) * INDENT,
                                rect.center().y,
                            ),
                            Align2::LEFT_CENTER,
                            text,
                            egui::FontId::proportional(font::SMALL),
                            color,
                        );
                        continue;
                    }
                };
                let (rect, r) =
                    ui.allocate_exact_size(egui::vec2(row_w, ROW_H), egui::Sense::click_and_drag());
                let selected = sel.contains(&item.path);
                let cy = rect.center().y;
                let metadata = if stacked { 0. } else { time_w + size_w };
                let name_right = rect.right() - right_gap - metadata - space::S8;
                let indent = item.depth.to_f32().unwrap_or(0.0) * INDENT;
                let mut x = rect.left() + space::S6 + indent.min((name_w - 102.).max(0.));
                // 底色：选中、悬停、可以放的文件夹
                let mut stroke = None;
                if let Some(d) = dragged
                    .as_deref()
                    .filter(|_| item.entry.dir && ui.rect_contains_pointer(rect))
                {
                    match drop_on(d, side, &item.path, ops, self.s) {
                        DropPlan::Transfer { .. } | DropPlan::Move { .. } => {
                            hovered_folder = Some((item.path.clone(), true));
                            ui.painter().rect_filled(rect, 0.0, p.direct.soft);
                            stroke = Some(p.direct.solid);
                        }
                        DropPlan::No(why) => {
                            hovered_folder = Some((item.path.clone(), false));
                            why_not = why;
                        }
                    }
                } else if selected {
                    ui.painter().rect_filled(
                        rect,
                        radius::CONTROL,
                        if focused { p.accent.soft } else { p.hover },
                    );
                    if focused {
                        let marker = egui::Rect::from_center_size(
                            rect.left_center() + egui::vec2(1.5, 0.),
                            egui::vec2(3., space::S20),
                        );
                        ui.painter()
                            .rect_filled(marker, radius::CONTROL, p.accent.solid);
                    }
                } else if ui.is_rect_visible(rect) {
                    let over = super::theme::transition(
                        ui,
                        r.id.with("file-over"),
                        r.hovered() && dragged.is_none(),
                    );
                    ui.painter().rect_filled(
                        rect,
                        radius::CONTROL,
                        p.row_hover.gamma_multiply(over),
                    );
                }
                if let Some(color) = stroke {
                    ui.painter().rect_stroke(
                        rect.shrink(0.5),
                        0.0,
                        egui::Stroke::new(1.5_f32, color),
                        egui::StrokeKind::Inside,
                    );
                } else if r.has_focus()
                    || (!selected && focused && sel.cursor() == Some(item.path.as_str()))
                {
                    ui.painter().rect_stroke(
                        rect.shrink(0.5),
                        radius::CONTROL,
                        egui::Stroke::new(size::LINE, p.ring),
                        egui::StrokeKind::Inside,
                    );
                }
                // 直接复用 Ctrl/Cmd 多选逻辑。窄栏仍留出足够宽的文件名区域。
                let pick = egui::Rect::from_min_size(
                    egui::pos2(rect.right() - space::S28, rect.top()),
                    egui::vec2(space::S24, ROW_H),
                );

                if checkable {
                    let mark =
                        egui::Rect::from_center_size(pick.center(), egui::Vec2::splat(space::S16));
                    if selected {
                        ui.painter().rect_filled(mark, space::S4, p.accent.solid);
                        ui.painter().text(
                            mark.center(),
                            Align2::CENTER_CENTER,
                            icon::CHECK,
                            egui::FontId::proportional(font::SMALL),
                            p.on_accent,
                        );
                    } else {
                        let line = if ui.rect_contains_pointer(pick) {
                            p.link()
                        } else {
                            p.line_strong
                        };
                        ui.painter().rect_stroke(
                            mark,
                            space::S4,
                            egui::Stroke::new(size::LINE, line),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
                // 展开三角
                let tri = egui::Rect::from_min_size(
                    egui::pos2(x - 2.0, rect.top()),
                    egui::vec2(18.0, ROW_H),
                );
                if item.entry.dir {
                    ui.painter().text(
                        tri.center(),
                        Align2::CENTER_CENTER,
                        if item.open {
                            icon::CARET_DOWN
                        } else {
                            icon::CARET_RIGHT
                        },
                        egui::FontId::proportional(font::SMALL),
                        p.muted,
                    );
                }
                x += 18.0;
                ui.painter().text(
                    egui::pos2(x, cy),
                    Align2::LEFT_CENTER,
                    if item.entry.dir {
                        if item.open {
                            icon::FOLDER_OPEN
                        } else {
                            icon::FOLDER
                        }
                    } else {
                        icon::FILE
                    },
                    egui::FontId::proportional(21.),
                    p.accent.text,
                );
                ui.painter().hline(
                    rect.x_range(),
                    rect.bottom(),
                    egui::Stroke::new(1.0_f32, p.line),
                );
                x += 28.0;
                let renaming = rename
                    .as_mut()
                    .filter(|e| e.dir == item.dir && e.from == item.entry.name);
                if let Some(edit) = renaming {
                    let edit_rect = egui::Rect::from_min_max(
                        egui::pos2(x - 4.0, rect.top() + 1.0),
                        egui::pos2(rect.right() - right_gap - space::S6, rect.bottom() - 1.0),
                    );
                    let id = egui::Id::new(("rename", title, &item.path));
                    if edit.fresh {
                        let mut state =
                            egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                        let n = edit.select_len(item.entry.dir);
                        state
                            .cursor
                            .set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                egui::text::CCursor::new(n),
                            )));
                        state.store(ui.ctx(), id);
                    }
                    let resp = ui.put(
                        edit_rect,
                        egui::TextEdit::singleline(&mut edit.text)
                            .id(id)
                            .margin(pad(space::S6, space::S8))
                            .vertical_align(egui::Align::Center)
                            .desired_width(edit_rect.width()),
                    );
                    if edit.fresh {
                        resp.request_focus();
                        edit.fresh = false;
                    }
                    if resp.changed() {
                        let exists = |n: &str| listing_for_rename.iter().any(|e| e.name == n);
                        edit.check(windows, &exists, self.s);
                    }
                    if resp.lost_focus() {
                        if ui.input(|i| i.key_pressed(Key::Escape)) {
                            rename_act = Some(false);
                        } else if ui.input(|i| i.key_pressed(Key::Enter)) {
                            rename_act = Some(true);
                        } else {
                            blurred = true;
                            rename_act = Some(true);
                        }
                    }
                    // 校验不通过：原因写在这一行右边，输入框不关
                    if let Some(err) = &edit.error {
                        let room = (rect.right() - edit_rect.right() - space::S16).max(0.);
                        let font = egui::FontId::proportional(font::SMALL);
                        let shown = super::theme::middle_ellipsis(ui, err, room, font.clone());
                        ui.painter().text(
                            egui::pos2(rect.right() - space::S8, cy),
                            Align2::RIGHT_CENTER,
                            shown,
                            font,
                            p.problem.text,
                        );
                        let _ = r.on_hover_text(err);
                    }
                    continue;
                }
                let clip = egui::Rect::from_min_max(
                    egui::pos2(x, rect.top()),
                    egui::pos2(name_right.max(x), rect.bottom()),
                );
                let font = egui::FontId::proportional(font::BODY);
                let name =
                    super::theme::middle_ellipsis(ui, &item.entry.name, clip.width(), font.clone());
                if name != item.entry.name && ui.rect_contains_pointer(clip) {
                    let _ = r.clone().on_hover_text(&item.entry.name);
                }
                r.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        true,
                        selected,
                        &item.entry.name,
                    )
                });
                ui.painter().with_clip_rect(clip).text(
                    egui::pos2(x, if stacked { cy - 9. } else { cy }),
                    Align2::LEFT_CENTER,
                    name,
                    font,
                    p.ink,
                );
                let full_time = time_text(item.entry.modified);
                if stacked {
                    let details = if item.entry.dir {
                        full_time
                    } else {
                        format!("{}  ·  {full_time}", size_text(item.entry.size))
                    };
                    let small = egui::FontId::proportional(font::CAPTION);
                    let shown =
                        super::theme::middle_ellipsis(ui, &details, clip.width(), small.clone());
                    let stamp = ui.painter().with_clip_rect(clip).text(
                        egui::pos2(x, cy + 10.),
                        Align2::LEFT_CENTER,
                        shown,
                        small,
                        p.muted,
                    );
                    if ui.rect_contains_pointer(stamp) {
                        let _ = r.clone().on_hover_text(details);
                    }
                } else {
                    if !item.entry.dir {
                        ui.painter().text(
                            egui::pos2(rect.right() - right_gap - time_w - 10.0, cy),
                            Align2::RIGHT_CENTER,
                            size_text(item.entry.size),
                            egui::FontId::proportional(font::SMALL),
                            p.muted,
                        );
                    }
                    let time = if compact_time {
                        full_time.get(5..).unwrap_or(&full_time)
                    } else {
                        &full_time
                    };
                    let stamp = ui.painter().text(
                        egui::pos2(rect.right() - right_gap - time_w + 6.0, cy),
                        Align2::LEFT_CENTER,
                        time,
                        egui::FontId::proportional(font::SMALL),
                        p.muted,
                    );
                    if compact_time && ui.rect_contains_pointer(stamp) {
                        let _ = r.clone().on_hover_text(full_time);
                    }
                }
                // 交互
                let on_tri = r
                    .interact_pointer_pos()
                    .is_some_and(|pos| item.entry.dir && tri.contains(pos));
                let toggle_pick = checkable
                    && r.interact_pointer_pos()
                        .is_some_and(|pos| pick.contains(pos));
                let mods = ui.input(|i| Mods {
                    ctrl: toggle_pick || i.modifiers.command,
                    shift: i.modifiers.shift,
                });
                if r.clicked() {
                    events.push(if on_tri && !toggle_pick {
                        RowEvent::Toggle(item.path.clone())
                    } else {
                        RowEvent::Click(item.path.clone(), mods)
                    });
                }
                if r.double_clicked() && !on_tri && !toggle_pick {
                    events.push(RowEvent::Open(item.path.clone()));
                }
                if r.secondary_clicked() {
                    let pos = r.interact_pointer_pos().unwrap_or(rect.center());
                    events.push(RowEvent::Menu(Some(item.path.clone()), pos));
                }
                if r.drag_started() && !on_tri {
                    events.push(RowEvent::DragStart(item.path.clone()));
                }
            }
            // 列表下面的空白：点一下取消选择、右键是“空白处”菜单、按住拖出框选
            // （背景在行的下面先注册：点在行上是行的事，其余整块空白都归它。以前只在最后一行下面
            // 分出 28 像素高的一条，再往下点右键什么都不发生）
            {
                let r = &bg;
                if r.clicked() {
                    events.push(RowEvent::ClearSelection);
                }
                if r.secondary_clicked() {
                    let pos = r.interact_pointer_pos().unwrap_or(r.rect.center());
                    events.push(RowEvent::Menu(None, pos));
                }
                if r.drag_started() && dragged.is_none() {
                    if let Some(pos) = r.interact_pointer_pos() {
                        let ctrl = ui.input(|i| i.modifiers.command);
                        new_band = Some(Some(Band {
                            start: egui::pos2(pos.x, pos.y - content_top),
                            base: if ctrl {
                                sel.snapshot()
                            } else {
                                BTreeSet::new()
                            },
                        }));
                        events.push(RowEvent::Focus);
                    }
                }
                if r.drag_stopped() {
                    new_band = Some(None);
                }
            }
            // 框选进行中：矩形和碰到的行
            let live = match &new_band {
                Some(b) => b.clone(),
                None => band_state.clone(),
            };
            if live.is_some() && !ui.input(|i| i.pointer.primary_down()) {
                new_band = Some(None);
            } else if let (Some(b), Some(now)) = (live, ui.input(|i| i.pointer.interact_pos())) {
                {
                    let start = egui::pos2(b.start.x, b.start.y + content_top);
                    let rect = egui::Rect::from_two_pos(start, now);
                    band_rect = Some(rect);
                    let lo = ((rect.top() - content_top) / ROW_H).floor().max(0.0);
                    let hi = ((rect.bottom() - content_top) / ROW_H).floor().max(0.0);
                    let (lo, hi) = (lo.to_usize().unwrap_or(0), hi.to_usize().unwrap_or(0));
                    band_hits = Some((lo..=hi).filter(|n| *n < rows.len()).collect());
                    new_band = Some(Some(b));
                }
            }
        });
        ui.spacing_mut().item_spacing.y = old_spacing;
        let list_rect = out.inner_rect;
        {
            let st = self.pane_ui_state(side);
            st.scroll_y = out.state.offset.y;
            st.view_h = list_rect.height();
            if let Some(nb) = new_band {
                st.band = nb;
            }
        }
        if let (Some(rect), Some(hits)) = (band_rect, band_hits) {
            ui.painter().rect_filled(
                rect.intersect(list_rect),
                0.0,
                p.direct.soft.gamma_multiply(0.6),
            );
            ui.painter().rect_stroke(
                rect.intersect(list_rect),
                0.0,
                egui::Stroke::new(1.0_f32, p.direct.solid),
                egui::StrokeKind::Inside,
            );
            if let Some(base) = self
                .pane_ui_state(side)
                .band
                .as_ref()
                .map(|b| b.base.clone())
            {
                self.pane(side).selection.set_from_hits(&rows, &hits, &base);
            }
        }
        self.pane(side).rename = rename;
        match rename_act {
            Some(true) => {
                self.commit_rename(side, link);
                // 失焦时名字不合格：直接放弃，不把输入框留在没有焦点的状态
                if blurred {
                    self.pane(side).rename = None;
                }
            }
            Some(false) => self.pane(side).rename = None,
            None => {}
        }

        // 空文件夹、加载中的提示（根目录）
        if rows.is_empty() && self.pane_ref(side).error.is_none() && list_rect.height() > space::S24
        {
            let offline = side == Side::Remote && link.is_none();
            let (glyph, title, hint) = if loading {
                (icon::ARROWS_CLOCKWISE, self.s.fm_loading, None)
            } else if offline {
                let hint = if self.roster.is_empty() {
                    self.s.fm_need_session
                } else {
                    self.s.fm_old_or_offline
                };
                (icon::DESKTOP, self.s.fm_not_connected_big, Some(hint))
            } else if self.pane_ref(side).tree.has_root() {
                (icon::FOLDER_OPEN, self.s.fm_empty_big, None)
            } else {
                (icon::FOLDER, self.s.fm_nothing, None)
            };
            let painter = ui.painter().with_clip_rect(list_rect);
            let width = (list_rect.width() - space::S36).clamp(48., 320.);
            let hint = hint.map(|text| {
                let mut job = egui::text::LayoutJob::simple(
                    text.into(),
                    egui::FontId::proportional(font::SMALL),
                    p.muted,
                    width,
                );
                job.halign = egui::Align::Center;
                painter.layout_job(job)
            });
            let h = hint
                .as_ref()
                .map_or(0., |galley| galley.size().y + space::S8);
            let roomy = list_rect.height() >= space::S48 + h + space::S24;
            let center =
                list_rect.center() - egui::vec2(0., if roomy { (h - space::S36) / 2. } else { 0. });
            if roomy {
                painter.text(
                    center - egui::vec2(0., space::S36),
                    Align2::CENTER_CENTER,
                    glyph,
                    egui::FontId::proportional(font::ICON_HERO),
                    p.muted,
                );
                if let Some(galley) = hint {
                    painter.galley(center + egui::vec2(0., space::S16), galley, p.muted);
                }
            }
            painter.text(
                center,
                Align2::CENTER_CENTER,
                title,
                super::theme::font_id(font::BODY, super::theme::Weight::Medium),
                p.ink,
            );
        }

        // 放下：目标是被指的文件夹，指在别处就是这一栏的当前目录
        let in_list = ui.rect_contains_pointer(list_rect);
        if let Some(d) = dragged.as_deref().filter(|_| in_list) {
            let (target, ok) = match &hovered_folder {
                Some((path, ok)) => (path.clone(), *ok),
                None => (root.clone(), true),
            };
            let plan = drop_on(d, side, &target, ops, self.s);
            let valid = ok && matches!(plan, DropPlan::Transfer { .. } | DropPlan::Move { .. });
            if valid && hovered_folder.is_none() {
                ui.painter().rect_stroke(
                    list_rect.shrink(1.0),
                    0.0,
                    egui::Stroke::new(2.0_f32, p.direct.solid),
                    egui::StrokeKind::Inside,
                );
            }
            if let DropPlan::No(Some(why)) = plan {
                self.drop_why = Some(why);
                ui.ctx().set_cursor_icon(CursorIcon::NoDrop);
            } else if let (DropPlan::No(None), Some(why)) = (&plan, why_not) {
                self.drop_why = Some(why);
            }
            if ui.input(|i| i.pointer.any_released()) {
                match plan {
                    DropPlan::Transfer { to_dir, groups } => self.transfer(d.side, groups, &to_dir),
                    DropPlan::Move { to_dir, groups } => self.do_move(side, &to_dir, groups, link),
                    DropPlan::No(Some(why)) => self.pane(side).error = Some(why.to_owned()),
                    DropPlan::No(None) => {}
                }
            }
        }

        let mut menu_target: Option<(Option<String>, egui::Pos2)> = None;
        for event in events {
            match event {
                RowEvent::Click(path, mods) => {
                    self.focus = side;
                    self.pane(side).selection.click(&rows, &path, mods);
                }
                RowEvent::Toggle(path) => {
                    self.focus = side;
                    if self.pane_ref(side).tree.is_open(&path) {
                        self.collapse(side, &path);
                    } else {
                        self.expand(side, &path, link);
                    }
                }
                RowEvent::Open(path) => {
                    let is_dir = rows
                        .iter()
                        .filter_map(Row::item)
                        .any(|i| i.path == path && i.entry.dir);
                    self.open_item(side, &path, is_dir, link);
                }
                RowEvent::Menu(target, pos) => {
                    self.focus = side;
                    match &target {
                        Some(t) if !self.pane_ref(side).selection.contains(t) => {
                            self.pane(side).selection.select_only(t);
                        }
                        Some(_) => {}
                        // 点在空白处：和资源管理器一样先取消选择，操作针对这一栏的当前目录
                        None => self.pane(side).selection.clear(),
                    }
                    menu_target = Some((target, pos));
                }
                RowEvent::DragStart(path) => {
                    self.focus = side;
                    if !self.pane_ref(side).selection.contains(&path) {
                        self.pane(side).selection.select_only(&path);
                    }
                    let items = self.pane_ref(side).picked();
                    egui::DragAndDrop::set_payload(ui.ctx(), Dragged { side, items });
                }
                RowEvent::Sort(key) => {
                    let pane = self.pane(side);
                    let mut s = pane.tree.sort();
                    s.click(key);
                    pane.tree.set_sort(s);
                }
                RowEvent::ClearSelection => {
                    self.focus = side;
                    self.pane(side).selection.clear();
                }
                RowEvent::Focus => {
                    self.focus = side;
                    if self
                        .pane_ui_state(side)
                        .band
                        .as_ref()
                        .is_some_and(|b| b.base.is_empty())
                    {
                        self.pane(side).selection.clear();
                    }
                }
            }
        }
        if let Some((target, pos)) = menu_target {
            self.menu = Some(MenuState {
                side,
                pos,
                target,
                fresh: true,
                cursor: None,
            });
        }
    }

    /// 右键菜单（自己画：能灰掉不能用的项并说原因）。
    fn menu_ui(&mut self, ctx: &egui::Context, p: &Palette, link: Option<&Arc<Link>>) {
        let Some(mut state) = self.menu.take() else {
            return;
        };
        let side = state.side;
        let picked = self.pane_ref(side).picked();
        let on_item = state.target.is_some();
        let mctx = MenuCtx {
            side,
            on_item,
            count: if on_item { picked.len() } else { 0 },
            single_dir: on_item && matches!(picked.as_slice(), [one] if one.is_dir),
            single_file: on_item && matches!(picked.as_slice(), [one] if !one.is_dir),
            connected: link.is_some() && !self.remote.path.is_empty(),
            ops: Self::ops(side, link),
            clip: self.clip_state(side),
        };
        let os = Self::os(side, link);
        let entries = menu(&mctx, self.s);
        let mut chosen = state.keyboard(ctx, &entries);
        let area = egui::Area::new(egui::Id::new("files-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(state.pos)
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    // 固定宽度：Area 给内容的可用宽度是整个屏幕剩下的部分，按钮撑满它菜单就几百像素宽
                    let mut width = explorer::MENU_WIDTH;
                    for item in &entries {
                        if let MenuEntry::Item { act, .. } = item {
                            let measure = |text, size| {
                                ui.painter()
                                    .layout_no_wrap(text, egui::FontId::proportional(size), p.ink)
                                    .size()
                                    .x
                            };
                            width = width.max(
                                60.0 + measure(label(*act, side, os, self.s), font::BODY)
                                    + measure(shortcut(*act, mac()).to_owned(), font::SMALL),
                            );
                        }
                    }
                    // 短窗出现滚动条时仍要留出动作名与快捷键之间的空隙。
                    let scroll = super::theme::menu_scroll();
                    ui.set_width(width.ceil() + scroll.allocated_width());
                    ui.spacing_mut().item_spacing.y = space::S2;
                    ui.visuals_mut().clip_rect_margin = 0.;
                    ui.spacing_mut().scroll = scroll;
                    egui::ScrollArea::vertical()
                        .max_height((ctx.screen_rect().height() - space::S36).max(72.))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for entry in entries {
                                match entry {
                                    MenuEntry::Separator => {
                                        ui.separator();
                                    }
                                    MenuEntry::Item {
                                        act,
                                        enabled,
                                        why_not,
                                    } => {
                                        let mut r = ui
                                            .add_enabled_ui(enabled, |ui| {
                                                file_action_row(
                                                    ui,
                                                    p,
                                                    act,
                                                    &label(act, side, os, self.s),
                                                )
                                            })
                                            .inner;
                                        if let Some(why) = &why_not {
                                            r = r.on_disabled_hover_text(why);
                                        }
                                        if r.clicked() {
                                            chosen = Some(act);
                                        }
                                        if state.cursor == Some(act) {
                                            if !r.has_focus() {
                                                r.scroll_to_me(None);
                                            }
                                            r.request_focus();
                                        }
                                    }
                                }
                            }
                        });
                });
            });
        // Area 在贴近窗口边缘时会移动。点击是否在菜单内必须根据修正后的最终矩形判断。
        let outside = ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|pos| !area.response.rect.contains(pos))
        });
        let escape = ctx.input(|i| i.key_pressed(Key::Escape));
        if let Some(act) = chosen {
            self.act(ctx, side, act, state.target.as_deref(), link);
        } else if !escape && (state.fresh || !outside) {
            state.fresh = false;
            self.menu = Some(state);
        }
    }

    /// 删除确认：说清楚东西去哪、找不找得回来。永久删除要在第二步再确认一次。
    fn delete_ui(&mut self, ctx: &egui::Context, p: &Palette, link: Option<&Arc<Link>>) {
        let Some(mut prompt) = self.delete.take() else {
            return;
        };
        let mut confirm = false;
        let mut cancel = false;
        let mut escalate = false;
        let _ = egui::Modal::new(egui::Id::new("files-delete"))
            .frame(egui::Frame::window(&ctx.style()).inner_margin(pad(space::S20, space::S16)))
            .show(ctx, |ui| {
                ui.set_width(460.0_f32.min(ctx.screen_rect().width() - 56.));
                ui.spacing_mut().item_spacing.y = space::S8;
                ui.add(
                    egui::Label::new(
                        super::theme::text(
                            prompt.title(self.s),
                            font::SUBTITLE,
                            super::theme::Weight::Semibold,
                        )
                        .color(p.ink),
                    )
                    .truncate()
                    .selectable(false),
                )
                .on_hover_text(prompt.title(self.s));
                ui.label(RichText::new(prompt.body(self.s)).color(p.muted));
                ui.separator();
                ui.add_space(space::S6);
                for item in prompt.items.iter().take(6) {
                    ui.add(
                        egui::Label::new(format!(
                            "{}  {}",
                            if item.is_dir {
                                icon::FOLDER
                            } else {
                                icon::FILE
                            },
                            item.name
                        ))
                        .truncate(),
                    )
                    .on_hover_text(&item.name);
                }
                if prompt.items.len() > 6 {
                    ui.label(
                        RichText::new(
                            self.s
                                .fm_more_items
                                .replace("{n}", &prompt.items.len().to_string()),
                        )
                        .color(p.muted),
                    );
                }
                ui.add_space(space::S8);
                ui.horizontal(|ui| {
                    let (fill, text) = match prompt.stage {
                        DeleteStage::Trash => (p.ink, p.on_ink),
                        DeleteStage::Permanent => (p.danger_fill, egui::Color32::WHITE),
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(prompt.confirm_label(self.s)).color(text),
                            )
                            .fill(fill)
                            .min_size(egui::vec2(0., size::CONTROL_SMALL)),
                        )
                        .clicked()
                    {
                        confirm = true;
                    }
                    let back = secondary_button(ui, p, self.s.cancel, ControlSize::Small, true);
                    if ui.memory(|m| m.focused().is_none()) {
                        back.request_focus();
                    }
                    if back.clicked() {
                        cancel = true;
                    }
                    if prompt.stage == DeleteStage::Trash {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if super::theme::link_button(ui, p, self.s.fm_delete_perm_btn)
                                .on_hover_text(self.s.fm_delete_perm_tip)
                                .clicked()
                            {
                                escalate = true;
                            }
                        });
                    }
                });
            });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            cancel = true;
        }
        // 只接受确认按钮本身的激活，不能把打开菜单项的回车再次当作确认删除。
        if confirm {
            self.do_delete(&prompt, link);
        } else if escalate {
            prompt.escalate();
            self.delete = Some(prompt);
        } else if !cancel {
            self.delete = Some(prompt);
        }
    }

    /// 属性。
    fn props_ui(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(rows) = self.props.clone() else {
            return;
        };
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        let _ = egui::Modal::new(egui::Id::new("files-props"))
            .frame(egui::Frame::window(&ctx.style()).inner_margin(pad(space::S20, space::S16)))
            .show(ctx, |ui| {
                ui.set_width(396.0_f32.min(ctx.screen_rect().width() - 56.));
                ui.label(
                    super::theme::text(
                        self.s.fm_properties,
                        font::SUBTITLE,
                        super::theme::Weight::Semibold,
                    )
                    .color(p.ink),
                );
                ui.separator();
                ui.add_space(space::S4);
                egui::Grid::new("files-props-grid")
                    .num_columns(2)
                    .max_col_width((ui.available_width() - 120.).max(110.))
                    .spacing([space::S16, space::S10])
                    .show(ui, |ui| {
                        for (k, v) in &rows {
                            ui.label(RichText::new(k).color(p.muted));
                            ui.add(egui::Label::new(v).wrap().selectable(true));
                            ui.end_row();
                        }
                    });
                ui.add_space(space::S8);
                if secondary_button(ui, p, self.s.xfer_close, ControlSize::Small, true).clicked() {
                    close = true;
                }
            });
        if close {
            self.props = None;
        }
    }

    fn transfers_ui(&mut self, ui: &mut egui::Ui, p: &Palette) {
        // 和主窗口“传输”页、粘贴窗口是同一份数据、同一种行（进度条占满行宽，按钮带文字）
        if let Err(why) = &self.runner {
            ui.label(RichText::new(why).color(p.problem.text));
        }
        self.transfers_list(ui, p);
    }
}

#[cfg(test)]
mod menu_tests {
    use super::*;

    #[test]
    fn translated_folder_errors_keep_literal_paths_and_unknown_details() {
        use crate::gui::i18n::{EN, ZH};
        let message = "打不开 /a：b/{path}：不存在";
        assert_eq!(folder_error(message, &EN), "Folder not found: /a：b/{path}");
        assert_eq!(folder_error(message, &ZH), "找不到文件夹：/a：b/{path}");
        assert_eq!(
            folder_error("打不开 /photos：没有权限", &EN),
            "Access denied: /photos"
        );
        let odd = "打不开 /没有权限：I/O error";
        assert_eq!(folder_error(odd, &EN), odd);
    }

    #[test]
    fn the_entire_context_row_is_clickable_only_when_enabled() {
        for enabled in [true, false] {
            let ctx = egui::Context::default();
            let mut rect = egui::Rect::NOTHING;
            let mut clicked = false;
            for pressed in [None, Some(true), Some(false)] {
                let mut input = egui::RawInput::default();
                if let Some(down) = pressed {
                    // 字符和快捷键之间的空白也属于整行。
                    let pos = rect.center();
                    input.events.push(egui::Event::PointerMoved(pos));
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: down,
                        modifiers: Modifiers::NONE,
                    });
                }
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(explorer::MENU_WIDTH);
                        let response = ui
                            .add_enabled_ui(enabled, |ui| {
                                file_action_row(ui, &Palette::of(ctx), Act::Copy, "Copy")
                            })
                            .inner;
                        rect = response.rect;
                        clicked |= response.clicked();
                    });
                });
            }
            assert_eq!(clicked, enabled);
        }
    }
}

#[cfg(test)]
mod interaction_tests;
