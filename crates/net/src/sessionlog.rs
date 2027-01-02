//! 会话结束后上传诊断日志（桌面端和手机端共用）：把这次会话时间窗口里的日志行（已脱敏）和会话记录（`.pdsr`）压缩后传给本机登记的服务器，
//! 用来找出卡顿、连接问题的原因。
//!
//! - 开关：默认开（iOS 默认关，见 [`DEFAULT_ON`]）；数据目录里有 `log-upload-off` 这个空文件就是关（和 `diag_record` 的开关同一个做法）。
//! - 时间窗口：会话开始前 30 秒到结束后 5 秒（前面多带一点，连接阶段的日志在会话“开始”之前）。
//! - 上传在后台线程里做，有超时，不挡会话收尾和界面；服务端明确限频时才延后重试，同一窗口最多再试两次。
//!   老服务器不认识这种上传，记一行“服务器不支持上传日志，需要更新服务器”，同一个服务器本次运行不再试。
//! - 逻辑都在这里（取窗口、脱敏、压缩、凑上传、重试），连服务器那一步在 [`crate::rendezvous::upload_session_log`]。
//!   调用方只给版本说明（[`build_text`]）和“登记的服务器还是不是这一台”的判断。

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::write::GzEncoder;
use flate2::Compression;
use peerdesk_core::crypto::Policy;
use peerdesk_core::sessionlog::{Part, PartKind, Role, Upload, MAX_PARTS, MAX_UPLOAD};

use crate::redact::Redactor;
use crate::rendezvous::{LogUpload, Server, ServerAddr};
use crate::{Identity, NetError, Node};

/// 会话记录的目录名（在数据目录里）。
pub const RECORDS_DIR: &str = "records";
/// 关闭会话记录的标记文件名（在数据目录里）。
pub const RECORDS_OFF_FILE: &str = "records-off";
/// 关闭上传的标记文件名（在数据目录里）。
pub const OFF_FILE: &str = "log-upload-off";
/// 用户明确打开上传的标记文件名。只有默认不传的平台看它。
pub const ON_FILE: &str = "log-upload-on";
/// 窗口：会话开始前多带多久的日志。
pub const BEFORE: Duration = Duration::from_secs(30);
/// 窗口：会话结束后多带多久的日志。
pub const AFTER: Duration = Duration::from_secs(5);
/// 整次上传（连接、传输、等确认）最多花多久。
pub const TIMEOUT: Duration = Duration::from_secs(60);

/// 用户没选过时传不传。iOS 应用里还没有说明和开关，先不传，用户打开才传；其他平台有，默认传。
pub const DEFAULT_ON: bool = !cfg!(target_os = "ios");

/// 上传是不是开着。
#[must_use]
pub fn enabled(data_dir: &Path) -> bool {
    enabled_with(data_dir, DEFAULT_ON)
}

fn enabled_with(data_dir: &Path, default_on: bool) -> bool {
    // 无法确认用户选择时先不传。
    let exists = |name| data_dir.join(name).try_exists();
    matches!(exists(OFF_FILE), Ok(false)) && (default_on || matches!(exists(ON_FILE), Ok(true)))
}

/// 打开或关闭普通会话日志。异常摘要使用独立的定长字段，不读取普通日志。
///
/// # Errors
/// 写标记文件失败。
pub fn set_enabled(data_dir: &Path, on: bool) -> std::io::Result<()> {
    set_enabled_with(data_dir, on, DEFAULT_ON)
}

fn set_enabled_with(data_dir: &Path, on: bool, default_on: bool) -> std::io::Result<()> {
    let marker = data_dir.join(OFF_FILE);
    if on {
        if !default_on {
            std::fs::create_dir_all(data_dir)?;
            std::fs::write(data_dir.join(ON_FILE), b"")?;
        }
        match std::fs::remove_file(&marker) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            Ok(()) | Err(_) => Ok(()),
        }
    } else {
        std::fs::create_dir_all(data_dir)?;
        std::fs::write(&marker, b"")?;
        Ok(())
    }
}

/// 会话记录（`.pdsr`）是不是开着。
#[must_use]
pub fn records_enabled(data_dir: &Path) -> bool {
    !data_dir.join(RECORDS_OFF_FILE).exists()
}

