//! 量尺：把仿真的 Wi-Fi 场景导出成被控端 `.pdsr`，再用 `pdsr_report --frames` 出逐帧 CSV，
//! 和真实会话比“小帧到达跨度的离散”。只在本地跑，不改算法。
//!
//! 用法：`sim_pdsr <场景名> <输出.pdsr>`，场景名：`wifi-light`（30 Mbps，2880×1800）、`homes-wifi`（50 Mbps）、
//! `lan-replica`（25 Mbps，带尖峰、省电、接收端忙）、`wifi20`（同上，改成 20 Mbps）。

#![allow(clippy::unwrap_used, clippy::print_stdout, clippy::indexing_slicing)]

use peerdesk_core::adaptive::Profile;
use peerdesk_core::path::segments::Segment;
use peerdesk_core::sim::{Busy, Doze, Link, Spikes};
use peerdesk_e2e::homes::{lan_replica, lan_replica_wifi, wifi};
use peerdesk_e2e::{
    run_recorded, Action, CodecKind, ContentPolicy, EstimatorKind, NetworkPlan, Phase, Scenario,
    SegmentedPlan,
};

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

/// 和 `tests/lan_replica.rs` 的 `workload` 一样的节奏（去掉交叉流量的时间点没有意义，只取操作序列）。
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

fn segmented(name: &str, plan: SegmentedPlan, w: u16, h: u16, max_bps: u64) -> Scenario {
    let mut s = Scenario::fixed(name, replica_workload());
    s.width = w.into();
    s.height = h.into();
    s.codec = CodecKind::H264;
    s.profile = Profile::STABLE;
    s.estimator = EstimatorKind::PRODUCT;
    s.start_bps = ContentPolicy::OFFICE.start_bps;
    s.max_bps = max_bps;
    s.seed = 1;
    s.network = NetworkPlan::Segmented(Box::new(plan));
    s
}

fn scenario(name: &str) -> Scenario {
    match name {
        "wifi-light" => {
            let mut s = Scenario::new("wifi-light", light_workload());
            s.width = 2880;
            s.height = 1800;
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
            plan.start.segment_mut(Segment::ALan).forward = wifi();
            plan.start.segment_mut(Segment::ALan).reverse = wifi();
            segmented("homes-wifi", plan, 1920, 1080, 30_000_000)
        }
        "lan-replica" => segmented("lan-replica", lan_replica(None), 1920, 1080, 30_000_000),
        "wifi20" => {
            let mut plan = lan_replica(None);
            for dir in [true, false] {
                let seg = plan.start.segment_mut(Segment::ALan);
                let cfg = if dir { &mut seg.forward } else { &mut seg.reverse };
                *cfg = lan_replica_wifi();
                cfg.bottleneck.capacity = peerdesk_core::path::Capacity::Constant {
                    rate_bps: 20_000_000,
                };
            }
            segmented("wifi20", plan, 1920, 1080, 30_000_000)
        }
        other => panic!("没有这个场景：{other}"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(name), Some(out)) = (args.first(), args.get(1)) else {
        println!("用法：sim_pdsr <场景名> <输出.pdsr>");
        return;
    };
    let (o, bytes) = run_recorded(&scenario(name)).unwrap();
    std::fs::write(out, &bytes).unwrap();
    println!(
        "{name}：{} 帧，卡顿 {} 次，最长等待 {:.0} ms，记录 {} 字节",
        o.frames,
        o.freezes,
        o.max_wait_ms,
        bytes.len()
    );
}
