//! 单次回环首图实验。只接收调用方交给这个会话的 RGB，没有采集、键鼠或工具入口。

use super::{
    admit_inner, send_paced, sender_config, Admission, AdmissionKind, HostOptions, MIN_BPS,
};
use crate::{Fingerprint, Link, NetError};
use peerdesk_core::{
    auth::Auth,
    frame::Frame,
    media::{encode_job, FlightPolicy, MediaSender, Outgoing, SenderConfig},
    pacer::Pacer,
    proto::{Caps, Channel, Purpose},
    screen::Screen,
    stage_feedback::{DecodeResult, Latest, Record},
    video::{Codec, FrameHeader},
};
use peerdesk_media::{
    slice_qp::SliceQp, sps::find_sps, verified_idr::verify_first_idr, H264Encoder,
};
use std::{sync::Arc, time::Duration};

const REQUIRED: Caps = Caps::H264.with(Caps::TRANSPORT_CC).with(Caps::STAGE_TIMING);
const QP: u8 = 24;
const LIMIT: Duration = Duration::from_secs(8);

/// 只有收到对端匹配本帧的解码成功反馈才返回。不能证明物理显示器完成刷新。
#[derive(Debug, Clone, Copy)]
pub struct StartupReport {
    /// 本机回解与源 RGB 对照的亮度峰值信噪比（dB）。
    pub luma_psnr: f64,
    /// 含帧头的 IDR 字节数，不含分片和纠错。
    pub encoded_bytes: u64,
    /// 发送端实际重传的分片数。
    pub retransmitted: u32,
}

/// 授权一次回环首图测试。双方需要 H.264、逐包到达报告和解码完成反馈。
/// 使用明确指定的控制端证书指纹和会话密码，只发送本次提供的一张原尺寸 RGB。
/// 不开启任何工具流，不修改常规被控会话。总时限 8 秒。
///
/// # Errors
/// 身份、握手、首图核验、发送或解码确认失败都会关闭连接并返回错误。
pub async fn serve_verified_startup(
    link: Link,
    mut opts: HostOptions,
    expected: Fingerprint,
    source: Screen,
) -> Result<StartupReport, NetError> {
    if !link.remote_addr().ip().is_loopback()
        || link.peer_fingerprint() != &expected
        || !matches!(&opts.session.auth, Auth::Password(p) if !p.is_empty())
        || !opts.trusted.is_empty()
        || !opts.session.caps.has(REQUIRED)
        || !(MIN_BPS..=opts.max_bps).contains(&opts.start_bps)
        || !(1..=360).contains(&opts.fps)
    {
        link.close("首图验收授权或参数不符");
        return Err(NetError::Protocol("首图验收授权或参数不符"));
    }
    opts.session.caps = REQUIRED;
    opts.power = None;
    opts.monitors.clear();
    let link = Arc::new(link);
    let session = async {
        let rtt = u64::try_from(link.rtt().as_micros()).unwrap_or(u64::MAX);
        let cfg = sender_config(&opts, &link, rtt);
        let clock = Arc::clone(&link);
        let admission = admit_inner(
            Arc::clone(&link),
            opts,
            move |purpose| async move {
                if purpose != Purpose::PICTURE {
                    return Err("首图验收只接受画面".into());
                }
                tokio::task::spawn_blocking(move || prepare(&clock, cfg, rtt, source))
                    .await
                    .map_err(|_| "首图编码线程终止".to_owned())?
                    .map_err(|e| e.to_string())
            },
            AdmissionKind::VerifiedPicture(REQUIRED),
        )
        .await?;
        match admission {
            Admission::Refused(reason) => Err(NetError::Connect(reason)),
            Admission::Accepted(accepted, ready) => transmit(&accepted.link, ready).await,
        }
    };
    let result = tokio::time::timeout(LIMIT, session)
        .await
        .unwrap_or(Err(NetError::Timeout("首图验收")));
    link.close(if result.is_ok() {
        "bye"
    } else {
        "首图验收失败"
    });
    result
}

struct Ready {
    media: MediaSender,
    packets: Vec<Outgoing>,
    luma_psnr: f64,
}

fn prepare(link: &Link, cfg: SenderConfig, rtt: u64, source: Screen) -> Result<Ready, NetError> {
    let size = (source.width(), source.height());
    if size.0.max(size.1) > 4096
        || !(1..=3840 * 2160).contains(&(u32::from(size.0) * u32::from(size.1)))
    {
        return Err(NetError::Protocol("首图尺寸超限"));
    }
    let mut encoder = H264Encoder::with_max_bps(cfg.fps, cfg.max_bps)
        .with_policy(&cfg.policy)
        .with_startup_qp(Some(QP))
        .with_hardware(|_, _, _, _| Err("首图验收只用 OpenH264".into()));
    let mut media = MediaSender::detached(cfg, Codec::H264);
    media.set_reports(true);
    media.start_native(Some(FlightPolicy::Wire));
    media.enable_stage_timing();
    media.screen_changed(link.now());
    let job = media.start_frame(link.now(), rtt);
    let rgb = Arc::new(source);
    let (encoded, refine) = encode_job(&mut encoder, &job, &Frame::Rgb(Arc::clone(&rgb)), true)?;
    let encoded = encoded
        .filter(|e| e.key && e.qp == Some(QP))
        .ok_or(NetError::Protocol("没有原生 QP24 首图"))?;
    // 读实际码流，不能只依据编码器的请求参数或实验名称。
    let (_, nals) = FrameHeader::parse(&encoded.payload)?;
    if find_sps(nals).is_none_or(|sps| sps.profile_idc != 66)
        || SliceQp::new().frame(nals).qp != Some(QP)
    {
        return Err(NetError::Protocol("首图码流不符合 Baseline QP24"));
    }
    let quality = verify_first_idr(&rgb, &encoded.payload)?;
    if !quality.is_sharp() {
        return Err(NetError::Protocol("首图亮度 PSNR 低于 38 dB"));
    }
    let packets = media.finish_frame(link.now(), &job, Some(encoded), refine)?;
    Ok(Ready {
        media,
        packets,
        luma_psnr: quality.luma_psnr(),
    })
}

async fn transmit(link: &Link, ready: Ready) -> Result<StartupReport, NetError> {
    let Ready {
        mut media,
        packets,
        luma_psnr,
    } = ready;
    let mut pacer = Pacer::new(link.now());
    pacer.push(packets);
    let mut next = tokio::time::interval(Duration::from_millis(2));
    next.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut latest = Latest::default();
    loop {
        send_paced(link, &mut pacer, true, &mut media)?;
        let (header, payload) = tokio::select! {
            packet = link.recv() => packet?,
            _ = next.tick(), if !pacer.is_empty() => continue,
        };
        if header.channel != Channel::Control {
            continue;
        }
        let feedback =
            media.on_control_feedback(link.now(), header.flags, &payload, &mut latest)?;
        if let Some(again) = feedback.network {
            pacer.retain(|packet| media.wanted(packet));
            pacer.push_front(again);
        }
        if let Some(Record::ReceiveDone { result, .. }) = latest.get().map(|obs| obs.record) {
            if result != DecodeResult::Picture {
                return Err(NetError::Protocol("对端未解出首图"));
            }
            let stats = media.stats();
            return Ok(StartupReport {
                luma_psnr,
                encoded_bytes: stats.video_bytes,
                retransmitted: stats.retransmitted,
            });
        }
    }
}
