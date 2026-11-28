#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
//! 真实的 `/bin/sh` 伪终端：回显、改大小、Ctrl+C、退出码、杀进程树、环境变量。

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

fn sh() -> (Pty, PtyWriter, Receiver<Vec<u8>>) {
    let env: Vec<(String, String)> = std::env::vars().collect();
    let mut spec = shell_spec("/bin/sh", &env, HostOs::Linux);
    spec.args.clear();
    spec.env.push(("PS1".into(), "$ ".into()));
    let (pty, mut reader, writer) = Pty::spawn(&spec, DIMS).unwrap();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    (pty, writer, rx)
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

#[test]
fn echo_round_trip_environment_and_exit_code() {
    let (mut pty, mut w, rx) = sh();
    let mut out = Vec::new();
    w.write_all(b"echo hello-$((6*7)) $TERM $COLORTERM $TERM_PROGRAM\n")
        .unwrap();
    wait_for(
        &rx,
        &mut out,
        "hello-42 xterm-256color truecolor PeerDesk",
        5,
    );
    // UTF-8 输入输出。
    w.write_all("echo 中文\n".as_bytes()).unwrap();
    wait_for(&rx, &mut out, "中文", 5);
    w.write_all(b"exit 7\n").unwrap();
    let start = Instant::now();
    let code = loop {
        if let Some(c) = pty.exit_code() {
            break c;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "shell 没有退出");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(code, 7);
    assert!(pty.pid().is_some());
    assert!(format!("{pty:?}").contains("Pty"));
}

#[test]
fn resize_reaches_the_shell() {
    let (mut pty, mut w, rx) = sh();
    let mut out = Vec::new();
    w.write_all(b"stty size\n").unwrap();
    wait_for(&rx, &mut out, "30 100", 5);
    pty.resize(Dims {
        cols: 132,
        rows: 40,
        cell_w: 0,
        cell_h: 0,
    })
    .unwrap();
    w.write_all(b"stty size\n").unwrap();
    wait_for(&rx, &mut out, "40 132", 5);
    pty.kill_tree();
}

#[test]
fn ctrl_c_interrupts_a_running_command_within_a_second() {
    let (mut pty, mut w, rx) = sh();
    let mut out = Vec::new();
    w.write_all(b"sleep 100; echo not-$((1+1))-reached\n")
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let start = Instant::now();
    w.write_all(b"\x03").unwrap();
    w.write_all(b"echo after-$((1+1))\n").unwrap();
    wait_for(&rx, &mut out, "after-2", 5);
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    assert!(!String::from_utf8_lossy(&out).contains("not-2-reached"));
    pty.kill_tree();
}

#[test]
fn kill_tree_removes_child_processes() {
    let (mut pty, mut w, rx) = sh();
    let mut out = Vec::new();
    w.write_all(b"sleep 300 & echo child-$!-end\n").unwrap();
    // 终端会把输入的命令原样回显（里面是字面的 `$!`），所以等展开后的数字出现。
    let pid: u32 = loop {
        wait_for(&rx, &mut out, "-end", 5);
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
    let proc_dir = format!("/proc/{pid}");
    assert!(std::path::Path::new(&proc_dir).exists());
    pty.kill_tree();
    let start = Instant::now();
    // 子进程被收养后由 init 回收；僵尸状态也算结束。
    loop {
        let state = std::fs::read_to_string(format!("{proc_dir}/stat")).unwrap_or_default();
        if state.is_empty() || state.contains(") Z ") {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "后台进程还活着：{state}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn default_spec_starts_a_login_shell() {
    let spec = default_shell_spec();
    assert!(!spec.program.is_empty());
    let (mut pty, mut w, rx) = Pty::spawn(&spec, DIMS)
        .map(|(p, mut r, w)| {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = r.read(&mut buf) {
                    if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
            (p, w, rx)
        })
        .unwrap();
    let mut out = Vec::new();
    w.write_all(b"echo ready-$((2+3))\n").unwrap();
    wait_for(&rx, &mut out, "ready-5", 10);
    pty.kill_tree();
}
