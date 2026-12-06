//! 文件管理在网络上的两端：被控端回答浏览请求、按请求收发文件；控制端发请求、上传、下载。
//! 协议见 [`peerdesk_core::browse`]。本机一栏也用这里的 [`places`]、[`list`]、[`make`]。

use std::path::{Path, PathBuf};

use peerdesk_core::browse::{
    name_problem, sort_entries, Entry, Place, Reply, Request, MAX_ENTRIES, MAX_MSG,
};
use peerdesk_core::file::{ConflictMode, FileMeta};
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
            ("桌面", "Desktop"),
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

fn reason(e: &std::io::Error) -> String {
    use std::io::ErrorKind::{AlreadyExists, NotFound, PermissionDenied};
    let kind = e.kind();
    if kind == NotFound {
        "不存在".into()
    } else if kind == PermissionDenied {
        "没有权限".into()
    } else if kind == AlreadyExists {
        "已经存在".into()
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
    trash::delete(path).map_err(|e| {
        format!(
            "回收站用不了（{e}）。可以先清理回收站或检查它的权限；确定不要了，也可以在确认框里选“永久删除”（删了找不回来）"
        )
    })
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

/// 粘贴大文件的暂存根目录：临时目录下的 `PeerDesk-clipboard`（小文件的剪贴板同步也解到这里）。
#[must_use]
pub fn staging_root() -> PathBuf {
    std::env::temp_dir().join("PeerDesk-clipboard")
}

/// 在暂存根目录下新建一个子文件夹（毫秒时间戳命名，重名加后缀），返回它。
fn stage() -> Reply {
    let root = staging_root();
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    for n in 0..100u32 {
        let name = if n == 0 {
            millis.to_string()
        } else {
            format!("{millis}-{n}")
        };
        let dir = root.join(name);
        if dir.exists() {
            continue;
        }
        return match std::fs::create_dir_all(&dir) {
            Ok(()) => Reply::Dir(dir.display().to_string()),
            Err(e) => Reply::Failed(format!("建暂存文件夹失败：{}", reason(&e))),
        };
    }
    Reply::Failed("建暂存文件夹失败：重名太多".into())
}

/// `dir` 是不是暂存根目录之下的目录（不许有 `..`，免得借暂存目录碰别处）。
fn under_staging(dir: &Path, root: &Path) -> bool {
    dir.starts_with(root)
        && dir != root
        && !dir
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
}

/// 把暂存目录 `dir` 下的 `names` 放进剪贴板。
fn place_in_clipboard(
    clipboard: Option<&crate::clipsync::ClipboardHandle>,
    dir: &str,
    names: &[String],
    root: &Path,
) -> Reply {
    let Some(clipboard) = clipboard else {
        return Reply::Failed("这台电脑没有开剪贴板同步，没法把文件放进剪贴板".into());
    };
    let dir = Path::new(dir);
    if !under_staging(dir, root) {
        return Reply::Failed("只能把暂存文件夹里的文件放进剪贴板".into());
    }
    if names.is_empty() {
        return Reply::Failed("没有要放进剪贴板的文件".into());
    }
    let mut paths = Vec::new();
    for name in names {
        let path = dir.join(name);
        if !path.exists() {
            return Reply::Failed(format!("暂存文件夹里没有 {name}（传输没有完成？）"));
        }
        paths.push(path);
    }
    match clipboard.0.write_files(&paths) {
        Ok(()) => Reply::Done,
        Err(why) => Reply::Failed(format!("放进剪贴板失败：{why}")),
    }
}

/// 删掉暂存根目录下超过 `max_age` 没动过的子文件夹（被控端启动时调用）。返回删掉了几个。
pub fn clean_staging(max_age: std::time::Duration) -> usize {
    clean_dir(&staging_root(), max_age)
}

fn clean_dir(root: &Path, max_age: std::time::Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= max_age);
        if old && std::fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 同 [`serve`]，并带上会话协商出的能力（有 `FILE_CONFLICT` 时用新的线上格式：同名文件问对方、逐个文件拒绝、可取消）。
pub async fn serve_with(
    send: SendStream,
    recv: RecvStream,
    allowed: bool,
    progress: &Progress,
    caps: Caps,
) -> Result<Vec<FileResult>, NetError> {
    serve_full(send, recv, allowed, progress, caps, None).await
}

/// 同 [`serve_with`]，并带上本机剪贴板（粘贴大文件：传完把暂存的文件放进剪贴板）。
pub async fn serve_full(
    mut send: SendStream,
    mut recv: RecvStream,
    allowed: bool,
    progress: &Progress,
    caps: Caps,
    clipboard: Option<&crate::clipsync::ClipboardHandle>,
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
        Request::Stage => gated(caps, stage),
        Request::Clipboard { dir, names } => gated(caps, || {
            place_in_clipboard(clipboard, dir, names, &staging_root())
        }),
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
            Ok(Manifest { files, skipped }) => {
                for s in &skipped {
                    // 控制端看不到被控端跳过了什么：至少写进被控端的日志
                    crate::note!(warn, "文件管理：下载时跳过 {s}");
                }
                write_msg(&mut send, &reply(Reply::Ready)?).await?;
                // 跳过了什么也告诉控制端（对端有 FILE_CONFLICT 时）
                let opts = TransferOpts::new(progress)
                    .with_caps(caps)
                    .with_skipped(&skipped);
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
        Reply::Places(_) | Reply::List { .. } | Reply::Done | Reply::Ready | Reply::Dir(_) => {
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
    let Manifest { files, skipped } = manifest(local_dir, names)?;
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
    let (results, aborted) =
        receive_checked(send, recv, local_dir, &opts, ConflictMode::Local).await?;
    finished(results, aborted)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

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
                // 真的进了回收站：找得回来
                let trashed = std::fs::read_dir(trash_files(&dir)).unwrap().count();
                assert!(trashed >= 2, "回收站里应有 2 项，实际 {trashed}");
            }
            Reply::Failed(why) => {
                // 回收站用不了：必须原样留着，原因里有办法
                assert!(dir.join("a.txt").exists() && dir.join("夹/子/b").exists());
                assert!(why.contains("永久删除"), "{why}");
            }
            Reply::Places(_) | Reply::List { .. } | Reply::Ready | Reply::Dir(_) => {
                panic!("{reply:?}")
            }
        }
    }

    /// 测试用回收站的“files”目录（freedesktop）。
    fn trash_files(work: &Path) -> PathBuf {
        work.parent().unwrap().join("Trash/files")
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
    fn gating_by_capability() {
        assert_eq!(gated(Caps::FILE_OPS, || Reply::Done), Reply::Done);
        let Reply::Failed(why) = gated(Caps(0), || Reply::Done) else {
            panic!("没有协商时应当拒绝");
        };
        assert!(why.contains("升级"), "{why}");
        assert_eq!(summarize("删除", 2, &[]), Reply::Done);
    }

    #[test]
    fn staging_clipboard_and_cleanup() {
        use crate::clipsync::{ClipboardHandle, MemClipboard};
        use std::sync::Arc;
        let root = std::env::temp_dir().join(format!("peerdesk-stage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mem = Arc::new(MemClipboard::default());
        let handle = ClipboardHandle(mem.clone());
        let dir = root.join("1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.bin"), b"x").unwrap();
        let d = dir.display().to_string();
        let names = vec!["a.bin".to_owned()];
        // 正常：放进剪贴板
        assert_eq!(
            place_in_clipboard(Some(&handle), &d, &names, &root),
            Reply::Done
        );
        assert_eq!(mem.files(), vec![dir.join("a.bin")]);
        // 没有剪贴板、暂存目录之外、根目录自己、带 ..、没有名字、文件还没传到：都拒绝，剪贴板不动
        let reject = |c: Option<&ClipboardHandle>, dir: &str, names: &[String]| {
            matches!(place_in_clipboard(c, dir, names, &root), Reply::Failed(_))
        };
        assert!(reject(None, &d, &names));
        assert!(reject(Some(&handle), "/etc", &names));
        assert!(reject(Some(&handle), &root.display().to_string(), &names));
        assert!(reject(Some(&handle), &format!("{d}/../1"), &names));
        assert!(reject(Some(&handle), &d, &[]));
        assert!(reject(Some(&handle), &d, &["no.bin".to_owned()]));
        // 默认的剪贴板不支持放文件：说原因
        struct Plain;
        impl crate::clipsync::SystemClipboard for Plain {
            fn change_count(&self) -> u64 {
                0
            }
            fn read(&self) -> Option<crate::clipsync::Copied> {
                None
            }
            fn write(&self, _: &peerdesk_core::clipboard::Clip) -> Result<(), String> {
                Ok(())
            }
        }
        let plain = ClipboardHandle(Arc::new(Plain));
        assert!(
            matches!(place_in_clipboard(Some(&plain), &d, &names, &root), Reply::Failed(w) if w.contains("放进剪贴板失败"))
        );
        // 清理：新的留着，老的（0 秒以上）删掉
        assert_eq!(clean_dir(&root, std::time::Duration::from_secs(3600)), 0);
        assert!(dir.exists());
        assert_eq!(clean_dir(&root, std::time::Duration::ZERO), 1);
        assert!(!dir.exists());
        assert_eq!(clean_dir(&root.join("none"), std::time::Duration::ZERO), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stage_makes_a_fresh_folder_each_time() {
        let (a, b) = (stage(), stage());
        let (Reply::Dir(a), Reply::Dir(b)) = (a, b) else {
            panic!("应该给出目录");
        };
        assert_ne!(a, b);
        assert!(under_staging(Path::new(&a), &staging_root()));
        assert!(Path::new(&a).is_dir() && Path::new(&b).is_dir());
        let _ = std::fs::remove_dir(&a);
        let _ = std::fs::remove_dir(&b);
    }
}
