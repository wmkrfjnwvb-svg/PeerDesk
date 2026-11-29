//! A3-4：按清单生成总体的世界文件（只在本地跑）。
//!
//! 用法：`population --out <目录> [--manifest 清单文件] [--aqm half|never|always] [--tag 标签] [--seeds N]`
//! - 世界文件按内容哈希命名写进目录（`world::file_name`），另写 `index.csv`（`world_hash,cell,k,seed,a,b,public,tags`）
//!   和 `manifest.txt`（清单的哈希、AQM 档、参数），交给 `batch` 跑，`scripts/a3-report.py` 按索引汇总；
//! - `--aqm`：把网络类型的格子的 AQM 比例换掉（主会话第 9 节的敏感性检查）；
//! - `--tag`：只要带这个标签的格子（例如 `core`）；
//! - `--seeds`：每格的种子数换成 N（开发时少跑一点）。

use std::io::Write as _;
use std::process::ExitCode;

use peerdesk_e2e::nettype::AqmMix;
use peerdesk_e2e::population::{
    manifest_hash, office_workload, parse, scenario, seed_of, with_aqm, MANIFEST,
};
use peerdesk_e2e::world;

fn main() -> ExitCode {
    let mut out = None;
    let mut manifest = MANIFEST.to_owned();
    let mut aqm = None;
    let mut tag = None;
    let mut seeds = None;
    let mut args = std::env::args().skip(1);
    let mut err = std::io::stderr().lock();
    while let Some(a) = args.next() {
        let v = args.next();
        match (a.as_str(), v) {
            ("--out", Some(v)) => out = Some(v),
            ("--manifest", Some(v)) => match std::fs::read_to_string(&v) {
                Ok(t) => manifest = t,
                Err(e) => {
                    let _ = writeln!(err, "读不出清单 {v}：{e}");
                    return ExitCode::from(2);
                }
            },
            ("--aqm", Some(v)) => {
                aqm = match v.as_str() {
                    "half" => Some(AqmMix::Half),
                    "never" => Some(AqmMix::Never),
                    "always" => Some(AqmMix::Always),
                    _ => None,
                }
            }
            ("--tag", Some(v)) => tag = Some(v),
            ("--seeds", Some(v)) => seeds = v.parse::<u64>().ok(),
            (other, _) => {
                let _ = writeln!(
                    err,
                    "不认识的参数 {other}\n用法：population --out <目录> [--manifest 清单] [--aqm half|never|always] [--tag 标签] [--seeds N]"
                );
                return ExitCode::from(2);
            }
        }
    }
    let Some(out) = out else {
        let _ = writeln!(err, "要 --out <目录>");
        return ExitCode::from(2);
    };
    let mut cells = match parse(&manifest) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(err, "清单有错：{e}");
            return ExitCode::from(2);
        }
    };
    if let Some(mix) = aqm {
        cells = with_aqm(cells, mix);
    }
    if let Some(t) = &tag {
        cells.retain(|c| c.tags.iter().any(|x| x == t));
    }
    let dir = std::path::Path::new(&out);
    if let Err(e) = std::fs::create_dir_all(dir) {
        let _ = writeln!(err, "建不了目录 {out}：{e}");
        return ExitCode::from(2);
    }
    let mut index = String::from("world_hash,cell,k,seed,a,b,public,tags\n");
    let mut count = 0u64;
    for c in &cells {
        for k in 0..seeds.unwrap_or(c.seeds) {
            let s = scenario(c, k, office_workload());
            let text = match world::to_text(&s) {
                Ok(t) => t,
                Err(e) => {
                    let _ = writeln!(err, "{} 第 {k} 个写不出世界文件：{e:?}", c.name);
                    return ExitCode::FAILURE;
                }
            };
            let name = world::file_name(&text);
            if let Err(e) = std::fs::write(dir.join(&name), &text) {
                let _ = writeln!(err, "写不进 {name}：{e}");
                return ExitCode::FAILURE;
            }
            let (a, b, p) = c.types();
            index.push_str(&format!(
                "{},{},{k},{},{a},{b},{p},{}\n",
                world::hash(&text),
                c.name,
                seed_of(&c.name, k),
                c.tags.join(";")
            ));
            count += 1;
        }
    }
    let meta = format!(
        "manifest_hash {}\naqm {}\ntag {}\nseeds {}\nworlds {count}\ncells {}\n",
        manifest_hash(&manifest),
        aqm.map_or("清单里的", |m| match m {
            AqmMix::Half => "half",
            AqmMix::Never => "never",
            AqmMix::Always => "always",
        }),
        tag.as_deref().unwrap_or("全部"),
        seeds.map_or("清单里的".to_owned(), |n| n.to_string()),
        cells.len()
    );
    if std::fs::write(dir.join("index.csv"), index).is_err()
        || std::fs::write(dir.join("manifest.txt"), &meta).is_err()
    {
        let _ = writeln!(err, "写不进索引");
        return ExitCode::FAILURE;
    }
    let _ = writeln!(err, "{count} 个世界，{} 格 → {out}", cells.len());
    ExitCode::SUCCESS
}
