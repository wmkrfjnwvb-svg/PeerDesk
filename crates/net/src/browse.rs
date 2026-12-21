//! 文件管理在网络上的两端：被控端回答浏览请求、按请求收发文件；控制端发请求、上传、下载。
//! 协议见 [`peerdesk_core::browse`]。本机一栏也用这里的 [`places`]、[`list`]、[`make`]。

use std::path::{Path, PathBuf};

use peerdesk_core::browse::{
    name_problem, sort_entries, Entry, Place, Reply, Request, DESKTOP_LABEL, MAX_ENTRIES,
    MAX_ITEMS, MAX_MSG,
};
use peerdesk_core::file::{check_path_safe, ConflictMode, FileMeta, Outcome};
use peerdesk_core::proto::Caps;
use quinn::{RecvStream, SendStream};

use crate::files::{
    finished, receive_checked, receive_on, send_checked, send_on, skipped_results, ConflictAsk,
    FileResult, Progress, TransferOpts,
};
use crate::fs_store::{scan_report, Skipped};
use crate::stream::{write_kind, StreamKind};
use crate::{Link, NetError};

// ───────────────────────────── 本机文件系统 ─────────────────────────────

fn home() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(std::env::var_os)
        .find(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn place(label: &str, path: &Path) -> Place {
    Place {
        label: label.to_owned(),
        path: path.display().to_string(),
    }
}

/// 本机的预置位置：主目录、桌面、下载、文档，以及各个磁盘（Windows 盘符、macOS 的卷、Linux 的挂载点）。
#[must_use]
pub fn places() -> Vec<Place> {
    let mut out = home_places(home().as_deref());
    out.extend(disks());
    out
}

/// 主目录和它下面的桌面、下载、文档（存在的才列）。
fn home_places(home: Option<&Path>) -> Vec<Place> {
    let Some(home) = home else {
        return Vec::new();
    };
    let mut out = vec![place("主目录", home)];
    out.extend(
        [
            (DESKTOP_LABEL, "Desktop"),
            ("下载", "Downloads"),
            ("文档", "Documents"),
        ]
        .iter()
        .map(|(label, dir)| (label, home.join(dir)))
        .filter(|(_, p)| p.is_dir())
        .map(|(label, p)| place(label, &p)),
    );
    out
}

/// 磁盘：Windows 的盘符。
#[cfg(windows)]
fn disks() -> Vec<Place> {
    ('A'..='Z')
        .map(|letter| (letter, PathBuf::from(format!("{letter}:\\"))))
        .filter(|(_, root)| root.is_dir())
        .map(|(letter, root)| place(&format!("{letter}:"), &root))
        .collect()
}

/// 磁盘：根目录、macOS 的卷、Linux 的挂载点。
#[cfg(not(windows))]
fn disks() -> Vec<Place> {
    let mut out = vec![place("根目录 /", Path::new("/"))];
    for parent in ["/Volumes", "/media", "/mnt"] {
        out.extend(
            std::fs::read_dir(parent)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| (entry.file_name(), entry.path()))
                .filter(|(_, path)| path.is_dir())
                .map(|(name, path)| place(&name.to_string_lossy(), &path)),
        );
    }
    out
}

/// “已经存在”的说法（新建时同名已有；建空文件夹时靠它认出“本来就在”）。
const EXISTS: &str = "已经存在";

fn reason(e: &std::io::Error) -> String {
    use std::io::ErrorKind::{AlreadyExists, NotFound, PermissionDenied};
    let kind = e.kind();
    if kind == NotFound {
        "不存在".into()
    } else if kind == PermissionDenied {
        "没有权限".into()
    } else if kind == AlreadyExists {
        EXISTS.into()
    } else {
        e.to_string()
    }
}

/// 列目录（文件夹在前）。超过 [`MAX_ENTRIES`] 截断。读不了的条目跳过。
#[must_use]
pub fn list(path: &str) -> Reply {
    list_at_most(path, MAX_ENTRIES)
}

/// 目录里的一项；读不了时为 `None`。跟随符号链接（链接到文件夹的显示成文件夹），断掉的链接按它本身算。
fn entry_of(item: &std::fs::DirEntry) -> Option<Entry> {
    let meta = std::fs::metadata(item.path())
        .or_else(|_| item.metadata())
        .ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    Some(Entry {
        name: item.file_name().to_string_lossy().into_owned(),
        dir: meta.is_dir(),
        size: if meta.is_dir() { 0 } else { meta.len() },
        modified,
    })
}

fn list_at_most(path: &str, max: usize) -> Reply {
    let dir = match std::fs::read_dir(path) {
        Ok(dir) => dir,
        Err(e) => return Reply::Failed(format!("打不开 {path}：{}", reason(&e))),
    };
    let mut entries: Vec<Entry> = dir
        .flatten()
        .filter_map(|i| entry_of(&i))
        .take(max + 1)
        .collect();
    let truncated = entries.len() > max;
    entries.truncate(max);
    sort_entries(&mut entries);
    Reply::List { entries, truncated }
}

/// 新建文件夹或空文件（已存在时失败，不覆盖）。
#[must_use]
pub fn make(dir: &str, name: &str, folder: bool) -> Reply {
    let path = Path::new(dir).join(name);
    let made = if folder {
        std::fs::create_dir(&path)
    } else {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map(drop)
    };
    match made {
        Ok(()) => Reply::Done,
        Err(e) => Reply::Failed(format!("新建 {name} 失败：{}", reason(&e))),
    }
}

// ───────────────────────────── 删除、重命名、移动 ─────────────────────────────
//
// 本机一栏和被控端用同一套函数：在哪一边的文件系统上，就在哪一边执行。
// 规则：名字按本机系统检查（不信任对端）；目录必须是绝对路径、不含 `..`；条目只按“目录 + 一层名字”定位，
// 不跟随符号链接（删的是链接本身）；不覆盖已有的文件；每个失败都说原因和办法。

/// 本机系统是不是 Windows（名字规则、符号链接的删法都不同）。
const fn on_windows() -> bool {
    cfg!(windows)
}