/// 版本说明：`PeerDesk 0.1.0 (1234abc) android aarch64`。程序版本和提交号由最终的程序给，这个库里拿不到。
#[must_use]
pub fn build_text(version: &str, commit: &str) -> String {
    format!(
        "PeerDesk {version} ({commit}) {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// 一次会话的起止（墙钟时间）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// 会话开始。
    pub start: SystemTime,
    /// 会话结束。
    pub end: SystemTime,
}

fn unix_ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl Window {
    /// 日志行要落在 [开始 - 30 秒, 结束 + 5 秒] 里。返回毫秒。
    fn log_range_ms(&self) -> (u64, u64) {
        (
            unix_ms(self.start).saturating_sub(u64::try_from(BEFORE.as_millis()).unwrap_or(0)),
            unix_ms(self.end).saturating_add(u64::try_from(AFTER.as_millis()).unwrap_or(0)),
        )
    }

    /// 会话编号：`20261207T103045Z-host`（开始时间 UTC + 角色），文件名和日志里都用它。
    #[must_use]
    pub fn id(&self, role: Role) -> String {
        let secs = unix_ms(self.start) / 1000;
        let date = crate::logstore::date_name(secs).replace('-', "");
        let t = secs % 86_400;
        format!(
            "{date}T{:02}{:02}{:02}Z-{}",
            t / 3600,
            t / 60 % 60,
            t % 60,
            role.name()
        )
    }
}

/// 日志行开头的时间（`2026-12-07 08:30:05.123Z`）→ Unix 毫秒；不是时间戳开头的行（续行）返回 `None`。
fn line_time_ms(line: &str) -> Option<u64> {
    let day = line.get(..10)?;
    let time = line.get(11..23)?;
    if line.get(10..11) != Some(" ") || line.get(23..24) != Some("Z") {
        return None;
    }
    let days = crate::logstore::days_of(day)?;
    let mut parts = time.split([':', '.']);
    let h: u64 = parts.next()?.parse().ok()?;
    let m: u64 = parts.next()?.parse().ok()?;
    let s: u64 = parts.next()?.parse().ok()?;
    let ms: u64 = parts.next()?.parse().ok()?;
    Some(((days * 86_400 + h * 3600 + m * 60 + s) * 1000) + ms)
}

/// 从日志文本里取出落在窗口里的行；没有时间戳的行（多行消息的续行）跟着上一行走。
#[must_use]
pub fn lines_in_window(text: &str, from_ms: u64, to_ms: u64) -> String {
    let mut keep = false;
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        if let Some(t) = line_time_ms(line) {
            keep = (from_ms..=to_ms).contains(&t);
        }
        if keep {
            out.push_str(line);
        }
    }
    out
}

/// 会话结束后等多久再取日志：界面收到结束、写下自己显示了什么，要一小会儿。
const SETTLE: Duration = Duration::from_secs(1);

/// 读本机日志（上一份滚动出去的加当前的），取窗口里的行，前面带上窗口以前的连接状态行
/// （见 [`crate::connlog`]）：断线、重新登记多半发生在两次会话之间。
#[must_use]
pub fn read_log(logs: &Path, window: &Window) -> String {
    let mut text = String::new();
    for name in [crate::logfile::OLD_FILE, crate::logfile::FILE] {
        if let Ok(bytes) = std::fs::read(logs.join(name)) {
            text.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    let (from, to) = window.log_range_ms();
    let inside = lines_in_window(&text, from, to);
    if inside.is_empty() {
        return inside;
    }
    let before = |line: &str| line_time_ms(line).is_some_and(|t| t < from);
    crate::connlog::earlier_lines(&text, before) + &inside
}

/// 记录文件名里的开始时间（`20261127T103045Z-…`）→ Unix 秒。
fn record_start_secs(name: &str) -> Option<u64> {
    let stamp = name.get(..16)?;
    if !name.ends_with(".pdsr") || stamp.get(8..9) != Some("T") || stamp.get(15..16) != Some("Z") {
        return None;
    }
    let num = |a: usize, b: usize| stamp.get(a..b)?.parse::<u64>().ok();
    let days = crate::logstore::days_of(&format!(
        "{:04}-{:02}-{:02}",
        num(0, 4)?,
        num(4, 6)?,
        num(6, 8)?
    ))?;
    Some(days * 86_400 + num(9, 11)? * 3600 + num(11, 13)? * 60 + num(13, 15)?)
}

/// 窗口里开始的会话记录（正常结束的 `.pdsr`，不含写到一半的 `.part`），按时间排。
#[must_use]
pub fn records_in_window(records: &Path, window: &Window) -> Vec<PathBuf> {
    scan_records(records, window).0
}

/// 记录线程会异步把 .part 改为正式文件，未收尾的只计数。
fn scan_records(records: &Path, window: &Window) -> (Vec<PathBuf>, usize) {
    let (from, to) = window.log_range_ms();
    let mut found = Vec::new();
    let mut pending = 0;
    for entry in std::fs::read_dir(records).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let part = name.strip_suffix(".part");
        if record_start_secs(part.unwrap_or(&name))
            .is_some_and(|secs| (from / 1000..=to / 1000).contains(&secs))
        {
            if part.is_some() {
                pending += 1;
            } else {
                found.push(entry.path());
            }
        }
    }
    found.sort();
    (found, pending)
}

/// 只接受记录器生成的短会话号和角色，禁止把任意本机文件名拼进上传清单。
fn record_tag(path: &Path) -> Option<(&str, &str)> {
    let name = path.file_name()?.to_str()?.strip_suffix(".pdsr")?;
    let (id, role) = name.get(17..)?.split_once('-')?;
    (id.len() == 8
        && id.bytes().all(|b| b.is_ascii_hexdigit())
        && matches!(role, "controller" | "host"))
    .then_some((role, id))
}

/// gzip 压缩。
#[must_use]
pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    // 写进内存不会失败；万一失败，返回已压缩的部分也比什么都不传强
    let _ = enc.write_all(data);
    enc.finish().unwrap_or_default()
}

