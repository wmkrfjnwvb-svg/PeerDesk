//! 崩溃报告：原始 panic 仅供本机排查。守护进程与下次启动时只发构建信息、源码行列号或退出状态。

use std::path::Path;

use peerdesk_core::crash::Report;
use peerdesk_net::rendezvous::Server;

/// 只保留最近一次原始错误，和会话上传会读取的滚动日志分开。
const LOCAL: &str = "last-crash.txt";
/// 第一行是失败次数，后面是行列号。旧版标记可能含任意文字。
pub const MARKER: &str = "crash-pending.txt";
/// 传失败这么多次就放弃（删掉标记），不一直重试。
pub const MAX_ATTEMPTS: u32 = 3;

/// 程序版本、提交号、系统。
#[must_use]
pub fn build_info() -> String {
    format!(
        "PeerDesk {} ({}) {} {}",
        env!("CARGO_PKG_VERSION"),
        env!("PEERDESK_COMMIT"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// 发布版遇到 panic 直接退出。原来的处理（打印到标准错误）照常执行。
pub fn install_panic_hook(logs: std::path::PathBuf) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("程序崩溃，详情见本机日志目录里的 {LOCAL}");
        let _ = std::fs::create_dir_all(&logs);
        let _ = std::fs::write(logs.join(LOCAL), info.to_string());
        let site = info.location().map_or_else(String::new, |p| {
            format!("site-v1:{}:{}", p.line(), p.column())
        });
        record(&logs, &site);
        default_hook(info);
    }));
}

/// 崩溃时调用：留下标记。写不成也不要紧（只是这次不上报）。
pub fn record(logs: &Path, why: &str) {
    let _ = std::fs::create_dir_all(logs);
    let _ = std::fs::write(logs.join(MARKER), format!("0\n{why}"));
}

/// 原生异常、被系统终止都可能没有 Rust panic。没有证据时只标为异常退出。
/// 子进程留下的现场优先，不用退出码覆盖位置。
pub(crate) fn record_exit(logs: &Path, code: Option<i32>) {
    if matches!(code, Some(0)) || code == Some(i32::from(crate::EXIT_NO_RETRY)) {
        return;
    }
    let marker = std::fs::read_to_string(logs.join(MARKER)).unwrap_or_default();
    if marker.strip_prefix("0\n").and_then(site_numbers).is_some() {
        return;
    }
    record(
        logs,
        &code.map_or_else(|| "signal-v1".to_owned(), |n| format!("exit-v1:{n}")),
    );
}

/// 只解析固定格式的数字，避免把路径、口令、旧标记或日志片段带进报告。
fn site_numbers(text: &str) -> Option<(u32, u32)> {
    let (line, column) = text.strip_prefix("site-v1:")?.split_once(':')?;
    Some((line.parse().ok()?, column.parse().ok()?))
}

/// 从标记组装报告。旧版标记只提供重试次数。
#[must_use]
pub fn pending(logs: &Path) -> Option<(u32, Report)> {
    let marker = std::fs::read_to_string(logs.join(MARKER)).ok()?;
    let (attempts, why) = marker.split_once('\n').unwrap_or(("0", marker.as_str()));
    let attempts = attempts.trim().parse().unwrap_or(0);
    let mut summary = format!("[CRASH] {}", build_info());
    if let Some((line, column)) = site_numbers(why) {
        summary.push_str(&format!("\nline={line} column={column}"));
    } else if let Some(exit) = why
        .strip_prefix("exit-v1:")
        .and_then(|s| s.parse::<i32>().ok())
    {
        summary.push_str(&format!(
            "\nkind=abnormal_exit code={exit} hex={exit:#010x}"
        ));
    } else if why == "signal-v1" {
        summary.push_str("\nkind=abnormal_exit signal=unknown");
    }
    Some((attempts, Report::new(&summary, &[])))
}

/// 上报结束：成功或者失败太多次就删掉标记，否则记下失败次数下次再试。
pub fn finish(logs: &Path, attempts: u32, ok: bool) {
    let path = logs.join(MARKER);
    if ok || attempts.saturating_add(1) >= MAX_ATTEMPTS {
        let _ = std::fs::remove_file(path);
    } else if let Ok(text) = std::fs::read_to_string(&path) {
        let why = text.split_once('\n').map_or("", |(_, w)| w);
        let _ = std::fs::write(path, format!("{}\n{why}", attempts.saturating_add(1)));
    }
}

