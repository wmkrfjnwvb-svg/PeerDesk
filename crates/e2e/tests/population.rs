//! A3-4 的 CI 冒烟（a3-plan 第 3 节）：清单里每格 1 个世界、10 秒的办公负载，保证总体能生成、能跑、指标有数。
//! 全部总体（每格 12 个、33 秒）不进 CI，合并前在本地跑（`examples/population.rs` 加 `batch`）。
//!
//! 时间预算（主会话 2026-11-29）：这个测试给 CI 的 e2e 任务多出的时间不超过 2 分钟。量法：cargo test 报的
//! `finished in` 秒数。本地 4 线程先量，CI 机器按本地的 2 倍估；超了就减格子或减时长，不砍别的测试。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use peerdesk_e2e::population::{parse, scenario, Source, MANIFEST, STRESS};
use peerdesk_e2e::{run, Action, Phase};

/// 10 秒：打字、停、滚动、停、视频、停。
pub(crate) fn short_workload() -> Vec<Phase> {
    let p = |action, frames| Phase { action, frames };
    vec![
        p(Action::Typing, 90),
        p(Action::Idle, 30),
        p(Action::Scrolling, 60),
        p(Action::Idle, 30),
        p(Action::Video, 60),
        p(Action::Idle, 30),
    ]
}

pub(crate) fn smoke_cells() -> Result<Vec<peerdesk_e2e::population::Cell>, String> {
    // 网络类型的格子全跑；轨迹成员只挑 6 条（微软换参数最多的两通、UCC 车上和火车上波动最大的各一条、Starlink 一次、5Gophers 步行：有切换和毫米波延迟）：
    // 全跑 63 格本地 4 线程 78 秒，按 CI 是本地的 2 倍估超过 2 分钟的预算。全部成员在本地的总体里跑
    let keep = [
        "ms-02560",
        "ms-09235",
        "ucc4g-car-3",
        // 火车 3 波动最大，但 600 秒里 296 秒吞吐是 0，种子 0 的 10 秒正好全在断网里：没有画面是对的，冒烟分不出它和坏了的世界，
        // 所以冒烟用第二的火车 4；火车 3 在本地的总体里跑
        "ucc4g-train-4",
        "starlink-2025-04-11-15-16-16",
        "5gophers-walking",
    ];
    let mut cells: Vec<_> = parse(MANIFEST)?
        .into_iter()
        .filter(|c| matches!(c.source, Source::Type(_)) || keep.contains(&c.name.as_str()))
        .collect();
    assert_eq!(cells.len(), 26 + keep.len(), "清单里的格子或成员名变了");
    // 压力格子（a3-plan 第 18 节）也跑一遍：7 格
    cells.extend(parse(STRESS)?);
    Ok(cells)
}

#[test]
fn every_cell_of_the_population_runs() -> Result<(), String> {
    let cells = smoke_cells()?;
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let jobs = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(cells.len());
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            let _ = scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(c) = cells.get(i) else { break };
                let s = scenario(c, 0, short_workload());
                let ok = match run(&s) {
                    Ok(o) => {
                        o.frames > 0
                            && o.first_picture_ms.is_some()
                            && o.bad == 0
                            && o.segments.len() == 5
                    }
                    Err(_) => false,
                };
                if !ok {
                    failures
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(c.name.clone());
                }
            });
        }
    });
    let failures = failures
        .into_inner()
        .map_err(|_| "仿真失败清单的互斥锁已中毒".to_owned())?;
    assert!(failures.is_empty(), "没过的格子：{failures:?}");
    Ok(())
}
