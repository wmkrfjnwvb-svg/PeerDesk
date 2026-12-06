//! 在远程画面里粘贴文件：什么时候走文件通道、怎么连、传去哪里、传输窗口显示什么、关窗口要不要问
//! （不画界面，可测试；窗口在 `paste_window.rs`）。
//!
//! 为什么要有这条路：剪贴板同步只推 20 MB 以内的文件（`FILES_LIMIT`），更大的以前只提示
//! “请用文件传输”，用户得自己去开文件管理。现在粘贴时直接走这台设备的文件通道（和文件管理共用
//! 同一条连接、同一个传输列表），第一次粘贴时才连，之后复用。
//!
//! 连接过程是一个显式状态机，每个状态都有出口和时限（见 [`Job::step`]）：
//! 连接中 → 取对方位置 → 已入队；任何一步出错、断开、超时都落到“失败”，原因写给用户看。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use num_traits::ToPrimitive;
use peerdesk_core::browse::Place;

use super::files::{duration_text, size_text};
use super::i18n::Strings;
use super::launch::banner;
use super::state::ViewPhase;
use super::transfers::{State, Task};

/// 粘贴大文件走文件通道的总开关（1.0 暂时关闭）。
///
/// 关闭时粘贴键照常转发给远程，小文件靠剪贴板同步，大文件仍提示“请用文件传输”。
/// 原因：粘贴大文件要做到“按一次 Ctrl+V 就粘进用户所在的窗口”，需要拦截粘贴键、被控端自动粘贴、
/// 判断最近一次复制在哪边，这些还没做完，先做文件以外的部分。
/// 进度和做到哪、还差什么，见分支 `claude/paste-wip`（最后一次提交的说明）；以后在那个分支接着做，
/// 做完把这里改成 `true`。
pub const FILE_CHANNEL_PASTE: bool = false;

/// 等文件通道连上的最长时间。
pub const CONNECT_LIMIT: Duration = Duration::from_secs(60);
/// 等对方回答“放哪里”的最长时间。
pub const PLACES_LIMIT: Duration = Duration::from_secs(15);

/// 复制的这些文件有多大。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Scan {
    /// 文件个数（文件夹里的算进去，符号链接不算）。
    pub files: usize,
    /// 总字节数。
    pub bytes: u64,
}

/// 数一数 `paths` 里有多少文件、多少字节。文件夹往里走；读不了的跳过；符号链接不跟随。
/// 数到 `max_files` 个文件或 `limit` 字节以上就停（只要知道“超没超”，不必把大目录走完）。
#[must_use]
pub fn scan(paths: &[PathBuf], limit: u64, max_files: usize) -> Scan {
    let mut out = Scan::default();
    let mut stack: Vec<PathBuf> = paths.to_vec();
    while let Some(path) = stack.pop() {
        if out.bytes > limit || out.files > max_files {
            break;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&path) {
                stack.extend(entries.flatten().map(|e| e.path()));
            }
        } else if meta.is_file() {
            out.files += 1;
            out.bytes = out.bytes.saturating_add(meta.len());
        }
    }
    out
}

/// 剪贴板同步带得动吗：带得动就由它推到对方剪贴板（对方自己粘贴），带不动才走文件通道。
#[must_use]
pub const fn needs_channel(scan: Scan, limit: u64, max_files: usize) -> bool {
    scan.bytes > limit || scan.files > max_files
}

/// 复制的路径按所在文件夹分组：（文件夹，里面的名字）。文件传输按“文件夹 + 名字”下任务。
#[must_use]
pub fn group_paths(paths: &[PathBuf]) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for path in paths {
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            continue;
        };
        let (dir, name) = (
            dir.display().to_string(),
            name.to_string_lossy().into_owned(),
        );
        match groups.iter_mut().find(|(d, _)| *d == dir) {
            Some((_, names)) => names.push(name),
            None => groups.push((dir, vec![name])),
        }
    }
    groups
}

/// 粘贴的文件放到对方哪里：“下载”优先，没有就用第一个位置（主目录）。
/// 磁盘（C:、根目录）不选：不能把文件扔进别人的磁盘根目录。
#[must_use]
pub fn pick_destination(places: &[Place]) -> Option<String> {
    let roots = |p: &&Place| !p.label.ends_with(':') && !p.label.starts_with("根目录");
    places
        .iter()
        .filter(roots)
        .find(|p| p.label == "下载")
        .or_else(|| places.iter().find(roots))
        .map(|p| p.path.clone())
}

