//! 被控端每秒发给控制端的状态（控制端“详情”面板显示对方的编码器、编码耗时等）。
//!
//! 走控制通道的数据报，开头一个标记字节区分于反馈。只在双方都声明 [`crate::proto::Caps::HOST_STATS`]
//! 时发（老版本收到不认识的数据报只会计为异常数据报，但我们不发给它）。解码容忍末尾多出的字段，
//! 以后可以往后加。

use crate::error::Error;
use crate::view_fps::ViewFps;
use crate::view_picture::ViewPicture;
use crate::wire::{Reader, Writer};

/// 标记字节。
pub const TAG: u8 = 0xA5;
const MAX_TEXT: usize = 64;
/// 没有测到时的值。
pub const UNKNOWN: u16 = u16::MAX;

/// 本机策略算出的上限和本次会话已采用的请求。实际调节上限仍是 HostStats.fps_cap。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewFpsStatus {
    pub host_cap: u16,
    pub request: ViewFps,
}

impl ViewFpsStatus {
    /// 末尾缺失、不认识或与动态上限矛盾时只忽略扩展，保留原来的统计。
    fn read(r: &mut Reader<'_>, fps_cap: u16) -> Option<Self> {
        let request = ViewFps::from_code(r.u16().ok()?)?;
        let host_cap = r.u16().ok()?;
        let bound = request.cap().unwrap_or(u32::MAX).min(u32::from(host_cap));
        (1..=bound)
            .contains(&u32::from(fps_cap))
            .then_some(Self { host_cap, request })
    }
}

/// 被控端以明确版本公告支持的画质设置，随每次状态报告重复发送。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewPictureStatus {
    pub host: ViewPicture,
    pub request: ViewPicture,
    pub effective: ViewPicture,
    pub max_bps: u32,
}

impl ViewPictureStatus {
    const VERSION: u16 = 0xf201;

    fn read(r: &mut Reader<'_>) -> Option<Self> {
        if r.u16().ok()? != Self::VERSION {
            return None;
        }
        let host = ViewPicture::from_code(r.u16().ok()?)?;
        let request = ViewPicture::from_code(r.u16().ok()?)?;
        let effective = ViewPicture::from_code(r.u16().ok()?)?;
        let max_bps = r.u32().ok()?;
        (max_bps > 0).then_some(Self {
            host,
            request,
            effective,
            max_bps,
        })
    }
}

/// 被控端的状态。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostStats {
    /// 编码器（例如“硬件 NVIDIA H.264 Encoder MFT”“软件 OpenH264”）。
    pub encoder: String,
    /// 采集的分辨率。
    pub width: u16,
    /// 采集的分辨率。
    pub height: u16,
    /// 这一秒发出的帧数。
    pub fps: u16,
    /// 帧率上限（帧率调节给的）。
    pub fps_cap: u16,
    /// 编码一帧的耗时（毫秒）。
    pub encode_ms: u16,
    /// 目标码率（kbps）。
    pub target_kbps: u32,
    /// 这一秒实际发出的画面码率（kbps）。
    pub sent_kbps: u32,
    /// 纠错比例（千分比）。
    pub fec_permille: u16,
    /// 码率控制画像（stable、wireless 等）。
    pub profile: String,
    /// 被控端到它的路由器的往返时间（毫秒）；[`UNKNOWN`] 表示没测到。
    pub router_ms: u16,
    /// 仅双方协商了 VIEW_FPS 时追加。
    pub view_fps: Option<ViewFpsStatus>,
    /// 可选的画质与模式扩展，紧跟已协商的帧率扩展。
    pub view_picture: Option<ViewPictureStatus>,
}

fn clip(s: &str) -> &str {
    let mut end = s.len().min(MAX_TEXT);
    while !s.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    s.get(..end).unwrap_or_default()
}

