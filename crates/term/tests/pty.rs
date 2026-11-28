#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
//! 真实的 shell 伪终端：回显、改大小、Ctrl+C、退出码、环境变量、杀进程树。
//!
//! Linux 和 macOS 用 `/bin/sh`，Windows 用 `cmd.exe`（走 ConPTY）：每个系统的命令不同，
//! 但检查的是同一件事。CI 的 `[win]`、`[mac]` 任务跑 `cargo test --workspace`，会跑到这些测试，
//! 所以 ConPTY 的读写分线程、macOS 的 UTF-8 环境是由 CI 自动验证的。
//! 命令末尾用 `\r`（回车键）：Unix 的终端把它转成换行，Windows 的控制台直接认。

use std::io::Read;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use peerdesk_term::pty::{default_shell_spec, Dims, Pty, PtyWriter};
use peerdesk_term::shell::{shell_spec, HostOs};

const DIMS: Dims = Dims {
    cols: 100,
    rows: 30,
    cell_w: 9,
    cell_h: 18,
};

/// 各系统的命令。每一条的“输出”都和输入的字面不同（靠算术展开），免得把终端的回显当成输出。
#[cfg(unix)]
mod cmd {
    pub const ARITH: (&str, &str) = ("echo hello-$((6*7))\r", "hello-42");
    pub const SIZE: &str = "stty size\r";
    pub const SIZE_100X30: &str = "30 100";
    pub const SIZE_132X40: &str = "40 132";
    pub const LONG_RUNNING: &str = "sleep 100\r";
    pub const AFTER_INTERRUPT: (&str, &str) = ("echo after-$((1+1))\r", "after-2");
    pub const EXIT_7: &str = "exit 7\r";
    pub const ENV: (&str, &str) = (
        "echo $TERM $COLORTERM $TERM_PROGRAM\r",
        "xterm-256color truecolor PeerDesk",
    );
}

#[cfg(windows)]
mod cmd {
    pub const ARITH: (&str, &str) = ("set /a X=6*7\r", "42");
    pub const SIZE: &str = "mode con\r";
    pub const SIZE_100X30: &str = "100";
    pub const SIZE_132X40: &str = "132";
    pub const LONG_RUNNING: &str = "ping -n 100 127.0.0.1\r";
    pub const AFTER_INTERRUPT: (&str, &str) = ("set /a Y=1000+337\r", "1337");
    pub const EXIT_7: &str = "exit 7\r";
    pub const ENV: (&str, &str) = (
        "echo %TERM% %COLORTERM% %TERM_PROGRAM%\r",
        "xterm-256color truecolor PeerDesk",
    );
}

fn test_shell_env() -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = std::env::vars().collect();
    // macOS 的图形程序启动的进程常常没有语言设置：去掉它们，验证被控端会自己补上 UTF-8。
    if HostOs::current() == HostOs::Macos {
        env.retain(|(k, _)| !matches!(k.as_str(), "LANG" | "LC_ALL" | "LC_CTYPE"));
    }
    env
}

fn sh() -> (Pty, PtyWriter, Receiver<Vec<u8>>) {
    let env = test_shell_env();
    #[cfg(unix)]
    let spec = {
        let mut spec = shell_spec("/bin/sh", &env, HostOs::current());
        spec.args.clear();
        spec.env.push(("PS1".into(), "$ ".into()));
        spec
    };
    #[cfg(windows)]
    let spec = shell_spec("cmd.exe", &env, HostOs::Windows);
    let (pty, reader, writer) = Pty::spawn(&spec, DIMS).unwrap();
    (pty, writer, reader_thread(reader))
}

fn reader_thread(mut reader: Box<dyn Read + Send>) -> Receiver<Vec<u8>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    rx
}

/// 一直读，直到输出里出现 `needle`；超时则失败。
fn wait_for(rx: &Receiver<Vec<u8>>, acc: &mut Vec<u8>, needle: &str, secs: u64) -> Duration {
    let start = Instant::now();
    loop {
        if String::from_utf8_lossy(acc).contains(needle) {
            return start.elapsed();
        }
        let left = Duration::from_secs(secs).saturating_sub(start.elapsed());
        match rx.recv_timeout(left.max(Duration::from_millis(1))) {
            Ok(chunk) => acc.extend(chunk),
            Err(_) => panic!(
                "等不到 {needle:?}，已收到 {:?}",
                String::from_utf8_lossy(acc)
            ),
        }
    }
}

