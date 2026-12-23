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

// 让产品逐帧硬编决策实际走一次 NV12 提交和 H.264 解码。用 OpenH264 代替
// Media Foundation 的编码实现，不能据此推算 Windows 硬编耗时。
#[derive(Debug)]
struct QpBackend {
    enc: OpenH264Backend,
    size: (u32, u32),
    token: u64,
    qp: u8,
}

impl peerdesk_media::HardwareEncoder for QpBackend {
    fn name(&self) -> &'static str {
        "office QP test"
    }
    fn size(&self) -> (u32, u32) {
        self.size
    }
    fn qp_floor(&self) -> Option<u8> {
        Some(16)
    }
    fn set_qp(&mut self, qp: u8) {
        self.qp = qp;
    }
    fn encode(
        &mut self,
        nv12: &[u8],
        _: u64,
        keyframe: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        let (y, uv) = nv12.split_at(usize::try_from(self.size.0 * self.size.1).unwrap());
        let u: Vec<_> = uv.iter().copied().step_by(2).collect();
        let v: Vec<_> = uv.iter().copied().skip(1).step_by(2).collect();
        self.token += 1;
        let ask = FrameAsk {
            token: self.token,
            budget: usize::MAX,
            qp: Some(self.qp),
            keyframe,
        };
        let Submitted::Ready(Finished::Frame(frame)) = self
            .enc
            .submit(FrameInput::I420 { y, u: &u, v: &v }, ask)
            .unwrap()
        else {
            panic!("同步逐帧测试应有输出")
        };
        Ok(Some((frame.data, frame.key)))
    }
}

fn open_qp(
    w: u32,
    h: u32,
    fps: u32,
    bps: u64,
) -> Result<Box<dyn peerdesk_media::HardwareEncoder>, String> {
    let mut enc = OpenH264Backend::new();
    enc.reconfigure(
        (w.try_into().unwrap(), h.try_into().unwrap()),
        Rates { bps, fps },
    )
    .unwrap();
    Ok(Box::new(QpBackend {
        enc,
        size: (w, h),
        token: 0,
        qp: 26,
    }))
}

fn chroma_mse(src: &Screen, shown: &Screen) -> f64 {
    let n = u32::from(src.width()) * u32::from(src.height());
    src.pixels()
        .iter()
        .zip(shown.pixels())
        .map(|(&a, &b)| {
            let dy = luma(a) - luma(b);
            let cb = (f64::from(a & 255) - f64::from(b & 255) - dy) / 1.772;
            let cr = (f64::from((a >> 16) & 255) - f64::from((b >> 16) & 255) - dy) / 1.402;
            (cb * cb + cr * cr) / 2.0
        })
        .sum::<f64>()
        / f64::from(n)
}

#[test]
fn clear_native_desktop_stays_readable_when_content_resumes() {
    use peerdesk_e2e::Action;
    let (moving, last, source) = resume(Action::Scrolling, 1, (1440, 900));
    // 同一逐帧后端允许的最佳独立关键帧。与更严格的软件 QP12
    // 基准的差距由下方矩阵记录并交给 office_matrix.py 判定。
    let reference = replay(&source, &[16]).shown;
    assert_eq!(moving.len(), 2);
    assert!(
        moving.iter().all(|&(qp, db)| qp <= 30 && db >= SHARP_DB),
        "{moving:?}"
    );
    assert!(luma_psnr(&source, &last) >= SHARP_DB);
    assert!(luma_ssim(&source, &last) >= 0.98);
    assert!(edge_mse(&source, &last) <= 2.0 * edge_mse(&source, &reference));
    assert!(chroma_mse(&source, &last) <= 2.0 * chroma_mse(&source, &reference));
}

#[test]
#[ignore = "逐帧解码与像素对照，单独运行并留存输出"]
#[allow(clippy::print_stderr)]
fn native_resume_pixel_matrix() {
    use peerdesk_e2e::Action;
    for size in [(1440, 900), (2240, 1400)] {
        for seed in [1, 7, 42] {
            for motion in [
                Action::Typing,
                Action::Scrolling,
                Action::Dragging,
                Action::Switching,
                Action::Pointer,
            ] {
                let (_, _, source) = resume(motion, seed, size);
                let reference = replay(&source, &[12]).shown;
                eprintln!(
                    "reference action={} seed={seed} width={} height={} edge={:.6} chroma={:.6}",
                    motion.name(),
                    size.0,
                    size.1,
                    edge_mse(&source, &reference),
                    chroma_mse(&source, &reference)
                );
            }
        }
    }
}

