//! 正常回归：静止后不能只把请求 QP 降到12，实际文字边缘也必须接近独立低QP参考。
//! 虚拟时刻只推进补帧状态；本测试不据此声称真实网络/CPU下0.5秒达标。
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::print_stdout
)]

use peerdesk_core::proto::{HEADER_LEN, MAX_DATAGRAM, VIDEO_HEADER_LEN};
use peerdesk_core::screen::Screen;
use peerdesk_core::time::Time;
use peerdesk_core::transport::{fragment, rs_parity_for, RS_PARITY_PREFIX};
use peerdesk_core::video::{Codec, FrameHeader, Pace, VideoDecoder, VideoEncoder};
use peerdesk_e2e::{luma_psnr, RealisticDesktop, SHARP_DB};
use peerdesk_media::annexb::{nal_type, nal_units, NAL_IDR};
use peerdesk_media::backend::{BackendError, BackendInfo, Reconfigured};
use peerdesk_media::backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted};
use peerdesk_media::slice_qp::SliceQp;
use peerdesk_media::soft::OpenH264Backend;
use peerdesk_media::{screen_to_i420, H264Decoder, H264Encoder, HardwareEncoder};

const FPS: u32 = 60;
const BPS: u64 = 20_000_000;
const INITIAL_QP: u8 = 26;
const REFERENCE_QP: u8 = 12;

fn software_only(_: u32, _: u32, _: u32, _: u64) -> Result<Box<dyn HardwareEncoder>, String> {
    Err("像素回归只测真实软件后端".into())
}

/// 和既有硬件画质量尺相同：源RGB亮度的水平/垂直梯度和超过64的像素为边缘。
fn edge_mse(source: &Screen, shown: &Screen) -> f64 {
    assert_eq!(
        (source.width(), source.height()),
        (shown.width(), shown.height())
    );
    let luma = |p: &u32| {
        0.299 * f64::from((p >> 16) & 0xff)
            + 0.587 * f64::from((p >> 8) & 0xff)
            + 0.114 * f64::from(p & 0xff)
    };
    let source_y: Vec<f64> = source.pixels().iter().map(luma).collect();
    let shown_y: Vec<f64> = shown.pixels().iter().map(luma).collect();
    let (w, h) = (usize::from(source.width()), usize::from(source.height()));
    let (mut error, mut count) = (0.0, 0u32);
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            let gradient = (source_y[i + 1] - source_y[i - 1]).abs()
                + (source_y[i + w] - source_y[i - w]).abs();
            if gradient > 64.0 {
                error += (source_y[i] - shown_y[i]).powi(2);
                count += 1;
            }
        }
    }
    assert!(count > 0, "固定源必须包含高对比边缘");
    error / f64::from(count)
}

/// 绕过上层fresh首帧策略：独立后端真正编码QP12 IDR，并由独立解码器重建。
fn independent_low_qp_reference(source: &Screen) -> Screen {
    let (w, h, y, u, v) = screen_to_i420(source);
    assert_eq!(
        (w, h),
        (usize::from(source.width()), usize::from(source.height()))
    );
    let mut backend = OpenH264Backend::new();
    backend
        .reconfigure(
            (source.width(), source.height()),
            Rates { bps: BPS, fps: FPS },
        )
        .unwrap();
    let output = backend
        .submit(
            FrameInput::I420 {
                y: &y,
                u: &u,
                v: &v,
            },
            FrameAsk {
                token: 1,
                budget: usize::MAX,
                qp: Some(REFERENCE_QP),
                keyframe: true,
            },
        )
        .unwrap();
    let frame = match output {
        Submitted::Ready(Finished::Frame(frame)) => frame,
        Submitted::Ready(Finished::Dropped { .. }) | Submitted::Pending => {
            panic!("同步参考编码必须真正出帧")
        }
    };
    assert!(frame.key);
    assert!(nal_units(&frame.data)
        .iter()
        .any(|nal| nal_type(nal) == NAL_IDR));
    assert_eq!(SliceQp::new().frame(&frame.data).qp, Some(REFERENCE_QP));
    let header = FrameHeader {
        codec: Codec::H264,
        key: true,
        width: source.width(),
        height: source.height(),
    };
    H264Decoder::new()
        .unwrap()
        .decode_picture(&header, &frame.data)
        .unwrap()
        .unwrap()
        .to_screen()
        .unwrap()
}

#[test]
fn static_refinement_reconstructs_pixels_near_an_independent_low_qp_idr() {
    let desk = RealisticDesktop::new(1440, 900, 1).unwrap();
    let source = desk.screen();
    let reference = independent_low_qp_reference(source);
    let reference_error = edge_mse(source, &reference);
    assert!(reference_error.is_finite() && reference_error > 0.0);

    let result = exercise(source, true);
    assert!(result.psnr >= SHARP_DB, "保留既有L1清晰门槛");
    assert!(result.edge <= reference_error * 2.0, "静态边缘实际误差 {}，独立QP12 IDR参考 {reference_error}；请求QP或收敛标记不能替代像素；IDR数{}（仅诊断）", result.edge, result.idrs);
}