/// 操作的目录必须是绝对路径，且不含 `.`、`..`（不让对端用相对路径跳到别处）。
fn check_dir(dir: &str) -> Result<&Path, String> {
    let path = Path::new(dir);
    if !path.is_absolute() {
        return Err(format!(
            "路径不是绝对路径：{dir}。请从“位置”里选，或输入完整路径"
        ));
    }
    // 按文本逐段看：`Path::components` 会悄悄吃掉中间的 `.`
    if dir
        .split(['/', '\\'])
        .any(|part| part == "." || part == "..")
    {
        return Err(format!("路径里不能有 . 或 ..：{dir}。请改成完整路径"));
    }
    Ok(path)
}

/// 目录下一个条目的路径；名字不合格时返回原因。
fn item_path(dir: &Path, name: &str) -> Result<PathBuf, String> {
    match name_problem(name, on_windows()) {
        Some(why) => Err(format!("{name}：{why}")),
        None => Ok(dir.join(name)),
    }
}

/// 把逐项的结果汇总成一条答复：全成功是 `Done`；有失败时说清做成了几项、哪些失败（原因里带办法）。
fn summarize(verb: &str, total: usize, failed: &[(String, String)]) -> Reply {
    if failed.is_empty() {
        return Reply::Done;
    }
    let done = total.saturating_sub(failed.len());
    let list: Vec<String> = failed
        .iter()
        .map(|(n, why)| format!("{n}（{why}）"))
        .collect();
    let head = if done == 0 {
        format!("{verb}失败")
    } else {
        format!("{verb}了 {done} 项，另有 {} 项失败", failed.len())
    };
    Reply::Failed(format!("{head}：{}", list.join("；")))
}

/// 移到回收站。
#[cfg(feature = "trash")]
fn to_trash(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|e| trash_failure_text(&e))
}

/// 回收站报错 → 给用户看的原因和办法（拒绝，不悄悄改成永久删除，所以要说清怎么办）。
#[cfg(any(feature = "trash", test))]
fn trash_failure_text(e: &dyn std::fmt::Display) -> String {
    format!(
        "回收站用不了（{e}）。可以先清理回收站或检查它的权限；确定不要了，也可以在确认框里选“永久删除”（删了找不回来）"
    )
}

/// 这个构建没有回收站：拒绝，不改成永久删除。
#[cfg(not(feature = "trash"))]
fn to_trash(_path: &Path) -> Result<(), String> {
    Err("这个构建没有回收站支持，没有删除。要删除请在确认框里选“永久删除”（删了找不回来）".into())
}

/// 永久删除一项：符号链接只删链接本身，不跟进去；文件夹连内容一起删（`remove_dir_all` 也不跟随里面的链接）。
fn remove_forever(path: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else if meta.is_symlink() && on_windows() {
        // Windows 上指向文件夹的链接要用 remove_dir 删
        std::fs::remove_file(path).or_else(|_| std::fs::remove_dir(path))
    } else {
        std::fs::remove_file(path)
    }
}

/// 删除 `dir` 下的 `names`。默认进回收站；回收站用不了时拒绝（不悄悄改成永久删除）。
/// `permanent` 为真才永久删除。符号链接只处理链接本身。
#[must_use]
pub fn delete(dir: &str, names: &[String], permanent: bool) -> Reply {
    let dir = match check_dir(dir) {
        Ok(dir) => dir,
        Err(why) => return Reply::Failed(why),
    };
    if names.is_empty() {
        return Reply::Failed("没有选中要删除的项目".into());
    }
    let mut failed = Vec::new();
    for name in names {
        let outcome = item_path(dir, name).and_then(|path| {
            // 先确认它在：没有就不用去回收站折腾（也让“不存在”的原因说得准）
            std::fs::symlink_metadata(&path).map_err(|e| reason(&e))?;
            if permanent {
                remove_forever(&path).map_err(|e| reason(&e))
            } else {
                to_trash(&path)
            }
        });
        if let Err(why) = outcome {
            failed.push((name.clone(), why));
        }
    }
    summarize("删除", names.len(), &failed)
}

/// 把 `dir` 下的 `from` 改名为 `to`。目标已存在（不同的文件）时失败，不覆盖。
#[must_use]
pub fn rename(dir: &str, from: &str, to: &str) -> Reply {
    let dir = match check_dir(dir) {
        Ok(dir) => dir,
        Err(why) => return Reply::Failed(why),
    };
    let paths = item_path(dir, from).and_then(|a| item_path(dir, to).map(|b| (a, b)));
    let (src, dst) = match paths {
        Ok(p) => p,
        Err(why) => return Reply::Failed(format!("重命名失败：{why}")),
    };
    match move_one(&src, &dst) {
        Ok(()) => Reply::Done,
        Err(why) => Reply::Failed(format!("重命名 {from} 失败：{why}")),
    }
}

/// 两个路径指向同一个文件吗（只改了大小写的重命名在不分大小写的磁盘上目标“已存在”，其实是它自己）。
fn same_file(a: &Path, b: &Path) -> bool {
    matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

/// 移动或改名一项：不覆盖已有的；文件夹不能移进它自己里面；跨磁盘说明办法。
fn move_one(src: &Path, dst: &Path) -> Result<(), String> {
    let src_meta = std::fs::symlink_metadata(src).map_err(|e| reason(&e))?;
    if std::fs::symlink_metadata(dst).is_ok() && !same_file(src, dst) {
        return Err("目标位置已经有同名的项目，请换个名字，或先处理掉它".into());
    }
    if src_meta.is_dir() {
        if let (Ok(from), Some(Ok(into))) = (
            std::fs::canonicalize(src),
            dst.parent().map(std::fs::canonicalize),
        ) {
            if into.starts_with(&from) {
                return Err("不能把文件夹移到它自己里面".into());
            }
        }
    }
    std::fs::rename(src, dst).map_err(|e| {
        if e.kind() == std::io::ErrorKind::CrossesDevices {
            "目标在另一个磁盘上，暂不支持跨磁盘移动。请改用上传或下载，再删掉原来的".to_owned()
        } else {
            reason(&e)
        }
    })
}

/// 把 `from_dir` 下的 `names` 移到 `to_dir`（同一台设备上）。同名已存在的那一项失败，其他照常。
#[must_use]
pub fn move_items(from_dir: &str, names: &[String], to_dir: &str) -> Reply {
    let (from_dir, to_dir) = match (check_dir(from_dir), check_dir(to_dir)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(why), _) | (_, Err(why)) => return Reply::Failed(why),
    };
    if names.is_empty() {
        return Reply::Failed("没有选中要移动的项目".into());
    }
    if !to_dir.is_dir() {
        return Reply::Failed(format!("目标文件夹不存在：{}", to_dir.display()));
    }
    if same_file(from_dir, to_dir) {
        return Reply::Failed("项目已经在这个文件夹里".into());
    }
    let mut failed = Vec::new();
    for name in names {
        let outcome = item_path(from_dir, name)
            .and_then(|src| item_path(to_dir, name).map(|dst| (src, dst)))
            .and_then(|(src, dst)| move_one(&src, &dst));
        if let Err(why) = outcome {
            failed.push((name.clone(), why));
        }
    }
    summarize("移动", names.len(), &failed)
}

