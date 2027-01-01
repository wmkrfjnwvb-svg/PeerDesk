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

fn assert_startup_blur_gate(file: &str, expected_name: &str, sharp_start: bool) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(WORLD_DIR)
        .join(file);
    let mut world =
        World::load(&path).unwrap_or_else(|error| panic!("读取固定启动世界失败：{error}"));
    world.scenario.sharp_start = sharp_start;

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
}

#[test]
fn zero_time_wan_clears_within_500ms_after_first_picture() {
    assert_startup_blur_gate("570d3221b31545d8.world", "wan-linux-zero-time", false);
}

#[test]
fn slow_software_wan_clears_within_500ms_after_first_picture() {
    assert_startup_blur_gate("cc66a4eff8ad467f.world", "wan-linux-slow-software", false);
}

/// 同样的世界和门槛，打开清晰起步（默认关，见 `MediaSender::set_sharp_start`）。
#[test]
fn zero_time_wan_starts_sharp_with_sharp_start() {
    assert_startup_blur_gate("570d3221b31545d8.world", "wan-linux-zero-time", true);
}

#[test]
fn slow_software_wan_starts_sharp_with_sharp_start() {
    assert_startup_blur_gate("cc66a4eff8ad467f.world", "wan-linux-slow-software", true);
}
