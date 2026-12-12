//! 用现有模拟硬件入口交给真实 OpenH264，以最终回解和接收端参考链为准。
use super::*;
use crate::verified_idr::{verify_first_idr, ClearStart};

fn hardware<const QP: u8>(
    w: u32,
    h: u32,
    fps: u32,
    _: u64,
) -> Result<Box<dyn HardwareEncoder>, String> {
    Ok(Box::new(FakeHw {
        size: (w, h),
        frames: 0,
        fail_at: 0,
        soft: H264Encoder::new(fps)
            .with_hardware(fake_none)
            .with_startup_qp(Some(QP)),
        always_key: false,
        hold_back: false,
        held: None,
        ready: None,
        poll_error: false,
        drop_keys: 0,
    }))
}

fn strict(open: HardwareOpener) -> H264Encoder {
    ClearStart::negotiated(true)
        .encoder_with_hardware_proof(H264Encoder::new(30).with_hardware(open))
}

#[test]
fn coarse_hardware_idr_cannot_enter_the_receiver_chain() {
    let rgb = picture(320, 192);
    let mut old =
        ClearStart::negotiated(true).encoder(H264Encoder::new(30).with_hardware(hardware::<48>));
    let raw = old.encode(1, &rgb, true, 100_000).unwrap().unwrap();
    assert!(old.timing().hardware);
    assert!(!verify_first_idr(&rgb, &raw.payload).unwrap().is_sharp());
    let mut enc = strict(hardware::<48>);
    let first = enc.encode(1, &rgb, true, 100_000).unwrap().unwrap();
    assert!(verify_first_idr(&rgb, &first.payload).unwrap().is_sharp());
    assert!(first.key && !enc.timing().hardware);
    assert!(enc.hw.is_none() && enc.hw_sent.is_empty() && enc.hw_sent_qp.is_empty());
    assert!(!enc.verify_start);
    let mut dec = H264Decoder::new().unwrap();
    let _ = decode(&mut dec, &first).unwrap();
    let next = enc.encode(2, &rgb, true, 100_000).unwrap().unwrap();
    assert!(!next.key);
    let _ = decode(&mut dec, &next).unwrap();
}

#[test]
fn sharp_synchronous_idr_keeps_hardware_payload_and_reference() {
    let rgb = picture(320, 192);
    let raw = H264Encoder::new(30)
        .with_hardware(hardware::<20>)
        .encode(1, &rgb, true, 100_000)
        .unwrap()
        .unwrap();
    let mut enc = strict(hardware::<20>);
    let first = enc.encode(1, &rgb, true, 100_000).unwrap().unwrap();
    assert!(verify_first_idr(&rgb, &first.payload).unwrap().is_sharp());
    assert!(first.payload == raw.payload && enc.timing().hardware);
    assert_eq!(enc.soft_token, 0);
    assert!(!enc.verify_start);
    let mut dec = H264Decoder::new().unwrap();
    let _ = decode(&mut dec, &first).unwrap();
    let next = enc.encode(2, &rgb, true, 100_000).unwrap().unwrap();
    assert!(!next.key && enc.timing().hardware);
    let _ = decode(&mut dec, &next).unwrap();
}

#[test]
fn pending_idr_cannot_be_scored_against_the_next_capture() {
    let rgb = Screen::new(320, 192, 0xeeeeee);
    let mut enc = strict(fake_holds_back);
    let first = enc.encode(1, &rgb, true, 100_000).unwrap().unwrap();
    assert!(verify_first_idr(&rgb, &first.payload).unwrap().is_sharp());
    assert!(enc.hw.is_none() && enc.hw_sent.is_empty() && enc.hw_sent_qp.is_empty());
    let next = enc
        .encode(2, &picture(320, 192), true, 100_000)
        .unwrap()
        .unwrap();
    assert!(!enc.timing().hardware);
    let mut dec = H264Decoder::new().unwrap();
    let _ = decode(&mut dec, &first).unwrap();
    let _ = decode(&mut dec, &next).unwrap();
}

#[test]
fn a_missing_readback_cannot_be_reported_as_verified() {
    let nv12 = gpu_frame(320, 192).read_nv12().unwrap();
    let gpu = Arc::new(TestGpuFrame::new(nv12).failing());
    let mut enc = strict(fake_direct);
    assert!(enc
        .encode_frame(1, &Frame::Gpu(gpu.clone()), true, 100_000)
        .is_err());
    assert_eq!(enc.encoded_size, None);
    assert!(enc.verify_start);
}

