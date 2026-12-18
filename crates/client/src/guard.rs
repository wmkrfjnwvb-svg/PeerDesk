//! 进程守护：`peerdesk guard` 运行图形界面，被杀或崩溃就重启，用户主动退出就不重启。
//!
//! Windows 和未由专用用户服务管理的 Linux 图形进程使用这里的守护。
//! macOS 登录项和 Linux 用户服务分别由 launchd 和 systemd 负责，见 `crate::autostart`。
//! 同一个二进制的子命令，不新增第三个二进制。
//!
//! 规则：
//! - 子进程退出码 0：用户从托盘退出（或第二次启动发现已有实例），守护也退出 0，不重启；
//! - 退出码 [`EXIT_NO_RETRY`]：重试也没用（缺系统库等），守护停下并保留这个退出码，原因在日志里；
//! - 其他（崩溃、被信号杀、被任务管理器结束）：等一会儿再启动，连续快速失败时等待加倍，最长 1 分钟，
//!   不放弃（放弃就是静默降级：用户以为一直有守护，其实早就没了）；跑满 1 分钟算恢复正常，等待从头算。
//!
//! 局限：守护进程本身被杀就没人拉起了，要等下次登录。它只做等待和重启，几乎不会出错。

use std::io::Write;
use std::time::{Duration, Instant};

use crate::{EXIT_FAILED, EXIT_NO_RETRY, EXIT_OK};

/// 子进程跑满这么久才算“正常运行过”，之后的失败从最短的等待重新算。
pub const HEALTHY: Duration = Duration::from_secs(60);
/// 最长等待。
pub const MAX_WAIT: Duration = Duration::from_secs(60);
/// 告诉被守护的进程“你在守护下运行”的环境变量（日志里区分用）。
pub const GUARDED_ENV: &str = "PEERDESK_GUARDED";

// 普通桌面应用也可能从终端或桌面会话继承 INVOCATION_ID。只有 PeerDesk 自己的
// systemd 单元才保证异常退出后重启。旧的单元没有显式标记，按进程所属组识别。
fn service_group(groups: &str) -> bool {
    groups
        .lines()
        .any(|line| line.split('/').any(|part| part == crate::autostart::UNIT))
}

/// 当前进程是否已经由 PeerDesk 用户服务管理。
#[must_use]
pub fn in_user_service() -> bool {
    cfg!(target_os = "linux")
        && std::fs::read_to_string("/proc/self/cgroup").is_ok_and(|groups| service_group(&groups))
}

/// 无参启动只接管未被系统或其他守护进程管理的桌面。
#[must_use]
pub fn should_guard_gui(
    has_guard_marker: bool,
    launchd_login: bool,
    systemd_invocation: bool,
    supported: bool,
) -> bool {
    !has_guard_marker && !launchd_login && !systemd_invocation && supported
}

/// 守护的决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// 不再重启，守护以这个退出码结束。
    Stop(u8),
    /// 等这么久再重启。
    Restart(Duration),
}

/// 重启策略（连续快速失败的次数）。
#[derive(Debug, Default)]
pub struct Backoff {
    quick_failures: u32,
}

impl Backoff {
    /// 子进程退出了。`code` 为 `None` 表示没有退出码（被信号杀掉）；`ran` 是它跑了多久。
    pub fn on_exit(&mut self, code: Option<i32>, ran: Duration) -> Decision {
        match code {
            Some(0) => return Decision::Stop(EXIT_OK),
            Some(c) if c == i32::from(EXIT_NO_RETRY) => return Decision::Stop(EXIT_NO_RETRY),
            Some(_) | None => {}
        }
        if ran >= HEALTHY {
            self.quick_failures = 0;
        }
        let shift = self.quick_failures.min(6);
        self.quick_failures = self.quick_failures.saturating_add(1);
        Decision::Restart(Duration::from_secs(1_u64 << shift).min(MAX_WAIT))
    }
}

/// 一次运行的结果：退出码（没有则是被信号杀的）和运行时长。
pub type Run = (Option<i32>, Duration);

/// 守护循环。`launch` 启动子进程并等它结束（启动失败返回原因），`sleep` 等待。返回守护自己的退出码。
pub fn supervise(
    launch: &mut dyn FnMut() -> Result<Run, String>,
    sleep: &mut dyn FnMut(Duration),
) -> u8 {
    let mut backoff = Backoff::default();
    loop {
        let (code, ran) = launch().unwrap_or_else(|why| {
            log::error!("守护：启动 PeerDesk 失败：{why}");
            (None, Duration::ZERO)
        });
        match backoff.on_exit(code, ran) {
            Decision::Stop(exit) => {
                log::info!("守护：PeerDesk 退出码 {exit}，不再重启");
                return exit;
            }
            Decision::Restart(wait) => {
                let (ran, wait_s) = (ran.as_secs(), wait.as_secs());
                log::warn!("守护：PeerDesk 异常结束（退出码 {code:?}，运行了 {ran} 秒），{wait_s} 秒后重启");
                sleep(wait);
            }
        }
    }
}

