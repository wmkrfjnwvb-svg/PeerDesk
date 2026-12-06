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
    self, arrow_left, arrow_right, drop_on, group_by_dir, label, menu, shortcut, unique_name, Act,
    ClipState, Commit, DeletePrompt, DeleteStage, Dragged, DropPlan, MenuCtx, MenuEntry, Mods, Nav,
    Note, Picked, RenameEdit, Row, Side, SortKey, Step,
};
use super::files::{child, duration_text, parent, size_text, time_text, Pane};
use super::i18n::Strings;
use super::paste::{self, CloseChoice, Job};
use super::paste_window;
use super::reasons::transfer_failed;
use super::theme::{font, icon, space, Palette};
use super::transfers::{Direction, Queue, Runner, State};

/// 一行的高度。
const ROW_H: f32 = 24.0;
/// 大小、修改时间两列的宽度。
const SIZE_W: f32 = 84.0;
const TIME_W: f32 = 132.0;
/// 每一层缩进。
const INDENT: f32 = 16.0;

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
        name: String,
        rx: Receiver<Result<Reply, String>>,
    },
    /// 删除、重命名、移动：不管成败都重新列一遍（可能只做成了一部分）。
    Edit(Receiver<Result<Reply, String>>),
}

/// 截图台：`PEERDESK_GUI_XFER_DEMO=paste|placed|connecting|failed|close` 摆好传输场景（只给截图用）。
const DEMO_ENV: &str = "PEERDESK_GUI_XFER_DEMO";
/// 截图台场景里的那台设备。
const DEMO_DEVICE: &str = "demo-mac-mini";