fn wait_exit(pty: &mut Pty, secs: u64) -> i32 {
    let start = Instant::now();
    loop {
        if let Some(c) = pty.exit_code() {
            return c;
        }
        assert!(
            start.elapsed() < Duration::from_secs(secs),
            "shell 没有退出"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn echo_round_trip_environment_and_exit_code() {
    let (mut pty, mut w, rx) = sh();
    let mut out = Vec::new();
    w.write_all(cmd::ARITH.0.as_bytes()).unwrap();
    wait_for(&rx, &mut out, cmd::ARITH.1, 10);
    w.write_all(cmd::ENV.0.as_bytes()).unwrap();
    wait_for(&rx, &mut out, cmd::ENV.1, 10);
    #[cfg(unix)]
    {
        // UTF-8 输入输出（macOS 上这条依赖被控端补的 UTF-8 语言设置）。
        w.write_all("echo 中文\r".as_bytes()).unwrap();
        wait_for(&rx, &mut out, "中文", 10);
    }
    w.write_all(cmd::EXIT_7.as_bytes()).unwrap();
    assert_eq!(wait_exit(&mut pty, 10), 7);
    assert!(pty.pid().is_some());
    assert!(format!("{pty:?}").contains("Pty"));
}

#[test]
fn resize_reaches_the_shell() {
    let (mut pty, mut w, rx) = sh();
    let mut out = Vec::new();
    w.write_all(cmd::SIZE.as_bytes()).unwrap();
    wait_for(&rx, &mut out, cmd::SIZE_100X30, 10);
    pty.resize(Dims {
        cols: 132,
        rows: 40,
        cell_w: 0,
        cell_h: 0,
    })
    .unwrap();
    out.clear();
    w.write_all(cmd::SIZE.as_bytes()).unwrap();
    wait_for(&rx, &mut out, cmd::SIZE_132X40, 10);
    pty.kill_tree();
}

#[test]
fn ctrl_c_interrupts_a_running_command_within_a_second() {
    let (mut pty, mut w, rx) = sh();
    let mut out = Vec::new();
    w.write_all(cmd::LONG_RUNNING.as_bytes()).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let start = Instant::now();
    w.write_all(b"\x03").unwrap();
    w.write_all(cmd::AFTER_INTERRUPT.0.as_bytes()).unwrap();
    wait_for(&rx, &mut out, cmd::AFTER_INTERRUPT.1, 10);
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    pty.kill_tree();
}

/// 后台进程的存活检查：Linux 看 /proc（僵尸也算结束），其他 Unix 用 `kill -0`。
#[cfg(unix)]
fn is_alive(pid: u32) -> bool {
    if cfg!(target_os = "linux") {
        let state = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        !(state.is_empty() || state.contains(") Z "))
    } else {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()
            .is_ok_and(|o| o.status.success())
    }
}

#[cfg(unix)]
#[test]
fn kill_tree_removes_child_processes() {
    let (mut pty, mut w, rx) = sh();
    let mut out = Vec::new();
    w.write_all(b"sleep 300 & echo child-$!-end\r").unwrap();
    // 终端会把输入的命令原样回显（里面是字面的 `$!`），所以等展开后的数字出现。
    let pid: u32 = loop {
        wait_for(&rx, &mut out, "-end", 10);
        let text = String::from_utf8_lossy(&out).into_owned();
        let found = text.split("child-").skip(1).find_map(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        });
        if let Some(pid) = found {
            break pid;
        }
        out.extend(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    };
    assert!(is_alive(pid));
    pty.kill_tree();
    let start = Instant::now();
    while is_alive(pid) {
        assert!(start.elapsed() < Duration::from_secs(3), "后台进程还活着");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 一个被信号杀死的 shell：退出码是 128 加信号号。
#[cfg(unix)]
#[test]
fn a_shell_killed_by_a_signal_reports_128_plus_the_signal() {
    let (mut pty, mut w, _rx) = sh();
    w.write_all(b"kill -9 $$\r").unwrap();
    assert_eq!(wait_exit(&mut pty, 10), 137);
}

/// 系统默认的登录 shell（Windows 上是 pwsh、powershell 或 cmd）能起来、有输出、能退出。
#[test]
fn default_spec_starts_a_shell_that_prints_and_exits() {
    let spec = default_shell_spec();
    assert!(!spec.program.is_empty());
    let (mut pty, reader, mut w) = Pty::spawn(&spec, DIMS).unwrap();
    let rx = reader_thread(reader);
    // 登录 shell 起来会打印提示符或欢迎信息。
    let first = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("shell 没有任何输出");
    assert!(!first.is_empty());
    w.write_all(b"exit 0\r").unwrap();
    assert_eq!(wait_exit(&mut pty, 30), 0);
}