fn for_upload(data_dir: &Path, server: Option<Server>) -> Option<(Server, u32, Report)> {
    let logs = data_dir.join("logs");
    if !cfg!(feature = "crash-upload") {
        let _ = std::fs::remove_file(logs.join(MARKER));
        return None;
    }
    let server = server?;
    let (attempts, report) = pending(&logs)?;
    Some((server, attempts, report))
}

/// 只向已确定的服务器发送摘要，设置错误时保留标记。
pub fn upload_in_background(data_dir: &Path, server: Option<Server>) {
    let logs = data_dir.join("logs");
    let marker = logs.join(MARKER);
    if !marker.is_file() {
        return;
    }
    // 守护和新 GUI 可能同时发现同一条标记。只让一个进程发送，崩溃后系统会释放锁。
    let Ok(lock) = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(logs.join("crash-upload.lock"))
    else {
        return;
    };
    if lock.try_lock().is_err() {
        return;
    }
    let Ok(snapshot) = std::fs::read(&marker) else {
        return;
    };
    let Some((server, attempts, report)) = for_upload(data_dir, server) else {
        return;
    };
    let data_dir = data_dir.to_path_buf();
    let _ = std::thread::Builder::new()
        .name("peerdesk-crash-upload".into())
        .spawn(move || {
            let _lock = lock;
            let result = crate::remote::upload_crash(&data_dir, &server, &report);
            match &result {
                Ok(()) => log::info!("上次崩溃的摘要已上传"),
                Err(e) => log::warn!(
                    "崩溃摘要没传成（第 {} 次）：{e}",
                    attempts.saturating_add(1)
                ),
            }
            if std::fs::read(&marker).ok().as_ref() == Some(&snapshot) {
                finish(&logs, attempts, result.is_ok());
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_lifecycle() {
        let dir = std::env::temp_dir().join(format!("peerdesk-crashrep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(pending(&dir).is_none());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::logfile::OLD_FILE), "old\n").unwrap();
        std::fs::write(dir.join(crate::logfile::FILE), "new\n").unwrap();
        record(&dir, "panicked at src/x.rs:1");
        let (attempts, report) = pending(&dir).unwrap();
        assert_eq!(attempts, 0);
        assert_eq!(report.summary, format!("[CRASH] {}", build_info()));
        assert!(report.log.is_empty());
        // 失败：记次数，原因保留
        finish(&dir, 0, false);
        let (attempts, report) = pending(&dir).unwrap();
        assert_eq!(attempts, 1);
        assert_eq!(report.summary, format!("[CRASH] {}", build_info()));
        // 失败太多次：放弃
        finish(&dir, MAX_ATTEMPTS - 1, false);
        assert!(pending(&dir).is_none());
        // 成功：删掉
        record(&dir, "again");
        finish(&dir, 0, true);
        assert!(pending(&dir).is_none());
        // 标记被删以后再记失败：什么都不做
        finish(&dir, 0, false);
        assert!(pending(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crash_is_independent_but_never_falls_back_to_a_different_server() {
        let dir =
            std::env::temp_dir().join(format!("peerdesk-crash-choice-{}", std::process::id()));
        let logs = dir.join("logs");
        crate::sessionlog::set_enabled(&dir, false).unwrap();
        record_exit(&logs, Some(0));
        record_exit(&logs, Some(i32::from(crate::EXIT_NO_RETRY)));
        assert!(pending(&logs).is_none());
        record_exit(&logs, Some(-1073741819));
        assert!(pending(&logs).unwrap().1.summary.contains("hex=0xc0000005"));
        record_exit(&logs, None);
        assert!(pending(&logs).unwrap().1.summary.contains("signal=unknown"));
        record(&logs, "site-v1:23:5");
        record_exit(&logs, Some(1));
        crate::sessionlog::set_enabled(&dir, false).unwrap();
        assert!(for_upload(&dir, None).is_none());
        assert!(pending(&logs)
            .unwrap()
            .1
            .summary
            .contains("line=23 column=5"));
        let server = Some(peerdesk_net::rendezvous::OFFICIAL_SERVER);
        assert_eq!(
            for_upload(&dir, server).is_some(),
            cfg!(feature = "crash-upload")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_marker_and_logs_cannot_add_free_text_to_report() {
        let dir = std::env::temp_dir().join(format!("peerdesk-minimal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let secret = "token=test-only password=example /home/example/private";
        std::fs::write(dir.join(crate::logfile::FILE), secret).unwrap();
        std::fs::write(dir.join(MARKER), format!("1\n{secret}")).unwrap();
        let (attempts, report) = pending(&dir).unwrap();
        assert_eq!(attempts, 1);
        assert_eq!(report.summary, format!("[CRASH] {}", build_info()));
        assert!(report.log.is_empty());
        assert_eq!(
            std::fs::read_to_string(dir.join(crate::logfile::FILE)).unwrap(),
            secret
        );
        record(&dir, &format!("site-v1:23:5\n{secret}"));
        assert_eq!(
            pending(&dir).unwrap().1.summary,
            format!("[CRASH] {}", build_info())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(feature = "crash-upload")]
    fn uploads_to_a_real_server_in_the_background() {
        use std::sync::Arc;
        let dir = std::env::temp_dir().join(format!("peerdesk-crashup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (server, _signal) = rt.block_on(async {
            let id = peerdesk_net::Identity::generate().unwrap();
            let policy = peerdesk_core::crypto::Policy::recommended();
            let node = Arc::new(
                peerdesk_net::Node::bind(([127, 0, 0, 1], 0).into(), &id, &policy).unwrap(),
            );
            let server = Server {
                addr: node.local_addr().unwrap().into(),
                pin: Some(id.fingerprint()),
            };
            let signal = peerdesk_net::service::SignalService::start_with_codes(
                node,
                None,
                Some(dir.join("server").join("device-codes.txt")),
            );
            (server, signal)
        });
        let client = dir.join("client");
        let logs = client.join("logs");
        crate::sessionlog::set_enabled(&client, false).unwrap();
        record(&logs, "site-v1:23:5");
        std::fs::write(logs.join(LOCAL), "local panic details").unwrap();
        std::fs::write(logs.join(crate::logfile::FILE), "private session log").unwrap();
        upload_in_background(&client, Some(server));

        // 后台线程传完会删掉标记，服务器那边多了一份报告
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while pending(&client.join("logs")).is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(pending(&client.join("logs")).is_none());
        // 核对接收端真正保存的字节，确保本机 panic、日志和来源地址都没有写入。
        let mut saved = std::fs::read_dir(dir.join("server").join("crashes")).unwrap();
        let file = saved.next().unwrap().unwrap().path();
        assert!(saved.next().is_none());
        assert_eq!(
            std::fs::read_to_string(file).unwrap(),
            format!("[CRASH] {}\nline=23 column=5\n\n", build_info())
        );
        // 马上又崩：服务器限频拒绝，标记留着、记一次失败，下次再试
        record(&client.join("logs"), "panicked again");
        upload_in_background(&client, Some(server));
        while pending(&client.join("logs")).is_some_and(|(n, _)| n == 0)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(pending(&client.join("logs")).map(|(n, _)| n), Some(1));
        drop(rt);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn panic_hook_leaves_a_marker() {
        let dir = std::env::temp_dir().join(format!("peerdesk-hook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        install_panic_hook(dir.clone());
        let caught = std::panic::catch_unwind(|| std::panic::panic_any("测试用的崩溃"));
        // 换回默认处理，免得影响别的测试
        let _ = std::panic::take_hook();
        assert!(caught.is_err());
        let (_, report) = pending(&dir).unwrap();
        assert!(report.summary.contains("line="));
        assert!(!report.summary.contains("测试用的崩溃"));
        assert!(std::fs::read_to_string(dir.join(LOCAL))
            .unwrap()
            .contains("测试用的崩溃"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_info_has_commit() {
        assert!(build_info().contains(env!("PEERDESK_COMMIT")));
        // 没有待上报的崩溃时直接返回
        upload_in_background(&std::env::temp_dir().join("peerdesk-no-such-dir"), None);
    }
}
