//! 旧的 500 ms 模糊期和首图门槛同时检查。仿真从媒体会话开始，
//! 只能证伪 1 秒目标。通过后还需实测点击到呈现的完整耗时和静态结构细节。
//!
//! 直接读取既有 H.264 世界并运行真实编码、解码；清晰度来自解码图像，
//! 不使用请求 QP 或分辨率变化事件代替画质判断。
#![allow(clippy::panic, clippy::unwrap_used)]

use std::path::Path;

use peerdesk_e2e::{world::World, Action, CodecKind};

const MAX_BLUR_AFTER_FIRST_PICTURE_MS: f64 = 500.0;
const MAX_STARTUP_MS: f64 = 1000.0;

fn clear_first_picture(at_ms: f64, psnr: Option<f64>) -> bool {
    (0.0..=MAX_STARTUP_MS).contains(&at_ms)
        && psnr.is_some_and(|db| db.is_finite() && db >= peerdesk_e2e::SHARP_DB)
}

#[test]
fn first_picture_requires_measured_pixels_and_includes_the_deadline() {
    let sharp = peerdesk_e2e::SHARP_DB;
    assert!(clear_first_picture(1000.0, Some(sharp)));
    assert!(!clear_first_picture(1000.001, Some(sharp)));
    assert!(!clear_first_picture(100.0, Some(sharp - 0.001)));
    assert!(!clear_first_picture(100.0, None));
    assert!(!clear_first_picture(100.0, Some(f64::NAN)));
    assert!(!clear_first_picture(f64::NAN, Some(sharp)));
}
const WORLD_DIR: &str = "bench/user-startup-2026-12-10/worlds";

fn assert_startup_blur_gate(file: &str, expected_name: &str, end_floor: f64, bytes_limit: u64) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(WORLD_DIR)
        .join(file);
    let world = World::load(&path).unwrap_or_else(|error| panic!("读取固定启动世界失败：{error}"));

    assert_eq!(world.scenario.name, expected_name, "启动世界名称改变");
    assert_eq!(world.scenario.width, 1440, "启动世界宽度改变");
    assert_eq!(world.scenario.height, 900, "启动世界高度改变");
    assert_eq!(world.scenario.codec, CodecKind::H264, "必须使用真实 H.264");
    assert_eq!(world.scenario.phases.len(), 1, "本门槛只处理固定静止阶段");
    let scenario_phase = world
        .scenario
        .phases
        .first()
        .unwrap_or_else(|| panic!("固定启动世界缺少阶段"));
    assert_eq!(scenario_phase.action, Action::Idle, "启动阶段必须静止");

    let outcome = world
        .run()
        .unwrap_or_else(|error| panic!("运行固定启动世界失败：{error}"));
    assert_eq!(outcome.bad, 0, "真实解码出现失败帧");
    assert_eq!(outcome.phases.len(), 1, "结果阶段数与固定世界不一致");

    let first_picture_ms = outcome
        .first_picture_ms
        .unwrap_or_else(|| panic!("没有实际显示的首帧"));
    assert!(
        first_picture_ms.is_finite(),
        "首帧显示时间不是有限数：{first_picture_ms} ms"
    );

    let first_phase = outcome
        .phases
        .first()
        .unwrap_or_else(|| panic!("结果缺少静止阶段"));
    let first_clear_ms = first_phase
        .sharp_ms
        .unwrap_or_else(|| panic!("静止阶段没有达到亮度 PSNR 清晰标准的显示帧"));
    assert!(
        first_clear_ms.is_finite(),
        "首次清晰时间不是有限数：{first_clear_ms} ms"
    );

    let blur_after_first_picture_ms = first_clear_ms - first_picture_ms;
    assert!(
        blur_after_first_picture_ms.is_finite() && blur_after_first_picture_ms >= 0.0,
        "首帧到清晰的间隔无效：A={first_picture_ms} ms，C={first_clear_ms} ms，B={blur_after_first_picture_ms} ms"
    );
    let first_db = outcome.first_shown_psnr;
    assert!(
        blur_after_first_picture_ms < MAX_BLUR_AFTER_FIRST_PICTURE_MS
            && clear_first_picture(first_picture_ms, first_db)
            && first_clear_ms == first_picture_ms,
        "首图 {first_picture_ms} ms，亮度 {first_db:?} dB，首次清晰 {first_clear_ms} ms，模糊期 {blur_after_first_picture_ms} ms。首图须在 1 秒内清晰，原模糊期上限仍为严格小于 500 ms"
    );
    // dcc89f41 原样回放。首幅变清晰不能牺牲停留后的文字精度，也不能挪用额外流量。
    assert!(
        first_phase.end_psnr.is_finite() && first_phase.end_psnr >= end_floor,
        "静止结束时亮度 PSNR {} dB，低于原值 {end_floor} dB",
        first_phase.end_psnr
    );
    assert!(
        outcome.sent_bytes <= bytes_limit,
        "传输 {} 字节，超过原值 {bytes_limit}",
        outcome.sent_bytes
    );
}