/// 文件通道现在的样子（由界面从会话状态里取）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkState {
    /// 还在连（或重连）。
    Connecting,
    /// 连上了；`files` 是对方支持不支持文件传输。
    Ready {
        /// 对方支持文件传输。
        files: bool,
    },
    /// 连接结束了，原因（给用户看的一句话）。
    Ended(String),
}

/// 文件会话的状态翻成文件通道的状态：`has_link` 是连接对象已经有了，`files_ok` 是对方支持文件传输。
/// 连上了却没有连接对象（对方版本太旧不认文件会话）算“不支持”，不当成还在连。
#[must_use]
pub fn link_state(
    phase: &ViewPhase,
    has_link: bool,
    files_ok: bool,
    target: &str,
    s: &Strings,
) -> LinkState {
    match phase {
        ViewPhase::Connecting | ViewPhase::Reconnecting { .. } => LinkState::Connecting,
        ViewPhase::Connected { .. } => LinkState::Ready {
            files: has_link && files_ok,
        },
        ViewPhase::Ended { .. } => {
            LinkState::Ended(banner(phase, target, s).map_or_else(String::new, |b| b.text))
        }
    }
}

/// 失败的原因（界面按语言说一句原因、一句办法）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// 文件通道连不上或断了。
    Ended(String),
    /// 对方版本太旧。
    TooOld,
    /// 等太久。
    Timeout(u64),
    /// 取对方位置失败。
    Places(String),
    /// 对方没有能放文件的文件夹。
    NoDest,
}

impl Why {
    /// 给用户看的话。
    #[must_use]
    pub fn text(&self, name: &str, s: &Strings) -> String {
        match self {
            Why::Ended(why) => s
                .xfer_why_ended
                .replace("{name}", name)
                .replace("{why}", why),
            Why::TooOld => s.xfer_why_old.replace("{name}", name),
            Why::Timeout(secs) => s
                .xfer_why_timeout
                .replace("{name}", name)
                .replace("{secs}", &secs.to_string()),
            Why::Places(why) => s
                .xfer_why_places
                .replace("{name}", name)
                .replace("{why}", why),
            Why::NoDest => s.xfer_why_empty.replace("{name}", name),
        }
    }
}

/// 一次粘贴走到哪一步了。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// 等文件通道连上。
    Connecting {
        /// 从什么时候开始等。
        since: Instant,
    },
    /// 已经问了对方位置，等回答。
    Asking {
        /// 从什么时候开始等。
        since: Instant,
    },
    /// 任务已经入队（编号见 [`Job::tasks`]）。
    Queued,
    /// 失败了。
    Failed(Why),
}

/// [`Job::step`] 要界面做的事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// 什么都不用做。
    Wait,
    /// 向对方要位置（`Request::Places`）。
    AskPlaces,
}

/// 一次粘贴：哪台设备、粘了哪些文件、走到哪一步、对应哪些传输任务。
#[derive(Debug, Clone)]
pub struct Job {
    /// 编号。
    pub id: u64,
    /// 设备（文件会话的标题）。
    pub device: String,
    /// 设备名（给人看：电脑名，没有就用标题）。
    pub name: String,
    /// 粘贴的路径。
    pub paths: Vec<PathBuf>,
    /// 粘贴的文件个数（文件夹里的也算）。
    pub files: usize,
    /// 当前步骤。
    pub stage: Stage,
    /// 传到对方哪里（取到位置后才有）。
    pub dest: Option<String>,
    /// 对应的传输任务。
    pub tasks: Vec<u64>,
    /// 用户关掉了这个窗口（任务照常，列表里仍能看到）。
    pub dismissed: bool,
}

impl Job {
    /// 新的一次粘贴，从“等文件通道”开始。
    #[must_use]
    pub fn new(
        id: u64,
        device: &str,
        name: &str,
        paths: Vec<PathBuf>,
        files: usize,
        now: Instant,
    ) -> Self {
        Self {
            id,
            device: device.to_owned(),
            name: if name.is_empty() { device } else { name }.to_owned(),
            paths,
            files,
            stage: Stage::Connecting { since: now },
            dest: None,
            tasks: Vec::new(),
            dismissed: false,
        }
    }