#[derive(Debug)]
/// 一个可以连的会话：标题和连接（对方不支持文件管理或还没连上时为 `None`）。
pub struct Session {
    /// 窗口标题（设备码或地址）。
    pub title: String,
    /// 连接。
    pub link: Option<Arc<Link>>,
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
    id: ViewportId,
    local: Pane,
    remote: Pane,
    queue: Queue,
    runner: Result<Runner, String>,
    /// 在远程画面里粘贴文件的几次传输（和文件管理共用上面的队列）。
    jobs: Vec<Job>,
    next_job: u64,
    /// 向对方要暂存文件夹的请求（粘贴编号，回答）。
    job_asks: Vec<(u64, Receiver<Result<Reply, String>>)>,
    /// 请对方把暂存的文件放进剪贴板的请求（粘贴编号，回答）。
    job_places: Vec<(u64, Receiver<Result<Reply, String>>)>,
    /// 用户点了“在对方电脑上粘贴”的设备（会话标题），主程序取走后给那台设备的画面会话发粘贴键。
    remote_pastes: Vec<String>,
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
    /// 这个会话的连接（换了连接要重新列对方的目录）。
    link_seen: Option<usize>,
    pending: Vec<Pending>,
    expanded: BTreeSet<u64>,
    note: Option<String>,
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

fn mac() -> bool {
    cfg!(target_os = "macos")
}

/// 要放进对方剪贴板的一批：任务号、文件通道、暂存文件夹、文件名。
type PlaceAsk = (u64, Option<Arc<Link>>, String, Vec<String>);

impl FilesWindow {
    /// 创建（读回上次的传输记录，本机栏打开主目录）。
    #[must_use]
    pub fn new(data_dir: PathBuf, s: &'static Strings) -> Self {
        let mut local = Pane {
            places: peerdesk_net::browse::places(),
            ..Pane::default()
        };
        if let Some(home) = local.places.first().map(|p| p.path.clone()) {
            let reply = peerdesk_net::browse::list(&home);
            local.navigate(&home, reply);
        }
        let mut window = Self {
            open: false,
            id: ViewportId::from_hash_of("peerdesk-files"),
            local,
            remote: Pane::default(),
            queue: Queue::load(&data_dir),
            runner: Runner::new().map_err(|e| format!("起不了传输线程：{e}")),
            jobs: Vec::new(),
            next_job: 0,
            job_asks: Vec::new(),
            job_places: Vec::new(),
            remote_pastes: Vec::new(),
            up: Vec::new(),
            names: Vec::new(),
            closing: false,
            demo: None,
            data_dir,
            session: None,
            link_seen: None,
            pending: Vec::new(),
            expanded: BTreeSet::new(),
            note: None,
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
    /// `placed` 传完、已放进对方剪贴板、`connecting` 第一次粘贴正在连文件通道、`failed` 连不上的失败、`close` 文件管理窗口里问“继续在后台传吗”。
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
        self.next_job = 1;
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
        if mode == "placed" {
            q.finish(running, State::Done(1));
            q.finish(queued, State::Done(3));
            job.stage = paste::Stage::Placed;
        }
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

    /// 打开，并选中这个会话（助手上的“文件”按钮）。
    pub fn open_for(&mut self, title: &str) {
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
                    self.local.navigate(&path, reply);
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
                    self.remote.error = Some("还没连上对方，等连接好再试".into());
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

    /// 列表更新后：刚新建的项进入重命名。
    fn after_listed(&mut self, side: Side) {
        let pane = self.pane(side);
        let Some(name) = pane.rename_when_listed.clone() else {
            return;
        };
        let root = pane.tree.root.clone();
        if pane.tree.root_entries().iter().any(|e| e.name == name) {
            pane.rename_when_listed = None;
            pane.selection.select_only(&child(&root, &name));
            pane.rename = Some(RenameEdit::new(&root, &name));
            self.pane_ui_state(side).scroll_to = Some(child(&root, &name));
        }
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

    /// 收对方的回答。
    fn collect(&mut self, link: Option<&Arc<Link>>) {
        use std::sync::mpsc::TryRecvError::{Disconnected, Empty};
        let mut still = Vec::new();
        let mut relist = false;
        let mut go_home = None;
        for p in std::mem::take(&mut self.pending) {
            match p {
                Pending::Places(rx) => match rx.try_recv() {
                    Ok(Ok(Reply::Places(places))) => {
                        // 对方的主目录（第一个位置）作为起点
                        go_home = places.first().map(|home| home.path.clone());
                        self.remote.places = places;
                    }
                    Ok(Ok(other)) => self.remote.error = Some(format!("对方的答复不对：{other:?}")),
                    Ok(Err(why)) => self.remote.error = Some(why),
                    Err(Empty) => still.push(Pending::Places(rx)),
                    Err(Disconnected) => {}
                },
                Pending::List { path, nav, rx } => match rx.try_recv() {
                    Ok(Ok(reply)) => {
                        if nav {
                            self.remote.navigate(&path, reply);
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
                        self.remote.error = Some("对方没有回答，连接可能断了".into());
                    }
                },
                Pending::Made { name, rx } => match rx.try_recv() {
                    Ok(Ok(Reply::Done)) => {
                        self.remote.rename_when_listed = Some(name);
                        relist = true;
                    }
                    Ok(Ok(Reply::Failed(why)) | Err(why)) => self.remote.error = Some(why),
                    Ok(Ok(_)) => {}
                    Err(Empty) => still.push(Pending::Made { name, rx }),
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
        if let Some(home) = go_home {
            self.go(Side::Remote, home, link);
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
    ) {
        if names.is_empty() || remote_dir.is_empty() || local_dir.is_empty() {
            return;
        }
        let id = self.queue.add(
            direction,
            PathBuf::from(local_dir),
            remote_dir.to_owned(),
            names,
        );
        // 记下走哪台设备：关了窗口、或者窗口换了设备，任务还是传给它
        if let Some(device) = self.session.clone() {
            self.queue.set_device(id, &device);
        }
    }

    /// 把 `from` 栏的这些项（按所在目录分组）传到另一栏的 `to_dir`。
    fn transfer(&mut self, from: Side, groups: Vec<(String, Vec<String>)>, to_dir: &str) {
        for (dir, names) in groups {
            match from {
                Side::Local => self.enqueue(Direction::Upload, &dir, to_dir, names),
                Side::Remote => self.enqueue(Direction::Download, to_dir, &dir, names),
            }
        }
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

    /// 粘贴：把另一栏复制的传到 `side` 栏的 `into`（默认是当前目录）。
    fn paste(&mut self, side: Side, into: Option<String>) {
        let Some(clip) = self.clip.clone().filter(|c| c.side != side) else {
            return;
        };
        let to = into.unwrap_or_else(|| self.pane_ref(side).path.clone());
        self.transfer(clip.side, group_by_dir(&clip.items), &to);
    }

    /// 选中的发到另一栏的当前目录。
    fn send_selection(&mut self, side: Side) {
        let items = self.pane_ref(side).picked();
        let to = self.pane_ref(side.other()).path.clone();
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
        match edit.commit(windows, &exists) {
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
                    | Request::Get { .. }
                    | Request::Stage
                    | Request::Clipboard { .. } => Reply::Done,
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
                    self.remote.error = Some("还没连上对方，等连接好再试".into());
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

    /// 新建文件夹或文件：先起一个不重名的名字建出来，列表更新后进入重命名（和资源管理器一样）。
    fn new_item(&mut self, side: Side, folder: bool, link: Option<&Arc<Link>>) {
        let base = if folder {
            "新建文件夹"
        } else {
            "新建文件.txt"
        };
        let dir = self.pane_ref(side).path.clone();
        let listing = self.pane_ref(side).tree.root_entries().to_vec();
        let name = unique_name(base, &|n| listing.iter().any(|e| e.name == n));
        match side {
            Side::Local => match peerdesk_net::browse::make(&dir, &name, folder) {
                Reply::Failed(why) => self.local.error = Some(why),
                Reply::Places(_)
                | Reply::List { .. }
                | Reply::Done
                | Reply::Ready
                | Reply::Dir(_) => {
                    self.local.rename_when_listed = Some(name);
                    self.refresh(Side::Local, link);
                }
            },
            Side::Remote => {
                let request = if folder {
                    Request::MakeDir {
                        dir,
                        name: name.clone(),
                    }
                } else {
                    Request::MakeFile {
                        dir,
                        name: name.clone(),
                    }
                };
                if let Some(rx) = self.ask(link, request) {
                    self.pending.push(Pending::Made { name, rx });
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
                self.local.error = Some(format!("打不开 {path}：{why}"));
            }
        } else {
            self.note = Some("对方的文件不能直接打开：选中后点“下载到本机”".into());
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
                // 右键点在文件夹上：粘贴到那个文件夹里
                let into = target
                    .filter(|t| {
                        self.pane_ref(side)
                            .rows()
                            .iter()
                            .filter_map(Row::item)
                            .any(|i| i.path == *t && i.entry.dir)
                    })
                    .map(str::to_owned);
                self.paste(side, into);
            }
            Act::Rename => self.start_rename(side),
            Act::Delete => self.ask_delete(side, link),
            Act::NewFolder => self.new_item(side, true, link),
            Act::NewFile => self.new_item(side, false, link),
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
                self.props = Some(explorer::properties(&pane.rows(), &pane.selection));
            }
        }
    }

    // ───────────────────────── 键盘 ─────────────────────────

    /// 键盘：对最后点过的那一栏。文本框有焦点（重命名、地址栏）时不处理。
    fn keys(&mut self, ctx: &egui::Context, link: Option<&Arc<Link>>) {
        if ctx.wants_keyboard_input() || self.delete.is_some() || self.props.is_some() {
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
        let mut cmds = Vec::new();
        ctx.input_mut(|i| {
            for (key, step) in [
                (Key::ArrowDown, Step::Down),
                (Key::ArrowUp, Step::Up),
                (Key::Home, Step::First),
                (Key::End, Step::Last),
                (Key::PageDown, Step::Page(10)),
                (Key::PageUp, Step::Page(-10)),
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
                    self.refresh(Side::Local, link.as_ref());
                    self.refresh(Side::Remote, link.as_ref());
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
                .with_title("PeerDesk — 文件管理")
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

    /// 在远程画面里粘贴了文件（`files` 个，含文件夹里的）：开一次粘贴，传到 `device`（会话标题）
    /// 对方的下载文件夹。文件通道还没连好时先等（见 [`paste::Job::step`]）。
    pub fn paste_files(
        &mut self,
        device: &str,
        name: &str,
        os: PeerOs,
        paths: Vec<PathBuf>,
        files: usize,
    ) {
        // 连按两次粘贴键：上一次还没传完就不再开一次
        let queue = &self.queue;
        if self.jobs.iter().any(|j| {
            j.same_as(device, &paths)
                && (j.preparing()
                    || j.tasks
                        .iter()
                        .any(|id| queue.get(*id).is_some_and(|t| !t.state.finished())))
        }) {
            return;
        }
        self.next_job += 1;
        if !name.is_empty() && !self.names.iter().any(|(d, _)| d == device) {
            self.names.push((device.to_owned(), name.to_owned()));
        }
        self.jobs
            .push(Job::new(self.next_job, device, name, paths, files, Instant::now()).with_os(os));
    }

    /// 每次粘贴往前走一步：问对方放哪里、收回答、入队。
    fn step_jobs(&mut self, sessions: &[Session]) {
        // 截图台：摆好的粘贴不走真连接
        if self.demo.is_some() {
            return;
        }
        let now = Instant::now();
        let mut asks: Vec<(u64, Option<Arc<Link>>)> = Vec::new();
        let mut places: Vec<PlaceAsk> = Vec::new();
        for job in &mut self.jobs {
            let session = sessions.iter().find(|s| s.title == job.device);
            let state = match session {
                Some(session) => paste::link_state(
                    &session.phase,
                    session.link.is_some(),
                    true,
                    &job.name,
                    self.s,
                ),
                None => paste::LinkState::Ended(self.s.xfer_session_gone.to_owned()),
            };
            let link = session.and_then(|s| s.link.clone());
            if job.step(now, &state) == paste::Step::AskStage {
                asks.push((job.id, link.clone()));
            }
            // 传输都成功了：请对方把暂存的文件放进剪贴板；有失败或取消的不放
            let tasks: Vec<&super::transfers::Task> = job
                .tasks
                .iter()
                .filter_map(|id| self.queue.get(*id))
                .collect();
            if job.settle(now, paste::Outcome::of(&tasks)) == paste::Step::Place {
                places.push((
                    job.id,
                    link,
                    job.dest.clone().unwrap_or_default(),
                    job.names.clone(),
                ));
            }
        }
        for (id, link) in asks {
            match self.ask(link.as_ref(), Request::Stage) {
                Some(rx) => self.job_asks.push((id, rx)),
                None => self.job_staged(id, Err("起不了传输线程".to_owned())),
            }
        }
        for (id, link, dir, names) in places {
            match self.ask(link.as_ref(), Request::Clipboard { dir, names }) {
                Some(rx) => self.job_places.push((id, rx)),
                None => self.job_placed(id, Err("连接没有了或起不了传输线程".to_owned())),
            }
        }
        use std::sync::mpsc::TryRecvError::{Disconnected, Empty};
        for (id, rx) in std::mem::take(&mut self.job_asks) {
            match rx.try_recv() {
                Ok(Ok(Reply::Dir(dir))) => self.job_staged(id, Ok(dir)),
                Ok(Ok(Reply::Failed(why)) | Err(why)) => self.job_staged(id, Err(why)),
                Ok(Ok(other)) => self.job_staged(id, Err(format!("对方的答复不对：{other:?}"))),
                Err(Empty) => self.job_asks.push((id, rx)),
                Err(Disconnected) => {
                    self.job_staged(id, Err("对方没有回答，连接可能断了".to_owned()));
                }
            }
        }
        for (id, rx) in std::mem::take(&mut self.job_places) {
            match rx.try_recv() {
                Ok(Ok(Reply::Done)) => self.job_placed(id, Ok(())),
                Ok(Ok(Reply::Failed(why)) | Err(why)) => self.job_placed(id, Err(why)),
                Ok(Ok(other)) => self.job_placed(id, Err(format!("对方的答复不对：{other:?}"))),
                Err(Empty) => self.job_places.push((id, rx)),
                Err(Disconnected) => {
                    self.job_placed(id, Err("对方没有回答，连接可能断了".to_owned()));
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

    /// 对方给了暂存文件夹：入队（每个文件夹一个上传任务，传到暂存文件夹里，走这台设备）。
    fn job_staged(&mut self, id: u64, reply: Result<String, String>) {
        let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) else {
            return;
        };
        let Some(groups) = job.on_stage(reply) else {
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

    /// 对方回答了“放进剪贴板”。
    fn job_placed(&mut self, id: u64, reply: Result<(), String>) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
            job.on_placed(reply);
        }
    }

    /// 用户点了“在对方电脑上粘贴”的设备（取走，主程序给那台设备的画面会话发粘贴键）。
    pub fn take_remote_pastes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.remote_pastes)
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
            show_route: false,
            name_of: &name_of,
        };
        let mut acts = Vec::new();
        for job in self.jobs.iter().filter(|j| !j.dismissed) {
            let tasks: Vec<&super::transfers::Task> = job
                .tasks
                .iter()
                .filter_map(|id| self.queue.get(*id))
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
            show_route: true,
            name_of: &name_of,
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
                Action::CancelAll(ids) => {
                    if let Ok(r) = &mut self.runner {
                        for id in ids {
                            r.cancel(&mut self.queue, id);
                        }
                    }
                }
                Action::Retry(id) => {
                    // 重试出的新任务顶替旧的：粘贴跟着新任务，全部传完后才会放进对方的剪贴板
                    if let Some(new) = self.queue.retry(id) {
                        for job in &mut self.jobs {
                            job.replace_task(id, new);
                        }
                    }
                }
                Action::PasteRemote(id) => {
                    if let Some(job) = self.jobs.iter().find(|j| j.id == id) {
                        self.remote_pastes.push(job.device.clone());
                    }
                }
                Action::ClearDone => {
                    self.queue.clear_finished();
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

        egui::TopBottomPanel::top("files-top").show(ctx, |ui| {
            ui.add_space(space::S6);
            ui.horizontal(|ui| {
                ui.label("对方设备");
                let current = self
                    .session
                    .clone()
                    .unwrap_or_else(|| "（没有远程会话）".into());
                egui::ComboBox::from_id_salt("files-session")
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        for s in sessions {
                            if ui
                                .selectable_label(
                                    self.session.as_deref() == Some(&s.title),
                                    &s.title,
                                )
                                .clicked()
                            {
                                self.session = Some(s.title.clone());
                            }
                        }
                    });
                if sessions.is_empty() {
                    ui.label(
                        RichText::new("先连上一台设备：文件管理走远程会话的连接").color(p.muted),
                    );
                } else if link.is_none() {
                    ui.label(
                        RichText::new("对方版本太旧（不支持文件管理）或还没连上")
                            .color(p.relay.text),
                    );
                } else if !Self::ops(Side::Remote, link) {
                    ui.label(
                        RichText::new(
                            "对方版本较旧：不能在对方删除、重命名、移动（升级对方后可用）",
                        )
                        .color(p.relay.text),
                    );
                }
                if let Some(note) = &self.note {
                    ui.label(RichText::new(note).color(p.relay.text));
                }
            });
            ui.add_space(space::S4);
        });

        // 连接进度、没连上的原因：点“文件”不弹远程画面窗口，用户只能在这里看到
        if let Some(current) = self
            .session
            .as_deref()
            .and_then(|t| sessions.iter().find(|s| s.title == t))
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

        egui::TopBottomPanel::bottom("files-transfers")
            .resizable(true)
            .default_height(200.0)
            .show(ctx, |ui| self.transfers_ui(ui, &p));

        self.drop_why = None;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.columns(2, |cols| {
                if let [left, right] = cols {
                    self.pane_ui(left, &p, Side::Local, link);
                    self.pane_ui(right, &p, Side::Remote, link);
                }
            });
        });

        self.menu_ui(ctx, &p, link);
        self.delete_ui(ctx, &p, link);
        self.props_ui(ctx, &p);
        self.drag_image(ctx, &p);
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
                        ui.label(dragged.image_text());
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
            Side::Local => "本机",
            Side::Remote => "对方",
        };
        ui.horizontal(|ui| {
            let focused = self.focus == side;
            ui.label(
                RichText::new(title)
                    .strong()
                    .size(font::SUBTITLE)
                    .color(if focused { p.ink } else { p.muted }),
            );
            // 预置位置
            let places = self.pane(side).places.clone();
            egui::ComboBox::from_id_salt(("places", title))
                .selected_text("位置")
                .show_ui(ui, |ui| {
                    for place in &places {
                        if ui
                            .selectable_label(false, format!("{}  {}", place.label, place.path))
                            .clicked()
                        {
                            self.go(side, place.path.clone(), link);
                        }
                    }
                });
            if ui
                .button(icon::ARROW_UP)
                .on_hover_text("上一级（Backspace）")
                .clicked()
            {
                self.go_parent(side, link);
            }
            if ui
                .button(icon::ARROWS_CLOCKWISE)
                .on_hover_text("刷新（F5）")
                .clicked()
            {
                self.refresh(side, link);
            }
            if ui
                .button(icon::FOLDER_PLUS)
                .on_hover_text("新建文件夹")
                .clicked()
            {
                self.new_item(side, true, link);
            }
            if ui
                .button(icon::FILE_PLUS)
                .on_hover_text("新建文件")
                .clicked()
            {
                self.new_item(side, false, link);
            }
        });
        // 路径（可以手输，回车跳过去）
        let mut path = self.pane(side).path.clone();
        let edit = ui.add(egui::TextEdit::singleline(&mut path).desired_width(f32::INFINITY));
        if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            self.go(side, path, link);
        }
        if let Some(err) = self.pane(side).error.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&err).color(p.problem.text));
                if let Some(hint) = explorer::error_hint(&err, side) {
                    ui.label(RichText::new(hint).color(p.muted));
                }
                if ui.small_button(icon::X).on_hover_text("关闭").clicked() {
                    self.pane(side).error = None;
                }
            });
        }
        // 传输按钮
        let selected = self.pane(side).picked();
        let (label_text, tip) = match side {
            Side::Local => (
                format!("{}  上传到对方", icon::UPLOAD_SIMPLE),
                "把选中的传到对方当前打开的文件夹",
            ),
            Side::Remote => (
                format!("{}  下载到本机", icon::DOWNLOAD_SIMPLE),
                "把选中的传到本机当前打开的文件夹",
            ),
        };
        let can = !selected.is_empty() && link.is_some() && !self.remote.path.is_empty();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(can, egui::Button::new(label_text))
                .on_hover_text(tip)
                .clicked()
            {
                self.send_selection(side);
            }
            if self.pane(side).loading {
                ui.add(egui::Spinner::new());
            }
            if self.pane(side).tree.truncated {
                ui.label(RichText::new("文件太多，只显示了前 20000 项").color(p.relay.text));
            }
        });
    }

    #[allow(clippy::too_many_lines)]
    fn pane_ui(&mut self, ui: &mut egui::Ui, p: &Palette, side: Side, link: Option<&Arc<Link>>) {
        let title = match side {
            Side::Local => "本机",
            Side::Remote => "对方",
        };
        let pane_rect = ui.max_rect();
        if ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(pane_rect) {
            self.focus = side;
        }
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
        let name_w = (width - SIZE_W - TIME_W).max(140.0);
        let mut events: Vec<RowEvent> = Vec::new();

        // 列标题：点一下按这一列排，再点翻转
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (key, text, w) in [
                (SortKey::Name, "名称", name_w),
                (SortKey::Size, "大小", SIZE_W),
                (SortKey::Modified, "修改时间", TIME_W),
            ] {
                let (rect, r) = ui.allocate_exact_size(egui::vec2(w, 22.0), egui::Sense::click());
                let mark = sort.mark(key).map(|asc| {
                    if asc {
                        icon::CARET_UP
                    } else {
                        icon::CARET_DOWN
                    }
                });
                if r.hovered() {
                    ui.painter().rect_filled(rect, 0.0, p.row_hover);
                }
                let (text, color) = match mark {
                    Some(m) => (format!("{text}  {m}"), p.ink),
                    None => (text.to_owned(), p.muted),
                };
                ui.painter().text(
                    rect.left_center() + egui::vec2(6.0, 0.0),
                    Align2::LEFT_CENTER,
                    text,
                    egui::FontId::proportional(font::SMALL),
                    color,
                );
                if r.on_hover_text("点一下按这一列排序，再点一下反过来")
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
        let mut area = egui::ScrollArea::vertical()
            .id_salt(("list", title))
            .auto_shrink([false, false]);
        // 方向键、按字母跳转选中的项要滚到看得见
        let want = self.pane_ui_state(side).scroll_to.take();
        if let Some(idx) = want.and_then(|path| {
            rows.iter()
                .position(|r| r.item().is_some_and(|i| i.path == path))
        }) {
            let (y, h) = (
                self.pane_ui_state(side).scroll_y,
                self.pane_ui_state(side).view_h,
            );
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
        let out = area.show_rows(ui, ROW_H, rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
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
                            Note::Loading => ("加载中…".to_owned(), p.muted),
                            Note::Empty => ("（空文件夹）".to_owned(), p.muted),
                            Note::Failed(why) => (format!("打不开：{why}"), p.problem.text),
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
                let mut x = rect.left() + 6.0 + item.depth.to_f32().unwrap_or(0.0) * INDENT;
                // 底色：选中、悬停、可以放的文件夹
                let mut stroke = None;
                if let Some(d) = dragged
                    .as_deref()
                    .filter(|_| item.entry.dir && ui.rect_contains_pointer(rect))
                {
                    match drop_on(d, side, &item.path, ops) {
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
                        0.0,
                        if focused { p.direct.soft } else { p.hover },
                    );
                } else if r.hovered() && dragged.is_none() {
                    ui.painter().rect_filled(rect, 0.0, p.row_hover);
                }
                if let Some(color) = stroke {
                    ui.painter().rect_stroke(
                        rect.shrink(0.5),
                        0.0,
                        egui::Stroke::new(1.5_f32, color),
                        egui::StrokeKind::Inside,
                    );
                } else if focused && sel.cursor() == Some(item.path.as_str()) {
                    ui.painter().rect_stroke(
                        rect.shrink(0.5),
                        0.0,
                        egui::Stroke::new(1.0_f32, p.line_strong),
                        egui::StrokeKind::Inside,
                    );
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
                    egui::FontId::proportional(font::BODY),
                    if item.entry.dir {
                        p.relay.solid
                    } else {
                        p.muted
                    },
                );
                x += 22.0;
                let name_right = rect.left() + name_w - 8.0;
                let renaming = rename
                    .as_mut()
                    .filter(|e| e.dir == item.dir && e.from == item.entry.name);
                if let Some(edit) = renaming {
                    let edit_rect = egui::Rect::from_min_max(
                        egui::pos2(x - 4.0, rect.top() + 1.0),
                        egui::pos2(name_right.max(x + 80.0), rect.bottom() - 1.0),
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
                            .desired_width(edit_rect.width()),
                    );
                    if edit.fresh {
                        resp.request_focus();
                        edit.fresh = false;
                    }
                    if resp.changed() {
                        let exists = |n: &str| listing_for_rename.iter().any(|e| e.name == n);
                        edit.check(windows, &exists);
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
                        ui.painter().text(
                            egui::pos2(rect.right() - 8.0, cy),
                            Align2::RIGHT_CENTER,
                            err,
                            egui::FontId::proportional(font::SMALL),
                            p.problem.text,
                        );
                    }
                    continue;
                }
                let clip = egui::Rect::from_min_max(
                    egui::pos2(x, rect.top()),
                    egui::pos2(name_right.max(x), rect.bottom()),
                );
                ui.painter().with_clip_rect(clip).text(
                    egui::pos2(x, cy),
                    Align2::LEFT_CENTER,
                    &item.entry.name,
                    egui::FontId::proportional(font::BODY),
                    p.ink,
                );
                if !item.entry.dir {
                    ui.painter().text(
                        egui::pos2(rect.left() + name_w + SIZE_W - 10.0, cy),
                        Align2::RIGHT_CENTER,
                        size_text(item.entry.size),
                        egui::FontId::proportional(font::SMALL),
                        p.muted,
                    );
                }
                ui.painter().text(
                    egui::pos2(rect.left() + name_w + SIZE_W + 6.0, cy),
                    Align2::LEFT_CENTER,
                    time_text(item.entry.modified),
                    egui::FontId::proportional(font::SMALL),
                    p.muted,
                );
                // 交互
                let on_tri = r
                    .interact_pointer_pos()
                    .is_some_and(|pos| item.entry.dir && tri.contains(pos));
                let mods = ui.input(|i| Mods {
                    ctrl: i.modifiers.command,
                    shift: i.modifiers.shift,
                });
                if r.clicked() {
                    events.push(if on_tri {
                        RowEvent::Toggle(item.path.clone())
                    } else {
                        RowEvent::Click(item.path.clone(), mods)
                    });
                }
                if r.double_clicked() && !on_tri {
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
            if range.end >= rows.len() {
                let h = ui.available_height().max(28.0);
                let (rect, r) =
                    ui.allocate_exact_size(egui::vec2(row_w, h), egui::Sense::click_and_drag());
                if r.clicked() {
                    events.push(RowEvent::ClearSelection);
                }
                if r.secondary_clicked() {
                    let pos = r.interact_pointer_pos().unwrap_or(rect.center());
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
        if rows.is_empty() && !loading && self.pane_ref(side).error.is_none() {
            let text = if self.pane_ref(side).tree.has_root() {
                "这个文件夹是空的"
            } else if side == Side::Remote && link.is_none() {
                "还没连上对方"
            } else {
                "没有内容"
            };
            ui.painter().text(
                list_rect.center(),
                Align2::CENTER_CENTER,
                text,
                egui::FontId::proportional(font::BODY),
                p.muted,
            );
        }

        // 放下：目标是被指的文件夹，指在别处就是这一栏的当前目录
        let in_list = ui.rect_contains_pointer(list_rect);
        if let Some(d) = dragged.as_deref().filter(|_| in_list) {
            let (target, ok) = match &hovered_folder {
                Some((path, ok)) => (path.clone(), *ok),
                None => (root.clone(), true),
            };
            let plan = drop_on(d, side, &target, ops);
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
                    if let Some(t) = &target {
                        if !self.pane_ref(side).selection.contains(t) {
                            self.pane(side).selection.select_only(t);
                        }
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
            });
        }
    }

    /// 右键菜单（自己画：能灰掉不能用的项并说原因）。
    fn menu_ui(&mut self, ctx: &egui::Context, p: &Palette, link: Option<&Arc<Link>>) {
        let Some(state) = self.menu.clone() else {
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
            connected: side == Side::Local || link.is_some(),
            ops: Self::ops(side, link),
            clip: self.clip_state(side),
        };
        let os = Self::os(side, link);
        let mut chosen = None;
        let area = egui::Area::new(egui::Id::new("files-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(state.pos)
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(230.0);
                    for entry in menu(&mctx) {
                        match entry {
                            MenuEntry::Separator => {
                                ui.separator();
                            }
                            MenuEntry::Item {
                                act,
                                enabled,
                                why_not,
                            } => {
                                let button = egui::Button::new(label(act, side, os))
                                    .shortcut_text(
                                        RichText::new(shortcut(act, mac())).color(p.muted),
                                    )
                                    .frame(false)
                                    .min_size(egui::vec2(ui.available_width(), 24.0));
                                let mut r = ui.add_enabled(enabled, button);
                                if let Some(why) = &why_not {
                                    r = r.on_disabled_hover_text(why);
                                }
                                if r.clicked() {
                                    chosen = Some(act);
                                }
                            }
                        }
                    }
                });
            });
        let outside = ctx.input(|i| i.pointer.any_pressed()) && !area.response.contains_pointer();
        let escape = ctx.input(|i| i.key_pressed(Key::Escape));
        if let Some(act) = chosen {
            self.menu = None;
            self.act(ctx, side, act, state.target.as_deref(), link);
        } else if (outside && !state.fresh) || escape {
            self.menu = None;
        } else if let Some(m) = &mut self.menu {
            m.fresh = false;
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
        egui::Window::new(prompt.title())
            .id(egui::Id::new("files-delete"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width(440.0);
                ui.label(prompt.body());
                ui.add_space(space::S6);
                for item in prompt.items.iter().take(6) {
                    ui.label(format!(
                        "{}  {}",
                        if item.is_dir {
                            icon::FOLDER
                        } else {
                            icon::FILE
                        },
                        item.name
                    ));
                }
                if prompt.items.len() > 6 {
                    ui.label(
                        RichText::new(format!("……等共 {} 项", prompt.items.len())).color(p.muted),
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
                            egui::Button::new(RichText::new(prompt.confirm_label()).color(text))
                                .fill(fill),
                        )
                        .clicked()
                    {
                        confirm = true;
                    }
                    if ui.button("取消").clicked() {
                        cancel = true;
                    }
                    if prompt.stage == DeleteStage::Trash {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .small_button(RichText::new("永久删除…").color(p.muted))
                                .on_hover_text("不进回收站，删除后找不回来；还会再确认一次")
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
        // 回车只确认“移到回收站”；永久删除必须点按钮
        if prompt.stage == DeleteStage::Trash && ctx.input(|i| i.key_pressed(Key::Enter)) {
            confirm = true;
        }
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
        egui::Window::new("属性")
            .id(egui::Id::new("files-props"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                egui::Grid::new("files-props-grid")
                    .num_columns(2)
                    .spacing([16.0, 6.0])
                    .show(ui, |ui| {
                        for (k, v) in &rows {
                            ui.label(RichText::new(k).color(p.muted));
                            ui.label(v);
                            ui.end_row();
                        }
                    });
                ui.add_space(space::S8);
                if ui.button("关闭").clicked() {
                    close = true;
                }
            });
        if close {
            self.props = None;
        }
    }

    fn transfers_ui(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.add_space(space::S4);
        ui.horizontal(|ui| {
            ui.label(RichText::new("传输").strong().size(font::SUBTITLE));
            if let Err(why) = &self.runner {
                ui.label(RichText::new(why).color(p.problem.text));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(format!("{}  清空记录", icon::TRASH)).clicked() {
                    self.queue.clear_finished();
                    if let Err(e) = self.queue.save(&self.data_dir) {
                        log::warn!("保存传输记录失败：{e}");
                    }
                }
            });
        });
        let now = Instant::now();
        let tasks = self.queue.tasks().to_vec();
        egui::ScrollArea::vertical()
            .id_salt("transfers")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for t in &tasks {
                    ui.horizontal(|ui| {
                        let arrow = match t.direction {
                            Direction::Upload => icon::UPLOAD_SIMPLE,
                            Direction::Download => icon::DOWNLOAD_SIMPLE,
                        };
                        let open = self.expanded.contains(&t.id);
                        let caret = if open {
                            icon::CARET_UP
                        } else {
                            icon::ARROW_RIGHT
                        };
                        if ui.small_button(caret).on_hover_text("展开").clicked()
                            && !self.expanded.remove(&t.id)
                        {
                            self.expanded.insert(t.id);
                        }
                        let first = t.names.first().cloned().unwrap_or_default();
                        let what = if t.names.len() > 1 {
                            format!("{first} 等 {} 项", t.names.len())
                        } else {
                            first
                        };
                        ui.label(format!("{arrow}  {what}"));
                        let (done, total) = t.bytes();
                        let frac = if total == 0 {
                            0.0
                        } else {
                            done as f32 / total as f32
                        };
                        let (text, color) = match &t.state {
                            State::Queued => ("排队中".to_owned(), p.muted),
                            State::Running => {
                                let speed = t.speed(now).map_or_else(String::new, |s| {
                                    format!("  {}/s", size_text(s.to_u64().unwrap_or(0)))
                                });
                                let eta = t.eta(now).map_or_else(String::new, |e| {
                                    format!("  剩 {}", duration_text(e))
                                });
                                (
                                    format!(
                                        "{} / {}{speed}{eta}",
                                        size_text(done),
                                        size_text(total)
                                    ),
                                    p.ink,
                                )
                            }
                            State::Done(n) => {
                                let mut text = format!("完成：{n} 个文件，{}", size_text(total));
                                // 同名文件“两个都留”：不是失败，但要让用户知道新文件叫什么
                                for (_, to) in &t.saved_as {
                                    text.push_str(&format!("；已保存为 {to}"));
                                }
                                (text, p.direct.text)
                            }
                            State::Failed(f) => (transfer_failed(f, self.s), p.problem.text),
                            State::Cancelled => ("已取消".to_owned(), p.muted),
                        };
                        ui.add(egui::ProgressBar::new(frac).desired_width(220.0));
                        let row = ui.label(RichText::new(text).color(color));
                        // 失败：原文悬停可见，可以复制给开发者（行里只说原因和办法）
                        if let State::Failed(f) = &t.state {
                            let _ = row.on_hover_text(&f.details);
                            if ui
                                .small_button(icon::COPY)
                                .on_hover_text(self.s.copy_details)
                                .clicked()
                            {
                                ui.ctx().copy_text(f.details.clone());
                            }
                        }
                        match t.state {
                            State::Queued => {
                                if ui
                                    .small_button(icon::ARROW_LINE_UP)
                                    .on_hover_text("置顶")
                                    .clicked()
                                {
                                    self.queue.to_top(t.id);
                                }
                                if ui
                                    .small_button(icon::CARET_UP)
                                    .on_hover_text("往前挪")
                                    .clicked()
                                {
                                    self.queue.move_up(t.id);
                                }
                                if ui.small_button(icon::X).on_hover_text("取消").clicked() {
                                    if let Ok(r) = &mut self.runner {
                                        r.cancel(&mut self.queue, t.id);
                                    }
                                }
                            }
                            State::Running => {
                                if ui.small_button(icon::X).on_hover_text("取消").clicked() {
                                    if let Ok(r) = &mut self.runner {
                                        r.cancel(&mut self.queue, t.id);
                                    }
                                }
                            }
                            State::Failed(_) | State::Cancelled => {
                                if ui
                                    .small_button(icon::ARROW_COUNTER_CLOCKWISE)
                                    .on_hover_text("重试（断点续传）")
                                    .clicked()
                                {
                                    if let Some(new) = self.queue.retry(t.id) {
                                        for job in &mut self.jobs {
                                            job.replace_task(t.id, new);
                                        }
                                    }
                                }
                            }
                            State::Done(_) => {}
                        }
                        if ui
                            .small_button(icon::FOLDER_OPEN)
                            .on_hover_text("打开本机文件夹")
                            .clicked()
                        {
                            if let Err(why) = super::app::open_folder(t.folder()) {
                                self.note = Some(why);
                            }
                        }
                    });
                    if self.expanded.contains(&t.id) {
                        ui.indent(("names", t.id), |ui| {
                            ui.label(
                                RichText::new(format!("本机：{}", t.local_dir.display()))
                                    .color(p.muted),
                            );
                            ui.label(
                                RichText::new(format!("对方：{}", t.remote_dir)).color(p.muted),
                            );
                            for n in &t.names {
                                ui.label(child(&t.local_dir.display().to_string(), n));
                            }
                        });
                    }
                    ui.separator();
                }
            });
    }
}