#[allow(clippy::print_stderr)]
fn resume(
    motion: peerdesk_e2e::Action,
    seed: u64,
    size: (u16, u16),
) -> (Vec<(u8, f64)>, Screen, Screen) {
    use peerdesk_core::{
        video::{Pace, VideoEncoder},
        Time,
    };
    use peerdesk_e2e::Action;
    let mut desk = RealisticDesktop::new(size.0, size.1, seed).unwrap();
    let mut encoder = peerdesk_media::H264Encoder::new(60).with_hardware(open_qp);
    let mut decoder = H264Decoder::new().unwrap();
    let mut slice = SliceQp::new();
    let mut frame = 0;
    let mut previous = 0.0;
    let mut resumed = Vec::new();
    let mut final_picture = None;
    for i in 0..=80_u64 {
        let changed = match i {
            0 => true,
            1 if motion == Action::Switching => desk.step(Action::Pointer).unwrap(),
            1 => desk.step(Action::Switching).unwrap(),
            35 | 36 => desk.step(motion).unwrap(),
            _ => false,
        };
        let (rate_bps, link_bps) = match i {
            0..=1 => (524_640, 700_000),
            35 => (8_848_320, 10_219_451),
            36 => (3_499_200, 18_663_091),
            _ => (15_473_000, 21_000_000),
        };
        if i == 35 {
            assert!(previous >= SHARP_DB, "尚无清晰参照：{previous}");
        }
        encoder.set_pace(Pace {
            at: Time(i * 33_333),
            rate_bps,
            link_bps,
        });
        let Some(encoded) = encoder
            .encode(
                frame + 1,
                desk.screen(),
                changed,
                usize::try_from(rate_bps / 8 / 60).unwrap(),
            )
            .unwrap()
        else {
            continue;
        };
        frame += 1;
        let (header, data) = FrameHeader::parse(&encoded.payload).unwrap();
        let qp = slice.frame(data).qp.unwrap();
        let shown = decoder
            .decode_picture(&header, data)
            .unwrap()
            .unwrap()
            .to_screen()
            .unwrap();
        let db = luma_psnr(desk.screen(), &shown);
        if (35..=36).contains(&i) && changed {
            resumed.push((qp, db));
        }
        if i >= 35 {
            eprintln!("office action={} seed={seed} width={} height={} tick={i} frame={frame} qp={qp} bytes={} db={db:.6} ssim={:.7} edge={:.5} chroma={:.6}",
                motion.name(), size.0, size.1, data.len(), luma_ssim(desk.screen(), &shown), edge_mse(desk.screen(), &shown),
                chroma_mse(desk.screen(), &shown));
        }
        previous = db;
        final_picture = Some(shown);
    }
    (resumed, final_picture.unwrap(), desk.screen().clone())
}

#[test]
#[ignore = "比较逐帧硬编 QP 下限和独立软件参考"]
#[allow(clippy::print_stderr)]
fn edge_reference() {
    use peerdesk_e2e::Action;
    let mut desk = RealisticDesktop::new(1440, 900, 1).unwrap();
    for action in [Action::Switching, Action::Scrolling, Action::Scrolling] {
        desk.step(action).unwrap();
    }
    let screen = desk.screen();
    for seq in [
        &[12][..],
        &[16],
        &[16, 16],
        &[16, 16, 16, 16],
        &[30, 16],
        &[30, 20, 16],
        &[30, 20, 16, 16, 16],
    ] {
        let result = replay(screen, seq);
        eprintln!(
            "edge {seq:?} db={} edge={} color={} ssim={} bytes={}",
            luma_psnr(screen, &result.shown),
            edge_mse(screen, &result.shown),
            chroma_mse(screen, &result.shown),
            luma_ssim(screen, &result.shown),
            result.wire
        );
    }
}

// 首幅 QP26 的文字细节必须相对于独立 QP12 参考实测。随后恢复滚动，
// 确保试编接管后能沿同一已提交的参考连续解码。
#[test]
#[allow(clippy::print_stderr)]
fn first_static_refine_restores_detail_and_keeps_a_decodable_reference() {
    use peerdesk_core::{
        video::{Pace, VideoEncoder},
        Time,
    };
    const RATE: u64 = 20_000_000;
    for seed in [1, 2, 3] {
        let mut desktop = RealisticDesktop::new(1440, 900, seed).unwrap();
        let mut enc = peerdesk_media::H264Encoder::new(60)
            .with_hardware(|_, _, _, _| Err("软件像素测试".into()));
        let mut dec = H264Decoder::new().unwrap();
        let mut bytes = 0;
        let mut slice = SliceQp::new();
        enc.coarse_next(26);
        for (frame, us) in [(1, 0), (2, 210_000), (3, 270_000)] {
            if frame == 3 {
                assert!(desktop.step(peerdesk_e2e::Action::Scrolling).unwrap());
            }
            let src = desktop.screen();
            enc.set_pace(Pace {
                at: Time(us),
                rate_bps: RATE,
                link_bps: RATE,
            });
            let result = enc
                .encode(
                    frame,
                    src,
                    frame != 2,
                    usize::try_from(RATE / 8 / 60).unwrap(),
                )
                .unwrap()
                .unwrap();
            let (header, data) = FrameHeader::parse(&result.payload).unwrap();
            bytes += data.len();
            let qp = slice.frame(data).qp.unwrap();
            let picture = dec
                .decode_picture(&header, data)
                .unwrap()
                .unwrap()
                .to_screen()
                .unwrap();
            if frame == 1 {
                assert!(header.key);
                assert_eq!(qp, 26);
            } else if frame == 2 {
                let reference = replay(src, &[12]).shown;
                let err = edge_mse(src, &picture);
                let independent = edge_mse(src, &reference);
                let db = luma_psnr(src, &picture);
                let ssim = luma_ssim(src, &picture);
                eprintln!("detail seed={seed} bytes={bytes} edge={err:.6} ref={independent:.6} db={db:.4} ssim={ssim:.6}");
                assert!(!header.key && !enc.wants_refine());
                assert_eq!(qp, 12);
                assert!(err <= 2.0 * independent && db >= SHARP_DB && ssim >= 0.98);
                assert!(chroma_mse(src, &picture) <= 2.0 * chroma_mse(src, &reference));
            } else {
                assert!(luma_psnr(src, &picture) >= SHARP_DB);
            }
        }
    }
}
