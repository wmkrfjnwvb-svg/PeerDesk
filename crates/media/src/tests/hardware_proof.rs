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
