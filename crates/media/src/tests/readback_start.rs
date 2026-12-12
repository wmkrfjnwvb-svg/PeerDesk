//! 只替换采集句柄和硬件可用性。首图、重试、增量帧都使用真实 OpenH264 和观看端 NV12 回解。
use super::*;
use crate::verified_idr::{ClearStart, SHARP_DB};

fn noisy(w: u16, h: u16, full_entropy: bool) -> Nv12 {
    let n = usize::from(w) * usize::from(h);
    let mut seed = 7u32;
    let data = (0..n + n / 2)
        .map(|i| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let r = seed.to_be_bytes()[0];
            if !full_entropy {
                // 彩色条带上的亮度噪声，给低 QP 的切片留出空间。
                if i < n {
                    96 + r / 4
                } else if (i / 32 + i % 2).is_multiple_of(2) {
                    96
                } else {
                    160
                }
            } else if i < n {
                16 + r % 220
            } else {
                96 + r % 65
            }
        })
        .collect();
    Nv12::new(w, h, data).unwrap()
}

fn display(dec: &mut H264Decoder, frame: &EncodedFrame) -> Screen {
    let (header, data) = FrameHeader::parse(&frame.payload).unwrap();
    assert_eq!(header.key, frame.key);
    dec.decode_picture(&header, data)
        .unwrap()
        .unwrap()
        .to_screen()
        .unwrap()
}

fn db(input: &Screen, seen: &Screen) -> f64 {
    assert_eq!(
        (input.width(), input.height()),
        (seen.width(), seen.height())
    );
    let luma = |p: u32| {
        let [_, r, g, b] = p.to_be_bytes();
        0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b)
    };
    let sum: f64 = input
        .pixels()
        .iter()
        .zip(seen.pixels())
        .map(|(&a, &b)| (luma(a) - luma(b)).powi(2))
        .sum();
    10. * (255_f64.powi(2) * input.pixels().len() as f64 / sum).log10()
}

fn software(enabled: bool) -> H264Encoder {
    let mut encoder = ClearStart::negotiated(enabled).encoder(
        H264Encoder::new(30)
            .with_hardware(fake_none)
            .with_startup_qp(Some(25))
            .with_big_frame_us(1),
    );
    // 默认构建也要验证同一份软件回退逻辑。先检查真实协商状态，
    // 再只在测试对象上启用内层核验，不能让编译开关失效而测试仍然通过。
    assert_eq!(
        encoder.verify_start,
        enabled && cfg!(feature = "clear-start")
    );
    if !cfg!(feature = "clear-start") {
        encoder.verify_start = enabled;
    }
    encoder
}

#[test]
fn readback_start_retries_the_same_native_picture_without_another_read() {
    let nv12 = noisy(320, 192, false);
    let source = Picture::Nv12(nv12.clone().into()).to_screen().unwrap();
    let reference = verified_idr::Reference::readback(&nv12, (320, 192)).unwrap();
    let gpu = Arc::new(TestGpuFrame::new(nv12));
    let frame = Frame::Gpu(gpu.clone());
    let mut ordinary = software(false);
    let control = ordinary
        .encode_frame(1, &frame, true, 1_000)
        .unwrap()
        .unwrap();
    assert_eq!(control.qp, Some(25));
    let before = db(
        &source,
        &display(&mut H264Decoder::new().unwrap(), &control),
    );
    assert!(before < SHARP_DB, "对照必须触发重试，{before}");
    assert_eq!(gpu.reads(), 1);

    let mut enc = software(true);
    let first = enc.encode_frame(1, &frame, true, 1_000).unwrap().unwrap();
    assert_eq!(gpu.reads(), 2);
    let mut dec = H264Decoder::new().unwrap();
    let score = db(&source, &display(&mut dec, &first));
    assert!(
        first.key && score >= SHARP_DB,
        "首帧回解 {score} dB，未核验 {before} dB"
    );
    // 允许求和次序的末位差异，不能把编码 Y 平面或另一条颜色转换的分数当作观看端分数。
    for (payload, expected) in [(&control.payload, before), (&first.payload, score)] {
        let measured = reference.verify(payload).unwrap().luma_psnr();
        assert!((measured - expected).abs() < 1e-6);
    }
    assert!(!enc.verify_start);
    let (_, data) = FrameHeader::parse(&first.payload).unwrap();
    assert_eq!(slice_qp::SliceQp::new().frame(data).qp, first.qp);
    let attempts = [25, 24, 20, 12]
        .into_iter()
        .position(|q| Some(q) == first.qp)
        .unwrap()
        + 1;
    assert!(attempts > 1);
    assert_eq!(
        u64::try_from(attempts).unwrap(),
        enc.soft_token,
        "合格载荷后不得再次重编"
    );
    // 只有首图使用极小的大帧时限。恢复普通时限，避免下一张变化帧主动重编 IDR。
    let mut enc = enc.with_big_frame_us(BIG_FRAME_US);
    let next = enc.encode_frame(2, &frame, true, 100_000).unwrap().unwrap();
    assert!(!next.key);
    assert!(db(&source, &display(&mut dec, &next)) >= SHARP_DB);
    assert_eq!(gpu.reads(), 3);
}

