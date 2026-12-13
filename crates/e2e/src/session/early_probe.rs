//! 单组先探测的反例。仅在测试模块中注入，不修改产品或正常仿真的调度。
#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;
use peerdesk_core::cc::probe::{ProbeCluster, PROBE_PACKET_BYTES};
use std::path::Path as FilePath;

fn early(s: &Scenario) -> Outcome {
    assert!(s.codec == CodecKind::H264 && s.probe_ids && s.start_probe);
    let NetworkPlan::Layout1(links) = &s.network else {
        panic!("只重放布局一");
    };
    let spec = Spec {
        motion: None,
        s,
        start: Time::ZERO,
        reverse: false,
        extra: 0,
    };
    let mut pair = Pair::new(&spec, 0, false).unwrap();
    assert!(pair.tx.start_probing());
    // 与 MediaSender::start_cluster 首组同一尺寸和速度。用独立组号，避免冒充
    // 正在等待的常规起步探测，仍走真实节奏器、接收报告和带宽估计。
    let target_bps = pair.tx.rate_bps().saturating_mul(4).min(s.max_bps);
    let bytes = target_bps.saturating_mul(30_000) / 8_000_000;
    let packets = u32::try_from(bytes / u64::from(PROBE_PACKET_BYTES))
        .unwrap()
        .max(16);
    pair.pacer.push_probe(ProbeCluster {
        id: 1,
        target_bps,
        packets,
    });
    let mut out = drive_pairs(
        Shared::new(Net::new(s.seed), vec![0]),
        Steps::new(links.clone()),
        vec![pair],
    )
    .unwrap();
    out.pop().unwrap().outcome
}

#[test]
fn first_probe_is_counted_in_full() {
    let path = FilePath::new(env!("CARGO_MANIFEST_DIR"))
        .join("bench/user-startup-2026-12-10/worlds/cd192d2ff9fc7564.world");
    let mut s = world::World::load(&path).unwrap().scenario;
    s.phases.truncate(1);
    s.phases.first_mut().unwrap().frames = 10;
    assert_eq!(run(&s).unwrap().probes.run_bytes, 0);
    let result = early(&s);
    assert_eq!(result.probes.run_bytes, 16 * 1200);
}

#[test]
#[ignore = "按给定的合成世界，输出常规与提前一组探测的双轨迹"]
fn measure_prepublication_probe() {
    let input = std::env::var_os("PEERDESK_PROBE_WORLD").unwrap();
    let root = std::path::PathBuf::from(std::env::var_os("PEERDESK_PROBE_OUT").unwrap());
    let mut s = world::World::load(FilePath::new(&input)).unwrap().scenario;
    assert_eq!(s.codec, CodecKind::H264);
    s.trace = true;
    s.trace_departures = true;
    std::fs::create_dir(&root).unwrap();
    for (name, outcome) in [("plain", run(&s).unwrap()), ("probe", early(&s))] {
        let dir = root.join(name);
        std::fs::create_dir(&dir).unwrap();
        let file =
            |name: &str| std::io::BufWriter::new(std::fs::File::create(dir.join(name)).unwrap());
        let path = outcome.frame_path.unwrap();
        let log = path.departures.as_ref().unwrap();
        path.write(file("frames.csv")).unwrap();
        log.write(file("pacing.csv")).unwrap();
        log.write_arrivals(file("arrivals.csv")).unwrap();
        log.write_opportunities(file("opportunities.csv")).unwrap();
        log.receipts.write_feedback(file("feedback.csv")).unwrap();
        log.debug.write(file("debug.csv")).unwrap();
        std::fs::write(dir.join("trace.txt"), outcome.trace.join("\n")).unwrap();
        assert_eq!(outcome.bad, 0);
    }
}
