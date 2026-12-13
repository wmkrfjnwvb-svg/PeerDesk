//! 软件 H.264 首图和丢参考后同源 IDR 的独立对照，只输出数值。
#![allow(clippy::unwrap_used, clippy::print_stdout, clippy::print_stderr)]

use peerdesk_core::video::{FrameHeader, Pace, VideoDecoder, VideoEncoder};
use peerdesk_core::{temporal, Time};
use peerdesk_e2e::{luma_psnr, world::World, RealisticDesktop};
use peerdesk_media::{with_h264_encode_log, H264Decoder, H264Encoder, HardwareEncoder};
use std::path::Path;
use std::sync::Arc;

#[test]
fn narrow_clean_link_does_not_retransmit_the_first_picture() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("bench/user-startup-2026-12-10/worlds/9d01761e1ce7a25d.world");
    let result = World::load(&path).unwrap().run().unwrap();
    assert_eq!(result.bad, 0);
    assert_eq!(result.net.queue_dropped, 0);
    assert_eq!(result.retransmitted, 0);
    assert!(result
        .first_shown_psnr
        .is_some_and(|db| db.is_finite() && db >= 38.0));
}

fn software(_: u32, _: u32, _: u32, _: u64) -> Result<Box<dyn HardwareEncoder>, String> {
    Err("只测软件编码".to_owned())
}

#[test]
#[ignore = "独立回解 72 个软件 IDR，手动运行时加 --nocapture"]
fn measure_native_and_repair_idrs() {
    println!(
        "width,height,seed,native,same_qp,repair_bps,frame_id,qp,payload_bytes,db,temporal_db"
    );
    for (width, height, seed) in [
        (1440, 900, 1),
        (1440, 900, 2),
        (1439, 899, 1),
        (640, 360, 7),
    ] {
        let desktop = RealisticDesktop::new(width, height, seed).unwrap();
        let screen = desktop.screen();
        let source = Arc::new(screen.clone());
        for (native, same_qp) in [(false, false), (true, false), (true, true)] {
            for repair_bps in [629_760, 2_000_000, 8_000_000] {
                let mut encoder = H264Encoder::new(30).with_hardware(software);
                if native {
                    encoder = encoder.with_native_start();
                }
                let mut first_qp = None;
                let mut history = temporal::Source::default();
                let mut filter = temporal::Filter::default();
                for id in 1..=2 {
                    if id == 2 {
                        encoder.on_lost(1);
                        // 仅量一次同 QP 修复的实际成本，不改变生产修复策略。
                        if same_qp {
                            encoder.coarse_next(first_qp.unwrap());
                        }
                    }
                    let bps = if id == 1 { 629_760 } else { repair_bps };
                    encoder.set_pace(Pace {
                        at: Time(u64::from(id) * 100_000),
                        rate_bps: bps,
                        link_bps: bps,
                    });
                    let budget = usize::try_from(bps / (30 * 8)).unwrap();
                    let (frame, log) = with_h264_encode_log(|| {
                        encoder
                            .encode(id, screen, id == 1, budget)
                            .unwrap()
                            .unwrap()
                    });
                    eprint!("{log}");
                    assert!(frame.key);
                    if id == 1 {
                        first_qp = frame.qp;
                    } else if same_qp {
                        assert_eq!(frame.qp, first_qp);
                    }
                    assert_eq!(log.contains("source=native"), native && id == 1);
                    let (header, data) = FrameHeader::parse(&frame.payload).unwrap();
                    let mut decoder = H264Decoder::new().unwrap();
                    let rgb = decoder.decode(&header, data).unwrap().unwrap();
                    let db = luma_psnr(screen, rgb);
                    // 同一解码结果只在呈现端做对照，不进码流或解码参考。
                    let hint = history.for_frame(id, &source, Some(&frame));
                    let shown = filter.present(id, frame.key, hint, rgb);
                    let temporal_db = luma_psnr(screen, &shown);
                    if id == 1 || same_qp {
                        assert_eq!(db, temporal_db);
                    }
                    if native && id == 1 {
                        assert!(db.is_finite() && db >= 38.0);
                        assert!(log.contains(&format!("verified_db={db}")));
                    }
                    println!(
                        "{width},{height},{seed},{native},{same_qp},{repair_bps},{id},{},{},{db},{temporal_db}",
                        frame.qp.unwrap(),
                        frame.payload.len()
                    );
                }
            }
        }
    }
}

