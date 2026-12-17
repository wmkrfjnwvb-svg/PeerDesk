use super::*;

#[test]
fn plane_reuse_is_by_live_source_and_target_not_the_changed_flag() {
    let source = Arc::new(picture(641, 359));
    let original = Frame::Rgb(Arc::clone(&source));
    let other = Frame::rgb(Screen::new(641, 359, 0x47_83_12));
    let gpu = Frame::Gpu(gpu_frame(640, 360));
    let mut encoder = H264Encoder::new(30).with_hardware(fake_none);
    let mut reference = H264Encoder::new(30).with_hardware(fake_none);
    for (index, (frame, scale, shared)) in [
        (&original, 500, false),
        (&original, 500, true),
        (&original, 1000, false),
        (&original, 1000, true),
        (&other, 1000, false),
        (&original, 1000, false),
        (&gpu, 1000, false),
        (&original, 1000, false),
        (&original, 1000, true),
    ]
    .into_iter()
    .enumerate()
    {
        let id = u32::try_from(index + 1).unwrap();
        for enc in [&mut encoder, &mut reference] {
            enc.set_scale(scale);
            enc.on_lost(id - 1);
        }
        // 即使没有上报新变化，来源或尺寸变化也必须重新准备。
        let current = encoder
            .encode_frame(id, frame, false, 60_000)
            .unwrap()
            .unwrap();
        let expected = match frame {
            Frame::Rgb(rgb) => reference.encode(id, rgb, false, 60_000),
            Frame::Gpu(_) => reference.encode_frame(id, frame, false, 60_000),
        }
        .unwrap()
        .unwrap();
        assert_eq!(current.payload, expected.payload, "第 {id} 帧");
        if shared {
            assert_eq!(encoder.convert_micros(), 0, "同源同尺寸不应重复准备");
            assert_eq!(encoder.timing().scale_us, 0);
        }
    }
    drop(original);
    assert_eq!(Arc::strong_count(&source), 1, "不能阻止采集缓冲复用");
}

#[test]
fn plane_reuse_releases_identity_when_borrowed_pixels_overwrite_the_buffer() {
    let source = Frame::rgb(picture(320, 192));
    let mut encoder = H264Encoder::new(30).with_hardware(fake_none);
    let mut reference = H264Encoder::new(30).with_hardware(fake_none);
    let intervening = Screen::new(320, 192, 0x00_00_ff);
    for id in 1..=3 {
        let run = |enc: &mut H264Encoder, keep: bool| {
            enc.on_lost(id - 1);
            if id == 2 {
                enc.encode(id, &intervening, true, 30_000)
            } else if keep {
                enc.encode_frame(id, &source, true, 30_000)
            } else {
                enc.encode(id, &source.to_screen().unwrap(), true, 30_000)
            }
            .unwrap()
            .unwrap()
            .payload
        };
        assert_eq!(run(&mut encoder, true), run(&mut reference, false));
    }
}

#[test]
fn plane_reuse_prepares_the_requested_preview_before_the_first_encode() {
    let rgb = picture(640, 384);
    let preview = rgb.downscale(320, 192).unwrap();
    let mut original = H264Encoder::new(30).with_hardware(fake_none);
    let mut resized = H264Encoder::new(30).with_hardware(fake_none);
    original.set_scale(500);
    let from_native = original
        .encode_frame(1, &Frame::rgb(rgb), true, 60_000)
        .unwrap()
        .unwrap();
    let from_preview = resized.encode(1, &preview, true, 60_000).unwrap().unwrap();
    assert_eq!(from_native.payload, from_preview.payload);
}