    /// 还在路上（连接、取位置）：窗口要显示“正在连接”。
    #[must_use]
    pub const fn preparing(&self) -> bool {
        matches!(self.stage, Stage::Connecting { .. } | Stage::Asking { .. })
    }

    /// 每帧调用：按文件通道的状态往前走一步。每个状态都有出口：断开、版本旧、超时都转成失败。
    pub fn step(&mut self, now: Instant, link: &LinkState) -> Step {
        match (&self.stage, link) {
            (Stage::Queued | Stage::Failed(_), _) => Step::Wait,
            (_, LinkState::Ended(why)) => {
                self.stage = Stage::Failed(Why::Ended(why.clone()));
                Step::Wait
            }
            (Stage::Connecting { .. }, LinkState::Ready { files: false }) => {
                self.stage = Stage::Failed(Why::TooOld);
                Step::Wait
            }
            (Stage::Connecting { .. }, LinkState::Ready { files: true }) => {
                self.stage = Stage::Asking { since: now };
                Step::AskPlaces
            }
            (Stage::Connecting { since }, LinkState::Connecting) => {
                if now.saturating_duration_since(*since) >= CONNECT_LIMIT {
                    self.stage = Stage::Failed(Why::Timeout(CONNECT_LIMIT.as_secs()));
                }
                Step::Wait
            }
            (Stage::Asking { since }, LinkState::Connecting | LinkState::Ready { .. }) => {
                if now.saturating_duration_since(*since) >= PLACES_LIMIT {
                    self.stage = Stage::Failed(Why::Places(String::new()));
                }
                Step::Wait
            }
        }
    }

    /// 对方回答了位置：选好目的地并按文件夹分组，界面据此入队；选不出来或出错就失败。
    pub fn on_places(
        &mut self,
        reply: Result<Vec<Place>, String>,
    ) -> Option<Vec<(String, Vec<String>)>> {
        if !matches!(self.stage, Stage::Asking { .. }) {
            return None;
        }
        match reply {
            Err(why) => {
                self.stage = Stage::Failed(Why::Places(why));
                None
            }
            Ok(places) => match pick_destination(&places) {
                None => {
                    self.stage = Stage::Failed(Why::NoDest);
                    None
                }
                Some(dest) => {
                    self.dest = Some(dest);
                    let groups = group_paths(&self.paths);
                    self.stage = Stage::Queued;
                    Some(groups)
                }
            },
        }
    }

    /// 是不是同一台设备上同样这些文件的粘贴（连按两次 Ctrl+V 不重复传）。
    #[must_use]
    pub fn same_as(&self, device: &str, paths: &[PathBuf]) -> bool {
        self.device == device && self.paths == paths
    }

    /// 重新开始（失败后用户再粘一次或点重试时，从连接起重走）。
    pub fn restart(&mut self, now: Instant) {
        self.stage = Stage::Connecting { since: now };
        self.dest = None;
        self.tasks.clear();
        self.dismissed = false;
    }
}

/// 一行任务现在是什么情况。
#[derive(Debug, Clone, PartialEq)]
pub enum RowState {
    /// 排队，设备连着，等轮到。
    Queued,
    /// 排队，但设备的连接断了：连回来自动续传。
    WaitingLink,
    /// 正在传。
    Running {
        /// 已传、总共（字节）。
        bytes: (u64, u64),
        /// 速度（字节/秒）。
        speed: Option<f64>,
        /// 剩余秒数。
        eta: Option<u64>,
    },
    /// 完成（文件数）。
    Done(usize),
    /// 失败（原因的话）。
    Failed(String),
    /// 取消了。
    Cancelled,
}

impl RowState {
    /// 这一行的状态。`link_up`：这个任务的设备现在连着。`why` 把失败的任务说成一句话。
    #[must_use]
    pub fn of(task: &Task, now: Instant, link_up: bool, why: impl Fn(&Task) -> String) -> Self {
        match &task.state {
            State::Queued if link_up => RowState::Queued,
            State::Queued => RowState::WaitingLink,
            State::Running => RowState::Running {
                bytes: task.bytes(),
                speed: task.speed(now),
                eta: task.eta(now),
            },
            State::Done(n) => RowState::Done(*n),
            State::Failed(_) => RowState::Failed(why(task)),
            State::Cancelled => RowState::Cancelled,
        }
    }