#[derive(Debug, Default)]
struct ResultRow {
    edge: f64,
    psnr: f64,
    idrs: u32,
    pictures: u32,
    h264: usize,
    originals: usize,
    with_rs: usize,
    compute_us: u64,
}
impl ResultRow {
    fn account(&mut self, payload: &[u8], key: bool) {
        let max = MAX_DATAGRAM - HEADER_LEN - VIDEO_HEADER_LEN - RS_PARITY_PREFIX;
        let reference = if key {
            self.pictures
        } else {
            self.pictures - 1
        };
        let packets = fragment(self.pictures, reference, payload, max).unwrap();
        let original = payload.len() + packets.len() * (HEADER_LEN + VIDEO_HEADER_LEN);
        let parity = rs_parity_for(
            &packets,
            peerdesk_core::adaptive::Profile::WIRELESS.fec_permille,
        );
        self.originals += original;
        self.with_rs += original
            + parity
                .iter()
                .map(|p| p.data.len() + HEADER_LEN + VIDEO_HEADER_LEN)
                .sum::<usize>();
    }
}

// 使用同一个真实 OpenH264 后端，只省略针对首帧的 try_refine 实现。
#[derive(Debug)]
struct Progressive(OpenH264Backend);
impl EncoderBackend for Progressive {
    fn info(&self) -> &BackendInfo {
        self.0.info()
    }
    fn size(&self) -> Option<(u16, u16)> {
        self.0.size()
    }
    fn reconfigure(
        &mut self,
        size: (u16, u16),
        rates: Rates,
    ) -> Result<Reconfigured, BackendError> {
        self.0.reconfigure(size, rates)
    }
    fn set_rates(&mut self, rates: Rates) -> Result<(), BackendError> {
        self.0.set_rates(rates)
    }
    fn submit(&mut self, input: FrameInput<'_>, ask: FrameAsk) -> Result<Submitted, BackendError> {
        self.0.submit(input, ask)
    }
}

fn exercise(source: &Screen, detail: bool) -> ResultRow {
    let mut result = ResultRow::default();
    let mut encoder = H264Encoder::new(FPS).with_hardware(software_only);
    if !detail {
        encoder = encoder.with_soft_backend(Box::new(Progressive(OpenH264Backend::new())));
    }
    let mut decoder = H264Decoder::new().unwrap();
    let mut slice = SliceQp::new();
    let (mut frames, mut idrs, mut last) = (0u32, 0u32, None);
    // fresh全尺寸默认首帧的真实场景，随后完全走产品R0；没有直接强制12补帧。
    encoder.coarse_next(INITIAL_QP);
    for tick in 0..600u64 {
        encoder.set_pace(Pace {
            at: Time(tick * 16_667),
            rate_bps: BPS,
            link_bps: BPS,
        });
        if let Some(frame) = encoder
            .encode(
                frames + 1,
                source,
                tick == 0,
                usize::try_from(BPS / 8 / u64::from(FPS)).unwrap(),
            )
            .unwrap()
        {
            let (header, data) = FrameHeader::parse(&frame.payload).unwrap();
            frames += 1;
            result.h264 += data.len();
            result.pictures = frames;
            result.account(&frame.payload, frame.key);
            result.compute_us += encoder.timing().encode_us;
            if frames == 1 {
                assert_eq!(slice.frame(data).qp, Some(INITIAL_QP));
            }
            idrs += u32::from(nal_units(data).iter().any(|nal| nal_type(nal) == NAL_IDR));
            last = Some(decoder.decode_picture(&header, data).unwrap().unwrap());
        }
        if tick >= 12 && !encoder.wants_refine() {
            break;
        }
    }
    assert!(!encoder.wants_refine(), "补帧必须在有界调用内结束");
    let shown = last.unwrap().to_screen().unwrap();
    result.psnr = luma_psnr(&shown, source);
    result.edge = edge_mse(source, &shown);
    result.idrs = idrs;
    result
}

#[test]
#[ignore = "显式测量三组完整 H.264 与数据报的成本，虚拟时间不代表实体链路"]
fn static_transport_costs() {
    println!("seed,path,pictures,idrs,h264_bytes,data_bytes,rs_bytes,edge_mse,psnr_db,compute_us");
    for seed in [1, 2, 3] {
        let desk = RealisticDesktop::new(1440, 900, seed).unwrap();
        let reference = edge_mse(desk.screen(), &independent_low_qp_reference(desk.screen()));
        for (detail, path) in [(false, "progressive"), (true, "detail")] {
            let r = exercise(desk.screen(), detail);
            println!(
                "{seed},{path},{},{},{},{},{},{},{},{}",
                r.pictures, r.idrs, r.h264, r.originals, r.with_rs, r.edge, r.psnr, r.compute_us
            );
            if detail {
                assert!(r.edge <= 2. * reference && r.psnr >= SHARP_DB);
            }
        }
    }
}
