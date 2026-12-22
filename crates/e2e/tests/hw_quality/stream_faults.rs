//! 注入测试（Windows，不进默认测试）：我们自己的 D3D11 解码器在真显卡上遇到码流问题时的行为。
//!
//! 为什么（2026-12-05）：降级链、关键帧请求、出错分类（`docs/research/P-win-d3d11-decoder.md` 5.1）以前只在 Linux 上用假后端测过，
//! 没在真硬件上跑过。这里用办公室的硬件编码器（QSV）编的真实码流，中间丢一个 P 帧，走和产品一样的路径
//! （`open_d3d11_hardware_decoder`：D3D11 → Media Foundation 降级链，外面套 `AutoH264Decoder`），看：
//!
//! 1. 丢帧后下一个 P 帧：结论是码流问题（`HwError::Stream`），解码器没有被换掉；
//! 2. 等关键帧期间：一律不出画面（没有花屏的帧），每 2 秒重新请求一次关键帧（`KEYFRAME_REREQUEST_PERIOD`）；
//! 3. 下一个 IDR 来了恢复，IDR 和之后每一帧都和系统解码器（`Lock2D`）逐字节相同。
//!
//! 两条路各跑一遍：直接问分类结果（`decode_nv12_classified`，能看见 `Stream` 还是 `Hardware`），
//! 和产品用的 `AutoH264Decoder::decode_picture`（码流问题表现为解码错误，接收端据此请求关键帧；硬件解码器要还在）。
//!
//! 没有做的两项：B 帧码流（办公室的编码器——QSV 低延迟配置、OpenH264 Baseline——都不出 B 帧，没有现成码流；手改 slice 头不是真码流，不造假，
//! 这一类只在 Linux 的单元测试里验证分类和降级）、设备丢失（在这台机器上触发不了，由 `hw_chain` 和 `dec_surface::classify` 的单元测试用假解码器覆盖）。
//!
//! 运行：`cargo test --release -p peerdesk-e2e --test hw_quality lost_p_frame -- --ignored --nocapture`。

use std::sync::Arc;
use std::time::{Duration, Instant};

use peerdesk_core::frame::{Nv12, Picture};
use peerdesk_core::video::{Codec, FrameHeader, VideoDecoder};
use peerdesk_e2e::{Action, RealisticDesktop};
use peerdesk_media::dec_surface::ReadbackMode;
use peerdesk_media::{
    open_d3d11_hardware_decoder, AutoH264Decoder, HardwareDecoder, HwError, MfDecodeProbe,
};

use super::decode_latency::{collect, encode_stream_with_keys, first_difference};
use super::size_from_env;

/// 总帧数、第二个关键帧的位置、丢掉的 P 帧。
const FRAMES: usize = 60;
const SECOND_KEY: usize = 40;
const DROPPED: usize = 20;
/// 等关键帧期间观察多久（要覆盖两次重新请求：2 秒和 4 秒）。
const WAIT_FOR: Duration = Duration::from_millis(5500);
/// 解码器说好每隔这么久重新请求一次（`h264_dec::KEYFRAME_REREQUEST_PERIOD`）。
const REREQUEST: Duration = Duration::from_secs(2);
/// 交帧的节拍（60 Hz）。
const TICK: Duration = Duration::from_micros(16_667);

/// 一帧交进去的结果，两条路统一成这几种。
enum Fed {
    Picture(Arc<Nv12>),
    /// 没有画面，没有错误（等关键帧期间已经请求过的丢帧，或还没有输出）。
    Nothing,
    /// 码流问题：请求关键帧。
    Stream,
    /// 硬件故障：换了解码器（这个测试里不该出现）。
    Hardware,
    /// 交的不是 NV12 画面（硬件解码器应当交 NV12）。
    Unexpected,
}

/// 被测的一条路。
enum Rig {
    /// 直接问降级链（看得见 `Stream` 和 `Hardware`）。
    Classified(Box<dyn HardwareDecoder>),
    /// 产品用的包装：码流问题是解码错误。
    Auto(Box<AutoH264Decoder>, FrameHeader),
}