    /// 还没结束（取消按钮要不要显示）。
    #[must_use]
    pub const fn active(&self) -> bool {
        matches!(
            self,
            RowState::Queued | RowState::WaitingLink | RowState::Running { .. }
        )
    }

    /// 进度条的比例（0 到 1）；不在传时为 `None`。
    #[must_use]
    pub fn fraction(&self) -> Option<f32> {
        match self {
            RowState::Running {
                bytes: (done, total),
                ..
            } => Some(if *total == 0 {
                0.0
            } else {
                (*done as f64 / *total as f64)
                    .clamp(0.0, 1.0)
                    .to_f32()
                    .unwrap_or(0.0)
            }),
            RowState::Queued
            | RowState::WaitingLink
            | RowState::Done(_)
            | RowState::Failed(_)
            | RowState::Cancelled => None,
        }
    }
}

/// 一批任务的合计（窗口头部）。
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    /// 没结束的任务数。
    pub active: usize,
    /// 完成的。
    pub done: usize,
    /// 失败的。
    pub failed: usize,
    /// 取消的。
    pub cancelled: usize,
    /// 已传、总共（字节，所有任务合计）。
    pub bytes: (u64, u64),
    /// 合计速度（字节/秒），正在传的几个相加。
    pub speed: Option<f64>,
    /// 全部传完还要几秒（按合计速度算）。
    pub eta: Option<u64>,
}

impl Summary {
    /// 合计这些任务。
    #[must_use]
    pub fn of<'a>(tasks: impl IntoIterator<Item = &'a Task>, now: Instant) -> Self {
        let mut out = Summary {
            active: 0,
            done: 0,
            failed: 0,
            cancelled: 0,
            bytes: (0, 0),
            speed: None,
            eta: None,
        };
        let mut speed = 0.0f64;
        let mut any_speed = false;
        for t in tasks {
            // 字节只合计没结束的：失败、取消的没传完的字节不该拖长“剩余时间”
            let (done, total) = t.bytes();
            if !t.state.finished() {
                out.bytes.0 = out.bytes.0.saturating_add(done);
                out.bytes.1 = out.bytes.1.saturating_add(total);
            }
            match &t.state {
                State::Queued => out.active += 1,
                State::Running => {
                    out.active += 1;
                    if let Some(s) = t.speed(now) {
                        speed += s;
                        any_speed = true;
                    }
                }
                State::Done(_) => out.done += 1,
                State::Failed(_) => out.failed += 1,
                State::Cancelled => out.cancelled += 1,
            }
        }
        if any_speed && speed > 0.0 {
            out.speed = Some(speed);
            let left = out.bytes.1.saturating_sub(out.bytes.0) as f64 / speed;
            out.eta = Some(left.ceil().to_u64().unwrap_or(0));
        }
        out
    }

    /// 一个都没在传了（全结束，或者没有任务）。
    #[must_use]
    pub const fn finished(&self) -> bool {
        self.active == 0
    }

    /// “3 个进行中 · 68.4 MB/s · 剩余 2:10”；速度还没量出来时只说个数。
    #[must_use]
    pub fn line(&self, s: &Strings) -> String {
        match (self.speed, self.eta) {
            (Some(speed), Some(eta)) => s
                .xfer_summary
                .replace("{n}", &self.active.to_string())
                .replace("{speed}", &speed_text(speed))
                .replace("{eta}", &duration_text(eta)),
            _ => s.transfers_count.replace("{n}", &self.active.to_string()),
        }
    }
}

/// 速度给人看：“38.2 MB/s”。
#[must_use]
pub fn speed_text(bytes_per_sec: f64) -> String {
    format!(
        "{}/s",
        size_text(bytes_per_sec.max(0.0).to_u64().unwrap_or(0))
    )
}

/// 一行任务右侧：“38.2 MB/s · 剩余 0:42”；还量不出速度时为空。
#[must_use]
pub fn speed_eta_text(speed: Option<f64>, eta: Option<u64>, s: &Strings) -> String {
    match (speed, eta) {
        (Some(speed), Some(eta)) => s
            .xfer_speed_eta
            .replace("{speed}", &speed_text(speed))
            .replace("{eta}", &duration_text(eta)),
        (Some(speed), None) => speed_text(speed),
        (None, _) => String::new(),
    }
}