#[test]
fn no_reports_preserve_the_original_hardware_bytes() {
    let rgb = picture(320, 192);
    let mut enc = ClearStart::negotiated(false)
        .encoder_with_hardware_proof(H264Encoder::new(30).with_hardware(hardware::<48>));
    let got = enc.encode(1, &rgb, true, 100_000).unwrap().unwrap();
    let raw = H264Encoder::new(30)
        .with_hardware(hardware::<48>)
        .encode(1, &rgb, true, 100_000)
        .unwrap()
        .unwrap();
    assert!(got.payload == raw.payload && enc.timing().hardware);
    assert!(!verify_first_idr(&rgb, &got.payload).unwrap().is_sharp());
}

#[test]
fn one_readback_for_hardware_or_fallback_and_none_on_legacy_direct() {
    let cases: [(HardwareOpener, bool); 6] = [
        (hardware::<20>, true),
        (hardware::<48>, false),
        (fake_rejects_first, false),
        (fake_poll_fails, false),
        (fake_high10_profile, false),
        (fake_none, false),
    ];
    for (open, stays) in cases {
        let nv12 = gpu_frame(320, 192).read_nv12().unwrap();
        let reference = verified_idr::Reference::readback(&nv12, (320, 192)).unwrap();
        let gpu = Arc::new(TestGpuFrame::new(nv12));
        let mut enc = strict(open);
        let first = enc
            .encode_frame(1, &Frame::Gpu(gpu.clone()), true, 100_000)
            .unwrap()
            .unwrap();
        assert!(first.key && reference.verify(&first.payload).unwrap().is_sharp());
        assert!(!enc.verify_start);
        assert_eq!(enc.timing().hardware, stays);
        assert_eq!(enc.timing().input, InputPath::Readback);
        assert_eq!(gpu.reads(), 1);
    }

    let old = gpu_frame(320, 192);
    let mut enc = ClearStart::negotiated(false)
        .encoder_with_hardware_proof(H264Encoder::new(30).with_hardware(fake_direct));
    let first = enc
        .encode_frame(1, &Frame::Gpu(old.clone()), true, 100_000)
        .unwrap()
        .unwrap();
    assert!(first.key && enc.timing().hardware);
    assert_eq!(old.reads(), 0);
}

#[test]
fn scaled_rgb_and_descriptions_are_not_first_picture_evidence() {
    let rgb = picture(320, 192);
    let mut enc = strict(hardware::<20>);
    enc.set_scale(500);
    assert!(enc.encode(1, &rgb, true, 100_000).is_err());
    enc.set_scale(1000);
    let desc = content::describe(&rgb, 1, &[1000]).unwrap();
    assert!(enc.encode_described(2, &desc, true, 100_000).is_err());
    assert!(enc.verify_start && enc.hw.is_none() && enc.encoded_size.is_none());
    let first = enc.encode(3, &rgb, true, 100_000).unwrap().unwrap();
    assert!(verify_first_idr(&rgb, &first.payload).unwrap().is_sharp());
    let mut late = ClearStart::negotiated(true).encoder_with_hardware_proof(enc);
    assert!(late.encode(4, &rgb, false, 100_000).is_err());
}

#[derive(Debug)]
struct ReadyOnPoll {
    inner: Box<dyn HardwareEncoder>,
    held: Option<(Vec<u8>, bool)>,
}

impl HardwareEncoder for ReadyOnPoll {
    fn name(&self) -> &str {
        "首次轮询已经就绪"
    }
    fn size(&self) -> (u32, u32) {
        self.inner.size()
    }
    fn encode(
        &mut self,
        nv12: &[u8],
        bps: u64,
        key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        assert!(self.held.is_none(), "不能用下一幅图换取上一帧");
        self.held = self.inner.encode(nv12, bps, key)?;
        Ok(None)
    }
    fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
        assert!(self.held.is_some(), "不可循环等待");
        Ok(self.held.take())
    }
}

fn ready_on_poll(w: u32, h: u32, fps: u32, bps: u64) -> Result<Box<dyn HardwareEncoder>, String> {
    Ok(Box::new(ReadyOnPoll {
        inner: hardware::<20>(w, h, fps, bps)?,
        held: None,
    }))
}

#[test]
fn already_finished_first_submission_does_not_need_another_encode() {
    let rgb = picture(320, 192);
    let mut enc = strict(ready_on_poll);
    let first = enc.encode(1, &rgb, true, 100_000).unwrap().unwrap();
    assert!(verify_first_idr(&rgb, &first.payload).unwrap().is_sharp());
    assert!(enc.timing().hardware && !enc.verify_start);
    assert_eq!(enc.soft_token, 0);
    assert!(enc.hw_sent.is_empty() && enc.hw_sent_qp.is_empty());
}

