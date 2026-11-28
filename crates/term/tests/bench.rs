//! 性能测量（`#[ignore]`，手动跑）：
//! `cargo test --release -p peerdesk-term --test bench -- --ignored --nocapture`
//!
//! 数据都是真实的：录制的真实程序输出，以及本仓库 `git log -p --color=always` 的真实输出
//! （带颜色的大量文本，和 Agent 刷屏、`cat` 日志的情形接近）。

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::cast_precision_loss
)]

use std::process::Command;
use std::time::Instant;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::vte::ansi::Processor;
use peerdesk_term::emu::Emu;
use peerdesk_term::snapshot::{snapshot, SnapshotOptions};

fn recordings() -> Vec<u8> {
    let dir = format!("{}/tests/data", env!("CARGO_MANIFEST_DIR"));
    let mut all = Vec::new();
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    names.sort();
    for p in names {
        all.extend(std::fs::read(p).unwrap());
    }
    all
}

fn git_log() -> Vec<u8> {
    let out = Command::new("git")
        .args(["log", "-p", "--color=always"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("需要 git");
    assert!(out.status.success());
    // 终端里 \n 经过 PTY 变成 \r\n。
    let mut v = Vec::with_capacity(out.stdout.len() + out.stdout.len() / 40);
    for b in out.stdout {
        if b == b'\n' {
            v.push(b'\r');
        }
        v.push(b);
    }
    v
}

fn mbps(bytes: usize, secs: f64) -> f64 {
    bytes as f64 / 1e6 / secs
}

#[test]
#[ignore = "性能测量，手动跑"]
fn parse_throughput() {
    let rec = recordings();
    let largest = std::fs::read_dir(format!("{}/tests/data", env!("CARGO_MANIFEST_DIR")))
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().len())
        .max()
        .unwrap();
    println!("录制合计 {} 字节，最大一个 {largest} 字节", rec.len());
    // 把录制重复到 64 MB。
    let mut big = Vec::new();
    while big.len() < 64 << 20 {
        big.extend(&rec);
    }
    let git = git_log();
    println!("git log -p 输出 {} 字节", git.len());

    for (name, data) in [("录制重复", &big), ("git log -p", &git)] {
        // 整个 Emu（含滚动区域/标题跟踪和未结束序列跟踪）。
        let mut e = Emu::new(200, 50, 10_000);
        let t = Instant::now();
        for chunk in data.chunks(64 * 1024) {
            e.feed(chunk);
        }
        let full = t.elapsed().as_secs_f64();
        // 只有 alacritty 的处理器，作对照。
        let size = alacritty_terminal::term::test::TermSize::new(200, 50);
        let mut t2 = alacritty_terminal::Term::new(
            peerdesk_term::emu::term_config(10_000),
            &size,
            alacritty_terminal::event::VoidListener,
        );
        let mut p: Processor = Processor::new();
        let t = Instant::now();
        for chunk in data.chunks(64 * 1024) {
            p.advance(&mut t2, chunk);
        }
        let bare = t.elapsed().as_secs_f64();
        println!(
            "{name}：{} MB；Emu 全部 {:.1} MB/s；只有 alacritty {:.1} MB/s；我们的额外开销 {:.0}%",
            data.len() >> 20,
            mbps(data.len(), full),
            mbps(data.len(), bare),
            (full / bare - 1.0) * 100.0
        );
    }
}

#[test]
#[ignore = "性能测量，手动跑"]
fn snapshot_of_a_full_scrollback() {
    let git = git_log();
    let mut e = Emu::new(200, 50, 10_000);
    for chunk in git.chunks(64 * 1024) {
        e.feed(chunk);
    }
    let hist = e.term().grid().history_size();
    println!("200x50，scrollback {hist} 行");
    assert!(hist >= 10_000 - 1);
    let mut best = f64::MAX;
    let mut size = 0;
    for _ in 0..5 {
        let t = Instant::now();
        let s = snapshot(&mut e, &SnapshotOptions::default());
        best = best.min(t.elapsed().as_secs_f64());
        size = s.bytes.len();
    }
    println!(
        "快照（默认 10000 行、2 MB 预算）：{size} 字节，最快 {:.1} ms",
        best * 1000.0
    );
    let opts = SnapshotOptions {
        max_history_bytes: usize::MAX,
        ..SnapshotOptions::default()
    };
    let s = snapshot(&mut e, &opts);
    println!("不限字节预算：{} 字节", s.bytes.len());
    // 还原用时（控制端吃下快照）。
    let t = Instant::now();
    let mut b = Emu::new(200, 50, 10_000);
    b.feed(&s.bytes);
    println!(
        "控制端吃下快照 {:.1} ms，scrollback {} 行",
        t.elapsed().as_secs_f64() * 1000.0,
        b.term().grid().history_size()
    );
    // 只有屏幕。
    let opts = SnapshotOptions {
        max_history_lines: 0,
        ..SnapshotOptions::default()
    };
    let t = Instant::now();
    let s = snapshot(&mut e, &opts);
    println!(
        "只有屏幕：{} 字节，{:.2} ms",
        s.bytes.len(),
        t.elapsed().as_secs_f64() * 1000.0
    );
}

#[test]
#[ignore = "性能测量，手动跑"]
fn restore_time_per_cut() {
    let rec = std::fs::read(format!(
        "{}/tests/data/ls_color.raw",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let t = Instant::now();
    for _ in 0..20 {
        let _ = Emu::new(100, 30, 10_000);
    }
    println!(
        "Emu::new（10000 行历史）{:.2} ms/次",
        t.elapsed().as_secs_f64() * 1000.0 / 20.0
    );
    let mut a = Emu::new(100, 30, 10_000);
    a.feed(&rec);
    let t = Instant::now();
    for _ in 0..20 {
        let _ = snapshot(&mut a, &SnapshotOptions::default());
    }
    println!(
        "snapshot ls_color {:.2} ms/次",
        t.elapsed().as_secs_f64() * 1000.0 / 20.0
    );
}

#[test]
#[ignore = "性能测量，手动跑"]
fn where_the_overhead_goes() {
    use alacritty_terminal::vte::{Parser, Perform};
    struct Nop;
    impl Perform for Nop {}
    let git = git_log();
    let t = Instant::now();
    let mut p = Parser::new();
    let mut n = Nop;
    for chunk in git.chunks(64 * 1024) {
        p.advance(&mut n, chunk);
    }
    println!(
        "vte 解析器（空回调）单独：{:.1} MB/s",
        mbps(git.len(), t.elapsed().as_secs_f64())
    );
}
