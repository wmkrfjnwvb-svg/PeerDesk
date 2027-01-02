//! A3-4：总体（`docs/research/Q-redesign/a3-plan.md` 第 3 节）。清单 `population/population.txt` 确定地生成一批世界：
//! 每格若干个种子，每个（格子，第几个）一个场景（[`Scenario`]），网络是网络类型的抽样（[`crate::nettype`]）或轨迹成员（[`crate::traces`]）。
//!
//! 清单每行一项（`#` 开头是注释）：
//! - `cell <名字> a=<接入> b=<接入> public=<公网> [a_wifi=quiet|crowded] [b_wifi=…] [a_home=video+upload+web] [b_home=…]
//!   [switch=a|b:<接入>] [aqm=half|never|always] [b_cap_kbps=N] [b_loss_permille=N] [seeds=N] [tags=标签,标签]`：
//!   一个格子，默认 12 个种子、AQM 按 50%。`b_cap_kbps`、`b_loss_permille` 是压力格子用的：把画面方向的瓶颈（B 出口下行）
//!   换成固定速率、加固定的随机丢包（抽样之后覆盖）；
//! - `member ms|ucc|starlink|lumos5g|5gophers [seeds=N] [tags=…]`：这一类轨迹的每一条各成一格（名字是轨迹名），默认 1 个种子。
//!
//! 接入的名字见 [`Access::name`]，公网见 [`Public::name`]。标签只给报告分组用（`core` 是核心用户的格子，`relay` 是中继）。
//!
//! 种子：每个世界的种子是（格子名，第几个）的哈希，不同格子之间不相关（同一个数字的种子在两个格子里抽到的东西不一样）。
//! 会话：L1（真 H.264），720p、30 帧，办公负载（[`office_workload`]）33 秒。清单的哈希（[`manifest_hash`]）写进报告头，
//! 说明报告是哪个总体。

use peerdesk_core::path::rng::{stream_seed, Dir};
use peerdesk_core::path::segments::Segment;
use peerdesk_core::path::{Capacity, Loss};

use crate::nettype::{sample, Access, AqmMix, End, Home, NetType, Public, WifiLevel};
use crate::traces::{
    downlink_only_member, fivegophers_member, lumos_member, ms_member, starlink_member, ucc_member,
    FIVEGOPHERS, LUMOS5G, MS_FULL, STARLINK, UCC_4G,
};
use crate::{world, Action, CodecKind, NetworkPlan, Phase, Scenario, SegmentedPlan};

/// 仓库里的清单。
pub const MANIFEST: &str = include_str!("../population/population.txt");

/// 压力格子的清单（a3-plan 第 18 节）：不按真实分布，单独跑、单独报告。
pub const STRESS: &str = include_str!("../population/stress.txt");

/// 一格的网络从哪来。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// 网络类型的抽样。
    Type(NetType),
    /// 微软 24 通的第几通。
    Ms(usize),
    /// UCC 4G 的第几条。
    Ucc(usize),
    /// Starlink 的第几次测量。
    Starlink(usize),
    /// Lumos5G（5G 毫米波）的第几条。
    Lumos5g(usize),
    /// 5Gophers（5G，三家运营商开车、步行）的第几条。
    FiveGophers(usize),
}

/// 一格。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// 名字（报告里一行）。
    pub name: String,
    /// 网络从哪来。
    pub source: Source,
    /// 种子个数。
    pub seeds: u64,
    /// 标签。
    pub tags: Vec<String>,
    /// 压力格子：把画面方向的瓶颈（B 出口下行）换成固定速率（比特每秒）；`None` 是照抽样的。
    pub b_cap_bps: Option<u64>,
    /// 压力格子：B 出口下行加固定的随机丢包（百万分比）；`None` 是照抽样的。
    pub b_loss_ppm: Option<u32>,
}

