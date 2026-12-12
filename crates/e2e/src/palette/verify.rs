//! 只按本地完整封包的回解决定是否交付。重复试编不进入网络和对端参考链。
use super::{attach, Decoder, Encoder, Layer, Reference, INVALID};
use crate::{decode_time::DecodeTime, luma_psnr, LayerMode, Startup, SHARP_DB};
use peerdesk_core::{
    screen::Screen,
    video::{EncodedFrame, FrameHeader, VideoDecoder, VideoEncoder},
    Error,
};
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc,
};

/// 每个会话独有。只传递已执行的本地工作量，不向编码器反传仿真时钟或网络信息。
#[derive(Default, Clone)]
pub(crate) struct Trials(Option<Arc<AtomicU8>>);

impl Trials {
    pub(crate) fn for_start(startup: Option<Startup>) -> Self {
        Self(
            startup
                .filter(|s| s.layer.checked())
                .map(|_| Arc::default()),
        )
    }

    fn charge(&self) {
        if let Some(count) = &self.0 {
            count.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 非零时钟为每次试编抽取一次样本。回解按同一世界的解码时钟记账。
    /// 零时钟仍是隔离网络因素的实验，不把本机墙钟用作仿真时钟。
    pub(crate) fn service_us(&self, mut next: impl FnMut() -> u64, decode: DecodeTime) -> u64 {
        let n = self.0.as_ref().map_or(0, |v| v.swap(0, Ordering::Relaxed));
        let unit = match decode {
            DecodeTime::Zero => 0,
            DecodeTime::Fixed { floor_us } => floor_us.get(),
        };
        let mut us = next();
        for _ in 1..n {
            us = us.saturating_add(next());
        }
        us.saturating_add(unit.saturating_mul(u64::from(n)))
    }
}

fn sharp(source: &Screen, frame: &EncodedFrame, mode: LayerMode) -> Result<bool, Error> {
    let (header, data) = FrameHeader::parse(&frame.payload)?;
    if !frame.key
        || !header.key
        || (header.width, header.height) != (source.width(), source.height())
    {
        return Err(INVALID);
    }
    let mut decoder = Decoder::new(mode)?;
    let restored = decoder.decode(&header, data)?.ok_or(INVALID)?;
    let db = luma_psnr(restored, source);
    Ok(db.is_finite() && db >= SHARP_DB)
}

impl Encoder {
    pub(super) fn checked_key(
        &mut self,
        id: u32,
        source: &Screen,
        budget: usize,
    ) -> Result<EncodedFrame, Error> {
        let split = Layer::split(
            source,
            matches!(self.mode, LayerMode::CheckedRamp | LayerMode::CheckedRows),
        )?;
        let (bg, reference, base) = match split {
            Some((bg, layer, base)) => (Some(bg), Some(Reference { id, layer }), base),
            None => (None, None, 0),
        };
        let packed = match reference.as_ref() {
            Some(r) if self.mode == LayerMode::CheckedRows => Some(r.rows_key()?),
            Some(r) => Some(r.pack(None, true)?),
            None => None,
        };
        let mut fallback = [28, 25, 20, peerdesk_media::qp::MIN_QP].into_iter();
        loop {
            let mut frame = self
                .inner
                .encode(id, bg.as_ref().unwrap_or(source), true, budget)?
                .ok_or(INVALID)?;
            self.trials.charge();
            if let Some(data) = &packed {
                attach(&mut frame, data, source)?;
            }
            if sharp(source, &frame, self.mode)? {
                self.recovery.key(frame.qp);
                self.base = base;
                self.previous = reference;
                return Ok(frame);
            }
            let qp = fallback
                .find(|&qp| frame.qp.is_none_or(|last| qp < last))
                .ok_or(Error::Inconsistent("本地首幅回解未达到 38 dB"))?;
            self.inner.on_lost(id);
            self.inner.coarse_next(qp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{software_only, RealisticDesktop};
    use peerdesk_media::H264Encoder;

    #[test]
    fn repeated_work_is_charged_once_and_only_to_its_session() {
        let work = Trials(Some(Arc::default()));
        let clone = work.clone();
        work.charge();
        work.charge();
        let cost = DecodeTime::Fixed {
            floor_us: std::num::NonZeroU64::new(44).unwrap(),
        };
        assert_eq!(Trials::default().service_us(|| 3, cost), 3);
        assert_eq!(clone.service_us(|| 3, cost), 94);
        assert_eq!(clone.service_us(|| 3, cost), 3);
        work.charge();
        assert_eq!(work.service_us(|| u64::MAX, cost), u64::MAX);
    }

    #[test]
    fn rejected_idr_is_never_required_to_decode_the_selected_key() -> Result<(), Error> {
        let work = Trials(Some(Arc::default()));
        let encoder = H264Encoder::new(30)
            .with_hardware(software_only)
            .with_startup_qp(Some(51));
        let (mut enc, mut dec) = super::super::codecs(encoder, LayerMode::Checked, work.clone())?;
        let desk = RealisticDesktop::new(640, 360, 8)?;
        let original = desk.screen();
        let key = enc
            .encode(1, original, true, 5000)?
            .expect("首幅必须独立可发送");
        assert!(work.service_us(|| 1, DecodeTime::Zero) > 1);
        let (header, data) = FrameHeader::parse(&key.payload)?;
        let first = dec.decode(&header, data)?.ok_or(INVALID)?;
        assert!(luma_psnr(first, original) >= SHARP_DB);
        assert!(sharp(&Screen::new(4, 4, 0), &key, LayerMode::Checked).is_err());
        // 明确制造下一帧。无变化时允许编码器主动结束补细节。
        let mut moved = original.clone();
        moved.fill(48, 48, 96, 48, 0x101010);
        let next = enc
            .encode(2, &moved, true, 60000)?
            .expect("局部更新必须编码");
        let (h, data) = FrameHeader::parse(&next.payload)?;
        assert!(!h.key);
        let picture = dec.decode(&h, data)?.expect("后继帧可独立接续");
        assert!(luma_psnr(picture, &moved) > luma_psnr(picture, original));
        Ok(())
    }

    #[test]
    fn rows_shrink_the_key_without_changing_any_decoded_pixel_or_following_frame(
    ) -> Result<(), Error> {
        fn encode_pair(
            original: &Screen,
            mode: LayerMode,
        ) -> Result<(Vec<u8>, Screen, Screen), Error> {
            let encoder = H264Encoder::new(30)
                .with_hardware(software_only)
                .with_soft_backend(Box::new(
                    peerdesk_media::soft::OpenH264Backend::experimental_main_cabac(),
                ))
                .with_startup_qp(Some(30));
            let (mut enc, mut dec) = super::super::codecs(encoder, mode, Trials::default())?;
            let key = enc.encode(1, original, true, 5000)?.ok_or(INVALID)?;
            let (h, body) = FrameHeader::parse(&key.payload)?;
            let first = dec.decode(&h, body)?.ok_or(INVALID)?.clone();
            let mut moved = original.clone();
            moved.fill(48, 48, 96, 48, 0x101010);
            let next = enc.encode(2, &moved, true, 60000)?.ok_or(INVALID)?;
            let (h, body) = FrameHeader::parse(&next.payload)?;
            let second = dec.decode(&h, body)?.ok_or(INVALID)?.clone();
            Ok((key.payload, first, second))
        }
        let desk = RealisticDesktop::new(1440, 900, 1)?;
        let source = desk.screen();
        let (old, first, second) = encode_pair(source, LayerMode::CheckedRamp)?;
        let (rows, restored, following) = encode_pair(source, LayerMode::CheckedRows)?;
        assert!(rows.len() < old.len());
        assert!(first == restored && second == following);
        assert!(luma_psnr(&restored, source) >= SHARP_DB);
        let (h, body) = FrameHeader::parse(&rows)?;
        let mut old_decoder = Decoder::new(LayerMode::CheckedRamp)?;
        assert!(old_decoder.decode(&h, body).is_err());
        Ok(())
    }

    #[test]
    fn solid_color_without_indices_is_also_verified() -> Result<(), Error> {
        let encoder = H264Encoder::new(30)
            .with_hardware(software_only)
            .with_startup_qp(Some(30));
        let (mut enc, _) = super::super::codecs(encoder, LayerMode::Checked, Trials::default())?;
        let source = Screen::new(256, 128, 0xfdfdfd);
        let key = enc.encode(1, &source, true, 3000)?.ok_or(INVALID)?;
        let (_, data) = FrameHeader::parse(&key.payload)?;
        assert!(super::super::separate(data)?.1.is_none());
        assert!(sharp(&source, &key, LayerMode::Checked)?);
        Ok(())
    }
}
