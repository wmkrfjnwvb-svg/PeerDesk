//! 一场会话只计一次反向字节。与逐阶段显示数据按世界哈希关联，不能按阶段重复累加。
use peerdesk_e2e::{
    run_with_reports,
    world::{env_conflict, World},
    Outcome, PeerReports,
};
use std::io::{self, Write};

pub const HEADER: &str = "world_hash,offered,completed,unfinished,queue_max_us,reverse_bytes,extra_bytes,reports,accepted,ignored,rejected";

pub fn record(
    world: &World,
    output: &mut impl Write,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    if let Some(why) = env_conflict(&world.scenario) {
        return Err(why.into());
    }
    let (out, totals) = run_with_reports(&world.scenario)?;
    write(output, &world.hash, &out, totals)?;
    Ok(out)
}

fn write(
    output: &mut impl Write,
    hash: &str,
    out: &Outcome,
    reports: PeerReports,
) -> io::Result<()> {
    let records = &out.decode.records;
    let completed = records.iter().filter(|r| r.completed).count();
    let waiting = out.decode.unfinished.len();
    let longest = records
        .iter()
        .map(|r| r.started.since(r.enqueued))
        .max()
        .unwrap_or_default();
    writeln!(
        output,
        "{hash},{},{completed},{waiting},{longest},{},{},{},{},{},{}",
        completed + waiting,
        reports.reverse_bytes,
        reports.extra_bytes,
        reports.sent,
        reports.accepted,
        reports.ignored,
        reports.rejected
    )
}
