//! S040 场景切换。只复用两次自动关键帧及中间的 QP 轨迹，压缩重复的变化帧。
//! 固定下方中央的文字，切换外围桌面。观察静止区随编码改变的幅度和切换帧的代价。
//! 这是编码器对照，未模拟网络，也不把手工指定的 QP 当作实际码控选择。
#![allow(clippy::unwrap_used, clippy::panic)]

use peerdesk_core::{
    screen::Screen,
    video::{Codec, FrameHeader, VideoDecoder},
};
use peerdesk_e2e::RealisticDesktop;
use peerdesk_media::{
    backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted},
    screen_to_i420,
    slice_qp::SliceQp,
    soft::OpenH264Backend,
    H264Decoder,
};

const WIDTH: usize = 1440;

fn in_band(i: usize, inset: usize) -> bool {
    (576 + inset..768 - inset).contains(&(i / WIDTH))
        && (320 + inset..1120 - inset).contains(&(i % WIDTH))
}

fn desktops() -> (Screen, Screen) {
    let desk = RealisticDesktop::new(1440, 900, 1).unwrap();
    let mut pixels = desk.screen().pixels().to_vec();
    for (i, p) in pixels.iter_mut().enumerate() {
        if !in_band(i, 0) && i / WIDTH > 60 {
            *p = 0xf5_f5_f5;
        }
    }
    let light = Screen::from_pixels(1440, 900, pixels.clone()).unwrap();
    for (i, p) in pixels.iter_mut().enumerate() {
        if !in_band(i, 0) {
            *p ^= 0xff_ff_ff;
        }
    }
    (light, Screen::from_pixels(1440, 900, pixels).unwrap())
}

#[derive(Default, Debug)]
struct Measurement {
    peak: f64,
    jumps: usize,
    switch_bytes: usize,
    burst_bytes: usize,
}

fn luma(p: u32) -> f64 {
    0.299 * f64::from((p >> 16) & 255)
        + 0.587 * f64::from((p >> 8) & 255)
        + 0.114 * f64::from(p & 255)
}

impl Measurement {
    fn observe(&mut self, before: &Screen, after: &Screen) {
        assert_eq!((after.width(), after.height()), (1440, 900));
        // 内缩一个宏块，排除切换边缘。8 级只用于统计波动，不作为人眼可见阈值。
        for (i, (&a, &b)) in before.pixels().iter().zip(after.pixels()).enumerate() {
            if in_band(i, 16) {
                let delta = (luma(a) - luma(b)).abs();
                self.peak = self.peak.max(delta);
                self.jumps += usize::from(delta >= 8.0);
            }
        }
    }
}

fn measure(light: &Screen, dark: &Screen, sequence: [u8; 9]) -> Measurement {
    let mut enc = OpenH264Backend::new();
    enc.reconfigure(
        (1440, 900),
        Rates {
            bps: 16_035_000,
            fps: 60,
        },
    )
    .unwrap();
    let mut dec = H264Decoder::new().unwrap();
    let mut reader = SliceQp::new();
    let mut result = Measurement::default();
    let mut previous = None;
    for (i, qp) in sequence.into_iter().enumerate() {
        let source = if (3..8).contains(&i) { dark } else { light };
        let (_, _, y, u, v) = screen_to_i420(source);
        let ask = FrameAsk {
            token: u64::try_from(i).unwrap(),
            budget: usize::MAX,
            qp: Some(qp),
            keyframe: i == 0,
        };
        let Submitted::Ready(Finished::Frame(frame)) = enc
            .submit(
                FrameInput::I420 {
                    y: &y,
                    u: &u,
                    v: &v,
                },
                ask,
            )
            .unwrap()
        else {
            panic!("没有编码帧")
        };
        assert_eq!(reader.frame(&frame.data).qp, Some(qp));
        assert_eq!(frame.key, matches!(i, 0 | 3 | 8));
        let header = FrameHeader {
            codec: Codec::H264,
            key: frame.key,
            width: 1440,
            height: 900,
        };
        let shown = dec
            .decode_picture(&header, &frame.data)
            .unwrap()
            .unwrap()
            .to_screen()
            .unwrap();
        if let Some(before) = previous.as_ref() {
            result.observe(before, &shown);
        }
        if i == 3 {
            result.switch_bytes = frame.data.len();
        }
        if (3..8).contains(&i) {
            result.burst_bytes += frame.data.len();
        }
        previous = Some(shown);
    }
    result
}

#[test]
fn unchanged_lower_text_across_two_automatic_keyframes() {
    let (light, dark) = desktops();
    let recorded = measure(&light, &dark, [12, 12, 12, 22, 17, 14, 12, 12, 12]);
    let stable = measure(&light, &dark, [12, 12, 12, 15, 12, 12, 12, 12, 12]);
    let finest = measure(&light, &dark, [12; 9]);
    eprintln!("S040 轨迹 {recorded:?}，两步 {stable:?}，全程细节 {finest:?}");
    assert!(recorded.peak <= 55.0 && recorded.jumps <= 999);
    assert_eq!(stable.jumps, 0);
    assert_eq!(finest.jumps, 0);
    assert!(stable.peak <= 7.0);
    assert!(stable.burst_bytes <= recorded.burst_bytes);
    assert!(stable.switch_bytes <= finest.switch_bytes);
}
