//! 控制端解码慢时的门槛：按解码耗时留帧间隔（`set_slow_decode`、`set_decode_pacing`）被关掉或改坏，这里要不过。
//!
//! 世界是 20 Mbps、60 帧的办公操作，实机编码耗时分布，变化随机到达，真实 H.264。解码耗时是抽样表或常数乘倍数，
//! 不看本机墙钟，同一份代码每次结果相同。仿真里解码完就算显示，不含屏幕刷新。
#![allow(clippy::panic, clippy::unwrap_used, clippy::print_stdout)]

use std::path::Path;

use peerdesk_e2e::decode_time::{DecodeStep, DecodeTime};
use peerdesk_e2e::encode_output::{EncodeOutput, Spread};
use peerdesk_e2e::encode_time::EncodeTime;
use peerdesk_e2e::{run, world::World, Action, NetworkPlan, Phase, Scenario};

const WORLD: &str = "bench/encode-output/healthy-office-60.world";
const SEEDS: u64 = 6;

// 上限是 2027-01-01 量的 6 个种子的均值加两倍标准误，以后只降不升。± 是两倍标准误：
//
// | 解码 | | 排队 P95（ms） | 本机延迟 P95（ms） | 冻结 |
// |---|---|---|---|---|
// | 读回慢一半 | 开，种子 1–6 | 59.1 ± 8.3 | 106.3 ± 2.0 | 0.17 ± 0.33 |
// | | 开，种子 1–12 | 59.0 | 104.3 | 0.17 |
// | | 关，种子 1–6 | 96.4 ± 15.2 | 128.9 ± 11.8 | 1.00 ± 0.52 |
// | 每帧 26 ms | 开，种子 1–6 | 18.1 ± 4.5 | 81.9 ± 2.3 | 0 |
// | | 开，种子 1–12 | 16.0 | 81.9 | 0 |
// | | 关，种子 1–6 | 76.0 ± 9.6 | 98.9 ± 3.8 | 0 |

/// 每种操作各留一段，省时间。单位是 60 帧里的帧数。
const PHASES: [(Action, u32); 11] = [
    (Action::Idle, 30),
    (Action::Typing, 120),
    (Action::Idle, 30),
    (Action::Scrolling, 120),
    (Action::Idle, 30),
    (Action::Dragging, 120),
    (Action::Idle, 30),
    (Action::Switching, 30),
    (Action::Idle, 30),
    (Action::Video, 120),
    (Action::Idle, 30),
];

/// 一场的结果，或者各场的均值。
#[derive(Debug, Clone, Copy)]
struct Measured {
    /// 控制端解码排队 P95（毫秒），所有帧。
    queue_ms: f64,
    /// 变化被采到到显示的 P95（毫秒），去掉单程传播延迟。
    local_ms: f64,
    /// 冻结次数。
    freezes: f64,
}

fn p95_ms(values: Vec<u64>) -> f64 {
    let spread = Spread::of(values).unwrap_or_else(|| panic!("没有样本"));
    f64::from(u32::try_from(spread.p95_us).unwrap()) / 1_000.0
}

fn one(decode: DecodeTime, percent: u32, seed: u64) -> Measured {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(WORLD);
    let file = World::load(&path).unwrap_or_else(|e| panic!("读取世界失败：{e}"));
    let phases = PHASES.map(|(action, frames)| Phase { action, frames });
    let s = Scenario {
        phases: phases.to_vec(),
        seed,
        encode_time: EncodeTime::FieldHw,
        encode_output: EncodeOutput::VtAsync,
        decode_time: decode,
        decode_steps: vec![DecodeStep {
            from_us: 1,
            percent,
        }],
        arrival_jitter: true,
        session_fps: 60,
        ..file.scenario
    };
    let NetworkPlan::Layout1(links) = &s.network else {
        panic!("世界要用随机数布局 1")
    };
    let [(_, link)] = links.as_slice() else {
        panic!("链路要全程不变，才好减去传播延迟")
    };
    let delay = link.delay_us;
    let o = run(&s).unwrap_or_else(|e| panic!("仿真失败：{e}"));
    let queued = o.decode.records.iter();
    let local = o.stages.iter();
    Measured {
        queue_ms: p95_ms(queued.map(|r| r.started.since(r.enqueued)).collect()),
        local_ms: p95_ms(local.map(|w| w.total() - w.network.min(delay)).collect()),
        freezes: f64::from(o.freezes),
    }
}

/// 各个种子的均值不超过上限。
fn gate(decode: DecodeTime, percent: u32, limit: Measured) {
    let workers: Vec<_> = (1..=SEEDS)
        .map(|seed| std::thread::spawn(move || one(decode, percent, seed)))
        .collect();
    let runs: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
    let count = f64::from(u32::try_from(runs.len()).unwrap());
    let mean = |read: fn(&Measured) -> f64| runs.iter().map(read).sum::<f64>() / count;
    let got = Measured {
        queue_ms: mean(|m| m.queue_ms),
        local_ms: mean(|m| m.local_ms),
        freezes: mean(|m| m.freezes),
    };
    println!("均值 {got:?}\n各场 {runs:#?}");
    assert!(
        got.queue_ms <= limit.queue_ms
            && got.local_ms <= limit.local_ms
            && got.freezes <= limit.freezes,
        "解码慢的控制端退步：{got:?}，上限 {limit:?}，各场 {runs:?}"
    );
}

/// 读回解码慢一半：均值约 22 ms，波动大。实机里解码中位超过 20 ms 的控制端约占一成。
#[test]
fn a_slow_readback_viewer_stays_responsive() {
    gate(
        DecodeTime::Readback,
        150,
        Measured {
            queue_ms: 67.5,
            local_ms: 108.3,
            freezes: 0.5,
        },
    );
}

/// 每帧都要 26 ms（直显的常数乘 20），没有波动。
#[test]
fn a_steady_26_ms_viewer_stays_responsive() {
    gate(
        DecodeTime::Direct,
        2_000,
        Measured {
            queue_ms: 22.7,
            local_ms: 84.2,
            freezes: 0.0,
        },
    );
}