/// `peerdesk guard`。
pub fn cmd_guard(out: &mut dyn Write) -> u8 {
    guard_self(std::env::current_exe(), out, &mut std::thread::sleep)
}

/// 双击启动时沿用显式守护入口，不打开控制台。
pub fn cmd_gui_guard() -> u8 {
    cmd_guard(&mut std::io::sink())
}

fn guard_self(
    exe: std::io::Result<std::path::PathBuf>,
    out: &mut dyn Write,
    sleep: &mut dyn FnMut(Duration),
) -> u8 {
    match exe {
        Ok(exe) => supervise_child(&exe, &[], sleep, &mut |code| {
            let dir = crate::data_dir();
            crate::crashreport::record_exit(&dir.join("logs"), code);
            let server = crate::gui::settings::ServerSettings::try_load(&dir)
                .ok()
                .and_then(|s| s.server(&crate::gui::i18n::ZH).ok());
            crate::crashreport::upload_in_background(&dir, server);
        }),
        Err(e) => {
            let _ = writeln!(out, "错误：找不到自己的路径：{e}");
            EXIT_FAILED
        }
    }
}

/// 守护 `exe args`：真的启动子进程并等它结束。
fn supervise_child(
    exe: &std::path::Path,
    args: &[&str],
    sleep: &mut dyn FnMut(Duration),
    abnormal: &mut dyn FnMut(Option<i32>),
) -> u8 {
    supervise(
        &mut || {
            let start = Instant::now();
            let status = crate::process::quiet(
                std::process::Command::new(exe)
                    .args(args)
                    .env(GUARDED_ENV, "1"),
            )
            .status()
            .map_err(|e| format!("{}：{e}", exe.display()))?;
            if !status.success() && status.code() != Some(i32::from(EXIT_NO_RETRY)) {
                abnormal(status.code());
            }
            Ok((status.code(), start.elapsed()))
        },
        sleep,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: Duration = Duration::from_secs(2);

    #[test]
    fn clean_exit_and_no_retry_stop_the_guard() {
        let mut b = Backoff::default();
        assert_eq!(b.on_exit(Some(0), SHORT), Decision::Stop(0));
        assert_eq!(
            b.on_exit(Some(i32::from(EXIT_NO_RETRY)), SHORT),
            Decision::Stop(EXIT_NO_RETRY)
        );
    }

    #[test]
    fn gui_guard_selection_respects_platform_supervisors_and_guard_marker() {
        assert!(service_group("0::/user.slice/app.slice/peerdesk.service\n"));
        assert!(!service_group("0::/user.slice/app.slice/terminal.service"));
        assert!(!service_group("0::/user.slice/app-launch-peerdesk.scope"));
        assert!(should_guard_gui(false, false, false, true));
        assert!(!should_guard_gui(true, false, false, true));
        assert!(!should_guard_gui(false, true, false, true));
        assert!(!should_guard_gui(false, false, true, true));
        assert!(!should_guard_gui(false, false, false, false));
    }

    #[test]
    fn crashes_restart_with_growing_wait_capped_at_a_minute() {
        let mut b = Backoff::default();
        let waits: Vec<u64> = (0..9)
            .map(
                |i| match b.on_exit(if i % 2 == 0 { Some(1) } else { None }, SHORT) {
                    Decision::Restart(d) => d.as_secs(),
                    Decision::Stop(_) => 0,
                },
            )
            .collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
    }

    #[test]
    fn a_healthy_run_resets_the_wait() {
        let mut b = Backoff::default();
        for _ in 0..4 {
            let _ = b.on_exit(Some(1), SHORT);
        }
        assert_eq!(
            b.on_exit(Some(1), HEALTHY),
            Decision::Restart(Duration::from_secs(1))
        );
        assert_eq!(
            b.on_exit(Some(1), SHORT),
            Decision::Restart(Duration::from_secs(2))
        );
    }

    #[test]
    fn supervise_restarts_until_a_clean_exit() {
        let mut results = vec![
            Ok((Some(0), Duration::from_secs(300))),
            Err("找不到程序".to_owned()),
            Ok((None, SHORT)),
            Ok((Some(1), SHORT)),
        ];
        let mut slept = Vec::new();
        let code = supervise(
            &mut || results.pop().unwrap_or(Ok((Some(0), SHORT))),
            &mut |d| slept.push(d.as_secs()),
        );
        assert_eq!(code, 0);
        assert_eq!(
            slept,
            [1, 2, 4],
            "三次异常，退让加倍，之后用户退出就不再重启"
        );
    }

    #[test]
    fn supervise_keeps_the_no_retry_code() {
        let code = supervise(
            &mut || Ok((Some(i32::from(EXIT_NO_RETRY)), SHORT)),
            &mut |_| (),
        );
        assert_eq!(code, EXIT_NO_RETRY);
    }

    #[cfg(unix)]
    #[test]
    fn real_child_is_restarted_after_a_crash_but_not_after_a_clean_exit() {
        let sh = std::path::Path::new("/bin/sh");
        let flag = std::env::temp_dir().join(format!("peerdesk-guard-{}", std::process::id()));
        let _ = std::fs::remove_file(&flag);
        // 第一次：创建标记文件后以 3 退出（崩溃）；第二次：看到标记文件，以 0 退出（用户退出）
        let script = format!(
            "if [ -f '{0}' ]; then exit 0; else touch '{0}'; exit 3; fi",
            flag.display()
        );
        let mut slept = Vec::new();
        let mut exits = Vec::new();
        let code = supervise_child(sh, &["-c", &script], &mut |d| slept.push(d), &mut |code| {
            exits.push(code)
        });
        assert_eq!(exits, [Some(3)]);
        assert_eq!(code, 0);
        assert_eq!(slept, [Duration::from_secs(1)], "崩溃后重启了一次");
        let _ = std::fs::remove_file(&flag);
        // 被信号杀掉也算崩溃
        let mut n = 0;
        let code = supervise_child(
            sh,
            &[
                "-c",
                &format!(
                    "[ -f '{0}' ] && exit 0; touch '{0}'; kill -9 $$",
                    flag.display()
                ),
            ],
            &mut |_| n += 1,
            &mut |code| exits.push(code),
        );
        assert_eq!(exits, [Some(3), None]);
        assert_eq!((code, n), (0, 1));
        let _ = std::fs::remove_file(&flag);
        assert_eq!(
            supervise_child(sh, &["-c", "exit 78"], &mut |_| {}, &mut |_| panic!(
                "不应报告配置错误"
            )),
            EXIT_NO_RETRY
        );
    }

    #[cfg(unix)]
    #[test]
    fn guard_self_runs_the_program_and_reports_a_missing_path() {
        let mut out = Vec::new();
        // macOS 没有 /bin/true（在 /usr/bin/true），Linux 两处都有。找不到的程序守护会一直重试，
        // 测试里的“睡一会儿”是空的，所以用了不存在的路径就会死循环（2026-11-28 macOS CI 卡到 75 分钟超时）
        let true_exe = ["/usr/bin/true", "/bin/true"]
            .iter()
            .map(std::path::PathBuf::from)
            .find(|p| p.exists())
            .expect("找不到 true 程序");
        assert_eq!(guard_self(Ok(true_exe), &mut out, &mut |_| ()), 0);
        let broken = Err(std::io::Error::other("没有路径"));
        assert_eq!(guard_self(broken, &mut out, &mut |_| ()), EXIT_FAILED);
        assert!(String::from_utf8(out).unwrap().contains("没有路径"));
    }

    #[test]
    fn missing_program_is_retried_not_dropped() {
        let mut n = 0;
        let code = {
            let mut results = vec![Ok((Some(0), SHORT)), Err("x".to_owned())];
            supervise(
                &mut || results.pop().unwrap_or(Ok((Some(0), SHORT))),
                &mut |_| n += 1,
            )
        };
        assert_eq!((code, n), (0, 1));
        // 真的找不到程序：启动失败走和崩溃一样的重试路径（测试里最多重试两次就让它成功）
        let mut tries = 0;
        let mut sleeps = 0;
        let code = supervise(
            &mut || {
                tries += 1;
                if tries < 3 {
                    std::process::Command::new("/nonexistent/peerdesk-guard-test")
                        .status()
                        .map(|s| (s.code(), Duration::ZERO))
                        .map_err(|e| e.to_string())
                } else {
                    Ok((Some(0), SHORT))
                }
            },
            &mut |_| sleeps += 1,
        );
        assert_eq!((code, tries, sleeps), (0, 3, 2));
    }
}