impl Cell {
    /// A 端、B 端、公网的名字（报告按它们汇总）；轨迹成员是（轨迹类，轨迹类，轨迹类）。
    #[must_use]
    pub fn types(&self) -> (&'static str, &'static str, &'static str) {
        match self.source {
            Source::Type(t) => (t.a.name(), t.b.name(), t.public.name()),
            Source::Ms(_) => ("trace-ms", "trace-ms", "trace-ms"),
            // UCC 按移动场景分开报（主会话要求按类型细分）
            Source::Ucc(i) => {
                let t = match UCC_4G.get(i).map_or("", |m| m.0).split('-').nth(1) {
                    Some("static") => "trace-ucc-static",
                    Some("pedestrian") => "trace-ucc-pedestrian",
                    Some("car") => "trace-ucc-car",
                    Some("bus") => "trace-ucc-bus",
                    Some("train") => "trace-ucc-train",
                    Some(_) | None => "trace-ucc",
                };
                (t, t, t)
            }
            Source::Starlink(_) => ("trace-starlink", "trace-starlink", "trace-starlink"),
            Source::Lumos5g(_) => ("trace-lumos5g", "trace-lumos5g", "trace-lumos5g"),
            Source::FiveGophers(_) => ("trace-5gophers", "trace-5gophers", "trace-5gophers"),
        }
    }
}

fn access(name: &str) -> Result<Access, String> {
    Access::ALL
        .into_iter()
        .find(|a| a.name() == name)
        .ok_or_else(|| format!("不认识的接入 {name}"))
}

fn public(name: &str) -> Result<Public, String> {
    Public::ALL
        .into_iter()
        .find(|p| p.name() == name)
        .ok_or_else(|| format!("不认识的公网 {name}"))
}

fn wifi(v: &str) -> Result<WifiLevel, String> {
    match v {
        "quiet" => Ok(WifiLevel::Quiet),
        "crowded" => Ok(WifiLevel::Crowded),
        other => Err(format!("不认识的 Wi-Fi 档 {other}")),
    }
}

fn home(v: &str) -> Result<Home, String> {
    let mut h = Home::default();
    for part in v.split('+') {
        match part {
            "video" => h.video = true,
            "upload" => h.upload = true,
            "web" => h.web = true,
            other => return Err(format!("不认识的家里流量 {other}")),
        }
    }
    Ok(h)
}

fn aqm(v: &str) -> Result<AqmMix, String> {
    match v {
        "half" => Ok(AqmMix::Half),
        "never" => Ok(AqmMix::Never),
        "always" => Ok(AqmMix::Always),
        other => Err(format!("不认识的 AQM 比例 {other}")),
    }
}

fn number(v: &str) -> Result<u64, String> {
    v.parse().map_err(|_| format!("不是数：{v}"))
}

