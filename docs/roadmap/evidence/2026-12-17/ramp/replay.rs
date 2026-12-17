use super::*;

/// 软件计时切换为受控输入，像素、码流、分片和恢复节奏使用实际产品代码。
#[test]
fn recovery_after_brief_pressure() {
    for (hz, step, last) in [(30, 50_000, 306), (60, 34_000, 450)] {
        replay(hz, step, last, false);
    }
}

/// 仍由 OpenH264 提供码流，前五秒的负载样本标为硬件，随后标为软件。
#[test]
fn switch_backend_under_pressure() {
    replay(30, 50_000, 206, true);
}

fn replay(hz: u32, step: u64, last: u64, switch: bool) {
    use peerdesk_core::adaptive::Feedback;
    use peerdesk_core::media::{encode_job, MediaSender, SenderConfig};
    let mut tx = MediaSender::detached(
        SenderConfig {
            fps: hz,
            start_bps: 30_000_000,
            max_bps: 30_000_000,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    let mut enc = H264Encoder::new(hz).with_hardware(fake_none);
    let mut dec = H264Decoder::new().unwrap();
    println!("sample,hz,frame,change_us,start_us,end_us,service_us,cpu_fps,fit_fps,grant,bytes,packets,key,qp,gray");
    for id in 0..=last {
        let changed = if id == last {
            (last - 1) * step + 1_000_000 / u64::from(hz)
        } else {
            id * step
        };
        let mut at = Time(changed);
        tx.screen_changed(at);
        if !tx.frame_gate(at, true, false) {
            at = tx.frame_retry_at(at).expect("等待下一拍");
            assert!(tx.frame_gate(at, true, false));
        }
        let hardware = switch && changed < 5_000_000;
        let over = if switch { 5_200_000 } else { 150_000 };
        let busy = if hardware || (over..=10_150_000).contains(&changed) {
            step * 9 / 10
        } else {
            5_000
        };
        let mut screen = Screen::new(320, 192, 0);
        screen.fill(0, 0, 48, 48, if id % 2 == 0 { 0x00ff_ffff } else { 0 });
        let job = tx.start_frame(at, 2_000);
        let (frame, refine) = encode_job(&mut enc, &job, &Frame::rgb(screen), true).unwrap();
        let f = frame.unwrap();
        println!("payload,{hz},{id},{:02x?}", f.payload);
        let gray = decode(&mut dec, &f).unwrap().row(12, 12, 1)[0] & 255;
        assert_eq!(gray > 128, id % 2 == 0);
        let (length, key, qp) = (f.payload.len(), f.key, f.qp.unwrap());
        let end = at.plus(busy);
        let mut timing = enc.timing();
        timing.hardware = hardware;
        tx.set_encode_timing(busy, &timing);
        let out = tx.finish_frame(end, &job, Some(f), refine).unwrap();
        let limits = tx.frame_control(end).limits;
        println!(
            "sample,{hz},{},{changed},{},{},{busy},{},{},{},{length},{},{key},{qp},{gray}",
            job.frame_id,
            at.micros(),
            end.micros(),
            limits.cpu_fps,
            limits.fit_fps,
            job.budget,
            out.len()
        );
        tx.on_feedback(
            end.plus(1_000),
            &Feedback {
                floor: job.frame_id,
                delivered: u32::MAX,
                ..Feedback::default()
            },
        );
    }
}