impl Rig {
    fn open(auto: bool, size: (u16, u16)) -> Result<Self, String> {
        let hw = open_d3d11_hardware_decoder()?;
        if auto {
            let header = FrameHeader {
                codec: Codec::H264,
                key: false,
                width: size.0,
                height: size.1,
            };
            let dec = AutoH264Decoder::with_hardware(Some(hw)).map_err(|e| e.to_string())?;
            Ok(Self::Auto(Box::new(dec), header))
        } else {
            Ok(Self::Classified(hw))
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Classified(_) => "直接问分类结果",
            Self::Auto(..) => "经 AutoH264Decoder（产品路径）",
        }
    }

    /// 现在用的解码器名称（换了降级链或软解，名称会变）。
    fn backend(&self) -> String {
        match self {
            Self::Classified(hw) => hw.name().to_owned(),
            Self::Auto(dec, _) => dec.backend(),
        }
    }

    fn feed(&mut self, key: bool, data: &[u8]) -> Fed {
        match self {
            Self::Classified(hw) => match hw.decode_nv12_classified(data) {
                Ok(Some(p)) => Fed::Picture(Arc::new(p)),
                Ok(None) => Fed::Nothing,
                Err(HwError::Stream(_)) => Fed::Stream,
                Err(HwError::Hardware(_)) => Fed::Hardware,
            },
            Self::Auto(dec, header) => {
                header.key = key;
                match dec.decode_picture(header, data) {
                    Ok(Some(Picture::Nv12(p))) => Fed::Picture(p),
                    Ok(Some(
                        Picture::Gpu(_)
                        | Picture::Rgb(_)
                        | Picture::Described(_)
                        | Picture::Presented { .. },
                    )) => Fed::Unexpected,
                    Ok(None) => Fed::Nothing,
                    // 码流问题：解码错误（接收端据此请求关键帧）；硬件故障时 Auto 自己换软解、不报错，由 backend() 的变化看出来
                    Err(_) => Fed::Stream,
                }
            }
        }
    }
}

/// 一帧画面和基线逐字节比，不同返回说明。
fn differs(got: &Fed, want: &Nv12) -> Option<String> {
    match got {
        Fed::Picture(p) => first_difference(want, p),
        Fed::Nothing => Some("没有画面".to_owned()),
        Fed::Stream => Some("报码流问题".to_owned()),
        Fed::Hardware => Some("报硬件故障".to_owned()),
        Fed::Unexpected => Some("交的不是 NV12".to_owned()),
    }
}

