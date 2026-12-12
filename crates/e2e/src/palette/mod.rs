//! 只在命名的首图实验使用。外层容器由仿真两端同时安装，绝不直接发送给普通 H.264 对端。
//! 首幅颜色层只改显示副本，不写入 H.264 参考帧。下一次编码须从真实已发送的背景引用。
mod carry;
mod delta;
mod indices;
mod map;
mod verify;
use crate::LayerMode;
pub(super) use verify::Trials;

use carry::Reference;
use map::Layer;
use peerdesk_core::{
    screen::Screen,
    video::{Codec, EncodeTiming, EncodedFrame, FrameHeader, Pace, VideoDecoder, VideoEncoder},
    view_picture::EncoderLimits,
    Error,
};
use peerdesk_media::{H264Decoder, H264Encoder};

const INVALID: Error = Error::Inconsistent("首图颜色层封装不完整");
const SIGNATURE: &[u8] = b"PDPA\x02";

pub(super) fn codecs(
    inner: H264Encoder,
    mode: LayerMode,
    trials: Trials,
) -> Result<super::Codecs, Error> {
    let carry = mode == LayerMode::Continuous || mode.checked();
    let encoder = Encoder {
        trials,
        mode,
        inner,
        first: true,
        replace: false,
        carry,
        previous: None,
        base: 0,
        recovery: Recovery::default(),
    };
    Ok((Box::new(encoder), Box::new(Decoder::new(mode)?)))
}

struct Encoder {
    mode: LayerMode,
    trials: Trials,
    inner: H264Encoder,
    first: bool,
    replace: bool,
    carry: bool,
    previous: Option<Reference>,
    base: u32,
    recovery: Recovery,
}

/// 一幅静止桌面修复参考链时，紧张的瞬时预算不能抹掉已交付的整幅细节。
/// 只记本段静止开始时的独立关键帧。改变内容后，不能拿旧图的 QP 约束运动帧。
#[derive(Default)]
struct Recovery {
    anchor: Option<u8>,
    lost: bool,
}

impl Recovery {
    fn next(&mut self, changed: bool) -> Option<u8> {
        if changed {
            self.anchor = None;
        }
        std::mem::take(&mut self.lost)
            .then_some(self.anchor)
            .flatten()
    }
    fn key(&mut self, qp: Option<u8>) {
        self.anchor = qp;
    }
}

fn attach(frame: &mut EncodedFrame, layer: &[u8], source: &Screen) -> Result<(), Error> {
    let (header, h264) = FrameHeader::parse(&frame.payload)?;
    if header.key != frame.key || (header.width, header.height) != (source.width(), source.height())
    {
        return Err(INVALID);
    }
    let length = u32::try_from(layer.len()).map_err(|_| INVALID)?;
    let mut body = Vec::with_capacity(SIGNATURE.len() + 4 + layer.len() + h264.len());
    body.extend_from_slice(SIGNATURE);
    body.extend_from_slice(&length.to_be_bytes());
    body.extend_from_slice(layer);
    body.extend_from_slice(h264);
    frame.payload = header.frame(&body);
    Ok(())
}

fn separate(data: &[u8]) -> Result<(&[u8], Option<&[u8]>), Error> {
    let Some(body) = data.strip_prefix(SIGNATURE) else {
        return Ok((data, None));
    };
    let (size, rest) = body.split_first_chunk::<4>().ok_or(INVALID)?;
    let n = usize::try_from(u32::from_be_bytes(*size)).map_err(|_| INVALID)?;
    let (layer, key) = rest.split_at_checked(n).ok_or(INVALID)?;
    if key.is_empty() || layer.is_empty() {
        return Err(INVALID);
    }
    Ok((key, Some(layer)))
}

impl VideoEncoder for Encoder {
    fn codec(&self) -> Codec {
        self.inner.codec()
    }
    fn encode(
        &mut self,
        id: u32,
        source: &Screen,
        changed: bool,
        budget: usize,
    ) -> Result<Option<EncodedFrame>, Error> {
        let candidate = if self.first {
            if self.mode.checked() {
                let accepted = self.checked_key(id, source, budget)?;
                self.first = false;
                return Ok(Some(accepted));
            }
            self.first = false;
            Layer::split(source, false)?
        } else if let Some(last) = self.previous.as_ref() {
            let (bg, layer) = Layer::extract(source, self.base, &last.layer.colors)?;
            Some((bg, layer, self.base))
        } else {
            None
        };
        if let Some((bg, layer, base)) = candidate {
            if let Some(qp) = self.recovery.next(changed) {
                self.inner.coarse_next(qp);
            }
            let Some(mut frame) = self.inner.encode(id, &bg, changed, budget)? else {
                return Ok(None);
            };
            if self.carry {
                if frame.key {
                    self.recovery.key(frame.qp);
                }
                self.base = base;
                let current = Reference { id, layer };
                let data = current.pack(self.previous.as_ref(), frame.key)?;
                attach(&mut frame, &data, source)?;
                self.previous = Some(current);
            } else {
                if !frame.key {
                    return Err(INVALID);
                }
                attach(&mut frame, &layer.compress()?, source)?;
                self.replace = true;
            }
            return Ok(Some(frame));
        }
        // 下一帧是完整桌面。即使应用没有变化，也必须让编码器看见与背景的差异。
        let frame = self
            .inner
            .encode(id, source, changed || self.replace, budget)?;
        if frame.is_some() {
            self.replace = false;
        }
        Ok(frame)
    }
    fn on_lost(&mut self, frame: u32) {
        self.recovery.lost = true;
        self.inner.on_lost(frame);
    }
    fn on_feedback(&mut self, floor: u32, mask: u32) {
        self.inner.on_feedback(floor, mask);
    }
    fn wants_refine(&self) -> bool {
        self.inner.wants_refine()
    }
    fn set_picture(&mut self, limits: EncoderLimits) {
        self.inner.set_picture(limits);
    }
    fn set_scale(&mut self, scale: u16) {
        if scale != 1000 && self.previous.take().is_some() {
            self.replace = true;
        }
        self.inner.set_scale(scale);
    }
    fn set_view(&mut self, view: Option<(u16, u16)>) {
        if view.is_some() && self.previous.take().is_some() {
            self.replace = true;
        }
        self.inner.set_view(view);
    }
    fn set_rate_stale(&mut self, stale: bool) {
        self.inner.set_rate_stale(stale);
    }
    fn set_pace(&mut self, pace: Pace) {
        self.inner.set_pace(pace);
    }
    fn backend(&self) -> String {
        format!("{}+palette", self.inner.backend())
    }
    fn timing(&self) -> EncodeTiming {
        self.inner.timing()
    }
    fn convert_micros(&self) -> u64 {
        self.inner.convert_micros()
    }
}

