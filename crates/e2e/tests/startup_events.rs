//! 反馈可能很迟或根本不到。决策时间只取自发送端自己的时钟。
use peerdesk_core::{media::FlightPolicy, sim::Link};
use peerdesk_e2e::{run_startup, Action, NetworkPlan, Phase, Scenario, Startup};

#[test]
fn startup_trace_survives_missing_feedback_and_keeps_encode_completion_time(
) -> Result<(), peerdesk_core::Error> {
    for up in [true, false] {
        let mut s = Scenario::fixed(
            "first-flight-clock",
            vec![Phase {
                action: Action::Idle,
                frames: 15,
            }],
        );
        s.width = 320;
        s.height = 240;
        s.encode_time =
            peerdesk_e2e::encode_time::EncodeTime::Openh264Office { median_us: 150_000 };
        s.network = NetworkPlan::Layout1(vec![(
            0,
            Link {
                delay_us: 90_000,
                up,
                ..Link::lan()
            },
        )]);
        let policy = Startup {
            qp: 24,
            early_feedback: Some(FlightPolicy::Wire),
            main_cabac: false,
            layer: peerdesk_e2e::LayerMode::Off,
        };
        s.trace = true;
        let trace = run_startup(&s, policy)?;
        let start: Vec<_> = trace
            .trace
            .iter()
            .filter(|line| line.contains(" B，起步 "))
            .collect();
        // seed=1、首个连接实际抽到 112650 µs。落在启动反馈或会话结束时刻都算错误。
        assert_eq!(start.len(), 1);
        assert!(
            start
                .iter()
                .all(|line| line.starts_with("[   112 ms] 首图探测：")),
            "{start:?}"
        );
        let entry = trace
            .trace
            .iter()
            .find(|s| s.starts_with("首图网络入口"))
            .expect("须有首帧数据报");
        assert!(entry.contains("首次队满 NA"));
        let parts = entry
            .split_whitespace()
            .nth(2)
            .expect("原片")
            .split('/')
            .collect::<Vec<_>>();
        assert_ne!(parts[0], "0");
        assert_eq!(parts[2], "0");
        assert_eq!(parts[3], if up { "0" } else { parts[0] });
        s.trace = false;
        let quiet = run_startup(&s, policy)?;
        assert!(quiet.trace.is_empty());
        assert_eq!(trace.first_picture_ms, quiet.first_picture_ms);
        assert_eq!(trace.sent_bytes, quiet.sent_bytes);
        assert_eq!(trace.first_shown_psnr, quiet.first_shown_psnr);
        if !up {
            assert!(trace.first_picture_ms.is_none());
        }
    }
    Ok(())
}

#[test]
fn verification_and_viewer_both_pay_the_decode_floor_when_encoding_is_inline(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut scenario = Scenario::fixed(
        "verified-local-decode",
        vec![Phase {
            action: Action::Idle,
            frames: 45,
        }],
    );
    scenario.width = 320;
    scenario.height = 240;
    scenario.trace = true;
    scenario.decode_time =
        peerdesk_e2e::decode_time::DecodeTime::fixed(60_000).ok_or("解码时钟")?;
    let policy = Startup {
        qp: 24,
        early_feedback: Some(FlightPolicy::Windowed),
        main_cabac: true,
        layer: peerdesk_e2e::LayerMode::Checked,
    };
    let result = run_startup(&scenario, policy)?;
    let start = result
        .trace
        .iter()
        .find(|s| s.contains(" B，起步 "))
        .ok_or("未发出首图")?;
    let at: u64 = start
        .trim_start_matches('[')
        .split_whitespace()
        .next()
        .ok_or("首图时间缺失")?
        .parse()?;
    assert!(at >= 60, "发送前本地回解耗时未计入，{at} ms");
    assert!(result.first_picture_ms.is_some_and(|t| t >= 120.0));
    assert!(result
        .first_shown_psnr
        .is_some_and(|db| db >= peerdesk_e2e::SHARP_DB));
    Ok(())
}
