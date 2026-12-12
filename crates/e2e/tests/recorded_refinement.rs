//! 两次用户会话的原尺寸关键帧和细化序列。只有 QP 顺序来自记录。
//! 画面是合成的固定桌面。这里验证真实码流和像素，不推断用户屏幕或网络延迟。
#![allow(clippy::unwrap_used, clippy::panic)]
use peerdesk_core::{
    screen::Screen,
    video::{Codec, FrameHeader, VideoDecoder},
};
use peerdesk_e2e::{luma_psnr, RealisticDesktop, SHARP_DB};
use peerdesk_media::{
    backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted},
    screen_to_i420,
    slice_qp::SliceQp,
    soft::OpenH264Backend,
    H264Decoder,
};

struct ResultFrame {
    shown: Screen,
    wire: usize,
}

fn replay(source: &Screen, sequence: &[u8]) -> ResultFrame {
    let (_, _, y, u, v) = screen_to_i420(source);
    let mut enc = OpenH264Backend::new();
    enc.reconfigure(
        (source.width(), source.height()),
        Rates {
            bps: 20_000_000,
            fps: 60,
        },
    )
    .unwrap();
    let mut decoder = H264Decoder::new().unwrap();
    let mut qp_reader = SliceQp::new();
    let mut wire = 0;
    let mut last = None;
    for (i, &qp) in sequence.iter().enumerate() {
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
            panic!("软件编码没有给出画面");
        };
        assert_eq!(qp_reader.frame(&frame.data).qp, Some(qp));
        assert_eq!(frame.key, i == 0);
        let header = FrameHeader {
            codec: Codec::H264,
            key: frame.key,
            width: source.width(),
            height: source.height(),
        };
        let bytes = header.frame(&frame.data).len();
        // 固定 MTU，无重传和纠错，对比初始分片总量。
        wire += bytes + bytes.div_ceil(1162) * 32;
        last = Some(
            decoder
                .decode_picture(&header, &frame.data)
                .unwrap()
                .unwrap()
                .to_screen()
                .unwrap(),
        );
    }
    ResultFrame {
        shown: last.unwrap(),
        wire,
    }
}

fn luma(pixel: u32) -> f64 {
    0.299 * f64::from((pixel >> 16) & 255)
        + 0.587 * f64::from((pixel >> 8) & 255)
        + 0.114 * f64::from(pixel & 255)
}

fn edge_mse(src: &Screen, shown: &Screen) -> f64 {
    assert_eq!((shown.width(), shown.height()), (src.width(), src.height()));
    let width = usize::from(src.width());
    let y = |i: usize| luma(*src.pixels().get(i).unwrap());
    let mut total = 0.;
    let mut count = 0u32;
    for (i, pixel) in shown.pixels().iter().enumerate() {
        if i < width || i + width >= src.pixels().len() || i % width == 0 || i % width + 1 == width
        {
            continue;
        }
        if (y(i + 1) - y(i - 1)).abs() + (y(i + width) - y(i - width)).abs() > 64.0 {
            total += (y(i) - luma(*pixel)).powi(2);
            count += 1;
        }
    }
    assert!(count > 0);
    total / f64::from(count)
}

#[test]
fn final_qp_is_not_a_pixel_receipt() {
    let desktop = RealisticDesktop::new(1440, 900, 1).unwrap();
    let source = desktop.screen();
    let reference = replay(source, &[12]);
    let edge = edge_mse(source, &reference.shown);
    assert!(edge > 0.0);
    let morning: &[u8] = &[47, 38, 34, 30, 25, 22, 20, 19, 18, 16, 14, 12];
    let evening: &[u8] = &[36, 30, 27, 25, 21, 19, 16, 15, 13, 12];
    for seq in [morning, evening] {
        let recorded = replay(source, seq);
        let direct = replay(source, &[*seq.first().unwrap(), 12]);
        let error = edge_mse(source, &direct.shown);
        assert!(error <= 2.0 * edge);
        assert!(error <= edge_mse(source, &recorded.shown));
        let psnr = luma_psnr(source, &direct.shown);
        assert!(psnr >= SHARP_DB && psnr >= luma_psnr(source, &recorded.shown));
        assert!(direct.wire <= recorded.wire);
    }
}
/// 在 8 位亮度上计算局部 SSIM，8×8 窗、步长 4，样本方差。只用于同尺寸合成画面对照。
fn luma_ssim(src: &Screen, shown: &Screen) -> f64 {
    let (w, h) = (src.width(), src.height());
    assert_eq!((w, h), (shown.width(), shown.height()));
    assert!(w >= 8 && h >= 8);
    let mut score = 0.0;
    let mut count = 0u32;
    for y in (0..=h - 8).step_by(4) {
        for x in (0..=w - 8).step_by(4) {
            let mut sums = Moments::default();
            for j in y..y + 8 {
                for (&a, &b) in src.row(x, j, 8).iter().zip(shown.row(x, j, 8)) {
                    sums.observe(luma(a).round(), luma(b).round());
                }
            }
            score += sums.ssim();
            count += 1;
        }
    }
    score / f64::from(count)
}

#[derive(Default)]
struct Moments {
    a: f64,
    b: f64,
    squares: f64,
    product: f64,
}

impl Moments {
    fn observe(&mut self, a: f64, b: f64) {
        self.a += a;
        self.b += b;
        self.squares += a * a + b * b;
        self.product += a * b;
    }

    fn ssim(&self) -> f64 {
        const N: f64 = 64.0;
        const C1: f64 = 2.55 * 2.55;
        const C2: f64 = 7.65 * 7.65;
        let mean_product = self.a * self.b / (N * N);
        let mean_squares = (self.a * self.a + self.b * self.b) / (N * N);
        let covariance = (self.product - N * mean_product) / (N - 1.0);
        let variance_sum = (self.squares - N * mean_squares) / (N - 1.0);
        let brightness = (2.0 * mean_product + C1) / (mean_squares + C1);
        brightness * (2.0 * covariance + C2) / (variance_sum + C2)
    }
}

#[test]
fn static_reference_needs_structural_detail_as_well_as_psnr() {
    let desktop = RealisticDesktop::new(1440, 900, 1).unwrap();
    let src = desktop.screen();
    assert_eq!(luma_ssim(src, src), 1.0);
    let coarse = replay(src, &[24]);
    let clear = replay(src, &[16]);
    // 同一原图，亮度 PSNR 两次都超过 38 dB。旧研究文档的静态 SSIM 目标能识别前者。
    assert!(luma_psnr(&coarse.shown, src) >= SHARP_DB);
    assert!(luma_psnr(&clear.shown, src) >= SHARP_DB);
    assert!(luma_ssim(src, &coarse.shown) < 0.98);
    assert!(luma_ssim(src, &clear.shown) >= 0.98);
}