/// 改文件的请求要双方都协商出 `FILE_OPS`：没有时礼貌地拒绝，不执行（正常的控制端在没有时不会发）。
fn gated(caps: Caps, run: impl FnOnce() -> Reply) -> Reply {
    if caps.has(Caps::FILE_OPS) {
        run()
    } else {
        Reply::Failed("这次连接没有协商删除、重命名、移动，没有执行。请把两端都升级到新版本".into())
    }
}

/// 同 [`gated`]，要的是 `cap`（空文件夹用 `FILE_DIRS`）。
fn gated_with(caps: Caps, cap: Caps, run: impl FnOnce() -> Reply) -> Reply {
    if caps.has(cap) {
        run()
    } else {
        Reply::Failed("这次连接没有协商空文件夹，没有执行。请把两端都升级到新版本".into())
    }
}

/// `dir` 下这些条目里的空文件夹（相对 `dir`）。超过一条答复装得下的数量时，只报前面的，其余记日志。
fn empty_dirs(dir: &str, names: &[String]) -> Reply {
    match manifest(Path::new(dir), names) {
        Ok(Manifest { mut empty_dirs, .. }) => {
            if empty_dirs.len() > MAX_ITEMS {
                crate::note!(
                    warn,
                    "文件管理：空文件夹有 {} 个，只告诉对方前 {MAX_ITEMS} 个",
                    empty_dirs.len()
                );
                empty_dirs.truncate(MAX_ITEMS);
            }
            Reply::Dirs(empty_dirs)
        }
        Err(e) => Reply::Failed(e.to_string()),
    }
}

/// 对端（被控端）协商出了删除、重命名、移动吗。没有时界面隐藏这些操作。
#[must_use]
pub fn file_ops_supported(link: &Link) -> bool {
    link.peer_caps().has(Caps::FILE_OPS)
}

/// 要传的文件清单，和扫描时跳过的（带原因，要让界面告诉用户）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    /// 能传的文件，路径相对所在目录。
    pub files: Vec<FileMeta>,
    /// 空文件夹，路径相对所在目录（文件传输只传文件，它们要另外建）。
    pub empty_dirs: Vec<String>,
    /// 跳过的。
    pub skipped: Vec<Skipped>,
}

/// `dir` 下这些条目（文件或文件夹）的文件清单，路径相对 `dir`。
/// 名字不是 UTF-8、符号链接等不能传的只跳过它们、记在 `skipped` 里，不让整批失败。
///
/// # Errors
/// 条目不存在、写法不对、文件太多。
pub fn manifest(dir: &Path, names: &[String]) -> Result<Manifest, NetError> {
    let mut out = Manifest::default();
    for name in names {
        let scan = scan_report(dir, name)?;
        out.files.extend(scan.files);
        out.empty_dirs.extend(scan.empty_dirs);
        out.skipped.extend(scan.skipped);
    }
    Ok(out)
}

// ───────────────────────────── 流上的消息 ─────────────────────────────

async fn write_msg(send: &mut SendStream, framed: &[u8]) -> Result<(), NetError> {
    send.write_all(framed)
        .await
        .map_err(|e| NetError::Closed(e.to_string()))
}

/// 读一条消息体：先 4 字节长度，再正好这么多字节（不多读：后面可能紧跟文件传输的消息）。
async fn read_body(recv: &mut RecvStream) -> Result<Vec<u8>, NetError> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len)
        .await
        .map_err(|e| NetError::Closed(e.to_string()))?;
    let len = usize::try_from(u32::from_be_bytes(len)).unwrap_or(usize::MAX);
    if len > MAX_MSG {
        return Err(NetError::Protocol("文件浏览消息太长"));
    }
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body)
        .await
        .map_err(|e| NetError::Closed(e.to_string()))?;
    Ok(body)
}

// ───────────────────────────── 被控端 ─────────────────────────────

/// 回答一个浏览请求（流头已经读过）。`allowed` 为假时一律拒绝。返回传输的文件结果（浏览类请求为空）。
pub async fn serve(
    send: SendStream,
    recv: RecvStream,
    allowed: bool,
    progress: &Progress,
) -> Result<Vec<FileResult>, NetError> {
    serve_with(send, recv, allowed, progress, Caps(0)).await
}

/// 同 [`serve`]，并带上会话协商出的能力（有 `FILE_CONFLICT` 时用新的线上格式：同名文件问对方、逐个文件拒绝、可取消）。
pub async fn serve_with(
    send: SendStream,
    recv: RecvStream,
    allowed: bool,
    progress: &Progress,
    caps: Caps,
) -> Result<Vec<FileResult>, NetError> {
    serve_for(send, recv, allowed, progress, caps, None).await
}

