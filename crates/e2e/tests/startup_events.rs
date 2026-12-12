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
            palette: false,
            carry: false,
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