/// 窗口头部那一句：连接中、正在粘贴、粘完了、失败。
#[must_use]
pub fn head(job: &Job, summary: &Summary, s: &Strings) -> String {
    let fill = |text: &str| {
        text.replace("{n}", &job.files.to_string())
            .replace("{name}", &job.name)
    };
    match &job.stage {
        Stage::Connecting { .. } | Stage::Asking { .. } => fill(s.xfer_connecting),
        Stage::Failed(_) => fill(s.xfer_failed_head),
        Stage::Queued if summary.finished() && summary.failed == 0 && summary.cancelled == 0 => {
            fill(s.xfer_pasted_head)
        }
        Stage::Queued => fill(s.xfer_paste_head),
    }
}

/// 关窗口时要不要问：有 `active` 个任务没传完才问。
#[must_use]
pub const fn ask_on_close(active: usize) -> bool {
    active > 0
}

/// 关窗口提示的选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseChoice {
    /// 继续在后台传，关窗口。
    Keep,
    /// 结束传输，关窗口。
    Stop,
    /// 不关了，回到窗口。
    Back,
}

/// 关窗口提示的标题和正文。
#[must_use]
pub fn close_text(active: usize, s: &Strings) -> (String, &'static str) {
    (
        s.close_xfer_title.replace("{n}", &active.to_string()),
        s.close_xfer_body,
    )
}

