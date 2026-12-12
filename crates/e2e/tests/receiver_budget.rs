//! 相同生产解码器，不把墙钟噪声和反向网络开销混进算力实验。
use peerdesk_core::sim::Link;
use peerdesk_e2e::{
    decode_time::DecodeTime, desktop::FrameTarget, run_with_reports, Action, ContentPolicy,
    NetworkPlan, Phase, Scenario,
};

fn scrolling(service_us: u64, delay_us: u64) -> Scenario {
    let mut s = Scenario::fixed(
        "receiver",
        vec![Phase {
            action: Action::Scrolling,
            frames: 120,
        }],
    );
    s.width = 320;
    s.height = 240;
    s.fps = 240;
    s.target = FrameTarget::Fixed(s.fps);
    s.policy = ContentPolicy::FIXED_TARGET;
    s.network = NetworkPlan::Layout1(vec![(
        0,
        Link {
            delay_us,
            rate_bps: Some(100_000_000),
            ..Link::ideal()
        },
    )]);
    s.start_bps = 20_000_000;
    s.decode_time = DecodeTime::model(service_us).unwrap_or_default();
    s
}

#[test]
fn completed_frames_bill_wire_bytes_and_reach_the_sender() -> Result<(), peerdesk_core::Error> {
    let (out, reports) = run_with_reports(&scrolling(20_000, 2_000))?;
    let completed = out
        .decode
        .records
        .iter()
        .filter(|frame| frame.completed)
        .count() as u64;
    assert!(completed > 10 && reports.sent <= completed);
    assert!(reports.accepted > 5, "{reports:?}");
    assert!(reports.accepted + reports.ignored <= reports.sent);
    assert_eq!(reports.rejected, 0);
    assert_eq!(out.bad, 0);
    assert_eq!(out.flow.feedback_bytes, reports.reverse_bytes);
    assert!(reports.reverse_bytes > reports.extra_bytes && reports.extra_bytes > 0);
    assert!(out.decode.records.iter().any(|r| r.started > r.enqueued));
    Ok(())
}

#[test]
fn uncompleted_decoder_never_reports_a_future_result() -> Result<(), peerdesk_core::Error> {
    let (out, reports) = run_with_reports(&scrolling(2_000_000, 2_000))?;
    assert!(!out.decode.unfinished.is_empty());
    assert!(out.decode.records.iter().all(|r| !r.completed));
    assert!(reports.reverse_bytes > 0);
    assert_eq!(
        (reports.sent, reports.accepted, reports.extra_bytes),
        (0, 0, 0)
    );
    Ok(())
}

#[test]
fn late_feedback_cannot_travel_back_in_time() -> Result<(), peerdesk_core::Error> {
    let (out, reports) = run_with_reports(&scrolling(4_000, 300_000))?;
    assert!(out.decode.records.iter().any(|r| r.shown));
    assert!(reports.sent > 0);
    assert_eq!(reports.accepted + reports.ignored + reports.rejected, 0);
    Ok(())
}

#[test]
fn legacy_zero_time_has_no_decoder_events() {
    assert!(run_with_reports(&scrolling(0, 1)).is_err());
}

#[test]
fn high_fps_keeps_submitted_ids_for_a_long_rtt() -> Result<(), peerdesk_core::Error> {
    let mut s = scrolling(2_000, 90_000);
    s.fps = 360;
    s.target = FrameTarget::Fixed(s.fps);
    s.phases = vec![Phase {
        action: Action::Scrolling,
        frames: 720,
    }];
    let (out, reports) = run_with_reports(&s)?;
    assert!(out.decode.records.len() > 360);
    assert!(reports.sent > 50);
    // 不把仍在反向链路上的报告视为失败。无乱序与丢包时，每份已到达的报告均有效。
    assert_eq!((reports.rejected, reports.ignored), (0, 0), "{reports:?}");
    assert!(reports.accepted > 50);
    Ok(())
}

#[test]
fn each_response_wait_is_the_sum_of_its_actual_stages() -> Result<(), peerdesk_core::Error> {
    use peerdesk_e2e::encode_time::EncodeTime;
    for encoding in [
        EncodeTime::Zero,
        EncodeTime::Openh264Office { median_us: 7_000 },
    ] {
        let mut s = scrolling(20_000, 2_000);
        s.encode_time = encoding;
        let (out, _) = run_with_reports(&s)?;
        let mut waits = Vec::new();
        let mut shown = 0;
        for r in &out.decode.records {
            assert_eq!(r.display.is_some(), r.shown);
            let Some(d) = r.display else { continue };
            assert!(r.completed && d.captured <= r.enqueued && r.ready <= d.at);
            assert!(r.enqueued.since(d.captured) >= 2_000);
            shown += 1;
            if let Some(changed) = d.change {
                assert!(changed <= d.captured);
                let stages = d.captured.since(changed)
                    + r.enqueued.since(d.captured)
                    + r.started.since(r.enqueued)
                    + r.charged_us
                    + d.at.since(r.ready);
                assert_eq!(stages, d.at.since(changed));
                waits.push(stages);
            }
        }
        assert_eq!(shown, out.phases[0].frames_shown);
        assert!(waits.len() >= 2 && waits.len() < shown as usize);
        assert_eq!(out.first_picture_ms, Some(waits[0] as f64 / 1000.0));
        assert_eq!(&waits[1..], &out.waits_us);
    }
    Ok(())
}