/// 读清单。错误里带行号。
///
/// # Errors
/// 某一行写错了（不认识的项、缺了必填的键、重名的格子）。
pub fn parse(text: &str) -> Result<Vec<Cell>, String> {
    let mut cells: Vec<Cell> = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = |e: String| format!("第 {} 行：{e}", i + 1);
        let mut words = line.split_whitespace();
        let kind = words.next().unwrap_or_default();
        let name = words.next().ok_or_else(|| at("缺名字".into()))?;
        let mut keys = std::collections::BTreeMap::new();
        for w in words {
            let (k, v) = w
                .split_once('=')
                .ok_or_else(|| at(format!("不是 键=值：{w}")))?;
            if keys.insert(k, v).is_some() {
                return Err(at(format!("重复的键 {k}")));
            }
        }
        let mut take = |k: &str| keys.remove(k);
        let seeds_default = if kind == "member" { 1 } else { 12 };
        let seeds = take("seeds")
            .map_or(Ok(seeds_default), number)
            .map_err(at)?;
        let tags: Vec<String> = take("tags")
            .map(|v| v.split(',').map(str::to_owned).collect())
            .unwrap_or_default();
        let mut new: Vec<Cell> = match kind {
            "cell" => {
                fn need<'a>(v: Option<&'a str>, k: &str) -> Result<&'a str, String> {
                    v.ok_or_else(|| format!("缺 {k}"))
                }
                let mut t = NetType::both(
                    access(need(take("a"), "a").map_err(at)?).map_err(at)?,
                    public(need(take("public"), "public").map_err(at)?).map_err(at)?,
                );
                t.b = access(need(take("b"), "b").map_err(at)?).map_err(at)?;
                if let Some(v) = take("a_wifi") {
                    t.a_wifi = wifi(v).map_err(at)?;
                }
                if let Some(v) = take("b_wifi") {
                    t.b_wifi = wifi(v).map_err(at)?;
                }
                if let Some(v) = take("a_home") {
                    t.a_home = home(v).map_err(at)?;
                }
                if let Some(v) = take("b_home") {
                    t.b_home = home(v).map_err(at)?;
                }
                if let Some(v) = take("aqm") {
                    t.aqm = aqm(v).map_err(at)?;
                }
                if let Some(v) = take("switch") {
                    let (end, to) = v
                        .split_once(':')
                        .ok_or_else(|| at(format!("switch 要写成 a:接入：{v}")))?;
                    let end = match end {
                        "a" => End::A,
                        "b" => End::B,
                        other => return Err(at(format!("不认识的一端 {other}"))),
                    };
                    t.switch = Some((end, access(to).map_err(at)?));
                }
                let b_cap_bps = take("b_cap_kbps")
                    .map(|v| number(v).map(|k| k.saturating_mul(1000)))
                    .transpose()
                    .map_err(at)?;
                let b_loss_ppm = take("b_loss_permille")
                    .map(|v| {
                        number(v).map(|p| u32::try_from(p.saturating_mul(1000)).unwrap_or(u32::MAX))
                    })
                    .transpose()
                    .map_err(at)?;
                vec![Cell {
                    name: name.to_owned(),
                    source: Source::Type(t),
                    seeds,
                    tags: tags.clone(),
                    b_cap_bps,
                    b_loss_ppm,
                }]
            }
            "member" => {
                let names: Vec<(String, Source)> = match name {
                    "ms" => MS_FULL
                        .iter()
                        .enumerate()
                        .map(|(i, (n, _))| ((*n).to_owned(), Source::Ms(i)))
                        .collect(),
                    "ucc" => UCC_4G
                        .iter()
                        .enumerate()
                        .map(|(i, (n, _))| ((*n).to_owned(), Source::Ucc(i)))
                        .collect(),
                    "starlink" => STARLINK
                        .iter()
                        .enumerate()
                        .map(|(i, (n, _, _))| ((*n).to_owned(), Source::Starlink(i)))
                        .collect(),
                    "lumos5g" => LUMOS5G
                        .iter()
                        .enumerate()
                        .map(|(i, (n, _))| ((*n).to_owned(), Source::Lumos5g(i)))
                        .collect(),
                    "5gophers" => FIVEGOPHERS
                        .iter()
                        .enumerate()
                        .map(|(i, (n, _))| ((*n).to_owned(), Source::FiveGophers(i)))
                        .collect(),
                    other => return Err(at(format!("不认识的轨迹类 {other}"))),
                };
                names
                    .into_iter()
                    .map(|(name, source)| Cell {
                        name,
                        source,
                        seeds,
                        tags: tags.clone(),
                        b_cap_bps: None,
                        b_loss_ppm: None,
                    })
                    .collect()
            }
            other => return Err(at(format!("不认识的项 {other}"))),
        };
        if let Some(k) = keys.keys().next() {
            return Err(at(format!("不认识的键 {k}")));
        }
        for c in &new {
            if cells.iter().any(|old| old.name == c.name) {
                return Err(at(format!("重名的格子 {}", c.name)));
            }
        }
        cells.append(&mut new);
    }
    Ok(cells)
}

/// 清单的哈希（报告头写它）。
#[must_use]
pub fn manifest_hash(text: &str) -> String {
    world::hash(text)
}

/// 办公负载（和 `tests/ms_traces.rs` 同一套）：一轮 495 帧，两轮 33 秒。
#[must_use]
pub fn office_workload() -> Vec<Phase> {
    let p = |action, frames| Phase { action, frames };
    let office = [
        p(Action::Idle, 30),
        p(Action::Typing, 90),
        p(Action::Idle, 30),
        p(Action::Scrolling, 60),
        p(Action::Idle, 30),
        p(Action::Dragging, 60),
        p(Action::Idle, 30),
        p(Action::Switching, 15),
        p(Action::Idle, 30),
        p(Action::Video, 90),
        p(Action::Idle, 30),
    ];
    office.iter().chain(office.iter()).copied().collect()
}

/// （格子名，第几个）的种子。
#[must_use]
pub fn seed_of(cell: &str, k: u64) -> u64 {
    stream_seed(k, Dir::Forward, &format!("population/{cell}"))
}

