//! 会话结束后上传诊断日志：把这次会话时间窗口里的日志行（已脱敏）和会话记录（`.pdsr`）压缩后传给本机登记的服务器，
//! 用来找出卡顿、连接问题的原因。
//!
//! - 开关：默认开；数据目录里有 `log-upload-off` 这个空文件就是关（和 `diag_record` 的开关同一个做法）。
//! - 时间窗口：会话开始前 30 秒到结束后 5 秒（前面多带一点，连接阶段的日志在会话“开始”之前）。
//! - 上传在后台线程里做，有超时，不挡会话收尾和界面；失败只记一行日志，不重试。
//!   老服务器不认识这种上传，记一行“服务器不支持上传日志，需要更新服务器”，同一个服务器本次运行不再试。
//! - 逻辑都在这里（取窗口、压缩、凑上传），连服务器那一步在 `peerdesk_net::rendezvous::upload_session_log`。

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::write::GzEncoder;
use flate2::Compression;
use peerdesk_core::sessionlog::{Part, PartKind, Role, Upload, MAX_PARTS, MAX_UPLOAD};
use peerdesk_net::rendezvous::{LogUpload, Server};

use crate::redact::Redactor;

/// 关闭上传的标记文件名（在数据目录里）。
pub const OFF_FILE: &str = "log-upload-off";
/// 窗口：会话开始前多带多久的日志。
pub const BEFORE: Duration = Duration::from_secs(30);
/// 窗口：会话结束后多带多久的日志。
pub const AFTER: Duration = Duration::from_secs(5);
/// 整次上传（连接、传输、等确认）最多花多久。
pub const TIMEOUT: Duration = Duration::from_secs(60);

/// 上传是不是开着。
#[must_use]
pub fn enabled(data_dir: &Path) -> bool {
    // 无法确认用户选择时先不传。
    matches!(data_dir.join(OFF_FILE).try_exists(), Ok(false))
}

/// 打开或关闭上传。关闭时也清掉尚未发送的崩溃标记。
///
/// # Errors
/// 写标记文件失败。
pub fn set_enabled(data_dir: &Path, on: bool) -> std::io::Result<()> {
    let marker = data_dir.join(OFF_FILE);
    if on {
        match std::fs::remove_file(&marker) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            Ok(()) | Err(_) => Ok(()),
        }
    } else {
        std::fs::create_dir_all(data_dir)?;
        std::fs::write(&marker, b"")?;
        let _ = std::fs::remove_file(data_dir.join("logs").join(crate::crashreport::MARKER));
        Ok(())
    }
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
        let date = peerdesk_net::logstore::date_name(secs).replace('-', "");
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
    let days = peerdesk_net::logstore::days_of(day)?;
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

/// 读本机日志（上一份滚动出去的加当前的），取窗口里的行。
#[must_use]
pub fn read_log(logs: &Path, window: &Window) -> String {
    let mut text = String::new();
    for name in [crate::logfile::OLD_FILE, crate::logfile::FILE] {
        if let Ok(bytes) = std::fs::read(logs.join(name)) {
            text.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    let (from, to) = window.log_range_ms();
    lines_in_window(&text, from, to)
}

/// 记录文件名里的开始时间（`20261127T103045Z-…`）→ Unix 秒。
fn record_start_secs(name: &str) -> Option<u64> {
    let stamp = name.get(..16)?;
    if !name.ends_with(".pdsr") || stamp.get(8..9) != Some("T") || stamp.get(15..16) != Some("Z") {
        return None;
    }
    let num = |a: usize, b: usize| stamp.get(a..b)?.parse::<u64>().ok();
    let days = peerdesk_net::logstore::days_of(&format!(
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
    let (from, to) = window.log_range_ms();
    let mut found: Vec<(u64, PathBuf)> = std::fs::read_dir(records)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let secs = record_start_secs(&e.file_name().to_string_lossy())?;
            (from / 1000..=to / 1000)
                .contains(&secs)
                .then(|| (secs, e.path()))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, p)| p).collect()
}

/// gzip 压缩。
fn gzip(data: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    // 写进内存不会失败；万一失败，返回已压缩的部分也比什么都不传强
    let _ = enc.write_all(data);
    enc.finish().unwrap_or_default()
}

/// 把脱敏后的日志压成一份，压缩后超过 `budget` 就丢掉最早的一半行再试，直到装得下。
fn fit_log(text: &str, budget: usize) -> Vec<u8> {
    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
    loop {
        let packed = gzip(lines.concat().as_bytes());
        if packed.len() <= budget {
            return packed;
        }
        if lines.len() <= 1 {
            return Vec::new();
        }
        lines = lines.split_off(lines.len() / 2);
    }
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
/// 日志优先；记录一份一份往里放，放不下的跳过。窗口里什么都没有返回 `None`。
#[must_use]
pub fn prepare(data_dir: &Path, role: Role, window: &Window) -> Option<Prepared> {
    let text = read_log(&data_dir.join("logs"), window);
    let redacted = Redactor::new().text(&text);
    let mut parts = Vec::new();
    let mut used = 0usize;
    if !redacted.is_empty() {
        let data = fit_log(&redacted, MAX_UPLOAD);
        used += data.len();
        parts.push(Part {
            kind: PartKind::Log,
            data,
        });
    }
    let mut skipped = 0;
    for path in records_in_window(&data_dir.join(crate::diag_record::DIR), window) {
        let Ok(raw) = std::fs::read(&path) else {
            continue;
        };
        let data = gzip(&raw);
        if parts.len() < MAX_PARTS && used + data.len() <= MAX_UPLOAD {
            used += data.len();
            parts.push(Part {
                kind: PartKind::Record,
                data,
            });
        } else {
            skipped += 1;
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(Prepared {
        upload: Upload {
            id: window.id(role),
            role,
            parts,
        },
        skipped_records: skipped,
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
static UNSUPPORTED: Mutex<Vec<SocketAddr>> = Mutex::new(Vec::new());

fn unsupported_servers() -> std::sync::MutexGuard<'static, Vec<SocketAddr>> {
    UNSUPPORTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 做一次上传（阻塞，在后台线程里调用）。
#[must_use]
pub fn run(data_dir: &Path, server: &Server, role: Role, window: &Window) -> Outcome {
    if !enabled(data_dir) {
        return Outcome::Off;
    }
    if unsupported_servers().contains(&server.addr) {
        return Outcome::SkippedUnsupported;
    }
    let Some(prepared) = prepare(data_dir, role, window) else {
        return Outcome::Nothing;
    };
    if prepared.skipped_records > 0 {
        let note = skipped_text(prepared.skipped_records);
        log::info!("{note}");
    }
    let size = prepared.upload.payload_len();
    match crate::remote::upload_session_log(data_dir, server, &prepared.upload) {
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

/// 会话结束后在后台线程里上传。`server` 是本机登记的服务器（没有就不传）。立刻返回，不挡会话收尾。
pub fn upload_in_background(
    data_dir: &Path,
    server: Option<Server>,
    role: Role,
    start: SystemTime,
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
            let outcome = run(&data_dir, &server, role, &window);
            report(&outcome, &window.id(role));
        });
}

#[cfg(test)]
mod tests;
