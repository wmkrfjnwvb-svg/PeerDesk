//! 手机端会话结束后上传诊断日志：和桌面端同一套逻辑（`peerdesk_net::sessionlog`：取窗口、脱敏、压缩、限时、限次重试），
//! 角色是控制端。传给这次会话用的服务器，被控端登记在同一台上，两端的日志按时间和会话号对得上。
//!
//! 开关和桌面端同一个标记文件（数据目录里的 `log-upload-off`），默认开，iOS 默认关；界面经 [`set_enabled`] 改。
//! 只有看画面的会话传；文件、终端这类工具会话不写会话记录，也不传。

use std::path::Path;
use std::time::SystemTime;

use peerdesk_core::sessionlog::Role;
use peerdesk_net::rendezvous::Server;
use peerdesk_net::sessionlog::{self, Outcome};
use peerdesk_net::viewer::ViewTarget;

/// 编译时的提交号；打包脚本没给时是 `dev`。
pub const COMMIT: &str = match option_env!("PEERDESK_COMMIT") {
    Some(commit) => commit,
    None => "dev",
};

/// 版本说明，写在上传日志的第一行。
#[must_use]
pub fn build_info() -> String {
    sessionlog::build_text(env!("CARGO_PKG_VERSION"), COMMIT)
}

/// 上传是不是开着（默认见 [`sessionlog::DEFAULT_ON`]；读不出来时当作关）。
#[must_use]
pub fn enabled(data_dir: &Path) -> bool {
    sessionlog::enabled(data_dir)
}

/// 打开或关掉上传，立即生效（已经在等着重试的也不再传）。返回改成了没有，没改成时界面要显示原来的状态。
#[must_use]
pub fn set_enabled(data_dir: &Path, on: bool) -> bool {
    match sessionlog::set_enabled(data_dir, on) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("没能改上传诊断日志的开关：{e}");
            false
        }
    }
}

/// 日志传给谁：这次会话用的服务器。直接连地址的没有服务器，不传。
pub(crate) const fn server_of(target: &ViewTarget) -> Option<Server> {
    match target {
        ViewTarget::Device { server, .. } => Some(*server),
        ViewTarget::Addr { .. } => None,
    }
}

/// 会话结束后上传，立刻返回。服务器是这次会话自己的，之后界面上换了服务器也不影响它传给谁。
pub(crate) fn after_session(data_dir: &Path, server: Option<Server>, started: SystemTime) {
    if server.is_none() || !enabled(data_dir) {
        let why = if server.is_none() { "no_server" } else { "off" };
        save_last(data_dir, &last_line("NA", "skipped", None, why));
        return;
    }
    // 传到一半应用被系统杀掉就没有结局：先记下“开始了”，有了结局再改写
    save_last(data_dir, &last_line("NA", "unfinished", None, "NA"));
    let dir = data_dir.to_path_buf();
    sessionlog::upload_then(
        data_dir,
        server,
        build_info(),
        Role::Controller,
        started,
        |_| true,
        move |outcome, id| save_last(&dir, &outcome_line(outcome, id)),
    );
}

/// 上一次上传的结局存在数据目录的这个文件里。
const LAST_FILE: &str = "log-upload-last";

fn last_line(id: &str, result: &str, bytes: Option<usize>, why: &str) -> String {
    format!(
        "phone_last_upload v=1 id={id} result={result} bytes={} why={}",
        bytes.map_or_else(|| "NA".to_owned(), |b| b.to_string()),
        why.replace(['\r', '\n'], " ")
    )
}

fn outcome_line(outcome: &Outcome, id: &str) -> String {
    match outcome {
        Outcome::Uploaded(bytes, _) => last_line(id, "sent", Some(*bytes), "NA"),
        Outcome::Off => last_line(id, "skipped", None, "off"),
        Outcome::Nothing => last_line(id, "skipped", None, "nothing_to_send"),
        Outcome::SkippedUnsupported | Outcome::Unsupported => {
            last_line(id, "skipped", None, "old_server")
        }
        Outcome::Refused(why) => last_line(id, "refused", None, why),
        Outcome::Failed(why) => last_line(id, "failed", None, why),
    }
}

