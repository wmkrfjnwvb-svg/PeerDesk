//! 这些世界在起步阶段没有配置随机丢包，却会因发送过快及晚到反馈反复重传。
//! 只验首图因果链。整场流量、画质、帧率和交互延迟仍需按阶段独立比较。
use peerdesk_core::media::FlightPolicy;
use peerdesk_e2e::{world::World, LayerMode, Startup, SHARP_DB};
use std::path::Path;

const CASES: [(&str, &str); 5] = [
    ("ms24-03729", "5ff7e54a9a74696a"),
    ("ms24-04439", "8ee72117bf520179"),
    ("ms24-05536", "db41ee58fc056481"),
    ("ms24-05846", "3b8e1e482a18e2fe"),
    ("ms24-07647", "70930cd8ac4725ea"),
];

#[test]
fn initial_queue_and_delayed_reports_do_not_bury_the_first_picture(
) -> Result<(), Box<dyn std::error::Error>> {
    for (case, hash) in CASES {
        let file = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("bench/mmsys-startup/fixtures")
            .join(format!("{hash}.world"));
        let world = World::load(&file)?;
        assert_eq!(world.hash, hash);
        assert!(world.scenario.name.starts_with(case));
        for (layer, qp) in [(LayerMode::Continuous, 28), (LayerMode::CheckedRamp, 30)] {
            let result = world.run_startup(Startup {
                qp,
                layer,
                main_cabac: true,
                early_feedback: Some(FlightPolicy::ArrivalClock),
            })?;
            let ms = result.first_picture_ms.ok_or("没有可见首图")?;
            let score = result.first_shown_psnr.ok_or("首幅无实测画质")?;
            let phase = result.phases.first().ok_or("缺少静止段")?;
            assert_eq!(result.bad, 0, "{case} {layer:?}");
            assert!((0.0..=3000.0).contains(&ms), "{case} {layer:?} {ms} ms");
            assert!(
                score.is_finite() && score >= SHARP_DB,
                "{case} {layer:?} {score} dB"
            );
            assert_eq!(phase.sharp_ms, Some(ms), "{case} {layer:?}");
            assert!(
                phase.shown_psnr_p10 >= SHARP_DB && phase.end_psnr >= SHARP_DB,
                "{case} {layer:?} P10 {} 末幅 {}",
                phase.shown_psnr_p10,
                phase.end_psnr
            );
            assert_eq!(phase.blurry_ms, 0.0, "{case} {layer:?}");
        }
    }
    Ok(())
}