/// 超预算时保留连接与收尾，明确标记中间缺了多少行。清单始终保留。
fn fit_log(header: &str, text: &str, budget: usize) -> Vec<u8> {
    let packed = gzip(format!("{header}{text}").as_bytes());
    if packed.len() <= budget {
        return packed;
    }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    // 中间缺掉的部分，给程序取数的行（起步、每十秒汇总、大帧、连接状态）先留着；装不下就只留很少又最要紧的
    // 连接状态行（断线、认证、重连）；连它们也装不下才一起丢
    let tiers: [fn(&str) -> bool; 3] = [
        contracted,
        |line| line.contains(crate::connlog::MARK),
        |_| false,
    ];
    for (tier, wanted) in tiers.into_iter().enumerate() {
        let mut keep = lines.len() / 2;
        while keep > 0 || tier + 1 < tiers.len() {
            let (head, rest) = lines.split_at(keep.div_ceil(2));
            let (middle, tail) = rest.split_at(rest.len() - keep / 2);
            let kept: Vec<&str> = middle.iter().copied().filter(|line| wanted(line)).collect();
            let packed = gzip(
                format!(
                    "{header}{}[session_diag omitted_lines={}]\n{}{}",
                    head.concat(),
                    middle.len() - kept.len(),
                    kept.concat(),
                    tail.concat()
                )
                .as_bytes(),
            );
            if packed.len() <= budget {
                return packed;
            }
            if keep == 0 {
                break;
            }
            keep /= 2;
        }
    }
    let bare = gzip(format!("{header}[session_diag omitted_lines={}]\n", lines.len()).as_bytes());
    if bare.len() <= budget {
        bare
    } else {
        Vec::new()
    }
}

/// 日志约定（`docs/research/log-contract.md`）里的行：带版本号，每秒一行的 `frame_plan` 除外。
fn contracted(line: &str) -> bool {
    line.contains(" v=1 ") && !line.contains("frame_plan ")
}

/// 要上传的东西（凑好了，还没发）。
#[derive(Debug)]
pub struct Prepared {
    /// 上传内容。
    pub upload: Upload,
    /// 因为装不下而没带上的会话记录文件数。
    pub skipped_records: usize,
}