#[test]
fn previously_queued_hardware_output_is_never_a_verified_submission() {
    let rgb = picture(320, 192);
    let mut old = H264Encoder::new(30).with_hardware(ready_on_poll);
    assert!(old.encode(1, &rgb, true, 100_000).unwrap().is_none());
    assert_eq!(old.hw_sent.len(), 1);
    let mut enc = ClearStart::negotiated(true).encoder_with_hardware_proof(old);
    let current = Screen::new(320, 192, 0x111111);
    let first = enc.encode(2, &current, true, 100_000).unwrap().unwrap();
    assert!(verify_first_idr(&current, &first.payload)
        .unwrap()
        .is_sharp());
    assert!(enc.hw.is_none() && enc.hw_sent.is_empty() && enc.hw_sent_qp.is_empty());
}

#[test]
fn two_failed_backends_do_not_publish_or_expire_the_check() {
    use crate::fake::{FakeBackend, FakeConfig, ManualClock};
    let invalid =
        FakeBackend::with_default_model(FakeConfig::like_openh264(), Arc::new(ManualClock::new()));
    let mut enc = strict(hardware::<48>).with_soft_backend(Box::new(invalid));
    let rgb = picture(320, 192);
    assert!(enc.encode(1, &rgb, true, 100_000).is_err());
    assert!(enc.verify_start && enc.encoded_size.is_none() && enc.hw.is_none());
    // 即便过去了硬件冷却期，仍未发出首图时不能重复试编这个硬件后端。
    enc.hw_retry_at = Some(std::time::Instant::now());
    let mut enc = enc.with_soft_backend(Box::new(soft::OpenH264Backend::new()));
    let next = Screen::new(320, 192, 0xeeeeee);
    let first = enc.encode(2, &next, true, 100_000).unwrap().unwrap();
    assert!(verify_first_idr(&next, &first.payload).unwrap().is_sharp());
    assert_eq!(enc.hw_failures, 1);
}

#[test]
#[ignore = "仅报告模拟硬件调用的墙钟及首图开销，不能推断真机成本"]
fn hardware_proof_cost() {
    use std::io::Write;
    let rgb = picture(1280, 720);
    let cases: [(HardwareOpener, u8); 2] = [(hardware::<20>, 20), (hardware::<48>, 48)];
    for (open, qp) in cases {
        for round in 0..8 {
            for enabled in [round % 2 == 0, round % 2 != 0] {
                let mut enc = if enabled {
                    strict(open)
                } else {
                    ClearStart::negotiated(true).encoder(H264Encoder::new(30).with_hardware(open))
                };
                let start = std::time::Instant::now();
                let first = enc.encode(1, &rgb, true, 100_000).unwrap().unwrap();
                let elapsed = micros_since(start);
                let score = verify_first_idr(&rgb, &first.payload).unwrap();
                assert!(!enabled || score.is_sharp());
                if round > 0 {
                    writeln!(std::io::stdout().lock(),
                        "requested={qp} enabled={enabled} hardware={} soft={} qp={} bytes={} db={:.6} us={elapsed}",
                        enc.timing().hardware, enc.soft_token, enc.timing().qp.unwrap(),
                        first.payload.len(), score.luma_psnr()).unwrap();
                }
            }
        }
    }
}

#[test]
#[ignore = "只测首图试交给延迟硬件再退回软件的额外代价"]
fn pending_cost_against_software_only() {
    use std::io::Write;
    let rgb = picture(1280, 720);
    for round in 0..8 {
        let mut results = Vec::new();
        for delayed in [round % 2 == 0, round % 2 != 0] {
            let mut enc = strict(if delayed { fake_holds_back } else { fake_none });
            let start = std::time::Instant::now();
            let first = enc.encode(1, &rgb, true, 100_000).unwrap().unwrap();
            let elapsed = micros_since(start);
            let score = verify_first_idr(&rgb, &first.payload).unwrap();
            assert!(score.is_sharp() && !enc.timing().hardware && !enc.verify_start);
            assert!(enc.hw_sent.is_empty() && enc.hw_sent_qp.is_empty());
            if round > 0 {
                writeln!(
                    std::io::stdout().lock(),
                    "delayed={delayed} soft={} bytes={} db={:.6} us={elapsed}",
                    enc.soft_token,
                    first.payload.len(),
                    score.luma_psnr()
                )
                .unwrap();
            }
            results.push((first.payload, enc.soft_token));
        }
        assert!(results[0] == results[1]);
    }
}
