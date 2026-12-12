//! 在原有 150 kbps 发送上限与滚动时间窗上，比较独立 IDR 和附带颜色索引的实验。
//! 每个 QP 都运行完整会话，不按第一幅图像的好坏筛选输出。
use peerdesk_core::media::FlightPolicy;
use peerdesk_e2e::{run_startup, Action, CodecKind, LayerMode, Phase, Scenario, Startup};
use std::io::{self, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut out = io::stdout().lock();
    writeln!(out,"seed,width,height,cap_bps,arm,qp,first_ms,first_db,scroll_shown,scroll_p10_db,scroll_blurry_ms,idle_end_db,bytes,errors")?;
    for arg in std::env::args().skip(1) {
        let seed = arg.parse::<u64>()?;
        let mut scenario = Scenario::new(
            "clarity-low",
            vec![
                Phase {
                    action: Action::Idle,
                    frames: 30,
                },
                Phase {
                    action: Action::Scrolling,
                    frames: 60,
                },
                Phase {
                    action: Action::Idle,
                    frames: 30,
                },
            ],
        );
        scenario.codec = CodecKind::H264;
        scenario.seed = seed;
        scenario.start_bps = 150_000;
        scenario.max_bps = 150_000;
        for (arm, palette, main_cabac, qps) in [
            ("verified-ramp", true, true, &[30][..]),
            ("verified-layer", true, true, &[30][..]),
            ("carry", true, true, &[30, 28, 25][..]),
            ("idr", false, false, &[25, 24][..]),
            ("palette", true, false, &[30, 29, 28, 27, 26, 25, 24][..]),
            (
                "palette-cabac",
                true,
                true,
                &[30, 29, 28, 27, 26, 25, 24][..],
            ),
        ] {
            for &qp in qps {
                let experiment = Startup {
                    qp,
                    layer: match arm {
                        "verified-layer" => LayerMode::Checked,
                        "verified-ramp" => LayerMode::CheckedRamp,
                        "carry" => LayerMode::Continuous,
                        _ if palette => LayerMode::First,
                        _ => LayerMode::Off,
                    },
                    main_cabac,
                    early_feedback: Some(FlightPolicy::Windowed),
                };
                let result = run_startup(&scenario, experiment)?;
                let [_, scroll, end] = result.phases.as_slice() else {
                    return Err("回放阶段丢失".into());
                };
                let value = |x: Option<f64>| x.map_or_else(|| "NA".to_owned(), |v| v.to_string());
                writeln!(
                    out,
                    "{seed},{},{},{},{arm},{qp},{},{},{},{},{},{},{},{}",
                    scenario.width,
                    scenario.height,
                    scenario.max_bps,
                    value(result.first_picture_ms),
                    value(result.first_shown_psnr),
                    scroll.frames_shown,
                    scroll.shown_psnr_p10,
                    scroll.blurry_ms,
                    end.end_psnr,
                    result.sent_bytes,
                    result.bad
                )?;
            }
        }
    }
    Ok(())
}
