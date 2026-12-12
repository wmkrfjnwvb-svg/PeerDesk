//! 额外验收低容量和首图后切换内容。原有宽带首图与首个关键帧探测许可测试照常执行。
#![cfg(feature = "clear-start")]
#![allow(clippy::unwrap_used)]

use peerdesk_e2e::{world::World, CodecKind, SHARP_DB};
use std::path::Path;

fn measured_start(filename: &str, name: &str, deadline_ms: f64) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("bench/user-startup-2026-12-10/worlds")
        .join(filename);
    let world = World::load(&path).unwrap();
    assert_eq!(world.scenario.name, name);
    assert_eq!(world.scenario.codec, CodecKind::H264);
    assert_eq!((world.scenario.width, world.scenario.height), (1440, 900));
    let result = world.run().unwrap();
    assert_eq!(result.bad, 0);
    let first = result.first_picture_ms.unwrap();
    let score = result.first_shown_psnr.unwrap();
    let sharp = result.phases.first().unwrap().sharp_ms.unwrap();
    assert!(
        (0.0..=deadline_ms).contains(&first),
        "{name} first {first} ms"
    );
    assert!(
        score.is_finite() && score >= SHARP_DB,
        "{name} PSNR {score} dB"
    );
    assert_eq!(first, sharp);
}

#[test]
fn limited_capacity_keeps_the_original_first_picture_sharp() {
    measured_start(
        "9d01761e1ce7a25d.world",
        "narrow-linux-slow-software",
        3000.0,
    );
}

#[test]
fn switching_after_the_first_picture_keeps_the_broadband_deadline() {
    measured_start(
        "cd192d2ff9fc7564.world",
        "wan-linux-slow-software-postvisible-switch",
        1000.0,
    );
}

/// 每次改变首图编码，都要核对离线容量计算使用的净载荷。
#[test]
fn recorded_payload_matches_the_startup_capacity_model() {
    use peerdesk_core::{record::Recording, video::FRAME_HEADER_LEN};
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("bench/user-startup-2026-12-10/worlds/9d01761e1ce7a25d.world");
    let world = World::load(&file).unwrap();
    let (_, bytes) = peerdesk_e2e::run_recorded(&world.scenario).unwrap();
    let record = Recording::parse(&bytes).unwrap();
    let (at, frame) = record
        .frames()
        .find(|(_, f)| f.sent_bytes().is_some())
        .unwrap();
    assert_eq!(at, 112_650);
    assert_eq!(frame.frame_id, 1);
    let len = usize::try_from(frame.sent_bytes().unwrap()).unwrap();
    assert_eq!(len, 227_436 + FRAME_HEADER_LEN);
}