fn save_last(data_dir: &Path, line: &str) {
    if let Err(e) = std::fs::write(data_dir.join(LAST_FILE), line) {
        log::warn!("没能记下上传的结局：{e}");
    }
}

/// 把上一次上传的结局写进这次的日志：上一次的日志没到服务器时，从下一次的日志里能看出为什么。
pub(crate) fn log_last(data_dir: &Path) {
    let line = std::fs::read_to_string(data_dir.join(LAST_FILE))
        .unwrap_or_else(|_| last_line("NA", "none", None, "NA"));
    peerdesk_net::note!(info, target: "peerdesk::stats", "{}", line.lines().next().unwrap_or_default());
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn every_outcome_is_one_line_for_the_next_log() {
        for (outcome, want) in [
            (
                Outcome::Uploaded(9, "x".into()),
                "result=sent bytes=9 why=NA",
            ),
            (Outcome::Off, "result=skipped bytes=NA why=off"),
            (
                Outcome::Nothing,
                "result=skipped bytes=NA why=nothing_to_send",
            ),
            (
                Outcome::Unsupported,
                "result=skipped bytes=NA why=old_server",
            ),
            (
                Outcome::Refused("太频繁"),
                "result=refused bytes=NA why=太频繁",
            ),
            (
                Outcome::Failed("a\nb".into()),
                "result=failed bytes=NA why=a b",
            ),
        ] {
            assert_eq!(
                outcome_line(&outcome, "id1"),
                format!("phone_last_upload v=1 id=id1 {want}")
            );
        }
    }
    use peerdesk_core::sessionlog::PartKind;
    use peerdesk_net::recorder::apply_retention;
    use std::path::PathBuf;
    use std::time::{Duration, UNIX_EPOCH};

    fn temp(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("peerdesk-phoneup-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn gunzip(data: &[u8]) -> Vec<u8> {
        use std::io::Read;
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(data)
            .read_to_end(&mut out)
            .unwrap();
        out
    }

    /// 2026-12-07 08:30:00 UTC
    const T0: u64 = 1_796_632_200;

    #[test]
    fn a_phone_bundle_is_a_redacted_controller_log_with_its_record() {
        let dir = temp("bundle");
        for sub in ["logs", "records"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let line = |secs: u64, text: &str| {
            peerdesk_net::logfile::format_line(
                (T0 + secs) * 1000,
                log::Level::Info,
                "peerdesk_mobile",
                &format_args!("{text}"),
            ) + "\n"
        };
        let text = [
            line(0, "手机端会话开始：设备码 ***789，服务器 203.0.113.9:4433"),
            line(1, "候选 192.168.1.23:5000，SSID: HomeWifi"),
            line(60, "手机端会话结束：成功=false，原因=timeout"),
            line(600, "下一次会话的行"),
        ]
        .concat();
        std::fs::write(dir.join("logs").join("peerdesk.log"), text).unwrap();
        std::fs::write(
            dir.join("records")
                .join("20261207T083001Z-0a0b0c0d-controller.pdsr"),
            b"RECORD",
        )
        .unwrap();
        let window = sessionlog::Window {
            start: UNIX_EPOCH + Duration::from_secs(T0),
            end: UNIX_EPOCH + Duration::from_secs(T0 + 60),
        };
        let got = sessionlog::prepare(&dir, &build_info(), Role::Controller, &window)
            .unwrap()
            .upload;
        assert_eq!(got.role, Role::Controller);
        assert_eq!(got.id, "20261207T083000Z-controller");
        let kinds: Vec<_> = got.parts.iter().map(|p| p.kind).collect();
        assert_eq!(kinds, [PartKind::Log, PartKind::Record]);
        assert_eq!(gunzip(&got.parts[1].data), b"RECORD");
        let log = String::from_utf8(gunzip(&got.parts[0].data)).unwrap();
        assert!(log.starts_with(&format!(
            "[session_diag v=1] {} role=controller",
            build_info()
        )));
        assert!(log.contains("records=controller/0a0b0c0d"));
        assert!(log.contains("原因=timeout") && !log.contains("下一次会话"));
        for private in ["203.0.113.9", "192.168.1.23", "HomeWifi"] {
            assert!(!log.contains(private), "{private} 没有脱敏：{log}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 30 分钟的会话：每秒约 2.4 KB 的统计行，数字全是随机的（比真实日志难压）。一行都不能少。
    #[test]
    fn a_thirty_minute_session_fits_with_its_first_line() {
        const T0: u64 = 1_796_632_200; // 2026-12-07 08:30:00Z
        const SECONDS: u64 = 30 * 60;
        let dir = temp("long");
        let mut seed = 1u64;
        let mut log = String::new();
        for s in 0..SECONDS {
            let at = format!(
                "2026-12-07 08:{:02}:{:02}.000Z INFO  stats:",
                30 + s / 60,
                s % 60
            );
            let at = at.replace("08:60", "09:00");
            let at = if s / 60 >= 30 {
                at.replace(" 08:", " 09:")
            } else {
                at
            };
            for line in 0..8 {
                log.push_str(&format!("{at} 统计{line}"));
                for key in 0..25 {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    log.push_str(&format!(" k{key}={}", seed >> 46));
                }
                log.push('\n');
            }
        }
        assert!(log.len() > 4 * 1024 * 1024, "{}", log.len());
        assert!(u64::try_from(log.len()).unwrap() < crate::LOG_MAX_BYTES);
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        std::fs::write(dir.join("logs").join("peerdesk.log"), &log).unwrap();
        // 会话记录：实测每帧压缩后约 14 字节，60 帧 30 分钟约 1.5 MB
        let noise: Vec<u8> = (0..1_600_000u32)
            .map(|i| i.wrapping_mul(2_654_435_761).to_be_bytes()[0])
            .collect();
        std::fs::create_dir_all(dir.join("records")).unwrap();
        std::fs::write(
            dir.join("records")
                .join("20261207T083001Z-0a0b0c0d-controller.pdsr"),
            noise,
        )
        .unwrap();
        let window = sessionlog::Window {
            start: UNIX_EPOCH + Duration::from_secs(T0),
            end: UNIX_EPOCH + Duration::from_secs(T0 + SECONDS),
        };
        let got = sessionlog::prepare(&dir, &build_info(), Role::Controller, &window).unwrap();
        assert_eq!((got.skipped_records, got.upload.parts.len()), (0, 2));
        let sent = String::from_utf8(gunzip(&got.upload.parts[0].data)).unwrap();
        assert!(!sent.contains("omitted_lines"));
        assert_eq!(sent.lines().count(), log.lines().count() + 1);
        println!(
            "30 分钟：日志 {} 字节，上传 {} 字节",
            log.len(),
            got.upload.payload_len()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_switch_is_the_desktop_marker_and_failures_are_reported() {
        let dir = temp("switch");
        assert_eq!(enabled(&dir), sessionlog::DEFAULT_ON);
        assert!(set_enabled(&dir, false));
        assert!(!enabled(&dir) && dir.join("log-upload-off").exists());
        assert!(set_enabled(&dir, true) && enabled(&dir));
        // 数据目录的位置被一个文件占着：改不了，也不能当作开着
        let blocked = dir.join("file");
        std::fs::write(&blocked, b"x").unwrap();
        assert!(!set_enabled(&blocked, false));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn old_records_on_the_phone_are_dropped_by_count_and_by_size() {
        let dir = temp("retention");
        let name = |i: u64| format!("20261207T0830{i:02}Z-0a0b0c0d-controller.pdsr");
        for i in 0..30 {
            std::fs::write(dir.join(name(i)), b"x").unwrap();
        }
        let left = apply_retention(&dir, &crate::RECORD_RETENTION, None, 0);
        assert_eq!(left.remaining_files, 20);
        assert!(!dir.join(name(9)).exists() && dir.join(name(10)).exists());
        // 稀疏文件：只占长度，不占磁盘
        for i in 10..13 {
            let file = std::fs::File::create(dir.join(name(i))).unwrap();
            file.set_len(20 * 1024 * 1024).unwrap();
        }
        let left = apply_retention(&dir, &crate::RECORD_RETENTION, None, 0);
        assert!(left.remaining_bytes <= crate::RECORD_RETENTION.max_bytes);
        assert!(!dir.join(name(10)).exists() && dir.join(name(11)).exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
