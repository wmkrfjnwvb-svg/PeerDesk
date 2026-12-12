//! 旧微软世界不注入编解码耗时。即使走同步路径，也需要逐帧看到变更和网络等待。
use peerdesk_e2e::{
    decode_time::DecodeTime, encode_time::EncodeTime, fingerprint, run, Action, Phase, Scenario,
};

#[test]
fn inline_and_delayed_visits_have_a_complete_optional_timeline(
) -> Result<(), Box<dyn std::error::Error>> {
    for delayed in [false, true] {
        let mut s = Scenario::fixed(
            "frame-timeline",
            vec![Phase {
                action: Action::Typing,
                frames: 35,
            }],
        );
        s.width = 640;
        s.height = 360;
        if delayed {
            s.encode_time = EncodeTime::Openh264Office { median_us: 16000 };
            s.decode_time = DecodeTime::model(13000).ok_or("非法解码耗时")?;
        }
        let off = run(&s)?;
        assert!(off.timeline.is_none());
        s.trace = true;
        let on = run(&s)?;
        assert_eq!(fingerprint(&off), fingerprint(&on));
        assert_eq!(off.waits_us, on.waits_us);
        assert_eq!(off.sent_bytes, on.sent_bytes);
        assert_eq!(off.tally.window_bytes, on.tally.window_bytes);
        let rows = on.timeline.as_ref().ok_or("没有帧表")?.rows();
        assert_eq!(rows.len(), usize::try_from(on.frames)?);
        assert_eq!(
            rows.values().filter(|r| r.shown.is_some()).count(),
            usize::try_from(on.phases.first().ok_or("没有阶段")?.frames_shown)?
        );
        let mut answered = 0;
        for row in rows.values() {
            let Some(show) = row.shown else { continue };
            let at = row.first_send.ok_or("显示的帧没有发送")?;
            let recv = row.first_receive.ok_or("显示的帧没有接收")?;
            let decode = row.decoding.ok_or("显示的帧没有解码")?;
            assert!(
                row.captured <= row.encoded
                    && row.encoded <= at
                    && at <= recv
                    && recv <= decode.enqueued
            );
            assert!(
                decode.started >= decode.enqueued
                    && decode.ready >= decode.started
                    && show >= decode.ready
            );
            assert_eq!(
                decode.ready.since(decode.started),
                if delayed { 13000 } else { 0 }
            );
            assert_eq!(row.encoded > row.captured, delayed);
            assert!(row.wire_bytes > 0 && row.received_bytes > 0);
            assert!(row.trigger.is_some());
            if let Some(changed) = row.change {
                assert!(row.captured >= changed);
                answered += 1;
            }
        }
        assert!(answered > 1);
    }
    Ok(())
}