// 直接复演软件后端，用编码器已经准备好的同一份 I420 区分编码失败和亮度不达标。
fn replay(
    enc: &H264Encoder,
    name: &str,
    result: Result<Option<EncodedFrame>, Error>,
) -> Option<EncodedFrame> {
    use std::io::Write;
    let mut backend = soft::OpenH264Backend::new();
    let rates = Rates {
        bps: enc.bps,
        fps: enc.fps,
    };
    let _ = backend.reconfigure((320, 192), rates).unwrap();
    let (y, u, v) = &enc.planes;
    // 只锁定已实测的源码版环境。其他平台若能正常编码，仍要求独立回解达标。
    let pinned = cfg!(all(
        feature = "source",
        target_os = "linux",
        target_arch = "x86_64"
    ));
    assert!((2..=4).contains(&enc.soft_token));
    for (token, qp) in (1..=enc.soft_token).zip([25, 24, 20, 12]) {
        let ask = FrameAsk {
            token,
            budget: 1_000,
            qp: Some(qp),
            keyframe: true,
        };
        let submitted = backend.submit(FrameInput::I420 { y, u, v }, ask);
        if let Err(backend::BackendError::Failed(why)) = &submitted {
            writeln!(std::io::stdout().lock(), "{name} qp={qp} error={why}").unwrap();
            if pinned {
                assert_eq!(qp, 20);
                assert!(why.contains("Native:3"));
            }
            assert_eq!(token, enc.soft_token);
            assert!(matches!(result, Err(Error::Inconsistent("H.264 编码失败"))));
            assert_eq!(enc.encoded_size, None);
            assert!(enc.verify_start);
            return None;
        }
        let out = submitted.unwrap();
        assert!(matches!(out, Submitted::Ready(Finished::Frame(ref f)) if f.key));
    }
    assert!(!pinned, "锁定版本应复现高熵编码失败");
    let first = result.unwrap().unwrap();
    assert!(first.key && !enc.verify_start);
    Some(first)
}

#[test]
fn readback_start_native_error_rejects_the_picture_then_checks_a_new_capture() {
    let nv12 = noisy(320, 192, true);
    let rgb = Picture::Nv12(nv12.clone().into()).to_screen().unwrap();
    let gpu = Arc::new(TestGpuFrame::new(nv12));
    let mut enc = software(true);
    let result = enc.encode_frame(1, &Frame::Gpu(gpu.clone()), true, 1_000);
    assert_eq!(gpu.reads(), 1);

    // 对照同一来源经 RGB 线路重新转色的画面，不能假定回转后 I420 仍逐字节相同。
    let mut plain = software(true);
    let output = plain.encode(1, &rgb, true, 1_000);
    assert!(enc.planes != plain.planes);
    if let Some(first) = replay(&plain, "RGB", output) {
        assert!(verified_idr::verify_first_idr(&rgb, &first.payload)
            .unwrap()
            .is_sharp());
    }
    if let Some(first) = replay(&enc, "NV12", result) {
        assert!(db(&rgb, &display(&mut H264Decoder::new().unwrap(), &first)) >= SHARP_DB);
        return;
    }

    let next = noisy(320, 192, false);
    let reference = Picture::Nv12(next.clone().into()).to_screen().unwrap();
    let recovered = enc
        .encode_frame(
            2,
            &Frame::Gpu(Arc::new(TestGpuFrame::new(next))),
            true,
            1_000,
        )
        .unwrap()
        .unwrap();
    assert!(recovered.key && !enc.verify_start);
    assert!(
        db(
            &reference,
            &display(&mut H264Decoder::new().unwrap(), &recovered)
        ) >= SHARP_DB
    );
}

#[derive(Debug)]
struct WrongSize;
impl GpuFrame for WrongSize {
    fn size(&self) -> (u16, u16) {
        (320, 192)
    }
    fn handle(&self) -> GpuHandle {
        GpuHandle::None
    }
    fn read_nv12(&self) -> Result<Nv12, Error> {
        Ok(noisy(192, 320, false))
    }
}