#[test]
#[ignore = "注入测试，要 Windows 和显卡，约 20 秒：cargo test --release -p peerdesk-e2e --test hw_quality lost_p_frame -- --ignored --nocapture"]
fn lost_p_frame_is_a_stream_problem_and_an_idr_recovers() {
    let size = if std::env::var_os("PEERDESK_HWQ_SIZE").is_some() {
        size_from_env()
    } else {
        (1920, 1080)
    };
    let mut desk = RealisticDesktop::new(size.0, size.1, 1).unwrap();
    let mut frames = Vec::new();
    let (mut w, mut h) = (0, 0);
    for i in 0..FRAMES {
        let _ = desk
            .step(if i % 3 == 0 {
                Action::Typing
            } else {
                Action::Scrolling
            })
            .unwrap();
        let (fw, fh, nv12) = peerdesk_media::screen_to_nv12(desk.screen());
        (w, h) = (fw, fh);
        frames.push(nv12);
    }
    let (stream, enc_name) = encode_stream_with_keys(&frames, (w, h), false, &[0, SECOND_KEY]);
    assert_eq!(
        stream.len(),
        FRAMES,
        "编码器没有一帧出一包（{enc_name}），注入的帧号对不上"
    );
    println!(
        "\n# 注入测试：{w}×{h}，{FRAMES} 帧，第 {SECOND_KEY} 帧是第二个 IDR，丢第 {DROPPED} 帧；码流由 {enc_name} 编出"
    );
    // 基线：系统解码器 + Lock2D 解整段码流（没丢帧），按帧号对
    let (ref_name, reference) = collect(
        || MfDecodeProbe::with_readback(ReadbackMode::Lock2d),
        &stream,
    )
    .unwrap();
    assert_eq!(reference.len(), FRAMES, "基线 {ref_name} 没有一帧一画面");

    for auto in [false, true] {
        let mut rig = Rig::open(auto, size).unwrap();
        let before = rig.backend();
        println!("\n## {}：{before}", rig.label());
        let is_key = |i: usize| i == 0 || i == SECOND_KEY;

        // 1. 丢帧之前：每帧当次交出，和基线逐字节相同
        for i in 0..DROPPED {
            let got = rig.feed(is_key(i), &stream[i]);
            if let Some(why) = differs(&got, &reference[i]) {
                panic!("丢帧之前第 {i} 帧和基线不同：{why}");
            }
        }
        // 2. 丢掉第 DROPPED 帧；下一个 P 帧：码流问题，解码器没被换掉
        let first = rig.feed(false, &stream[DROPPED + 1]);
        assert!(
            matches!(first, Fed::Stream),
            "丢帧后的下一个 P 帧应当报码流问题"
        );
        assert_eq!(rig.backend(), before, "码流问题不该换解码器");
        println!(
            "丢第 {DROPPED} 帧后第 {} 帧：码流问题（请求关键帧），解码器留着",
            DROPPED + 1
        );

        // 3. 等关键帧：一直喂非 IDR 帧（循环用丢帧之后、第二个 IDR 之前的那些），不许出画面；记每次“请求关键帧”的时刻
        let started = Instant::now();
        let mut asks = vec![Duration::ZERO];
        let (mut fed, mut quiet) = (0u32, 0u32);
        let mut next = started;
        let pool = &stream[DROPPED + 2..SECOND_KEY];
        while started.elapsed() < WAIT_FOR {
            let data = &pool[fed as usize % pool.len()];
            match rig.feed(false, data) {
                Fed::Picture(_) => panic!("等关键帧期间出了画面（花屏的风险）"),
                Fed::Hardware | Fed::Unexpected => panic!("等关键帧期间报了硬件故障或交了怪画面"),
                Fed::Stream => asks.push(started.elapsed()),
                Fed::Nothing => quiet += 1,
            }
            fed += 1;
            next += TICK;
            if let Some(wait) = next.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
        }
        assert_eq!(rig.backend(), before, "等关键帧期间换了解码器");
        let gaps: Vec<f64> = asks
            .windows(2)
            .map(|p| (p[1] - p[0]).as_secs_f64())
            .collect();
        println!(
            "等关键帧 {:.1} 秒：喂了 {fed} 帧，没有画面；静默丢弃 {quiet} 帧，请求关键帧 {} 次（含丢帧那一次），相邻请求间隔 {gaps:.2?} 秒",
            started.elapsed().as_secs_f64(),
            asks.len()
        );
        assert_eq!(
            asks.len(),
            3,
            "5.5 秒里应当是丢帧那一次加 2 秒、4 秒各一次，共 3 次"
        );
        for g in &gaps {
            assert!(
                (REREQUEST.as_secs_f64() - 0.05..=REREQUEST.as_secs_f64() + 0.25).contains(g),
                "重新请求的间隔 {g:.2} 秒，应当是 2 秒"
            );
        }

        // 4. IDR 恢复，之后每一帧和基线逐字节相同
        let mut bad = 0;
        for i in SECOND_KEY..FRAMES {
            let got = rig.feed(is_key(i), &stream[i]);
            if let Some(why) = differs(&got, &reference[i]) {
                println!("  恢复后第 {i} 帧和基线不同：{why}");
                bad += 1;
            }
        }
        println!(
            "第 {SECOND_KEY} 帧的 IDR 起 {} 帧和基线逐字节比较：{bad} 处不同；解码器：{}",
            FRAMES - SECOND_KEY,
            rig.backend()
        );
        assert_eq!(bad, 0, "IDR 恢复之后的画面和基线不一致");
        assert_eq!(rig.backend(), before, "恢复之后换了解码器");
    }
}