/// 路径的最后一段（给人看）。
#[must_use]
pub fn leaf(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::gui::i18n::{EN, ZH};
    use crate::gui::transfers::{Direction, Queue, TransferFailure};

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("peerdesk-paste-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn place(label: &str, path: &str) -> Place {
        Place {
            label: label.into(),
            path: path.into(),
        }
    }

    fn job(now: Instant) -> Job {
        Job::new(
            1,
            "ABC-123",
            "Mac mini",
            vec![
                PathBuf::from("/a/x.bin"),
                PathBuf::from("/a/y.bin"),
                PathBuf::from("/b/z"),
            ],
            3,
            now,
        )
    }

    #[test]
    fn scan_counts_files_and_stops_early() {
        let dir = scratch("scan");
        let sub = dir.join("d");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("a"), vec![0u8; 100]).unwrap();
        std::fs::write(sub.join("b"), vec![0u8; 50]).unwrap();
        std::fs::write(dir.join("c"), vec![0u8; 10]).unwrap();
        let all = scan(&[sub.clone(), dir.join("c"), dir.join("none")], 1000, 10);
        assert_eq!(
            all,
            Scan {
                files: 3,
                bytes: 160
            }
        );
        // 超了就停，不用走完
        let few = scan(std::slice::from_ref(&dir), 120, 10);
        assert!(few.bytes >= 120 && few.files <= 3);
        let many = scan(std::slice::from_ref(&dir), 1000, 1);
        assert!(many.files <= 3 && many.files >= 2);
        assert_eq!(scan(&[], 10, 10), Scan::default());
    }

    #[cfg(unix)]
    #[test]
    fn scan_does_not_follow_symlinks() {
        let dir = scratch("link");
        std::fs::write(dir.join("real"), vec![0u8; 10]).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        assert_eq!(scan(&[dir.join("link")], 100, 10), Scan::default());
    }

    #[test]
    fn channel_is_needed_only_beyond_the_clipboard_limit() {
        let s = |files, bytes| Scan { files, bytes };
        assert!(!needs_channel(s(3, 20), 20, 1000));
        assert!(needs_channel(s(3, 21), 20, 1000));
        assert!(needs_channel(s(1001, 1), 20, 1000));
        assert!(!needs_channel(s(1000, 1), 20, 1000));
    }

    #[test]
    fn groups_by_folder_in_order() {
        let g = group_paths(&[
            PathBuf::from("/a/x"),
            PathBuf::from("/b/z"),
            PathBuf::from("/a/y"),
            PathBuf::from("/"),
        ]);
        assert_eq!(
            g,
            vec![
                ("/a".to_owned(), vec!["x".to_owned(), "y".to_owned()]),
                ("/b".to_owned(), vec!["z".to_owned()]),
            ]
        );
    }

    #[test]
    fn destination_prefers_downloads_and_never_a_disk_root() {
        let places = [
            place("主目录", "/home/u"),
            place("桌面", "/home/u/Desktop"),
            place("下载", "/home/u/Downloads"),
            place("根目录 /", "/"),
        ];
        assert_eq!(
            pick_destination(&places).as_deref(),
            Some("/home/u/Downloads")
        );
        assert_eq!(pick_destination(&places[..2]).as_deref(), Some("/home/u"));
        assert_eq!(
            pick_destination(&[place("C:", "C:\\"), place("D:", "D:\\")]),
            None
        );
        assert_eq!(pick_destination(&[place("根目录 /", "/")]), None);
        assert_eq!(pick_destination(&[]), None);
    }

    #[test]
    fn connecting_walks_to_asking_then_queued() {
        let t0 = Instant::now();
        let mut j = job(t0);
        assert!(j.preparing());
        assert_eq!(j.step(t0, &LinkState::Connecting), Step::Wait);
        assert!(j.preparing());
        assert_eq!(
            j.step(t0, &LinkState::Ready { files: true }),
            Step::AskPlaces
        );
        assert!(matches!(j.stage, Stage::Asking { .. }));
        // 问了以后不会重复问
        assert_eq!(j.step(t0, &LinkState::Ready { files: true }), Step::Wait);
        let groups = j
            .on_places(Ok(vec![
                place("主目录", "/h"),
                place("下载", "/h/Downloads"),
            ]))
            .unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(j.dest.as_deref(), Some("/h/Downloads"));
        assert_eq!(j.stage, Stage::Queued);
        assert!(!j.preparing());
        // 入队后不再动
        assert_eq!(j.step(t0, &LinkState::Ended("x".into())), Step::Wait);
        assert_eq!(j.stage, Stage::Queued);
        assert!(j.on_places(Ok(vec![])).is_none());
    }

    #[test]
    fn every_stage_has_an_exit() {
        let t0 = Instant::now();
        // 断开
        let mut j = job(t0);
        j.step(t0, &LinkState::Ended("密码不对".into()));
        assert_eq!(j.stage, Stage::Failed(Why::Ended("密码不对".into())));
        // 对方太旧
        let mut j = job(t0);
        j.step(t0, &LinkState::Ready { files: false });
        assert_eq!(j.stage, Stage::Failed(Why::TooOld));
        // 连接超时
        let mut j = job(t0);
        j.step(
            t0 + CONNECT_LIMIT - Duration::from_secs(1),
            &LinkState::Connecting,
        );
        assert!(j.preparing());
        j.step(t0 + CONNECT_LIMIT, &LinkState::Connecting);
        assert_eq!(j.stage, Stage::Failed(Why::Timeout(60)));
        // 取位置超时
        let mut j = job(t0);
        j.step(t0, &LinkState::Ready { files: true });
        j.step(
            t0 + PLACES_LIMIT - Duration::from_secs(1),
            &LinkState::Ready { files: true },
        );
        assert!(j.preparing());
        j.step(t0 + PLACES_LIMIT, &LinkState::Ready { files: true });
        assert!(matches!(j.stage, Stage::Failed(Why::Places(_))));
        // 取位置时断开
        let mut j = job(t0);
        j.step(t0, &LinkState::Ready { files: true });
        j.step(t0, &LinkState::Ended("断了".into()));
        assert_eq!(j.stage, Stage::Failed(Why::Ended("断了".into())));
        // 取位置出错、没有位置
        let mut j = job(t0);
        j.step(t0, &LinkState::Ready { files: true });
        assert!(j.on_places(Err("拒绝".into())).is_none());
        assert_eq!(j.stage, Stage::Failed(Why::Places("拒绝".into())));
        let mut j = job(t0);
        j.step(t0, &LinkState::Ready { files: true });
        assert!(j.on_places(Ok(vec![place("C:", "C:\\")])).is_none());
        assert_eq!(j.stage, Stage::Failed(Why::NoDest));
        // 没问过就来了回答：不理
        let mut j = job(t0);
        assert!(j.on_places(Ok(vec![place("下载", "/d")])).is_none());
        assert!(j.preparing());
        // 失败后重新开始
        j.stage = Stage::Failed(Why::TooOld);
        j.tasks.push(9);
        j.dismissed = true;
        j.restart(t0);
        assert!(j.preparing() && j.tasks.is_empty() && !j.dismissed && j.dest.is_none());
    }

    #[test]
    fn every_failure_has_a_reason_in_both_languages() {
        for s in [&ZH, &EN] {
            for why in [
                Why::Ended("x".into()),
                Why::TooOld,
                Why::Timeout(60),
                Why::Places("y".into()),
                Why::NoDest,
            ] {
                let text = why.text("Mac mini", s);
                assert!(text.contains("Mac mini"), "{text}");
                assert!(!text.contains('{'), "{text}");
            }
        }
        assert!(Why::Timeout(60).text("m", &ZH).contains("60"));
        assert!(Why::Ended("密码不对".into())
            .text("m", &ZH)
            .contains("密码不对"));
    }

    fn queue_with(n: usize) -> (Queue, Vec<u64>) {
        let mut q = Queue::default();
        let ids = (0..n)
            .map(|i| {
                q.add(
                    Direction::Upload,
                    PathBuf::from("/a"),
                    "/r".into(),
                    vec![format!("f{i}")],
                )
            })
            .collect();
        (q, ids)
    }

    fn set_progress(q: &Queue, id: u64, done: u64, total: u64) {
        use std::sync::atomic::Ordering::Relaxed;
        let p = &q.get(id).unwrap().progress;
        p.done.store(done, Relaxed);
        p.total.store(total, Relaxed);
    }

    #[test]
    fn row_states_follow_the_task() {
        let now = Instant::now();
        let (mut q, ids) = queue_with(5);
        let why = |_: &Task| "磁盘满了".to_owned();
        let state = |q: &Queue, id: u64, up: bool| RowState::of(q.get(id).unwrap(), now, up, why);
        assert_eq!(state(&q, ids[0], true), RowState::Queued);
        assert_eq!(state(&q, ids[0], false), RowState::WaitingLink);
        q.start(ids[0], now - Duration::from_secs(2));
        set_progress(&q, ids[0], 500, 1000);
        let running = state(&q, ids[0], true);
        let RowState::Running { bytes, speed, eta } = running.clone() else {
            panic!("{running:?}");
        };
        assert_eq!(bytes, (500, 1000));
        assert!((speed.unwrap() - 250.0).abs() < 1.0);
        assert_eq!(eta, Some(2));
        assert!((running.fraction().unwrap() - 0.5).abs() < 1e-6);
        assert!(running.active());
        q.finish(ids[1], State::Done(2));
        assert_eq!(state(&q, ids[1], true), RowState::Done(2));
        assert_eq!(state(&q, ids[1], true).fraction(), None);
        assert!(!state(&q, ids[1], true).active());
        q.finish(ids[2], State::Failed(TransferFailure::new("f2", "x")));
        assert_eq!(state(&q, ids[2], true), RowState::Failed("磁盘满了".into()));
        q.finish(ids[3], State::Cancelled);
        assert_eq!(state(&q, ids[3], true), RowState::Cancelled);
        for r in [
            RowState::Queued,
            RowState::WaitingLink,
            RowState::Failed(String::new()),
            RowState::Cancelled,
        ] {
            assert_eq!(r.fraction(), None);
        }
        assert!(RowState::Queued.active() && RowState::WaitingLink.active());
        let zero = RowState::Running {
            bytes: (0, 0),
            speed: None,
            eta: None,
        };
        assert_eq!(zero.fraction(), Some(0.0));
    }

    #[test]
    fn summary_adds_up_and_reads_well() {
        let now = Instant::now();
        let (mut q, ids) = queue_with(4);
        q.start(ids[0], now - Duration::from_secs(10));
        set_progress(&q, ids[0], 500, 1000);
        q.finish(ids[1], State::Done(1));
        q.finish(ids[2], State::Cancelled);
        set_progress(&q, ids[3], 0, 9000);
        set_progress(&q, ids[2], 10, 5000);
        q.finish(ids[3], State::Failed(TransferFailure::new("f3", "x")));
        let sum = Summary::of(q.tasks(), now);
        assert_eq!(
            (sum.active, sum.done, sum.failed, sum.cancelled),
            (1, 1, 1, 1)
        );
        assert_eq!(sum.bytes, (500, 1000));
        assert!(sum.speed.is_some() && sum.eta.is_some());
        assert!(!sum.finished());
        assert!(sum.line(&ZH).contains("1 个进行中 ·"), "{}", sum.line(&ZH));
        assert!(sum.line(&EN).contains("left"));
        // 速度没量出来：只说个数
        let (q2, _) = queue_with(2);
        let sum2 = Summary::of(q2.tasks(), now);
        assert_eq!(sum2.line(&ZH), "2 个进行中");
        assert!(Summary::of([], now).finished());
    }

    #[test]
    fn speed_and_eta_text() {
        assert_eq!(speed_text(1536.0), "1.5 KB/s");
        assert_eq!(speed_text(-5.0), "0 B/s");
        assert_eq!(
            speed_eta_text(Some(2048.0), Some(75), &ZH),
            "2.0 KB/s · 剩余 1:15"
        );
        assert_eq!(speed_eta_text(Some(2048.0), None, &ZH), "2.0 KB/s");
        assert_eq!(speed_eta_text(None, Some(3), &ZH), "");
    }

    #[test]
    fn head_follows_the_stage() {
        let t0 = Instant::now();
        let mut j = job(t0);
        let none = Summary::of([], t0);
        assert_eq!(head(&j, &none, &ZH), "正在连接 Mac mini 的文件通道…");
        j.stage = Stage::Queued;
        let (mut q, ids) = queue_with(1);
        let running = Summary::of(q.tasks(), t0);
        assert_eq!(head(&j, &running, &ZH), "正在把 3 个文件粘贴到 Mac mini");
        assert_eq!(head(&j, &running, &EN), "Pasting 3 files to Mac mini");
        q.finish(ids[0], State::Done(3));
        let done = Summary::of(q.tasks(), t0);
        assert_eq!(head(&j, &done, &ZH), "已把 3 个文件粘贴到 Mac mini");
        q.clear_finished();
        let (mut q, ids) = queue_with(1);
        q.finish(ids[0], State::Cancelled);
        let cancelled = Summary::of(q.tasks(), t0);
        assert_eq!(head(&j, &cancelled, &ZH), "正在把 3 个文件粘贴到 Mac mini");
        j.stage = Stage::Failed(Why::TooOld);
        assert_eq!(head(&j, &none, &ZH), "没能把 3 个文件粘贴到 Mac mini");
        assert!(j.same_as(
            "ABC-123",
            &[
                PathBuf::from("/a/x.bin"),
                PathBuf::from("/a/y.bin"),
                PathBuf::from("/b/z")
            ]
        ));
        assert!(!j.same_as("OTHER", &j.paths));
        assert!(!j.same_as("ABC-123", &[]));
        // 没有电脑名时用设备码
        let anon = Job::new(2, "ABC-123", "", vec![], 1, t0);
        assert_eq!(anon.name, "ABC-123");
    }

    #[test]
    fn link_state_follows_the_session() {
        use crate::gui::state::Status;
        use peerdesk_net::rendezvous::Path as Route;
        let connected = ViewPhase::Connected {
            peer: "p".into(),
            remote: "10.0.0.2:4433".parse().unwrap(),
            route: Route::Direct,
            detail: String::new(),
        };
        assert_eq!(
            link_state(&ViewPhase::Connecting, false, false, "PC", &ZH),
            LinkState::Connecting
        );
        assert_eq!(
            link_state(&connected, true, true, "PC", &ZH),
            LinkState::Ready { files: true }
        );
        assert_eq!(
            link_state(&connected, false, true, "PC", &ZH),
            LinkState::Ready { files: false }
        );
        assert_eq!(
            link_state(&connected, true, false, "PC", &ZH),
            LinkState::Ready { files: false }
        );
        let ended = ViewPhase::Ended {
            status: Status::error("密码不对"),
            summary: None,
            route: None,
            notice: None,
        };
        let LinkState::Ended(why) = link_state(&ended, false, false, "PC", &ZH) else {
            panic!("应该是结束");
        };
        assert!(why.contains("密码不对"), "{why}");
    }

    #[test]
    fn close_prompt() {
        assert!(!ask_on_close(0));
        assert!(ask_on_close(1));
        let (title, body) = close_text(2, &ZH);
        assert_eq!(title, "还有 2 个文件正在传输");
        assert!(body.contains("后台"));
        assert_eq!(leaf(Path::new("/a/b.txt")), "b.txt");
        assert_eq!(leaf(Path::new("/")), "/");
    }
}