#[test]
fn readback_start_rejects_equal_length_but_different_geometry() {
    let mut enc = software(true);
    assert!(enc
        .encode_frame(1, &Frame::Gpu(Arc::new(WrongSize)), true, 1_000)
        .is_err());
    assert_eq!(enc.encoded_size, None);
    assert!(enc.verify_start);
}

fn fail_first(w: u32, h: u32, fps: u32, _: u64) -> Result<Box<dyn HardwareEncoder>, String> {
    Ok(Box::new(FakeHw {
        size: (w, h),
        frames: 0,
        fail_at: 1,
        soft: H264Encoder::new(fps).with_hardware(fake_none),
        always_key: false,
        hold_back: false,
        held: None,
        ready: None,
        poll_error: false,
        drop_keys: 0,
    }))
}

#[test]
fn readback_start_reuses_the_read_after_hardware_submission_fails() {
    let gpu = gpu_frame(320, 192);
    let mut enc = software(true).with_hardware(fail_first);
    let frame = enc
        .encode_frame(1, &Frame::Gpu(gpu.clone()), true, 1_000)
        .unwrap()
        .unwrap();
    assert!(frame.key && !enc.timing().hardware);
    assert_eq!(gpu.reads(), 1);
    assert!(!enc.verify_start);
}

#[test]
fn readback_start_leaves_hardware_alone() {
    let cases: [(HardwareOpener, u32); 2] = [(fake_direct, 0), (fake_ok, 1)];
    for (open, reads) in cases {
        let gpu = gpu_frame(320, 192);
        let input = Frame::Gpu(gpu.clone());
        let mut enc = software(true).with_hardware(open);
        let first = enc.encode_frame(1, &input, true, 50_000).unwrap().unwrap();
        assert!(first.key && enc.timing().hardware);
        assert_eq!(enc.soft_token, 0);
        assert_eq!(gpu.reads(), reads);
        let control = software(false)
            .with_hardware(open)
            .encode_frame(1, &input, true, 50_000)
            .unwrap()
            .unwrap();
        assert!(first.payload == control.payload);
    }
}

#[test]
fn readback_start_failed_verification_cannot_escape_on_resubmission() {
    use crate::fake::{FakeBackend, FakeConfig, ManualClock};
    let fake =
        FakeBackend::with_default_model(FakeConfig::like_openh264(), Arc::new(ManualClock::new()));
    let mut enc = software(true).with_soft_backend(Box::new(fake));
    let gpu = gpu_frame(320, 192);
    let input = Frame::Gpu(gpu.clone());
    for id in 1..=2 {
        assert!(enc.encode_frame(id, &input, true, 1_000).is_err());
        assert_eq!(enc.encoded_size, None);
        assert!(enc.verify_start);
    }
    let mut recovered = enc.with_soft_backend(Box::new(soft::OpenH264Backend::new()));
    let output = recovered
        .encode_frame(3, &input, true, 1_000)
        .unwrap()
        .unwrap();
    assert!(output.key);
    assert_eq!(gpu.reads(), 3);
    assert!(!recovered.verify_start);
}

#[cfg(feature = "clear-start")]
#[test]
#[ignore = "共享机上只报告实测开销，不用墙钟作验收"]
fn readback_start_cost() {
    use std::io::Write;
    for (name, nv12) in [
        ("noise", noisy(320, 192, false)),
        ("texture", gpu_frame(1280, 720).read_nv12().unwrap()),
    ] {
        let rgb = Picture::Nv12(nv12.clone().into()).to_screen().unwrap();
        let gpu = Arc::new(TestGpuFrame::new(nv12));
        let input = Frame::Gpu(gpu.clone());
        for round in 0..8 {
            for enabled in [round % 2 == 0, round % 2 != 0] {
                let mut enc = software(enabled);
                let reads = gpu.reads();
                let start = std::time::Instant::now();
                let f = enc.encode_frame(1, &input, true, 1_000).unwrap().unwrap();
                let wall = micros_since(start);
                assert_eq!(gpu.reads(), reads + 1);
                let score = db(&rgb, &display(&mut H264Decoder::new().unwrap(), &f));
                assert!(!enabled || score >= SHARP_DB);
                if round > 0 {
                    writeln!(std::io::stdout().lock(),"{name} enabled={enabled} pictures={} qp={} bytes={} db={score:.6} us={wall} convert_us={}",enc.soft_token,f.qp.unwrap(),f.payload.len(),enc.timing().convert_us).unwrap();
                }
            }
        }
    }
}