pub(crate) async fn serve_for(
    mut send: SendStream,
    mut recv: RecvStream,
    allowed: bool,
    progress: &Progress,
    caps: Caps,
    _remote: Option<crate::Fingerprint>,
) -> Result<Vec<FileResult>, NetError> {
    let request = Request::decode(&read_body(&mut recv).await?)?;
    let reply = |r: Reply| r.frame().map_err(NetError::from);
    if !allowed {
        write_msg(
            &mut send,
            &reply(Reply::Failed("对方没有允许文件管理".into()))?,
        )
        .await?;
        let _ = send.finish();
        return Ok(Vec::new());
    }
    crate::note!(info, "文件管理：对方请求 {request:?}");
    let answer = match &request {
        Request::Delete {
            dir,
            names,
            permanent,
        } => gated(caps, || delete(dir, names, *permanent)),
        Request::Rename { dir, from, to } => gated(caps, || rename(dir, from, to)),
        Request::Move {
            from_dir,
            names,
            to_dir,
        } => gated(caps, || move_items(from_dir, names, to_dir)),
        Request::EmptyDirs { dir, names } => {
            gated_with(caps, Caps::FILE_DIRS, || empty_dirs(dir, names))
        }
        Request::Places => Reply::Places(places()),
        Request::List { path } => list(path),
        Request::MakeDir { dir, name } => make(dir, name, true),
        Request::MakeFile { dir, name } => make(dir, name, false),
        Request::Put { dir } => {
            if Path::new(dir).is_dir() {
                write_msg(&mut send, &reply(Reply::Ready)?).await?;
                // 用户在对面：同名文件由控制端决定
                let opts = TransferOpts::new(progress).with_caps(caps);
                return receive_on(send, recv, Path::new(dir), &opts, ConflictMode::AskPeer).await;
            }
            Reply::Failed(format!("目标文件夹不存在：{dir}"))
        }
        Request::Get { dir, names } => match manifest(Path::new(dir), names) {
            Ok(Manifest { files, skipped, .. }) => {
                for s in &skipped {
                    // 控制端看不到被控端跳过了什么：至少写进被控端的日志
                    crate::note!(warn, "文件管理：下载时跳过 {s}");
                }
                write_msg(&mut send, &reply(Reply::Ready)?).await?;
                // 跳过了什么也告诉控制端（对端有 FILE_CONFLICT 时）
                let opts = TransferOpts::new(progress)
                    .with_caps(caps)
                    .with_skipped(&skipped);
                #[cfg(feature = "webrtc")]
                let opts = TransferOpts {
                    remote: _remote,
                    ..opts
                };
                let (mut results, _) =
                    send_on(send, recv, Path::new(dir), files, &opts, Ok(())).await?;
                results.extend(skipped_results(skipped));
                return Ok(results);
            }
            Err(e) => Reply::Failed(e.to_string()),
        },
    };
    write_msg(&mut send, &reply(answer)?).await?;
    let _ = send.finish();
    Ok(Vec::new())
}

// ───────────────────────────── 控制端 ─────────────────────────────

async fn open(link: &Link, request: &Request) -> Result<(SendStream, RecvStream, Reply), NetError> {
    let (mut send, mut recv) = link.open_stream().await?;
    write_kind(&mut send, StreamKind::Browse).await?;
    write_msg(&mut send, &request.frame()?).await?;
    let reply = Reply::decode(&read_body(&mut recv).await?)?;
    Ok((send, recv, reply))
}

/// 发一个浏览类请求（位置、列目录、新建），返回答复。
///
/// # Errors
/// 连接问题、对方回的消息不对。对方拒绝时返回 `Ok(Reply::Failed(..))`。
pub async fn request(link: &Link, request: &Request) -> Result<Reply, NetError> {
    let (_, _, reply) = open(link, request).await?;
    Ok(reply)
}

fn refused(reply: Reply) -> NetError {
    match reply {
        Reply::Failed(why) => NetError::Connect(why),
        Reply::Places(_) | Reply::Dirs(_) | Reply::List { .. } | Reply::Done | Reply::Ready => {
            NetError::Protocol("文件管理：对方的答复不对")
        }
    }
}

/// 把本机 `local_dir` 下的 `names`（文件或文件夹）上传到对方的 `remote_dir`。
/// 同名文件一律“两个都留”（不会覆盖）；要问用户用 [`upload_with`]。
///
/// # Errors
/// 本机文件读不了、对方拒绝、连接中断。
pub async fn upload(
    link: &Link,
    local_dir: &Path,
    names: &[String],
    remote_dir: &str,
    progress: &Progress,
) -> Result<Vec<FileResult>, NetError> {
    upload_with(link, local_dir, names, remote_dir, progress, None).await
}

/// 同 [`upload`]。对方有 `FILE_CONFLICT` 时，同名文件通过 `ask` 问用户（`None` 时一律“两个都留”）。
/// 结果里包括扫描时跳过的文件（名字不是 UTF-8、符号链接等），带原因和办法。
///
/// # Errors
/// 本机文件读不了、对方拒绝、连接中断。
pub async fn upload_with(
    link: &Link,
    local_dir: &Path,
    names: &[String],
    remote_dir: &str,
    progress: &Progress,
    ask: Option<&ConflictAsk>,
) -> Result<Vec<FileResult>, NetError> {
    let Manifest {
        files,
        empty_dirs,
        skipped,
    } = manifest(local_dir, names)?;
    let request = Request::Put {
        dir: remote_dir.to_owned(),
    };
    let (send, recv, reply) = open(link, &request).await?;
    if reply != Reply::Ready {
        return Err(refused(reply));
    }
    let opts = TransferOpts::for_link(progress, link).with_ask(ask);
    let (mut results, _, aborted) =
        send_checked(send, recv, local_dir, files, &opts, Ok(())).await?;
    results.extend(skipped_results(skipped));
    // 空文件夹：文件传完、没被取消、对方没中止才建（取消了就不该留下半截结构）
    if aborted.is_none() && !stopped(&results, progress) {
        results.extend(make_remote_dirs(link, remote_dir, &empty_dirs).await);
    }
    // 对方中止了（磁盘满了、不允许传文件……）：说出对方的原因
    finished(results, aborted)
}

/// 把对方 `remote_dir` 下的 `names` 下载到本机的 `local_dir`。
/// 同名文件一律“两个都留”（不会覆盖）；要问用户用 [`download_with`]。
///
/// # Errors
/// 对方拒绝、本机写不了、连接中断。
pub async fn download(
    link: &Link,
    remote_dir: &str,
    names: &[String],
    local_dir: &Path,
    progress: &Progress,
) -> Result<Vec<FileResult>, NetError> {
    download_with(link, remote_dir, names, local_dir, progress, None).await
}

/// 同 [`download`]。同名文件通过 `ask` 问用户（`None` 时一律“两个都留”）。
///
/// # Errors
/// 对方拒绝、本机写不了、连接中断。
pub async fn download_with(
    link: &Link,
    remote_dir: &str,
    names: &[String],
    local_dir: &Path,
    progress: &Progress,
    ask: Option<&ConflictAsk>,
) -> Result<Vec<FileResult>, NetError> {
    let request = Request::Get {
        dir: remote_dir.to_owned(),
        names: names.to_vec(),
    };
    let (send, recv, reply) = open(link, &request).await?;
    if reply != Reply::Ready {
        return Err(refused(reply));
    }
    let opts = TransferOpts::for_link(progress, link).with_ask(ask);
    let (mut results, aborted) =
        receive_checked(send, recv, local_dir, &opts, ConflictMode::Local).await?;
    if aborted.is_none() && !stopped(&results, progress) {
        results.extend(make_local_empty_dirs(link, remote_dir, names, local_dir).await);
    }
    finished(results, aborted)
}

