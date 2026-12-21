//! Export source scenarios only. Never invoke a benchmark, codec, or test body.
//! A shared-flow RFC case has one row per original pair and one common group ID.
//! A one-peer runner cannot claim a pass for these rows.

#![cfg(not(test))]
// Import the original fixture constructors, including those of ignored tests.
// Test-only assertions in these files are excluded by rustc.
#![allow(dead_code, unused_imports)]

#[path = "../tests/encode_completion_clock.rs"]
mod encode;
#[path = "../tests/l0.rs"]
mod l0;
#[path = "../tests/lan_replica.rs"]
mod lan;
#[path = "../tests/loss_sweep.rs"]
mod loss;
#[path = "../tests/e2e.rs"]
mod office;
#[path = "../tests/record.rs"]
mod record;
#[path = "../tests/population.rs"]
#[allow(clippy::unwrap_used)]
mod smoke;

use std::error::Error;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use peerdesk_core::adaptive::Profile;
use peerdesk_e2e::population::{office_workload, parse, scenario, MANIFEST, STRESS};
use peerdesk_e2e::rfc8867::{cases, ceiling_case, truncated, with_size, Case};
use peerdesk_e2e::{world, Scenario};

type Export = Result<(), Box<dyn Error>>;

struct Inventory {
    out: PathBuf,
    index: fs::File,
}

impl Inventory {
    fn write(&mut self, suite: &str, case: &str, s: &Scenario, group: &str) -> Export {
        if case.contains(['\n', '\r', '\t']) || case.is_empty() {
            return Err("invalid scenario ID".into());
        }
        // Scenario::new/fixed use 480x272 only to speed up debug test runs.
        // The release corpus uses 1280x720. Pick that size before computing the
        // world identity, leaving explicitly sized workloads and RFC pairs intact.
        let release;
        let input = if cfg!(debug_assertions) && (s.width, s.height) == (480, 272) {
            release = Scenario {
                width: 1280,
                height: 720,
                ..s.clone()
            };
            &release
        } else {
            s
        };
        let contents = world::to_text(input)?;
        let key = world::hash(&contents);
        let dir = self.out.join(suite);
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{key}.world"));
        if path.exists() {
            if fs::read_to_string(path)? != contents {
                return Err("world hash collision".into());
            }
        } else {
            fs::write(path, contents)?;
        }
        writeln!(self.index, "{suite}\t{case}\t{key}\t{}\t{group}", s.seed)?;
        Ok(())
    }

    fn single(&mut self, suite: &str, case: &str, s: &Scenario) -> Export {
        self.write(suite, case, s, "-")
    }

    fn multi(&mut self, suite: &str, c: Case) -> Export {
        let n = c.multi.pairs.len();
        if n == 0 {
            return Err(format!("{} has no media", c.id).into());
        }
        let seed = c.multi.seed;
        for (i, p) in c.multi.pairs.into_iter().enumerate() {
            let mut s = p.scenario;
            s.network = c.multi.network.clone();
            let key = format!("{}/{seed}/pair-{i}", c.id);
            // Do not use the media seed to drive the physical network.
            let group = format!(
                "{}|{seed}|{n}|{}|{}|{}|{}",
                c.id, p.start_us, p.reverse, p.extra_delay_us, c.duration_us
            );
            self.write(suite, &key, &s, &group)?;
        }
        Ok(())
    }

    fn export(&mut self) -> Export {
        for (name, s) in office::scenarios() {
            self.single("e2e", name, &s)?;
        }
        for (name, scenarios) in [("l0", l0::scenarios()), ("record", record::scenarios())] {
            for s in scenarios {
                self.single(name, &s.name, &s)?;
            }
        }
        self.single("encode-clock", "completion", &encode::scenario())?;
        for (name, profile) in [("stable", Profile::STABLE), ("wireless", Profile::WIRELESS)] {
            for pct in loss::LOSSES {
                self.single(
                    "loss-sweep",
                    &format!("{name}/{pct}"),
                    &loss::scenario(pct, profile),
                )?;
            }
        }
        for seed in 1..=12 {
            for cross in [true, false] {
                self.single(
                    "lan-replica",
                    &format!("cross-{cross}/{seed}"),
                    &lan::scenario(seed, cross, 164_000_000),
                )?;
            }
        }
        for c in smoke::smoke_cells() {
            self.single("a3-ci", &c.name, &scenario(&c, 0, smoke::short_workload()))?;
        }
        for (suite, manifest) in [("a3", MANIFEST), ("a3-stress", STRESS)] {
            for c in parse(manifest)? {
                for k in 0..c.seeds {
                    let s = scenario(&c, k, office_workload());
                    self.single(suite, &format!("{}/{k}", c.name), &s)?;
                    if k == 0 && suite == "a3" {
                        self.single("pop94", &c.name, &s)?;
                    }
                }
            }
        }
        for seed in 1..=12 {
            for case in cases(seed).into_iter().chain([ceiling_case(seed)]) {
                if seed == 1 {
                    self.multi("rfc8867-ci", truncated(case.clone(), 10))?;
                }
                if case.id.starts_with("5.1") {
                    self.multi("rfc8867-720", with_size(case.clone(), 1280, 720))?;
                }
                self.multi("rfc8867", case)?;
            }
        }
        Ok(())
    }
}

fn main() -> Export {
    let out: PathBuf = std::env::args_os()
        .nth(1)
        .ok_or("rtc_export NEW_DIRECTORY")?
        .into();
    if std::env::vars_os().any(|(k, _)| {
        let name = k.to_string_lossy();
        name.starts_with("PEERDESK_") && !name.starts_with("PEERDESK_RTC_")
    }) {
        return Err("export with a clean PEERDESK_* environment".into());
    }
    fs::create_dir(&out)?;
    let mut index = fs::File::create(out.join("index.tsv"))?;
    writeln!(index, "suite\tcase\thash\tseed\tshared")?;
    Inventory { out, index }.export()
}
