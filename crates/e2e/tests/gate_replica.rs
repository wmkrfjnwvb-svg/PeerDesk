//! 2026-12-05 用户实测“公网直连，小帧的到达跨度被发送侧一个按拍放行的闸门打散”的复刻（量尺，不设门槛）。
//!
//! 真实会话：Windows 被控端 → Mac 控制端，2240×1400，约 20 Mbps，6 分钟 4943 帧。不到 20 KB 的帧到达跨度在 0–10 ms 上
//! 均匀分布（和链路容量无关），码率控制把它们当容量样本，估计有 11% 的时间低于真实链路的 0.7 倍（#110）。
//! 闸门的模型和标定见 `peerdesk_core::path` 的 `gate.rs`，场景见 `peerdesk_e2e::homes::replica_1205`。
//!
//! 手动运行（不进 CI，一个种子约 5 分钟，同时跑 3 个）：
//! `PEERDESK_SEEDS=6 cargo test -p peerdesk-e2e --release --test gate_replica -- --ignored --nocapture`
//! 每个种子写一份逐帧表到 `PEERDESK_GATE_OUT`（默认是 cargo 给测试的临时目录），然后和实测的逐帧表一起交给量尺：
//! `python3 -I scripts/frame-dispersion.py --truth-mbps 20 --skip-s 2 实测.csv 目录/gate-*.csv`
//! 另有：`PEERDESK_GATE=0` 跑对照（闸门换成同样 20 Mbps 的普通瓶颈，文件名是 `plain-*.csv`）、`PEERDESK_ROUNDS` 每个种子
//! 跑几轮（一轮 20 秒，默认 6）。
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use peerdesk_core::record::Recording;
use peerdesk_e2e::homes::{replica_1205, replica_1205_without_gate};
use peerdesk_e2e::pdsr_join::{sim_frames_csv, sim_measures_csv};
use peerdesk_e2e::run_recorded;

fn env_number(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(default)
}

#[test]
#[ignore = "测量，约 5 分钟一个种子；手动运行，见文件头"]
fn gate_replica_measure() {
    let seeds = env_number("PEERDESK_SEEDS", 6);
    let rounds = u32::try_from(env_number("PEERDESK_ROUNDS", 6)).unwrap();
    let gated = env_number("PEERDESK_GATE", 1) != 0;
    let dir = std::env::var_os("PEERDESK_GATE_OUT")
        .map_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")), PathBuf::from);
    std::fs::create_dir_all(&dir).unwrap();
    let prefix = if gated { "gate" } else { "plain" };

    let next = AtomicU64::new(1);
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| loop {
                let seed = next.fetch_add(1, Ordering::Relaxed);
                if seed > seeds {
                    break;
                }
                let scenario = if gated {
                    replica_1205(seed, rounds)
                } else {
                    replica_1205_without_gate(seed, rounds)
                };
                let (outcome, bytes) = run_recorded(&scenario).unwrap();
                let recording = Recording::parse(&bytes).unwrap();
                let file = dir.join(format!("{prefix}-{seed}.csv"));
                std::fs::write(&file, sim_frames_csv(&recording)).unwrap();
                std::fs::write(
                    dir.join(format!("{prefix}-{seed}.measures.csv")),
                    sim_measures_csv(&recording),
                )
                .unwrap();
                println!(
                    "种子 {seed}：{} 帧，卡顿 {} 次，最长等待 {:.0} ms → {}",
                    outcome.frames,
                    outcome.freezes,
                    outcome.max_wait_ms,
                    file.display()
                );
            });
        }
    });
}