/// 传输被取消了吗（本机用户按了取消，或对方取消、有文件记着“已取消”）：取消了就不建空文件夹，不留半截结构。
fn stopped(results: &[FileResult], progress: &Progress) -> bool {
    progress.is_cancelled()
        || results
            .iter()
            .any(|r| matches!(r.outcome, Some(Outcome::Cancelled)))
}

/// 空文件夹没建出来的结果记录（路径后面带 `/`，界面当“没传”显示，说明里有原因）。
fn dir_failure(rel: &str, why: &str) -> FileResult {
    FileResult {
        path: format!("{rel}/"),
        outcome: Some(Outcome::NotSent),
        saved_as: None,
        note: Some(format!("空文件夹没建出来：{why}")),
    }
}

/// 把相对路径（`/` 分隔）接到 `dir` 后面，分隔符跟着 `dir` 走（对方是 Windows 时用反斜杠）。
fn join_remote(dir: &str, rel: &str) -> String {
    let sep = if dir.contains('\\') && !dir.contains('/') {
        '\\'
    } else {
        '/'
    };
    let base = dir.trim_end_matches(sep);
    let rel = rel.replace('/', &sep.to_string());
    format!("{base}{sep}{rel}")
}

/// 这些空文件夹和它们的上级（相对路径），上级在前、不重复。
fn with_parents(dirs: &[String]) -> std::collections::BTreeSet<String> {
    let mut all = std::collections::BTreeSet::new();
    for dir in dirs {
        let mut end = 0;
        for part in dir.split('/') {
            end += part.len();
            all.insert(dir.get(..end).unwrap_or(dir).to_owned());
            end += 1;
        }
    }
    all
}

/// 在对方的 `remote_dir` 下建这些空文件夹（一层一层建，已经存在的算成功：文件夹合并是正常的）。
async fn make_remote_dirs(link: &Link, remote_dir: &str, dirs: &[String]) -> Vec<FileResult> {
    let mut failed = Vec::new();
    let mut broken: Vec<String> = Vec::new();
    for rel in with_parents(dirs) {
        // 上级没建出来，下面的就不用试了（原因已经记过）
        if broken.iter().any(|b| rel.starts_with(&format!("{b}/"))) {
            continue;
        }
        let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel.as_str()));
        let at = if parent.is_empty() {
            remote_dir.to_owned()
        } else {
            join_remote(remote_dir, parent)
        };
        let request = Request::MakeDir {
            dir: at,
            name: name.to_owned(),
        };
        let why = match self::request(link, &request).await {
            Ok(Reply::Done) => continue,
            Ok(Reply::Failed(why)) if why.ends_with(EXISTS) => continue,
            Ok(Reply::Failed(why)) => why,
            Ok(_) => "对方的答复不对".to_owned(),
            Err(e) => e.to_string(),
        };
        failed.push(dir_failure(&rel, &why));
        broken.push(rel);
    }
    failed
}

/// 问对方有哪些空文件夹，在本机 `local_dir` 下建出来。对方是老版本（没有 `FILE_DIRS`）时没法知道，
/// 只写日志：空文件夹不会出现，要靠升级对方。
async fn make_local_empty_dirs(
    link: &Link,
    remote_dir: &str,
    names: &[String],
    local_dir: &Path,
) -> Vec<FileResult> {
    if !link.peer_caps().has(Caps::FILE_DIRS) {
        crate::note!(info, "文件管理：对方是老版本，下载的空文件夹不会建出来");
        return Vec::new();
    }
    let request = Request::EmptyDirs {
        dir: remote_dir.to_owned(),
        names: names.to_vec(),
    };
    match self::request(link, &request).await {
        Ok(Reply::Dirs(dirs)) => make_local_dirs(local_dir, &dirs),
        Ok(Reply::Failed(why)) => vec![dir_failure("", &why)],
        Ok(_) => vec![dir_failure("", "对方的答复不对")],
        Err(e) => vec![dir_failure("", &e.to_string())],
    }
}