/// a9b6601 上的原始响应。固定触发时钟，不随候选第一次可见或清晰时刻平移。
#[test]
#[ignore = "实验合入门槛，启动时切窗已有退步。独立运行以保留全部反例"]
#[allow(clippy::panic)]
fn first_idr_must_not_delay_a_switch() {
    use peerdesk_e2e::{quality::Event, NetworkPlan};
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("bench/user-startup-2026-12-10/worlds/cd192d2ff9fc7564.world");
    let mut failed = Vec::new();
    for (start, bps, old_wait, old_clear) in [
        (60, 20_000_000, 525_159, Some(525_159)),
        (1, 20_000_000, 719_674, Some(2_834_126)),
        (1, 700_000, 687_994, None),
    ] {
        let mut scenario = World::load(&path).unwrap().scenario;
        scenario.trace = true;
        scenario.phases.first_mut().unwrap().frames = start;
        scenario.phases.last_mut().unwrap().frames = 299 - start;
        let NetworkPlan::Layout1(links) = &mut scenario.network else {
            panic!("固定回放的链路布局变化")
        };
        links.first_mut().unwrap().1.rate_bps = Some(bps);
        let out = peerdesk_e2e::run(&scenario).unwrap();
        assert_eq!(out.bad, 0);
        let events = out.quality.unwrap();
        let changed = events
            .iter()
            .find_map(|e| match e {
                Event::Source { source: 2, at_us } => Some(*at_us),
                Event::Source { .. } | Event::End { .. } | Event::Shown { .. } => None,
            })
            .unwrap();
        let mut shown = events.iter().filter_map(|e| match e {
            Event::Shown {
                captured_source: 2,
                at_us,
                psnr,
                ..
            } => Some((at_us - changed, *psnr)),
            Event::Source { .. } | Event::End { .. } | Event::Shown { .. } => None,
        });
        let wait = shown.clone().next();
        let clear = shown.find(|(_, db)| *db >= 38.0).map(|(t, _)| t);
        println!("idle_frames={start} rate_bps={bps} changed_us={changed} first={wait:?} clear_us={clear:?}");
        if wait.is_none_or(|(t, _)| t > old_wait)
            || old_clear.is_some_and(|old| clear.is_none_or(|t| t > old))
        {
            failed.push((start, bps));
        }
    }
    assert!(failed.is_empty(), "切窗延迟或清晰耗时退步 {failed:?}");
}

/// 首图网络收据可触发一次真正变清晰的补帧，旧参考的空更新不算。
#[test]
fn first_receipt_must_buy_an_actual_improvement() {
    use peerdesk_e2e::quality::Event;
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("bench/mmsys-startup/observations/replay-4fc78650/drops/427b0e6a4249c398.world");
    let mut world = World::load(&path).unwrap();
    world.scenario.trace = true;
    let (result, log) = with_h264_encode_log(|| world.run().unwrap());
    let mut pictures = result.quality.unwrap().into_iter().filter_map(|e| match e {
        Event::Shown {
            source: 1,
            captured_source: 1,
            at_us,
            psnr,
            ..
        } => Some((at_us, psnr)),
        Event::Shown { .. } | Event::End { .. } | Event::Source { .. } => None,
    });
    let first = pictures.next().unwrap();
    assert!(first.0 <= 3_000_000 && first.1 >= 36.0);
    assert!(pictures
        .clone()
        .any(|(at, db)| at > first.0 && db > first.1));
    assert!(
        pictures.all(|(_, db)| db >= 36.0),
        "已显示的细化帧缺回执后又回落"
    );
    assert_eq!(log.matches("source=first_receipt").count(), 1);
    assert_eq!(result.bad, 0);
}

/// 现场重算一次细化的适用域。小 P 后有新细字、切窗、丢参考或额度失效都不能沿用。
#[test]
fn measured_refinement_is_fresh_static_and_once_only() {
    use peerdesk_e2e::Action::{Idle, Switching, Typing};
    for (action, elapsed, link, stale, lost, expected) in [
        (Idle, 200_000, 700_000, false, false, 1),
        (Idle, 200_001, 700_000, false, false, 0),
        (Idle, 166_665, 100_000, false, false, 0),
        (Idle, 166_665, 700_000, true, false, 0),
        (Idle, 166_665, 700_000, false, true, 0),
        (Typing, 166_665, 700_000, false, false, 0),
        (Switching, 166_665, 700_000, false, false, 0),
    ] {
        let mut scene = RealisticDesktop::new(1440, 900, 1).unwrap();
        let mut enc = H264Encoder::new(30)
            .with_hardware(software)
            .with_native_start();
        let (_, log) = with_h264_encode_log(|| {
            for id in 1..=4 {
                let changed = if id == 3 {
                    if lost {
                        enc.on_lost(2);
                    }
                    enc.set_rate_stale(stale);
                    let changed = scene.step(action).unwrap();
                    assert_eq!(changed, action != Idle);
                    changed
                } else {
                    assert!(!scene.step(Idle).unwrap());
                    id == 1
                };
                let at = match id {
                    1 => 0,
                    2 => 1_000_000,
                    3 => 1_000_000 + elapsed,
                    _ => 1_000_000 + elapsed + 166_665,
                };
                enc.set_pace(Pace {
                    at: Time(at),
                    rate_bps: 462_960,
                    link_bps: if id == 3 { link } else { 700_000 },
                });
                enc.set_first_receipt((id == 2).then_some(28_656));
                let frame = enc.encode(id, scene.screen(), changed, 2411).unwrap();
                if id == 3 && expected == 1 {
                    let frame = frame.unwrap();
                    assert_eq!(frame.qp, Some(23));
                    assert!(frame.payload.len() <= 2411);
                }
            }
        });
        assert_eq!(log.matches("source=first_receipt").count(), 1);
        assert_eq!(
            log.matches("source=measured_step").count(),
            expected,
            "{action:?} {elapsed} {link} {stale} {lost}"
        );
    }
}
