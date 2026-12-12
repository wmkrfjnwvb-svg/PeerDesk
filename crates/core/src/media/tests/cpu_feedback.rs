use super::*;

/// 用正常的关键帧确认和每次任务的服务时间，仅隔离调节器，不模拟编码质量。
fn run(held_frame: Option<u32>, hardware: bool, busy: u64) -> u32 {
    let mut tx = MediaSender::detached(cfg(), Codec::H264);
    let mut start = Time::ZERO;
    for i in 0..35 {
        assert!(tx.frame_gate(start, true, false));
        let job = tx.start_frame(start, 20_000);
        let us = if i == 0 { 112_650 } else { 158_400 };
        tx.set_encode_time(us.min(busy), hardware);
        tx.finish_frame(
            start.plus(us),
            &job,
            Some(ownership_key_payload(100, (320, 240))),
            false,
        )
        .unwrap();
        let held = held_frame == Some(job.frame_id);
        if held {
            for at in [133_332, 166_665, 199_998, 233_331] {
                if at > us {
                    assert!(!tx.frame_gate(start.plus(at), true, false));
                }
            }
        }
        tx.on_feedback(
            if held {
                start.plus(250_000)
            } else {
                start.plus(us + 5_000)
            },
            &Feedback {
                floor: job.frame_id,
                delivered: 1,
                ..Feedback::default()
            },
        );
        start = start.plus(if held { 266_664 } else { 166_665 });
        if i < 30 {
            assert_eq!(tx.fps(), 30, "单次高占用不应降档");
        }
    }
    tx.fps()
}

#[test]
fn waiting_for_the_first_key_does_not_hide_sustained_cpu_pressure() {
    assert!(run(None, false, u64::MAX) < 30);
    assert!(run(Some(1), false, u64::MAX) < 30);
    assert_eq!(run(Some(1), true, u64::MAX), 30);
    assert_eq!(run(Some(1), false, 18_400), 30);
}

#[test]
fn a_later_pending_key_does_not_reset_the_first_high_sample() {
    assert!(run(Some(10), false, u64::MAX) < 30);
}
