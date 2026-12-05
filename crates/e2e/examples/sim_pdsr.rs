//! 量尺：把仿真场景导出成被控端的会话记录（`.pdsr`）和逐帧表，和真实会话比“小帧到达跨度的离散”。只在本地跑。
//!
//! 用法：`sim_pdsr <场景名> <输出.pdsr> [输出.csv] [种子]`。
//! - `.pdsr` 可以交给 `pdsr_report`；
//! - `.csv` 和 `pdsr_report --frames` 同列（见 `peerdesk_e2e::pdsr_join::sim_frames_csv`），交给
//!   `scripts/frame-dispersion.py` 出三张表，真实的和仿真的同一个口径。
//!
//! 场景：
//! - `replica-1205`：2026-12-05 实测的复刻（2240×1400，按拍放行的闸门，约 20 Mbps），见 `peerdesk_e2e::homes::replica_1205`；
//! - `replica-1205-plain`：它的对照，闸门换成同样 20 Mbps 的普通瓶颈；
//! - `wifi-light`：30 Mbps、2880×1800 的轻操作（布局 1，带尖峰、省电、接收端忙）；
//! - `homes-wifi`：两段 Wi-Fi 局域网（50 Mbps）；
//! - `lan-replica`：2026-11-30 局域网复刻（25 Mbps，带尖峰、省电、接收端忙）；
//! - `wifi20`：同上，容量改成 20 Mbps。
//!
//! 最后四个是老场景：它们的抖动、尖峰都是整包平移，同一帧的包在帧内不散开，小帧的跨度离散不出来。

#![allow(clippy::print_stdout)]

use peerdesk_core::path::segments::Segment;
use peerdesk_core::path::Capacity;
use peerdesk_core::record::Recording;
use peerdesk_core::sim::{Busy, Doze, Link, Spikes};
use peerdesk_e2e::homes::{
    lan_replica, lan_replica_wifi, replica_1205, replica_1205_without_gate, wifi,
};
use peerdesk_e2e::pdsr_join::sim_frames_csv;
use peerdesk_e2e::{run_recorded, Action, NetworkPlan, Phase, Scenario, SegmentedPlan};

const fn p(action: Action, frames: u32) -> Phase {
    Phase { action, frames }
}

fn light_workload() -> Vec<Phase> {
    vec![
        p(Action::Idle, 60),
        p(Action::Pointer, 600),
        p(Action::Switching, 15),
        p(Action::Idle, 30),
        p(Action::Pointer, 300),
        p(Action::Typing, 90),
        p(Action::Scrolling, 60),
        p(Action::Idle, 30),
    ]
}

/// 和 `tests/lan_replica.rs` 的 `workload` 一样的操作序列。
fn replica_workload() -> Vec<Phase> {
    vec![
        p(Action::Pointer, 300),
        p(Action::Switching, 3),
        p(Action::Pointer, 300),
        p(Action::Pointer, 445),
        p(Action::Switching, 3),
        p(Action::Idle, 60),
        p(Action::Pointer, 540),
        p(Action::Switching, 3),
        p(Action::Scrolling, 30),
        p(Action::Idle, 60),
        p(Action::Typing, 90),
        p(Action::Pointer, 300),
        p(Action::Typing, 90),
        p(Action::Pointer, 330),
        p(Action::Switching, 3),
        p(Action::Idle, 90),
        p(Action::Pointer, 300),
        p(Action::Idle, 90),
    ]
}

fn segmented(name: &str, plan: SegmentedPlan, seed: u64) -> Scenario {
    let mut s = Scenario::fixed(name, replica_workload());
    s.width = 1920;
    s.height = 1080;
    s.seed = seed;
    s.network = NetworkPlan::Segmented(Box::new(plan));
    s
}

fn scenario(name: &str, seed: u64) -> Result<Scenario, String> {
    Ok(match name {
        "replica-1205" => replica_1205(seed, 6),
        "replica-1205-plain" => replica_1205_without_gate(seed, 6),
        "wifi-light" => {
            let mut s = Scenario::fixed("wifi-light", light_workload());
            s.width = 2880;
            s.height = 1800;
            s.seed = seed;
            s.network = NetworkPlan::Layout1(vec![(
                0,
                Link {
                    rate_bps: Some(30_000_000),
                    delay_us: 15_000,
                    jitter_us: 1_000,
                    fifo_jitter: true,
                    doze: Some(Doze {
                        idle_us: 50_000,
                        wake_us: 25_000,
                    }),
                    spikes: Some(Spikes {
                        every_us: 1_000_000,
                        length_us: 30_000,
                        max_us: 60_000,
                    }),
                    busy: Some(Busy {
                        every_us: 500_000,
                        length_us: 20_000,
                    }),
                    ..Link::lan()
                },
            )]);
            s
        }
        "homes-wifi" => {
            let mut plan = SegmentedPlan::default();
            *plan.start.segment_mut(Segment::ALan) =
                peerdesk_core::path::PathConfig::symmetric(wifi());
            segmented("homes-wifi", plan, seed)
        }
        "lan-replica" => segmented("lan-replica", lan_replica(None), seed),
        "wifi20" => {
            let mut plan = lan_replica(None);
            let mut wifi = lan_replica_wifi();
            wifi.bottleneck.capacity = Capacity::Constant {
                rate_bps: 20_000_000,
            };
            *plan.start.segment_mut(Segment::ALan) =
                peerdesk_core::path::PathConfig::symmetric(wifi);
            segmented("wifi20", plan, seed)
        }
        other => return Err(format!("没有这个场景：{other}")),
    })
}

fn run(args: &[String]) -> Result<String, String> {
    let (Some(name), Some(out)) = (args.first(), args.get(1)) else {
        return Err("用法：sim_pdsr <场景名> <输出.pdsr> [输出.csv] [种子]".to_owned());
    };
    let seed = match args.get(3) {
        Some(text) => text.parse().map_err(|e| format!("种子 {text}：{e}"))?,
        None => 1,
    };
    let (o, bytes) = run_recorded(&scenario(name, seed)?).map_err(|e| e.to_string())?;
    std::fs::write(out, &bytes).map_err(|e| format!("{out}：{e}"))?;
    if let Some(csv) = args.get(2) {
        let rec = Recording::parse(&bytes).map_err(|e| e.to_string())?;
        std::fs::write(csv, sim_frames_csv(&rec)).map_err(|e| format!("{csv}：{e}"))?;
    }
    Ok(format!(
        "{name}（种子 {seed}）：{} 帧，卡顿 {} 次，最长等待 {:.0} ms，记录 {} 字节",
        o.frames,
        o.freezes,
        o.max_wait_ms,
        bytes.len()
    ))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(line) => println!("{line}"),
        Err(why) => {
            println!("{why}");
            std::process::exit(2);
        }
    }
}
