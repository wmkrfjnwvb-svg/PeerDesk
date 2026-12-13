//! 仿真专用。用相同的 H.264 软件提交历史测一次细化的体积，不改变原会话。
//! 参数为世界文件及副本数。实际拦截数超过副本数时整次无效。
//! 时间只用于匹配原会话的事件，运行耗时不能和普通模式比较。
use peerdesk_e2e::{fingerprint, world::World, CodecKind};
use peerdesk_media::refine_audit::capture;
use std::io::{self, Write};
use std::path::Path;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [path, copies] = args.as_slice() else {
        return Err("用法 refine_cost <世界文件> <副本数>".into());
    };
    let copies = copies.parse::<usize>().map_err(|e| e.to_string())?;
    let mut world = World::load(Path::new(path)).map_err(|e| e.to_string())?;
    let session = &mut world.scenario;
    if session.codec != CodecKind::H264 {
        return Err("只接受真实软件 H.264 世界".into());
    }
    session.trace = true;
    session.trace_departures = true;
    session.temporal = true;
    let (out, steps) = capture(copies, || peerdesk_e2e::run(session))?;
    let digest = fingerprint(&out.map_err(|e| e.to_string())?);
    writeln!(io::stderr().lock(), "{digest:016x}").map_err(|e| e.to_string())?;
    let mut csv = io::stdout().lock();
    writeln!(
        csv,
        "fingerprint,frame_id,at_us,submitted,trial_qp,limit,estimate,actual,key"
    )
    .map_err(|e| e.to_string())?;
    for s in steps {
        writeln!(
            csv,
            "{digest:016x},{},{},{},{},{},{},{},{}",
            s.frame_id, s.at_us, s.submitted, s.qp, s.limit, s.estimate, s.bytes, s.key
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}
