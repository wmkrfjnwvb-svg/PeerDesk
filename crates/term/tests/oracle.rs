//! 快照的标准答案测试（设计文档第 3 节）：真实录制的终端输出 → 仿真器 A → 快照 → 仿真器 B →
//! 逐格比较。录制数据在 `tests/data/`，用 `script` 在 100×30 的终端里录的真实程序输出。

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::cast_precision_loss
)]

use peerdesk_term::emu::{Emu, DEFAULT_HISTORY};
use peerdesk_term::oracle::diff;
use peerdesk_term::snapshot::{snapshot, SnapshotOptions};

const COLS: u16 = 100;
const ROWS: u16 = 30;

/// 所有录制：名字和说明。
const RECORDINGS: &[&str] = &[
    "ls_color",
    "git_log",
    "cjk_emoji",
    "wrap",
    "vim",
    "vim_mouse",
    "top",
    "less",
    "claude_help",
    "claude_fs",
    "tmux",
];

fn load(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/data/{name}.raw", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("读不到录制 {path}: {e}"))
}

fn emu_with(bytes: &[u8]) -> Emu {
    let mut e = Emu::new(COLS, ROWS, DEFAULT_HISTORY);
    e.feed(bytes);
    e
}

fn restore(a: &mut Emu) -> Emu {
    let snap = snapshot(a, &SnapshotOptions::default());
    let mut b = Emu::new(COLS, ROWS, DEFAULT_HISTORY);
    b.feed(&snap.bytes);
    b
}

#[test]
fn recordings_exist_and_are_real() {
    let mut total = 0;
    for name in RECORDINGS {
        let data = load(name);
        assert!(data.len() > 200, "{name} 太短：{}", data.len());
        total += data.len();
    }
    assert!(total < 1_000_000, "录制总量应小于 1 MB：{total}");
}

#[test]
fn full_recording_round_trips() {
    for name in RECORDINGS {
        let mut a = emu_with(&load(name));
        let mut b = restore(&mut a);
        if let Some(d) = diff(&mut a, &mut b) {
            panic!("{name}: {d}");
        }
    }
}

#[test]
fn snapshot_leaves_the_source_unchanged() {
    for name in RECORDINGS {
        let data = load(name);
        let mut a = emu_with(&data);
        let _ = snapshot(&mut a, &SnapshotOptions::default());
        let _ = snapshot(&mut a, &SnapshotOptions::default());
        let mut reference = emu_with(&data);
        if let Some(d) = diff(&mut a, &mut reference) {
            panic!("{name}: 快照改动了原仿真器：{d}");
        }
    }
}

/// 在很多位置切断录制：均匀分布的位置，加上一批落在转义序列内部的位置（ESC 之后 1、2、3 个字节）。
/// 切断处做快照，还原后比较；再从“没结束的序列开头”把剩下的字节同时喂给两边，最后也要一致
/// （还原后的仿真器能继续正确工作）。
#[test]
fn cut_anywhere_round_trips_and_continues() {
    let mut total_cuts = 0;
    for name in RECORDINGS {
        let data = load(name);
        let mut reference = emu_with(&data);
        let mut cuts: Vec<usize> = (0..data.len()).step_by((data.len() / 80).max(1)).collect();
        let escapes: Vec<usize> = data
            .iter()
            .enumerate()
            .filter_map(|(i, b)| (*b == 0x1b).then_some(i))
            .collect();
        let stride = (escapes.len() / 50).max(1);
        for (n, i) in escapes.iter().enumerate() {
            if n % stride == 0 {
                cuts.extend([i + 1, i + 2, i + 3]);
            }
        }
        cuts.retain(|c| *c <= data.len());
        cuts.sort_unstable();
        cuts.dedup();
        let mut a = Emu::new(COLS, ROWS, DEFAULT_HISTORY);
        let mut fed = 0;
        for (n, cut) in cuts.iter().enumerate() {
            a.feed(&data[fed..*cut]);
            fed = *cut;
            let pending = a.pending_len().unwrap();
            let mut b = restore(&mut a);
            if let Some(d) = diff(&mut a, &mut b) {
                panic!("{name} 在 {cut} 字节处切断（未结束 {pending} 字节）：{d}");
            }
            if n % 4 == 0 {
                b.feed(&data[cut - pending..]);
                if let Some(d) = diff(&mut b, &mut reference) {
                    panic!("{name} 在 {cut} 字节处切断后继续：{d}");
                }
            }
        }
        assert!(cuts.len() > 20, "{name} 切点太少：{}", cuts.len());
        total_cuts += cuts.len();
    }
    assert!(total_cuts > 500, "总切点 {total_cuts}");
}