/// 一格的第 `k` 个世界的网络。
#[must_use]
pub fn plan(cell: &Cell, seed: u64, duration_us: u64) -> SegmentedPlan {
    let mut p = sampled(cell, seed, duration_us);
    // 压力格子的覆盖（a3-plan 第 18 节）：画面方向的瓶颈换成固定速率、加固定的随机丢包
    let down = &mut p.start.segment_mut(Segment::BEgress).forward;
    if let Some(rate_bps) = cell.b_cap_bps {
        down.bottleneck.capacity = Capacity::Constant { rate_bps };
    }
    if let Some(ppm) = cell.b_loss_ppm {
        down.loss = Loss::Independent { ppm };
    }
    p
}

fn sampled(cell: &Cell, seed: u64, duration_us: u64) -> SegmentedPlan {
    match cell.source {
        Source::Type(t) => sample(&t, seed, duration_us).0,
        Source::Ms(i) => ms_member(MS_FULL.get(i).map_or("", |m| m.1), seed, duration_us),
        Source::Ucc(i) => ucc_member(UCC_4G.get(i).map_or("", |m| m.1), seed, duration_us),
        Source::Starlink(i) => {
            let (_, dl, ul) = STARLINK.get(i).copied().unwrap_or(("", "", ""));
            starlink_member(dl, ul, seed, duration_us)
        }
        Source::Lumos5g(i) => lumos_member(LUMOS5G.get(i).map_or("", |m| m.1), seed, duration_us),
        Source::FiveGophers(i) => {
            fivegophers_member(FIVEGOPHERS.get(i).map_or("", |m| m.1), seed, duration_us)
        }
    }
}

/// 一格的第 `k` 个世界的场景：名字是 `a3/<格子>/<k>`。`phases` 一般是 [`office_workload`]（冒烟测试用更短的）。
#[must_use]
pub fn scenario(cell: &Cell, k: u64, phases: Vec<Phase>) -> Scenario {
    member_scenario(&cell.name, k, phases, |seed, us| plan(cell, seed, us))
}

/// 运行时从文件读进来的轨迹怎么放进世界（清单里的成员是编进程序的，几百条新轨迹不编进去）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// UCC 4G（秒、下行、上行三列）。
    Ucc,
    /// Lumos5G 毫米波。
    Lumos5g,
    /// 5Gophers 5G。
    FiveGophers,
    /// 5Gophers 的 4G 原地测量（秒、下行两列）。
    FiveGophers4g,
}

/// 文件轨迹的第 `k` 个世界：种子、名字和网络的做法和清单里同名的成员一样。
#[must_use]
pub fn file_scenario(
    name: &str,
    kind: FileKind,
    csv: &str,
    k: u64,
    phases: Vec<Phase>,
) -> Scenario {
    member_scenario(name, k, phases, |seed, us| match kind {
        FileKind::Ucc => ucc_member(csv, seed, us),
        FileKind::Lumos5g => lumos_member(csv, seed, us),
        FileKind::FiveGophers => fivegophers_member(csv, seed, us),
        FileKind::FiveGophers4g => downlink_only_member(csv, seed, us),
    })
}

fn member_scenario(
    name: &str,
    k: u64,
    phases: Vec<Phase>,
    network: impl FnOnce(u64, u64) -> SegmentedPlan,
) -> Scenario {
    let frames: u64 = phases.iter().map(|p| u64::from(p.frames)).sum();
    let mut s = Scenario::fixed(&format!("a3/{name}/{k}"), phases);
    let duration_us = frames * 1_000_000 / u64::from(s.fps.max(1));
    s.codec = CodecKind::H264;
    s.seed = seed_of(name, k);
    s.network = NetworkPlan::Segmented(Box::new(network(s.seed, duration_us)));
    s
}