/// 凑一次上传：窗口里的日志（脱敏）加窗口里的会话记录，合计压缩后不超过 [`MAX_UPLOAD`]。
/// `build` 是版本说明（见 [`build_text`]）。
/// 优先保留本次同角色的逐帧记录，文本至少预留 128 KiB，窗口里什么都没有返回 `None`。
#[must_use]
pub fn prepare(data_dir: &Path, build: &str, role: Role, window: &Window) -> Option<Prepared> {
    let text = read_log(&data_dir.join("logs"), window);
    let (mut paths, pending) = scan_records(&data_dir.join(RECORDS_DIR), window);
    let start = unix_ms(window.start);
    let end = unix_ms(window.end);
    let mut parts = Vec::new();
    let mut tags = Vec::new();
    let (mut skipped, mut unreadable) = (0, 0);
    let mut left = MAX_UPLOAD;
    // 重连/切路时窗口可能覆盖多份旧记录，不要让上次访问挤掉本次访问。
    paths.reverse();
    paths.sort_by_key(|path| {
        let in_visit = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(record_start_secs)
            .is_some_and(|t| (start / 1000..=end / 1000).contains(&t));
        let same_role = record_tag(path).is_some_and(|(r, _)| r == role.name());
        (!same_role, !in_visit)
    });
    for path in paths {
        if parts.len() >= MAX_PARTS - 1 {
            skipped += 1;
            continue;
        }
        let Ok(raw) = std::fs::read(&path) else {
            unreadable += 1;
            continue;
        };
        let data = gzip(&raw);
        if data.len() > left.saturating_sub(128 * 1024) {
            skipped += 1;
            continue;
        }
        left -= data.len();
        tags.push(
            record_tag(&path).map_or_else(|| "unknown".to_owned(), |(r, id)| format!("{r}/{id}")),
        );
        parts.push(Part {
            kind: PartKind::Record,
            data,
        });
    }
    if parts.is_empty() && text.is_empty() && pending + unreadable + skipped == 0 {
        return None;
    }
    let header = format!(
        "[session_diag v=1] {build} role={} start_ms={start} end_ms={end} recording={} attached={} skipped={skipped} unreadable={unreadable} pending={pending} records={}\n",
        role.name(), records_enabled(data_dir), parts.len(), tags.join(",")
    );
    let data = fit_log(&header, &Redactor::new().text(&text), left);
    parts.insert(
        0,
        Part {
            kind: PartKind::Log,
            data,
        },
    );
    Some(Prepared {
        upload: Upload {
            id: window.id(role),
            role,
            parts,
        },
        skipped_records: skipped,
    })
}

/// 把凑好的上传传给服务器（阻塞；用本机身份连接，整次最多 [`TIMEOUT`]）。
///
/// # Errors
/// 身份读不出来、连不上、超时、传输出错。
pub fn send(data_dir: &Path, server: &Server, upload: &Upload) -> Result<LogUpload, NetError> {
    let identity = Identity::load_or_create(data_dir)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .map_err(|e| NetError::Io(format!("启动运行时失败：{e}")))?;
    let any: SocketAddr = if server.addr.prefers_ipv6() {
        ([0u16; 8], 0).into()
    } else {
        ([0, 0, 0, 0], 0).into()
    };
    runtime.block_on(async {
        let node = Node::bind(any, &identity, &Policy::recommended())?;
        let result = tokio::time::timeout(
            TIMEOUT,
            crate::rendezvous::upload_session_log(&node, server, upload),
        )
        .await
        .unwrap_or(Err(NetError::Timeout("上传会话日志")));
        node.close();
        result
    })
}

/// 一次上传的结局（给日志和测试看）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 关着，没传。
    Off,
    /// 窗口里没有可传的东西。
    Nothing,
    /// 这个服务器之前已经说过不支持，本次运行不再试。
    SkippedUnsupported,
    /// 传上去了：压缩后的字节数和服务器给的编号。
    Uploaded(usize, String),
    /// 服务器不支持。
    Unsupported,
    /// 服务器不收（太频繁等），附原因。
    Refused(&'static str),
    /// 没传成，附原因。
    Failed(String),
}

/// 已经确认不支持上传日志的服务器（本次运行内不再试）。
static UNSUPPORTED: Mutex<Vec<ServerAddr>> = Mutex::new(Vec::new());

fn unsupported_servers() -> std::sync::MutexGuard<'static, Vec<ServerAddr>> {
    UNSUPPORTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 做一次上传（阻塞，在后台线程里调用）。
#[must_use]
pub fn run(data_dir: &Path, server: &Server, build: &str, role: Role, window: &Window) -> Outcome {
    if !enabled(data_dir) {
        return Outcome::Off;
    }
    if unsupported_servers().contains(&server.addr) {
        return Outcome::SkippedUnsupported;
    }
    let Some(prepared) = prepare(data_dir, build, role, window) else {
        return Outcome::Nothing;
    };
    if prepared.skipped_records > 0 {
        let note = skipped_text(prepared.skipped_records);
        log::info!("{note}");
    }
    let size = prepared.upload.payload_len();
    match send(data_dir, server, &prepared.upload) {
        Ok(LogUpload::Stored(id)) => Outcome::Uploaded(size, id),
        Ok(LogUpload::Unsupported) => {
            unsupported_servers().push(server.addr);
            Outcome::Unsupported
        }
        Ok(LogUpload::Refused(why)) => Outcome::Refused(why),
        Err(e) => Outcome::Failed(e.to_string()),
    }
}

