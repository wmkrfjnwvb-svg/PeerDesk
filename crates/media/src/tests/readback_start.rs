//! 只替换采集句柄和硬件可用性。首图、重试、增量帧都使用真实 OpenH264 和观看端 NV12 回解。
use super::*;
use crate::verified_idr::{ClearStart, SHARP_DB};

fn noisy(w: u16, h: u16) -> Nv12 {
    let n = usize::from(w) * usize::from(h);
    let mut seed = 7u32;
    let data = (0..n + n / 2)
        .map(|i| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let r = seed.to_be_bytes()[0];
            if i < n {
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
    ClearStart::negotiated(enabled).encoder(
        H264Encoder::new(30)
            .with_hardware(fake_none)
            .with_startup_qp(Some(25))
            .with_big_frame_us(1),
    )
}

#[test]
fn readback_start_retries_the_same_native_picture_without_another_read() {
    let nv12 = noisy(320, 192);
    let source = Picture::Nv12(nv12.clone().into()).to_screen().unwrap();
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
    let next = enc.encode_frame(2, &frame, true, 100_000).unwrap().unwrap();
    assert!(!next.key);
    assert!(db(&source, &display(&mut dec, &next)) >= SHARP_DB);
    assert_eq!(gpu.reads(), 3);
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
        Ok(noisy(192, 320))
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