impl HostStats {
    /// 编码成数据报载荷。
    ///
    /// # Errors
    /// 不会出错（文字已截到上限）；保留错误类型以便以后加字段。
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut w = Writer::new();
        w.u8(TAG).u8(1);
        w.string(clip(&self.encoder), MAX_TEXT)?;
        w.u16(self.width)
            .u16(self.height)
            .u16(self.fps)
            .u16(self.fps_cap)
            .u16(self.encode_ms);
        w.u32(self.target_kbps)
            .u32(self.sent_kbps)
            .u16(self.fec_permille);
        w.string(clip(&self.profile), MAX_TEXT)?;
        w.u16(self.router_ms);
        if let Some(status) = self.view_fps {
            w.u16(status.request.code()).u16(status.host_cap);
            if let Some(picture) = self.view_picture {
                w.u16(ViewPictureStatus::VERSION)
                    .u16(picture.host.code())
                    .u16(picture.request.code())
                    .u16(picture.effective.code())
                    .u32(picture.max_bps);
            }
        }
        Ok(w.into_vec())
    }

    /// 写进控制端日志的一行（每秒一次）。控制端的诊断包里就能看到被控端当时的帧率上限、目标码率、编码耗时和分辨率，
    /// 不用再要被控端的日志（2026-12-06 手机外网实测：手机日志里只有收到的结果，分不清慢在内容还是在码率控制）。
    #[must_use]
    pub fn line(&self) -> String {
        let router = if self.router_ms == UNKNOWN {
            "没测到".to_owned()
        } else {
            format!("{} ms", self.router_ms)
        };
        format!(
            "被控端 发出 {} 帧（上限 {}）目标 {} kbps 实发 {} kbps 编码 {} ms 采集 {}×{} 纠错 {}‰ 画像 {} 编码器 {} 到路由器 {}",
            self.fps,
            self.fps_cap,
            self.target_kbps,
            self.sent_kbps,
            self.encode_ms,
            self.width,
            self.height,
            self.fec_permille,
            self.profile,
            self.encoder,
            router,
        )
    }

    /// 解码。不是状态数据报（标记不对）或数据不完整时出错；末尾多出的字段忽略。
    ///
    /// # Errors
    /// 见上。
    pub fn decode(buf: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(buf);
        let tag = r.u8()?;
        if tag != TAG {
            return Err(Error::UnknownMessage(tag));
        }
        let _version = r.u8()?;
        let mut stats = Self {
            encoder: r.string(MAX_TEXT)?,
            width: r.u16()?,
            height: r.u16()?,
            fps: r.u16()?,
            fps_cap: r.u16()?,
            encode_ms: r.u16()?,
            target_kbps: r.u32()?,
            sent_kbps: r.u32()?,
            fec_permille: r.u16()?,
            profile: r.string(MAX_TEXT)?,
            router_ms: r.u16()?,
            view_fps: None,
            view_picture: None,
        };
        if r.remaining() >= 4 {
            stats.view_fps = ViewFpsStatus::read(&mut r, stats.fps_cap);
            if stats.view_fps.is_some() {
                stats.view_picture = ViewPictureStatus::read(&mut r);
            }
        }
        Ok(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_tolerance() {
        let s = HostStats {
            encoder: "硬件 NVIDIA H.264 Encoder MFT".into(),
            width: 1920,
            height: 1080,
            fps: 58,
            fps_cap: 60,
            encode_ms: 4,
            target_kbps: 12_000,
            sent_kbps: 3_100,
            fec_permille: 150,
            profile: "wireless".into(),
            router_ms: 3,
            view_fps: None,
            view_picture: None,
        };
        assert_eq!(
            s.line(),
            "被控端 发出 58 帧（上限 60）目标 12000 kbps 实发 3100 kbps 编码 4 ms 采集 1920×1080 纠错 150‰ \
             画像 wireless 编码器 硬件 NVIDIA H.264 Encoder MFT 到路由器 3 ms"
        );
        let unmeasured = HostStats {
            router_ms: UNKNOWN,
            ..HostStats::default()
        };
        assert!(
            unmeasured.line().ends_with("到路由器 没测到"),
            "{}",
            unmeasured.line()
        );
        let mut bytes = s.encode().unwrap();
        assert_eq!(HostStats::decode(&bytes).unwrap(), s);
        // 以后加的字段：老版本忽略
        bytes.extend_from_slice(&[1, 2, 3]);
        assert_eq!(HostStats::decode(&bytes).unwrap(), s);
        // 不是状态数据报 / 不完整
        assert!(HostStats::decode(&[0x00, 1]).is_err());
        assert!(HostStats::decode(&bytes[..10]).is_err());
        // 太长的名字截断（不切断字符）
        let long = HostStats {
            encoder: "编".repeat(40),
            ..HostStats::default()
        };
        let back = HostStats::decode(&long.encode().unwrap()).unwrap();
        assert!(back.encoder.len() <= MAX_TEXT && back.encoder.chars().all(|c| c == '编'));
    }
}

#[cfg(test)]
mod view_fps_tests {
    use super::*;

    #[test]
    fn viewer_fps_appends_only_the_negotiated_extension() {
        let mut stats = HostStats {
            fps_cap: 20,
            ..HostStats::default()
        };
        let legacy = stats.encode().unwrap();
        assert_eq!(
            legacy,
            [0xa5, 1, 0, 0, 0, 0, 0, 0, 0, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(HostStats::decode(&legacy).unwrap(), stats);
        stats.view_fps = Some(ViewFpsStatus {
            host_cap: 60,
            request: ViewFps::Fps30,
        });
        let mut expected = legacy.clone();
        expected.extend_from_slice(&[0xf1, 1, 0, 60]);
        assert_eq!(stats.encode().unwrap(), expected);
        assert_eq!(HostStats::decode(&expected).unwrap(), stats);
        for tail in [&[0xf1, 1, 0][..], &[0xf1, 7, 0, 60], &[0xf1, 1, 0, 10]] {
            let mut malformed = legacy.clone();
            malformed.extend_from_slice(tail);
            assert_eq!(HostStats::decode(&malformed).unwrap().view_fps, None);
        }
    }
}

#[cfg(test)]
mod picture_tests {
    use super::*;
    use crate::policy::{Quality, UsageMode};

    #[test]
    fn viewer_picture_extension_needs_fps_and_survives_truncation() {
        let mut stats = HostStats {
            fps_cap: 30,
            ..HostStats::default()
        };
        let legacy = stats.encode().unwrap();
        let request = ViewPicture {
            quality: Quality::Smooth,
            mode: UsageMode::Design,
        };
        stats.view_picture = Some(ViewPictureStatus {
            host: ViewPicture::default(),
            request,
            effective: request,
            max_bps: 4_000_000,
        });
        assert_eq!(stats.encode().unwrap(), legacy);
        stats.view_fps = Some(ViewFpsStatus {
            host_cap: 30,
            request: ViewFps::Adaptive,
        });
        let bytes = stats.encode().unwrap();
        let mut previous = stats.clone();
        previous.view_picture = None;
        let old = previous.encode().unwrap();
        assert!(bytes.starts_with(&old));
        for len in old.len()..bytes.len() {
            assert_eq!(HostStats::decode(&bytes[..len]).unwrap(), previous);
        }
        assert_eq!(HostStats::decode(&bytes).unwrap(), stats);
        for offset in [1, 3, 5, 7] {
            let mut future = bytes.clone();
            future[old.len() + offset] = 0xff;
            assert_eq!(HostStats::decode(&future).unwrap(), previous);
        }
    }
}