/// 字节数的说明：`1.5 MB`、`230 KB`。
#[must_use]
pub fn size_text(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        let tenths = bytes * 10 / (1024 * 1024);
        format!("{}.{} MB", tenths / 10, tenths % 10)
    } else {
        format!("{} KB", bytes.div_ceil(1024).max(1))
    }
}

/// 有会话记录太大没带上时写的一行。
fn skipped_text(count: usize) -> String {
    format!("会话日志：{count} 份会话记录太大，没有带上（一次上传压缩后最多 8 MB）")
}

/// 结局要写的日志：级别和文字；什么都不用写（没开、没东西、已知老服务器）返回 `None`。
#[must_use]
pub fn report_line(outcome: &Outcome, id: &str) -> Option<(log::Level, String)> {
    let info = log::Level::Info;
    match outcome {
        Outcome::Off | Outcome::Nothing | Outcome::SkippedUnsupported => None,
        Outcome::Uploaded(size, server_id) => Some((
            info,
            format!(
                "会话日志已上传：{}，编号 {id}（服务器存为 {server_id}）",
                size_text(*size)
            ),
        )),
        Outcome::Unsupported => Some((info, "服务器不支持上传日志，需要更新服务器".to_owned())),
        Outcome::Refused(why) => Some((info, format!("会话日志没有上传（编号 {id}）：{why}"))),
        Outcome::Failed(why) => Some((
            log::Level::Warn,
            format!("会话日志没传成（编号 {id}）：{why}"),
        )),
    }
}

/// 把结局写进日志。
pub fn report(outcome: &Outcome, id: &str) {
    if let Some((level, text)) = report_line(outcome, id) {
        log::log!(level, "{text}");
    }
}

// 记录器在独立线程收尾。仅在窗口内有未完成的文件时等待，崩溃遗留文件不能无限阻塞。
fn wait_for_records(dir: &Path, window: &Window, mut sleep: impl FnMut(Duration)) {
    let records = dir.join(RECORDS_DIR);
    for _ in 0..20 {
        if scan_records(&records, window).1 == 0 {
            break;
        }
        sleep(AFTER / 20);
    }
}

// 服务器在读正文之前拒绝同设备 30 秒内的再次上传。未知结果不重试，避免重复写入。
fn retry_limited(mut send: impl FnMut() -> Outcome, mut sleep: impl FnMut(Duration)) -> Outcome {
    use peerdesk_core::sessionlog::{status_text, STATUS_TOO_OFTEN};
    let mut outcome = send();
    for _ in 0..2 {
        if outcome != Outcome::Refused(status_text(STATUS_TOO_OFTEN)) {
            break;
        }
        sleep(Duration::from_secs(31));
        outcome = send();
    }
    outcome
}

/// 会话结束后在后台线程里上传。`server` 是本机登记的服务器（没有就不传）。立刻返回，不挡会话收尾。
/// `still_current` 在每次发送前问一次：用户这时换了服务器就不再传（不把旧窗口改传给新服务器，也不传给已经不用的）。
pub fn upload_in_background(
    data_dir: &Path,
    server: Option<Server>,
    build: String,
    role: Role,
    start: SystemTime,
    still_current: impl Fn(&Server) -> bool + Send + 'static,
) {
    upload_then(
        data_dir,
        server,
        build,
        role,
        start,
        still_current,
        |_, _| {},
    );
}

/// 同 [`upload_in_background`]，有了结局（已经写进日志）再告诉 `done`。关着或没有服务器时不起线程，也不调 `done`。
pub fn upload_then(
    data_dir: &Path,
    server: Option<Server>,
    build: String,
    role: Role,
    start: SystemTime,
    still_current: impl Fn(&Server) -> bool + Send + 'static,
    done: impl FnOnce(&Outcome, &str) + Send + 'static,
) {
    let Some(server) = server.filter(|_| enabled(data_dir)) else {
        return;
    };
    let window = Window {
        start,
        end: SystemTime::now(),
    };
    let data_dir = data_dir.to_path_buf();
    let _ = std::thread::Builder::new()
        .name("peerdesk-log-upload".into())
        .spawn(move || {
            std::thread::sleep(SETTLE);
            wait_for_records(&data_dir, &window, std::thread::sleep);
            let outcome = retry_limited(
                || {
                    // 不重定向旧窗口。开关由 run 在每次发送前复核。
                    if !still_current(&server) {
                        return Outcome::Off;
                    }
                    run(&data_dir, &server, &build, role, &window)
                },
                std::thread::sleep,
            );
            let id = window.id(role);
            report(&outcome, &id);
            done(&outcome, &id);
        });
}

#[cfg(test)]
mod tests;