struct Decoder {
    inner: H264Decoder,
    overlay: Option<Screen>,
    mode: LayerMode,
    previous: Option<Reference>,
}

impl Decoder {
    fn new(mode: LayerMode) -> Result<Self, Error> {
        Ok(Self {
            inner: H264Decoder::new()?,
            overlay: None,
            mode,
            previous: None,
        })
    }
}

impl VideoDecoder for Decoder {
    fn decode(&mut self, header: &FrameHeader, data: &[u8]) -> Result<Option<&Screen>, Error> {
        let (h264, layer) = separate(data)?;
        if layer.is_some()
            && ((!header.key && self.mode == LayerMode::First) || header.codec != Codec::H264)
        {
            return Err(INVALID);
        }
        let Some(background) = self.inner.decode(header, h264)? else {
            if layer.is_some() {
                return Err(INVALID);
            }
            return Ok(None);
        };
        self.overlay = match layer {
            Some(data) if self.mode != LayerMode::First => {
                let received = if self.mode == LayerMode::CheckedRows && header.key {
                    Reference::read_rows_key(data, background)?
                } else {
                    Reference::unpack(data, background, self.previous.take(), header.key)?
                };
                let image = received.layer.apply(background)?;
                self.previous = Some(received);
                Some(image)
            }
            Some(data) => Some(Layer::read(data, background)?.apply(background)?),
            None => {
                self.previous = None;
                None
            }
        };
        Ok(self.overlay.as_ref().or(Some(background)))
    }
    fn screen(&self) -> Option<&Screen> {
        self.overlay.as_ref().or_else(|| self.inner.screen())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{software_only, RealisticDesktop};

    #[test]
    fn recovery_never_uses_an_anchor_across_changed_content() {
        let mut policy = Recovery {
            lost: true,
            ..Recovery::default()
        };
        assert_eq!(policy.next(false), None);
        policy.key(Some(28));
        assert_eq!(policy.next(false), None);
        policy.lost = true;
        assert_eq!(policy.next(false), Some(28));
        assert_eq!(policy.next(false), None);
        policy.lost = true;
        assert_eq!(policy.next(true), None);
        policy.lost = true;
        assert_eq!(policy.next(false), None);
    }

    #[test]
    fn invalid_wrapper_is_never_interpreted_as_a_decodable_background() {
        for bad in [
            &b"PDPA\x02"[..],
            b"PDPA\x02\0\0\0\0x",
            b"PDPA\x02\0\0\0\x01x",
            b"PDPA\x02\xff\xff\xff\xff",
        ] {
            assert!(separate(bad).is_err());
        }
        assert_eq!(separate(&[0, 0, 0, 1]), Ok((&[0, 0, 0, 1][..], None)));
    }

    #[test]
    fn overlay_does_not_change_h264_reference_or_appear_again_on_the_following_picture(
    ) -> Result<(), Error> {
        let (mut enc, mut dec) = codecs(
            H264Encoder::new(30)
                .with_hardware(software_only)
                .with_startup_qp(Some(24)),
            LayerMode::First,
            Trials::default(),
        )?;
        let desktop = RealisticDesktop::new(640, 360, 1)?;
        let original = desktop.screen();
        let first = enc.encode(1, original, true, 80_000)?.ok_or(INVALID)?;
        let (h, data) = FrameHeader::parse(&first.payload)?;
        let (video, mask) = separate(data)?;
        let mut control = H264Decoder::new()?;
        let background = control.decode(&h, video)?.ok_or(INVALID)?;
        let full = dec.decode(&h, data)?.ok_or(INVALID)?.clone();
        assert!(mask.is_some());
        assert!(crate::luma_psnr(original, &full) > crate::luma_psnr(original, background));
        assert_eq!(dec.screen().map(Screen::pixels), Some(full.pixels()));
        let next = enc.encode(2, original, false, 80_000)?.ok_or(INVALID)?;
        let (h, data) = FrameHeader::parse(&next.payload)?;
        assert!(separate(data)?.1.is_none());
        assert_eq!(
            dec.decode(&h, data)?.ok_or(INVALID)?.pixels(),
            control.decode(&h, data)?.ok_or(INVALID)?.pixels()
        );
        Ok(())
    }
}