/// 把每个格子的 AQM 比例换掉（敏感性检查，主会话第 9 节）：只换网络类型的格子，轨迹成员不变。
#[must_use]
pub fn with_aqm(mut cells: Vec<Cell>, mix: AqmMix) -> Vec<Cell> {
    for c in &mut cells {
        if let Source::Type(t) = &mut c.source {
            t.aqm = mix;
        }
    }
    cells
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn file_traces_build_the_same_world_as_compiled_members() {
        let cells = parse(MANIFEST).unwrap();
        for (name, kind, csv) in [
            ("ucc4g-car-1", FileKind::Ucc, UCC_4G[4].1),
            ("lumos5g-walking-1", FileKind::Lumos5g, LUMOS5G[0].1),
            ("5gophers-walking", FileKind::FiveGophers, FIVEGOPHERS[6].1),
        ] {
            let cell = cells.iter().find(|c| c.name == name).unwrap();
            let a = world::to_text(&scenario(cell, 1, office_workload())).unwrap();
            let b = world::to_text(&file_scenario(name, kind, csv, 1, office_workload())).unwrap();
            assert_eq!(a, b, "{name}");
        }
        // 两列的 4G：下行轨迹用上了（不是空的）
        let s = file_scenario(
            "x",
            FileKind::FiveGophers4g,
            "0,1000\n1,2000\n",
            0,
            office_workload(),
        );
        assert!(world::to_text(&s).unwrap().contains("2000000"));
    }

    #[test]
    fn the_repository_manifest_parses() {
        let cells = parse(MANIFEST).unwrap();
        let types = cells
            .iter()
            .filter(|c| matches!(c.source, Source::Type(_)))
            .count();
        assert_eq!(types, 26);
        assert_eq!(cells.len(), 26 + 24 + 26 + 3 + 8 + 7);
        let worlds: u64 = cells.iter().map(|c| c.seeds).sum();
        assert_eq!(worlds, 26 * 12 + 24 + 26 * 2 + 3 * 4 + 8 * 2 + 7 * 2);
        let core = cells
            .iter()
            .filter(|c| c.tags.iter().any(|t| t == "core"))
            .count();
        assert_eq!(core, 3 + 26 + 8 + 7);
        let l = cells
            .iter()
            .find(|c| c.name == "lumos5g-driving-1")
            .unwrap();
        assert_eq!(l.types().0, "trace-lumos5g");
        let u = cells.iter().find(|c| c.name == "ucc4g-train-8").unwrap();
        assert_eq!(
            u.types(),
            ("trace-ucc-train", "trace-ucc-train", "trace-ucc-train")
        );
        let u = cells.iter().find(|c| c.name == "ucc4g-static-1").unwrap();
        assert_eq!(u.types().0, "trace-ucc-static");
        let g = cells.iter().find(|c| c.name == "5gophers-walking").unwrap();
        assert_eq!(g.types().0, "trace-5gophers");
        assert_eq!(g.seeds, 2);
        let sw = cells
            .iter()
            .find(|c| c.name == "switch-b-to-cellular")
            .unwrap();
        assert!(
            matches!(sw.source, Source::Type(t) if t.switch == Some((End::B, Access::Cellular)))
        );
        assert_eq!(manifest_hash(MANIFEST), manifest_hash(MANIFEST));
    }

    #[test]
    fn bad_lines_are_rejected_with_their_line_number() {
        let bad = [
            ("cell x a=fiber b=fiber", "缺 public"),
            ("cell x a=fibre b=fiber public=metro", "不认识的接入"),
            ("cell x a=fiber b=fiber public=moon", "不认识的公网"),
            (
                "cell x a=fiber b=fiber public=metro color=red",
                "不认识的键",
            ),
            ("cell x a=fiber b=fiber public=metro a=fiber", "重复的键"),
            ("cell x a=fiber b=fiber public=metro seeds=many", "不是数"),
            (
                "cell x a=fiber b=fiber public=metro b_home=tv",
                "不认识的家里流量",
            ),
            (
                "cell x a=fiber b=fiber public=metro a_wifi=loud",
                "不认识的 Wi-Fi 档",
            ),
            (
                "cell x a=fiber b=fiber public=metro aqm=some",
                "不认识的 AQM",
            ),
            (
                "cell x a=fiber b=fiber public=metro switch=c:fiber",
                "不认识的一端",
            ),
            (
                "cell x a=fiber b=fiber public=metro switch=b",
                "switch 要写成",
            ),
            ("member lte", "不认识的轨迹类"),
            ("thing x", "不认识的项"),
            ("cell", "缺名字"),
            ("cell x seeds", "不是 键=值"),
            (
                "cell x a=fiber b=fiber public=metro\ncell x a=fiber b=fiber public=metro",
                "重名",
            ),
        ];
        for (text, want) in bad {
            let e = parse(&format!("# 注释\n\n{text}")).unwrap_err();
            // 错误落在出错的那一行：重名的是第二个同名的格子（第 4 行），其余是第 3 行
            let line = if want == "重名" {
                "第 4 行"
            } else {
                "第 3 行"
            };
            assert!(e.contains(want) && e.starts_with(line), "{text}: {e}");
        }
        let ok = parse("cell y a=hotel b=cellular public=ocean a_wifi=crowded b_wifi=quiet a_home=video+upload+web aqm=never switch=a:fiber seeds=2 tags=x,y").unwrap();
        let Source::Type(t) = ok[0].source else {
            panic!()
        };
        assert!(t.a_home.video && t.a_home.upload && t.a_home.web && t.aqm == AqmMix::Never);
        assert_eq!((t.a_wifi, t.b_wifi), (WifiLevel::Crowded, WifiLevel::Quiet));
        assert_eq!(ok[0].tags, vec!["x", "y"]);
        assert_eq!(ok[0].types(), ("hotel", "cellular", "ocean"));
    }

    /// 压力格子：7 格，覆盖落在画面方向的瓶颈（B 出口下行）上；没写这两个键的格子照抽样的。
    #[test]
    fn stress_cells_override_the_picture_bottleneck() {
        let cells = parse(STRESS).unwrap();
        assert_eq!(cells.len(), 7);
        assert!(cells
            .iter()
            .all(|c| c.tags == vec!["stress"] && c.seeds == 12));
        let cap = cells.iter().find(|c| c.name == "stress-cap-100k").unwrap();
        assert_eq!((cap.b_cap_bps, cap.b_loss_ppm), (Some(100_000), None));
        let both = cells
            .iter()
            .find(|c| c.name == "stress-cap-400k-loss-10")
            .unwrap();
        let p = plan(both, 1, 10_000_000);
        let down = &p.start.segment(Segment::BEgress).forward;
        assert_eq!(
            down.bottleneck.capacity,
            Capacity::Constant { rate_bps: 400_000 }
        );
        assert_eq!(down.loss, Loss::Independent { ppm: 100_000 });
        // 只覆盖画面方向：反向和别的段照抽样
        let plain = Cell {
            b_cap_bps: None,
            b_loss_ppm: None,
            ..both.clone()
        };
        let q = plan(&plain, 1, 10_000_000);
        assert_eq!(
            p.start.segment(Segment::BEgress).reverse,
            q.start.segment(Segment::BEgress).reverse
        );
        assert_eq!(
            p.start.segment(Segment::AEgress),
            q.start.segment(Segment::AEgress)
        );
        assert_ne!(
            p.start.segment(Segment::BEgress).forward,
            q.start.segment(Segment::BEgress).forward
        );
        // 真实分布的总体里没有压力格子
        assert!(parse(MANIFEST)
            .unwrap()
            .iter()
            .all(|c| c.b_cap_bps.is_none() && c.b_loss_ppm.is_none()));
        assert!(parse("cell x a=fiber b=fiber public=metro b_cap_kbps=fast").is_err());
    }

    #[test]
    fn scenarios_are_deterministic_and_seeds_differ_between_cells() {
        let cells = parse(MANIFEST).unwrap();
        let a = scenario(&cells[0], 0, office_workload());
        assert_eq!(
            world::to_text(&a).unwrap(),
            world::to_text(&scenario(&cells[0], 0, office_workload())).unwrap()
        );
        assert_eq!(a.name, "a3/fiber/0");
        assert_ne!(seed_of("fiber", 0), seed_of("wifi-cable", 0));
        assert_ne!(seed_of("fiber", 0), seed_of("fiber", 1));
        for c in &cells {
            let s = scenario(c, 0, office_workload());
            assert!(matches!(s.network, NetworkPlan::Segmented(_)));
            // 世界文件写得出来
            assert!(world::to_text(&s).is_ok(), "{}", c.name);
        }
        let ms = cells.iter().find(|c| c.name == "ms-02560").unwrap();
        assert_eq!(ms.types(), ("trace-ms", "trace-ms", "trace-ms"));
        let never = with_aqm(cells, AqmMix::Never);
        assert!(never
            .iter()
            .all(|c| !matches!(c.source, Source::Type(t) if t.aqm != AqmMix::Never)));
        assert_eq!(office_workload().iter().map(|p| p.frames).sum::<u32>(), 990);
    }
}