/// 在 `root` 下建这些空文件夹（相对路径）。名字本机放不下的、路径不合格的、已有同名文件的，记成失败。
fn make_local_dirs(root: &Path, dirs: &[String]) -> Vec<FileResult> {
    let mut failed = Vec::new();
    for rel in dirs {
        let bad = check_path_safe(rel)
            .err()
            .map(|e| e.to_string())
            .or_else(|| {
                rel.split('/').find_map(|part| {
                    name_problem(part, on_windows()).map(|why| format!("{part}：{why}"))
                })
            });
        if let Some(why) = bad {
            failed.push(dir_failure(rel, &why));
            continue;
        }
        let path = rel
            .split('/')
            .fold(root.to_path_buf(), |p, part| p.join(part));
        if let Err(e) = std::fs::create_dir_all(&path) {
            failed.push(dir_failure(rel, &reason(&e)));
        }
    }
    failed
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

    #[test]
    fn remote_paths_follow_the_peer_separator() {
        assert_eq!(join_remote("/home/u", "a/b"), "/home/u/a/b");
        assert_eq!(join_remote("/home/u/", "a"), "/home/u/a");
        assert_eq!(join_remote("C:\\Users\\u", "a/b"), "C:\\Users\\u\\a\\b");
        assert_eq!(join_remote("C:\\", "a"), "C:\\a");
        assert_eq!(join_remote("/", "a"), "/a");
    }

    #[test]
    fn parents_come_before_children_without_repeats() {
        let all = with_parents(&["a/b/c".into(), "a/d".into(), "e".into()]);
        let all: Vec<_> = all.iter().map(String::as_str).collect();
        assert_eq!(all, ["a", "a/b", "a/b/c", "a/d", "e"]);
        assert!(with_parents(&[]).is_empty());
    }

    #[test]
    fn local_empty_dirs_are_made_and_bad_names_reported() {
        let root = std::env::temp_dir().join(format!("peerdesk-mld-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("file"), b"x").unwrap();
        let failed = make_local_dirs(
            &root,
            &["a/b".into(), "../逃".into(), "file/sub".into(), "ok".into()],
        );
        assert!(root.join("a/b").is_dir() && root.join("ok").is_dir());
        assert!(!root.parent().unwrap().join("逃").exists());
        let paths: Vec<_> = failed.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, ["../逃/", "file/sub/"], "{failed:?}");
        assert!(failed
            .iter()
            .all(|r| r.outcome == Some(Outcome::NotSent) && r.note.is_some()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reasons_and_odd_replies() {
        use std::io::{Error, ErrorKind};
        assert_eq!(
            reason(&Error::from(ErrorKind::PermissionDenied)),
            "没有权限"
        );
        assert!(!reason(&Error::other("磁盘坏了")).is_empty());
        assert!(matches!(refused(Reply::Done), NetError::Protocol(_)));
        assert!(matches!(
            refused(Reply::Failed("x".into())),
            NetError::Connect(_)
        ));
    }

    #[test]
    fn home_and_truncation() {
        let home = std::env::temp_dir().join(format!("peerdesk-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("Desktop")).unwrap();
        let found = home_places(Some(&home));
        assert_eq!(found.len(), 2, "主目录和桌面（下载、文档不存在）");
        assert!(home_places(None).is_empty());
        for name in ["a", "b", "c"] {
            std::fs::write(home.join(name), b"").unwrap();
        }
        let listed = list_at_most(&home.display().to_string(), 2);
        assert!(
            matches!(listed, Reply::List { ref entries, truncated: true } if entries.len() == 2)
        );
    }

    // ── 删除、重命名、移动 ──

    /// 回收站放进临时目录，测试不碰开发者真实的回收站（freedesktop 实现看 `XDG_DATA_HOME`）。
    fn sandbox(name: &str) -> PathBuf {
        static TRASH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        let trash = TRASH.get_or_init(|| {
            let dir = std::env::temp_dir().join(format!("peerdesk-trash-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::env::set_var("XDG_DATA_HOME", &dir);
            dir
        });
        let dir = trash.join(format!("work-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn s(p: &Path) -> String {
        p.display().to_string()
    }

    fn failed(reply: Reply) -> String {
        if let Reply::Failed(why) = reply {
            why
        } else {
            panic!("应当失败：{reply:?}")
        }
    }

    #[test]
    fn delete_goes_to_trash_or_is_refused_with_a_reason() {
        let dir = sandbox("trash");
        std::fs::write(dir.join("a.txt"), b"hi").unwrap();
        std::fs::create_dir_all(dir.join("夹/子")).unwrap();
        std::fs::write(dir.join("夹/子/b"), b"x").unwrap();
        let reply = delete(&s(&dir), &["a.txt".into(), "夹".into()], false);
        match reply {
            Reply::Done => {
                assert!(!dir.join("a.txt").exists() && !dir.join("夹").exists());
                // 仅 freedesktop 后端使用 sandbox 的 XDG_DATA_HOME。Windows 和 macOS
                // 调用系统回收站，用例只能检查返回值和测试目录，不遍历用户的系统回收站。
                #[cfg(target_os = "linux")]
                {
                    let trashed = std::fs::read_dir(dir.parent().unwrap().join("Trash/files"))
                        .unwrap()
                        .count();
                    assert!(trashed >= 2, "回收站里应有 2 项，实际 {trashed}");
                }
            }
            Reply::Failed(why) => {
                // 回收站用不了：必须原样留着，原因里有办法
                assert!(dir.join("a.txt").exists() && dir.join("夹/子/b").exists());
                assert!(why.contains("永久删除"), "{why}");
            }
            Reply::Places(_) | Reply::Dirs(_) | Reply::List { .. } | Reply::Ready => {
                panic!("{reply:?}")
            }
        }
    }

    #[test]
    fn permanent_delete_removes_and_missing_items_are_reported() {
        let dir = sandbox("perm");
        std::fs::write(dir.join("a"), b"1").unwrap();
        std::fs::create_dir_all(dir.join("d/e")).unwrap();
        std::fs::write(dir.join("d/e/f"), b"2").unwrap();
        assert_eq!(
            delete(&s(&dir), &["a".into(), "d".into()], true),
            Reply::Done
        );
        assert!(!dir.join("a").exists() && !dir.join("d").exists());
        // 一部分不存在：其余照常，说清哪个失败
        std::fs::write(dir.join("ok"), b"1").unwrap();
        let why = failed(delete(&s(&dir), &["ok".into(), "没有".into()], true));
        assert!(
            why.contains("删除了 1 项") && why.contains("没有（不存在）"),
            "{why}"
        );
        assert!(!dir.join("ok").exists());
        let why = failed(delete(&s(&dir), &["没有".into()], true));
        assert!(why.starts_with("删除失败"), "{why}");
        assert!(failed(delete(&s(&dir), &[], true)).contains("没有选中"));
    }

    #[cfg(unix)]
    #[test]
    fn delete_does_not_follow_symlinks_out_of_the_directory() {
        let dir = sandbox("link");
        let outside = sandbox("link-outside");
        std::fs::write(outside.join("keep.txt"), b"important").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("到外面")).unwrap();
        std::os::unix::fs::symlink(outside.join("keep.txt"), dir.join("文件链接")).unwrap();
        // 永久删除：只删链接本身
        assert_eq!(
            delete(&s(&dir), &["到外面".into(), "文件链接".into()], true),
            Reply::Done
        );
        assert!(std::fs::symlink_metadata(dir.join("到外面")).is_err());
        assert_eq!(
            std::fs::read(outside.join("keep.txt")).unwrap(),
            b"important"
        );
        // 进回收站：同样不动链接指向的东西
        std::os::unix::fs::symlink(&outside, dir.join("again")).unwrap();
        let _ = delete(&s(&dir), &["again".into()], false);
        assert_eq!(
            std::fs::read(outside.join("keep.txt")).unwrap(),
            b"important"
        );
        // 文件夹里的链接：永久删除外层文件夹时也不跟进去
        std::fs::create_dir_all(dir.join("box")).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("box/out")).unwrap();
        assert_eq!(delete(&s(&dir), &["box".into()], true), Reply::Done);
        assert_eq!(
            std::fs::read(outside.join("keep.txt")).unwrap(),
            b"important"
        );
    }

    #[test]
    fn paths_and_names_are_validated_by_the_executing_side() {
        let dir = sandbox("bad");
        std::fs::write(dir.join("a"), b"1").unwrap();
        // 目录：相对路径、带 .. 的都拒绝
        for bad in [
            "relative/dir",
            "",
            &format!("{}/../x", s(&dir)),
            &format!("{}/./x", s(&dir)),
        ] {
            assert!(
                failed(delete(bad, &["a".into()], true)).contains("路径"),
                "{bad}"
            );
            assert!(failed(rename(bad, "a", "b")).contains("路径"), "{bad}");
            assert!(
                failed(move_items(bad, &["a".into()], &s(&dir))).contains("路径"),
                "{bad}"
            );
            assert!(
                failed(move_items(&s(&dir), &["a".into()], bad)).contains("路径"),
                "{bad}"
            );
        }
        // 名字：穿越、分隔符都拒绝，文件原样还在
        for bad in ["..", "../a", "x/y", "x\\y", ""] {
            assert!(failed(delete(&s(&dir), &[bad.into()], true)).contains(bad));
            assert!(failed(rename(&s(&dir), "a", bad)).contains("失败"), "{bad}");
            assert!(failed(rename(&s(&dir), bad, "z")).contains("失败"), "{bad}");
        }
        assert!(dir.join("a").exists());
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        assert!(
            failed(move_items(&s(&dir), &["../a".into()], &s(&dir.join("sub")))).contains("失败")
        );
    }

    #[test]
    fn rename_never_overwrites() {
        let dir = sandbox("rename");
        std::fs::write(dir.join("a"), b"A").unwrap();
        std::fs::write(dir.join("b"), b"B").unwrap();
        assert_eq!(rename(&s(&dir), "a", "c"), Reply::Done);
        assert_eq!(std::fs::read(dir.join("c")).unwrap(), b"A");
        let why = failed(rename(&s(&dir), "c", "b"));
        assert!(why.contains("同名"), "{why}");
        assert_eq!(std::fs::read(dir.join("b")).unwrap(), b"B");
        assert!(failed(rename(&s(&dir), "不在", "x")).contains("不存在"));
        // 只改大小写：目标不存在（Linux）或就是它自己（macOS、Windows），都应当成功
        assert_eq!(rename(&s(&dir), "c", "C"), Reply::Done);
        assert!(dir.join("C").exists());
    }

    #[test]
    fn move_items_between_folders() {
        let dir = sandbox("move");
        std::fs::create_dir_all(dir.join("src/sub")).unwrap();
        std::fs::create_dir_all(dir.join("dst")).unwrap();
        std::fs::write(dir.join("src/a"), b"A").unwrap();
        std::fs::write(dir.join("src/sub/in"), b"I").unwrap();
        std::fs::write(dir.join("src/b"), b"B").unwrap();
        std::fs::write(dir.join("dst/b"), b"old").unwrap();
        // a 和文件夹 sub 成功；b 在目标里有同名：只有它失败，目标里的不被覆盖
        let why = failed(move_items(
            &s(&dir.join("src")),
            &["a".into(), "sub".into(), "b".into()],
            &s(&dir.join("dst")),
        ));
        assert!(why.contains("移动了 2 项") && why.contains("b（"), "{why}");
        assert_eq!(std::fs::read(dir.join("dst/a")).unwrap(), b"A");
        assert_eq!(std::fs::read(dir.join("dst/sub/in")).unwrap(), b"I");
        assert_eq!(std::fs::read(dir.join("dst/b")).unwrap(), b"old");
        assert_eq!(std::fs::read(dir.join("src/b")).unwrap(), b"B");
        // 全部成功
        assert_eq!(
            move_items(&s(&dir.join("dst")), &["a".into()], &s(&dir.join("src"))),
            Reply::Done
        );
        // 目标不存在、目标就是原目录、没选东西
        assert!(
            failed(move_items(&s(&dir), &["src".into()], &s(&dir.join("无")))).contains("不存在")
        );
        assert!(failed(move_items(&s(&dir), &["src".into()], &s(&dir))).contains("已经在"));
        assert!(failed(move_items(&s(&dir), &[], &s(&dir.join("dst")))).contains("没有选中"));
    }

    #[test]
    fn a_folder_cannot_move_into_itself() {
        let dir = sandbox("self");
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        let why = failed(move_items(&s(&dir), &["a".into()], &s(&dir.join("a/b"))));
        assert!(why.contains("自己里面"), "{why}");
        assert!(dir.join("a/b").is_dir());
        let why = failed(move_items(&s(&dir), &["a".into()], &s(&dir.join("a"))));
        assert!(why.contains("自己里面"), "{why}");
    }

    #[cfg(unix)]
    #[test]
    fn permission_denied_is_explained() {
        use std::os::unix::fs::PermissionsExt;
        let dir = sandbox("perm-denied");
        std::fs::create_dir_all(dir.join("locked")).unwrap();
        std::fs::write(dir.join("locked/f"), b"1").unwrap();
        std::fs::set_permissions(dir.join("locked"), std::fs::Permissions::from_mode(0o500))
            .unwrap();
        // root 不受权限限制：这时无从验证，跳过断言
        if std::fs::write(dir.join("locked/probe"), b"").is_err() {
            let why = failed(delete(&s(&dir.join("locked")), &["f".into()], true));
            assert!(why.contains("没有权限"), "{why}");
            let why = failed(rename(&s(&dir.join("locked")), "f", "g"));
            assert!(why.contains("没有权限"), "{why}");
        }
        std::fs::set_permissions(dir.join("locked"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
    }

    #[test]
    fn a_trash_failure_keeps_the_system_reason_and_offers_both_ways_out() {
        let why = trash_failure_text(&"磁盘已满");
        assert!(why.contains("磁盘已满"), "要带系统的原话：{why}");
        assert!(
            why.contains("清理回收站") && why.contains("检查它的权限"),
            "{why}"
        );
        // 不是静默改成永久删除：只是告诉用户可以自己选
        assert!(
            why.contains("永久删除") && why.contains("找不回来"),
            "{why}"
        );
        assert!(trash_failure_text(&std::io::Error::other("拒绝访问")).contains("拒绝访问"));
    }

    #[test]
    fn moving_into_a_missing_folder_fails_with_the_reason_and_keeps_the_source() {
        let dir = sandbox("move-missing");
        std::fs::write(dir.join("a"), b"A").unwrap();
        // 目标的上一级不存在：系统拒绝，原因翻译成“不存在”，原文件原样留着
        let why = move_one(&dir.join("a"), &dir.join("无/b")).unwrap_err();
        assert_eq!(why, "不存在");
        assert_eq!(std::fs::read(dir.join("a")).unwrap(), b"A");
        assert!(!dir.join("无").exists());
    }

    /// 跨磁盘：说清楚办法，不假装成功，也不丢东西。Linux 上 /dev/shm 是内存盘，和工作目录不是同一个磁盘；
    /// 不是（比如容器里没有）就无从验证，跳过。
    #[cfg(target_os = "linux")]
    #[test]
    fn moving_across_disks_explains_the_way_out_and_loses_nothing() {
        use std::os::unix::fs::MetadataExt;
        let shm = PathBuf::from("/dev/shm");
        let dir = sandbox("cross");
        let other_disk = std::fs::metadata(&shm)
            .is_ok_and(|m| m.dev() != std::fs::metadata(&dir).map_or(m.dev(), |d| d.dev()));
        if other_disk {
            let there = shm.join(format!("peerdesk-cross-{}", std::process::id()));
            std::fs::create_dir_all(&there).unwrap();
            std::fs::write(dir.join("a"), b"A").unwrap();
            let why = failed(move_items(&s(&dir), &["a".into()], &s(&there)));
            let _ = std::fs::remove_dir_all(&there);
            assert!(
                why.contains("另一个磁盘") && why.contains("上传或下载"),
                "{why}"
            );
            assert_eq!(
                std::fs::read(dir.join("a")).unwrap(),
                b"A",
                "原文件必须还在"
            );
        }
    }

    #[test]
    fn gating_by_capability() {
        assert_eq!(gated(Caps::FILE_OPS, || Reply::Done), Reply::Done);
        let Reply::Failed(why) = gated(Caps(0), || Reply::Done) else {
            panic!("没有协商时应当拒绝");
        };
        assert!(why.contains("升级"), "{why}");
        assert_eq!(summarize("删除", 2, &[]), Reply::Done);
    }

    #[test]
    fn empty_dirs_reports_scan_errors_and_caps_the_merged_reply() {
        let root = sandbox("empty-reply");
        std::fs::create_dir(root.join("first")).unwrap();
        std::fs::create_dir(root.join("last")).unwrap();
        // 每个条目单独扫描时均未超限，合并后才超限。重复请求避免创建几千个目录。
        let mut selected = vec!["first".to_owned(); MAX_ITEMS];
        selected.push("last".into());
        assert_eq!(
            empty_dirs(&s(&root), &selected),
            Reply::Dirs(vec!["first".into(); MAX_ITEMS])
        );
        let why = failed(empty_dirs(&s(&root), &["missing".into()]));
        assert!(why.contains("missing"), "{why}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn moving_a_directory_with_a_missing_destination_parent_keeps_the_tree() {
        let root = sandbox("move-tree");
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/keep"), b"original").unwrap();
        let why = move_one(&root.join("src"), &root.join("missing/src")).unwrap_err();
        assert_eq!(why, "不存在");
        assert_eq!(std::fs::read(root.join("src/keep")).unwrap(), b"original");
        assert!(!root.join("missing").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 真实浏览流上逐次读请求，只替换对端答复。None 模拟回复前对方关流。
    async fn scripted_reply(host: &Link, reply: Option<Reply>) -> Request {
        let (mut send, mut recv) = host.accept_stream().await.unwrap();
        assert_eq!(
            crate::stream::read_kind(&mut recv).await.unwrap(),
            StreamKind::Browse
        );
        let request = Request::decode(&read_body(&mut recv).await.unwrap()).unwrap();
        if let Some(value) = reply {
            write_msg(&mut send, &value.frame().unwrap()).await.unwrap();
        }
        send.finish().unwrap();
        request
    }

    #[tokio::test]
    async fn failed_remote_parents_block_descendants_but_not_other_branches() {
        let (ctrl, host, _c, _h) = crate::files::tests::loopback().await;
        let dirs = ["a/b/c".into(), "ab".into(), "c".into(), "d".into()];
        let remote = async {
            for (name, answer) in [
                ("a", Some(Reply::Failed("禁止创建".into()))),
                ("ab", Some(Reply::Done)),
                ("c", Some(Reply::Ready)),
                ("d", None),
            ] {
                assert_eq!(
                    scripted_reply(&host, answer).await,
                    Request::MakeDir {
                        dir: "/remote".into(),
                        name: name.into()
                    }
                );
            }
        };
        let (failures, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(make_remote_dirs(&ctrl, "/remote", &dirs), remote)
        })
        .await
        .unwrap();
        assert_eq!(failures.len(), 3);
        assert_eq!(failures.first(), Some(&dir_failure("a", "禁止创建")));
        assert_eq!(failures.get(1), Some(&dir_failure("c", "对方的答复不对")));
        let last = failures.last().unwrap();
        assert_eq!(last.path, "d/");
        assert_eq!(last.outcome, Some(Outcome::NotSent));
        assert!(last
            .note
            .as_deref()
            .is_some_and(|why| why.starts_with("空文件夹没建出来")));
    }

    #[tokio::test]
    async fn local_empty_dir_request_preserves_failures_and_never_creates_phantom_dirs() {
        let (ctrl, host, _c, _h) = crate::files::tests::loopback().await;
        ctrl.set_peer_caps(Caps::FILE_DIRS);
        let root = sandbox("empty-failures");
        let names = ["folder".into()];
        for (answer, expected) in [
            (Some(Reply::Failed("没有权限".into())), Some("没有权限")),
            (Some(Reply::Done), Some("对方的答复不对")),
            (None, None),
        ] {
            let (failures, request) =
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    tokio::join!(
                        make_local_empty_dirs(&ctrl, "/remote", &names, &root),
                        scripted_reply(&host, answer)
                    )
                })
                .await
                .unwrap();
            assert_eq!(
                request,
                Request::EmptyDirs {
                    dir: "/remote".into(),
                    names: names.to_vec()
                }
            );
            assert_eq!(failures.len(), 1);
            let failure = failures.first().unwrap();
            assert_eq!(failure.outcome, Some(Outcome::NotSent));
            assert_eq!(failure.path, "/");
            if let Some(why) = expected {
                assert_eq!(failure, &dir_failure("", why));
            }
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        }
        std::fs::remove_dir(root).unwrap();
    }
}
