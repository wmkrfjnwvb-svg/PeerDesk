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

use peerdesk_term::emu::Emu;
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

/// 一个正在跑的 shell，加上主机那样的“回答查询”：输出先过仿真器，仿真器的回复写回 PTY。
///
/// Windows 的 ConPTY 带着 `PSUEDOCONSOLE_INHERIT_CURSOR`（portable-pty `win/psuedocon.rs` 第 87 行）创建，
/// 启动时先发 `ESC[6n` 问光标位置，**等到回答才继续输出**。真实的被控端里这个回答由主机侧的仿真器给
/// （`Emu::take_replies`），测试里同样走这一条路，所以只有一个回答的来源。
struct Shell {
    pty: Pty,
    w: PtyWriter,
    rx: Receiver<Vec<u8>>,
    emu: Emu,
    acc: Vec<u8>,
}

fn sh() -> Shell {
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
    start(&spec)
}

fn start(spec: &peerdesk_term::shell::ShellSpec) -> Shell {
    let (pty, reader, w) = Pty::spawn(spec, DIMS).unwrap();
    Shell {
        pty,
        w,
        rx: reader_thread(reader),
        emu: Emu::new(DIMS.cols, DIMS.rows, 1000),
        acc: Vec::new(),
    }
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

impl Shell {
    fn send(&mut self, text: &str) {
        self.w.write_all(text.as_bytes()).unwrap();
    }

    /// 收一块输出：记下来，喂仿真器，把仿真器的回复写回 PTY。
    fn take(&mut self, chunk: &[u8]) {
        self.acc.extend_from_slice(chunk);
        self.emu.feed(chunk);
        let replies = self.emu.take_replies();
        if !replies.is_empty() {
            self.w.write_all(&replies).unwrap();
        }
    }

    /// 一直读（并回答查询），直到输出里出现 `needle`；超时则失败。
    fn wait_for(&mut self, needle: &str, secs: u64) -> Duration {
        let start = Instant::now();
        loop {
            if String::from_utf8_lossy(&self.acc).contains(needle) {
                return start.elapsed();
            }
            let left = Duration::from_secs(secs).saturating_sub(start.elapsed());
            match self.rx.recv_timeout(left.max(Duration::from_millis(1))) {
                Ok(chunk) => self.take(&chunk),
                Err(_) => panic!(
                    "等不到 {needle:?}，已收到 {:?}",
                    String::from_utf8_lossy(&self.acc)
                ),
            }
        }
    }

    /// 读（并回答查询）一段时间，让 shell 先起来。
    fn settle(&mut self, ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            if let Ok(chunk) = self.rx.recv_timeout(left) {
                self.take(&chunk);
            }
        }
    }

    fn wait_exit(&mut self, secs: u64) -> i32 {
        let start = Instant::now();
        loop {
            if let Some(c) = self.pty.exit_code() {
                return c;
            }
            assert!(
                start.elapsed() < Duration::from_secs(secs),
                "shell 没有退出"
            );
            if let Ok(chunk) = self.rx.recv_timeout(Duration::from_millis(20)) {
                self.take(&chunk);
            }
        }
    }
}

#[test]
fn echo_round_trip_environment_and_exit_code() {
    let mut sh = sh();
    sh.send(cmd::ARITH.0);
    sh.wait_for(cmd::ARITH.1, 30);
    sh.send(cmd::ENV.0);
    sh.wait_for(cmd::ENV.1, 30);
    #[cfg(unix)]
    {
        // UTF-8 输入输出（macOS 上这条依赖被控端补的 UTF-8 语言设置）。
        sh.send("echo 中文\r");
        sh.wait_for("中文", 30);
    }
    sh.send(cmd::EXIT_7);
    assert_eq!(sh.wait_exit(30), 7);
    assert!(sh.pty.pid().is_some());
    assert!(format!("{:?}", sh.pty).contains("Pty"));
}

#[test]
fn resize_reaches_the_shell() {
    let mut sh = sh();
    sh.send(cmd::SIZE);
    sh.wait_for(cmd::SIZE_100X30, 30);
    sh.pty
        .resize(Dims {
            cols: 132,
            rows: 40,
            cell_w: 0,
            cell_h: 0,
        })
        .unwrap();
    sh.acc.clear();
    sh.send(cmd::SIZE);
    sh.wait_for(cmd::SIZE_132X40, 30);
    sh.pty.kill_tree();
}

#[test]
fn ctrl_c_interrupts_a_running_command_within_a_second() {
    let mut sh = sh();
    sh.settle(1500);
    sh.send(cmd::LONG_RUNNING);
    sh.settle(500);
    let start = Instant::now();
    sh.send("\x03");
    sh.send(cmd::AFTER_INTERRUPT.0);
    sh.wait_for(cmd::AFTER_INTERRUPT.1, 30);
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    sh.pty.kill_tree();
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
    let mut sh = sh();
    // 不用 `$!`：macOS 的 sh（bash）交互时把 `!-end` 当成历史展开，报 “event not found”（macOS CI）。
    // 让后台的子 shell 自己报进程号（`$$`），再 exec 成 sleep，进程号不变。
    sh.send("sh -c 'echo child-$$-end; exec sleep 300' &\r");
    // 终端会把输入的命令原样回显（里面是字面的 `$$`），所以等展开后的数字出现。
    let pid: u32 = loop {
        sh.wait_for("-end", 10);
        let text = String::from_utf8_lossy(&sh.acc).into_owned();
        let found = text.split("child-").skip(1).find_map(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        });
        if let Some(pid) = found {
            break pid;
        }
        // 终端先回显了输入，真正的输出要等 shell 起来、跑完命令才有：和别的测试一样给 30 秒
        // （慢的 CI 机器上 shell 起得慢），超时要说明在等什么。
        let chunk = sh
            .rx
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| {
                panic!(
                    "等不到后台进程的进程号，已收到 {:?}",
                    String::from_utf8_lossy(&sh.acc)
                )
            });
        sh.take(&chunk);
    };
    assert!(is_alive(pid));
    sh.pty.kill_tree();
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
    let mut sh = sh();
    sh.send("kill -9 $$\r");
    assert_eq!(sh.wait_exit(10), 137);
}

/// 进程退出以后，输出管道不一定 EOF（Windows 的 ConPTY 就是）：`release` 之后读线程必须结束。
#[test]
fn releasing_the_pty_after_exit_ends_the_reader() {
    let mut sh = sh();
    sh.send(cmd::EXIT_7);
    assert_eq!(sh.wait_exit(30), 7);
    sh.settle(300);
    sh.pty.release();
    // 读线程结束 = 通道断开；之前剩下的输出先收掉。
    let start = Instant::now();
    loop {
        match sh.rx.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => sh.take(&chunk),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "释放后读线程没有结束"
        );
    }
    // 重复释放、释放后改大小都不出错。
    sh.pty.release();
    sh.pty.resize(DIMS).unwrap();
}

/// 系统默认的登录 shell（Windows 上是 pwsh、powershell 或 cmd）能起来、有输出、能退出。
#[test]
fn default_spec_starts_a_shell_that_prints_and_exits() {
    let mut sh = start(&default_shell_spec());
    // 登录 shell 起来会打印提示符或欢迎信息（ConPTY 要先回答它的光标位置查询）。
    sh.settle(3000);
    assert!(!sh.acc.is_empty(), "shell 没有任何输出");
    sh.send("exit 0\r");
    assert_eq!(sh.wait_exit(60), 0);
}
