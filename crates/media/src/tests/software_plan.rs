use super::*;

#[test]
fn a_retry_must_respect_the_active_quality_cap() {
    let mut enc = H264Encoder::new(30).with_hardware(fake_none);
    enc.rate_bps = Some(16_000_000);
    let background = Screen::new(320, 192, 0);
    let initial = enc
        .encode(STARTUP_FRAMES, &background, true, 50_000)
        .unwrap()
        .unwrap();
    enc.set_burst_limit(Some(100));
    enc.coarse_next(23);
    let (output, log) = with_h264_encode_log(|| {
        enc.encode(STARTUP_FRAMES + 1, &picture(320, 192), true, 1_000)
            .unwrap()
            .unwrap()
    });
    assert!(log.contains("retry=blocked_by_cap"), "{log}");
    assert_eq!(enc.timing().qp_cap, Some(qp::WIDE_MAX_QP));
    assert_eq!(output.qp, Some(23));
    let mut dec = H264Decoder::new().unwrap();
    decode(&mut dec, &initial).unwrap();
    decode(&mut dec, &output).unwrap();
}

#[test]
fn failed_scene_change_retry_never_publishes_the_discarded_pass() {
    use crate::fake::{FakeBackend, FakeConfig, ManualClock};
    let mut cfg = FakeConfig::like_openh264();
    cfg.faults.not_accepting_every = Some(3);
    let backend = FakeBackend::with_default_model(cfg, Arc::new(ManualClock::new()));
    let mut enc = H264Encoder::new(30)
        .with_hardware(fake_none)
        .with_soft_backend(Box::new(backend));
    let background = Screen::new(320, 192, 0);
    assert!(
        enc.encode(1, &background, true, 50_000)
            .unwrap()
            .unwrap()
            .key
    );
    enc.set_burst_limit(Some(100));
    enc.coarse_next(23);
    let (result, log) = with_h264_encode_log(|| enc.encode(2, &picture(320, 192), true, 1_000));
    assert!(log.contains("outcome=retry_error"), "{log}");
    assert!(result.is_err());
    assert_eq!(enc.timing().budget_bytes, 0);
    assert_eq!(enc.timing().qp, None);
}

#[test]
fn full_picture_retry_requires_an_explicit_time_limit_and_a_large_change() {
    for (limit, whole) in [(0, true), (BIG_FRAME_US, false)] {
        let mut enc = H264Encoder::new(30)
            .with_hardware(fake_none)
            .with_big_frame_us(limit);
        let mut screen = Screen::new(320, 192, 0);
        let first = enc.encode(1, &screen, true, 50_000).unwrap().unwrap();
        if whole {
            screen = picture(320, 192);
        } else {
            screen.fill(80, 20, 6, 6, 0x00ff_ffff);
        }
        let (frame, log) =
            with_h264_encode_log(|| enc.encode(2, &screen, true, 1_000).unwrap().unwrap());
        assert!(
            log.contains(&format!("whole={whole} retry=ineligible")),
            "{log}"
        );
        let mut dec = H264Decoder::new().unwrap();
        decode(&mut dec, &first).unwrap();
        decode(&mut dec, &frame).unwrap();
    }
}

#[test]
fn the_final_refinement_opportunity_can_still_improve_the_picture() {
    let mut enc = H264Encoder::new(30).with_hardware(fake_none);
    let mut dec = H264Decoder::new().unwrap();
    let source = picture(320, 192);
    let first = enc.encode(1, &source, true, 300).unwrap().unwrap();
    let blurry = decode(&mut dec, &first).unwrap();
    enc.refine_left = 1;
    let last = (2..=7)
        .find_map(|id| enc.encode(id, &source, false, 50_000).unwrap())
        .expect("最后一次细化应该实际开编");
    let visible = decode(&mut dec, &last).unwrap();
    assert!(psnr(&visible, &source) > psnr(&blurry, &source));
    assert!(!enc.wants_refine());
}