#[test]
fn zero_time_wan_clears_within_500ms_after_first_picture() {
    assert_startup_blur_gate(
        "570d3221b31545d8.world",
        "wan-linux-zero-time",
        43.760_892_001_508_79,
        1_075_249,
    );
}

#[test]
fn slow_software_wan_clears_within_500ms_after_first_picture() {
    assert_startup_blur_gate(
        "cc66a4eff8ad467f.world",
        "wan-linux-slow-software",
        44.990_569_504_908_55,
        1_120_217,
    );
}

#[test]
fn a_window_switch_after_the_clear_picture_preserves_the_old_response_and_detail() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(WORLD_DIR)
        .join("cd192d2ff9fc7564.world");
    let world = World::load(&path).unwrap();
    assert_eq!(
        world.scenario.name,
        "wan-linux-slow-software-postvisible-switch"
    );
    let outcome = world.run().unwrap();
    assert_eq!(outcome.bad, 0);
    let first = outcome.first_picture_ms.unwrap();
    assert!(clear_first_picture(first, outcome.first_shown_psnr));
    assert_eq!(outcome.phases.first().unwrap().sharp_ms, Some(first));
    let after = outcome.phases.last().unwrap();
    assert!(after.sharp_ms.is_some_and(|ms| ms <= 491.826));
    assert!(after.end_psnr >= 44.848_013_751_567_42);
    assert!(outcome.max_wait_ms <= 525.159);
    assert!(outcome.freezes <= 1);
    assert!(outcome.sent_bytes <= 1_519_950);
}

#[test]
fn a_slow_encoder_on_the_narrow_link_still_has_a_bounded_clear_picture() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(WORLD_DIR)
        .join("9d01761e1ce7a25d.world");
    let world = World::load(&path).unwrap();
    assert_eq!(world.scenario.name, "narrow-linux-slow-software");
    let outcome = world.run().unwrap();
    assert_eq!(outcome.bad, 0);
    let first = outcome.first_picture_ms.unwrap();
    assert!((0.0..=3000.0).contains(&first));
    assert!(outcome
        .first_shown_psnr
        .is_some_and(|db| db.is_finite() && db >= peerdesk_e2e::SHARP_DB));
    assert_eq!(outcome.phases.first().unwrap().sharp_ms, Some(first));
    assert!(outcome.sent_bytes <= 432_808);
}

#[test]
fn narrow_startup_survives_encoder_and_link_jitter_without_queue_loss() {
    // 6a763df1 在同一个 700 kbps 世界仅改变种子，12 次中 5 次未赶上 3 秒。
    // 原始种子仍由上面的固定世界测试单独检查。对每次回放独立断言，不比较均值。
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(WORLD_DIR)
        .join("9d01761e1ce7a25d.world");
    let mut world = World::load(&path).unwrap();
    let prior_bytes = [
        366_344, 324_826, 368_583, 323_797, 360_392, 332_115, 367_064, 360_592, 362_326, 359_782,
        358_440, 346_590,
    ];
    for (seed, ceiling) in (1..).zip(prior_bytes) {
        world.scenario.seed = seed;
        let outcome = world.run().unwrap();
        let first = outcome.first_picture_ms.unwrap();
        let db = outcome.first_shown_psnr.unwrap();
        assert!(
            (0.0..=3000.0).contains(&first),
            "seed={seed} 首图 {first} ms"
        );
        assert!(
            db.is_finite() && db >= peerdesk_e2e::SHARP_DB,
            "seed={seed} 首图 {db} dB"
        );
        assert_eq!(
            outcome.phases.first().unwrap().sharp_ms,
            Some(first),
            "seed={seed}"
        );
        assert_eq!(outcome.bad, 0, "seed={seed}");
        assert_eq!(outcome.tally.rate_cuts, 0, "seed={seed}");
        assert!(outcome.tally.rate_time_p5_bps >= 700_000, "seed={seed}");
        assert!(outcome.tally.rate_time_p50_bps >= 700_000, "seed={seed}");
        assert_eq!(outcome.net.queue_dropped, 0, "seed={seed}");
        assert_eq!(outcome.retransmitted, 0, "seed={seed}");
        assert!(
            outcome.sent_bytes <= ceiling,
            "seed={seed} 发送 {} B",
            outcome.sent_bytes
        );
    }
}
