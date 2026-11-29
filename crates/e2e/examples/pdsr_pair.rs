//! 把同一场会话两端的记录（被控端 `*-host.pdsr`、控制端 `*-controller.pdsr`）按帧号配对，
//! 看每一帧从“被控端编完交给节奏器”到“控制端解码完”花了多久。只在本地分析用。
//!
//! 用法：`pdsr_pair <被控端记录> <控制端记录>`。
//!
//! 两台机器的时钟不同步：两边记录的时刻各自从自己的会话开头算起，差一个固定的偏移。所以只看相对量：
//! 每一帧的 差 = 控制端解码完的时刻 − 被控端出发时刻 − 解码耗时，减去全场最小的差，剩下的就是这一帧比最快的那一帧
//! 多花的时间（排队、发送、网络抖动、等重传）。按帧的类别、大小、前面有没有补清晰帧在路上分开统计。
//! 被控端时刻的含义见 `pdsr_frames`：帧记录的时间是编码任务交回会话循环、紧接着交给节奏器的那一刻。

use std::collections::HashMap;
use std::io::Write as _;

use peerdesk_core::record::{FrameClass, Record, Recording};

/// 被控端一帧：出发时刻、类别、字节、预算、采集到出发。
type Sent = (i64, FrameClass, u32, Option<u32>, Option<u64>);
/// 配上的一帧：帧号、出发时刻、类别、字节、预算、差（控制端解码完 − 出发 − 解码耗时，含两端时钟的偏移）。
type Pair = (u32, i64, FrameClass, u32, Option<u32>, i64);

fn load(path: &str) -> Recording {
    let bytes = std::fs::read(path).unwrap_or_default();
    match Recording::parse(&bytes) {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(std::io::stdout(), "{path}：读不出来：{e:?}");
            std::process::exit(1);
        }
    }
}

fn q(mut v: Vec<i64>, p: usize) -> i64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v.get(p * (v.len() - 1) / 100).copied().unwrap_or(0)
}

fn line(name: &str, v: &[i64]) {
    let _ = writeln!(
        std::io::stdout(),
        "  {name}：{} 帧，p10 {:.1} / p50 {:.1} / p90 {:.1} / 最大 {:.1} ms",
        v.len(),
        q(v.to_vec(), 10) as f64 / 1e3,
        q(v.to_vec(), 50) as f64 / 1e3,
        q(v.to_vec(), 90) as f64 / 1e3,
        q(v.to_vec(), 100) as f64 / 1e3
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(host), Some(ctrl)) = (args.first(), args.get(1)) else {
        let _ = writeln!(
            std::io::stdout(),
            "用法：pdsr_pair <被控端记录> <控制端记录>"
        );
        return;
    };
    let host = load(host);
    let ctrl = load(ctrl);
    // 被控端：帧号 → （出发时刻，类别，字节，预算，采集到出发）
    let mut sent: HashMap<u32, Sent> = HashMap::new();
    for e in &host.entries {
        if let Record::Frame(f) = &e.record {
            if let Some(bytes) = f.sent_bytes() {
                sent.insert(
                    f.frame_id,
                    (
                        i64::try_from(e.at_us).unwrap_or(i64::MAX),
                        f.class,
                        bytes,
                        f.budget_bytes,
                        f.captured_ago_us,
                    ),
                );
            }
        }
    }
    // 控制端：帧号 → （记录时刻，解码耗时）
    let mut shown: Vec<(u32, i64, i64)> = Vec::new();
    for e in &ctrl.entries {
        if let Record::ViewFrame(v) = &e.record {
            shown.push((
                v.frame_id,
                i64::try_from(e.at_us).unwrap_or(i64::MAX),
                i64::try_from(v.decode_us).unwrap_or(0),
            ));
        }
    }
    let mut pairs: Vec<Pair> = Vec::new();
    for (id, at, dec) in &shown {
        if let Some((t, class, bytes, budget, _)) = sent.get(id) {
            pairs.push((*id, *t, *class, *bytes, *budget, at - t - dec));
        }
    }
    pairs.sort_by_key(|p| p.1);
    let _ = writeln!(
        std::io::stdout(),
        "被控端出帧 {} 个，控制端解码记录 {} 条，配上 {} 帧",
        sent.len(),
        shown.len(),
        pairs.len()
    );
    let Some(base) = pairs.iter().map(|p| p.5).min() else {
        return;
    };
    let excess = |p: &Pair| p.5 - base;
    let all: Vec<i64> = pairs.iter().map(excess).collect();
    line("所有帧 比最快的一帧多花", &all);
    for (name, class) in [
        ("变化帧", FrameClass::Content),
        ("补清晰帧", FrameClass::Refine),
        ("关键帧", FrameClass::Key),
    ] {
        let v: Vec<i64> = pairs.iter().filter(|p| p.2 == class).map(excess).collect();
        line(name, &v);
    }
    // 按大小分档
    for (lo, hi) in [
        (0u32, 4_000u32),
        (4_000, 16_000),
        (16_000, 64_000),
        (64_000, u32::MAX),
    ] {
        let v: Vec<i64> = pairs
            .iter()
            .filter(|p| p.3 >= lo && p.3 < hi)
            .map(excess)
            .collect();
        line(&format!("大小 {lo}–{hi} B"), &v);
    }
    // 变化帧：出发前 100 ms 里有没有补清晰帧刚出发（同一条路上排在它前面）
    let mut after_refine = Vec::new();
    let mut clean = Vec::new();
    for (i, p) in pairs.iter().enumerate() {
        if p.2 != FrameClass::Content {
            continue;
        }
        let ahead: u32 = pairs
            .get(i.saturating_sub(8)..i)
            .unwrap_or_default()
            .iter()
            .filter(|o| o.2 == FrameClass::Refine && p.1 - o.1 <= 100_000)
            .map(|o| o.3)
            .sum();
        if ahead > 20_000 {
            after_refine.push(excess(p));
        } else {
            clean.push(excess(p));
        }
    }
    line(
        "变化帧，前 100 ms 有 20 KB 以上补清晰帧刚发出",
        &after_refine,
    );
    line("变化帧，前面没有大的补清晰帧", &clean);
    // 最慢的 12 帧的明细
    let mut worst: Vec<&Pair> = pairs.iter().collect();
    worst.sort_by_key(|p| -excess(p));
    let _ = writeln!(
        std::io::stdout(),
        "  最慢的 12 帧（帧号，类别，字节，预算，多花 ms）："
    );
    for p in worst.iter().take(12) {
        let _ = writeln!(
            std::io::stdout(),
            "    #{} {:?} {} B 预算 {:?} 多花 {:.1}",
            p.0,
            p.2,
            p.3,
            p.4,
            excess(p) as f64 / 1e3
        );
    }
}
