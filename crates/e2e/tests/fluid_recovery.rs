//! 前六秒仅 2 kbps。验证带宽恢复后能否继续传完首图。仍须在三秒报表中列作失败。
use peerdesk_core::media::FlightPolicy;
use peerdesk_e2e::{world::World, LayerMode, Startup, SHARP_DB};
use std::path::Path;

const RECOVERIES: [(&str, &str); 4] = [
    ("ms24-00859", "76fbb9374d825184"),
    ("ms24-02806", "dd152a4ce79a4b94"),
    ("ms24-04305", "ca82bd8385b04a15"),
    ("ms24-04694", "a0ceccb82c1e6f65"),
];

#[test]
fn unfinished_first_picture_resumes_without_restarting_the_session_clock(
) -> Result<(), Box<dyn std::error::Error>> {
    for (case, hash) in RECOVERIES {
        let file = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("bench/mmsys-startup/fixtures")
            .join(format!("{hash}.world"));
        let world = World::load(&file)?;
        assert_eq!(world.hash, hash);
        assert!(world.scenario.name.starts_with(case));
        let startup = Startup {
            qp: 30,
            layer: LayerMode::CheckedRamp,
            main_cabac: true,
            early_feedback: Some(FlightPolicy::ArrivalClock),
        };
        let result = world.run_startup_model(startup, true)?;
        let ms = result.first_picture_ms.ok_or("恢复后仍无画面")?;
        let score = result.first_shown_psnr.ok_or("缺少实际首幅画质")?;
        let phase = result.phases.first().ok_or("缺少静止段")?;
        assert!((6000.0..10000.0).contains(&ms), "{case} {ms} ms");
        assert_eq!(phase.sharp_ms, Some(ms), "{case}");
        assert_eq!(result.bad, 0, "{case}");
        for measured in [score, phase.shown_psnr_p10, phase.end_psnr] {
            assert!(
                measured.is_finite() && measured >= SHARP_DB,
                "{case} {measured} dB"
            );
        }
        assert_eq!(phase.blurry_ms, 0.0, "{case}");
    }
    Ok(())
}
