//! The media boundary carries an opaque desktop frame, never raw pointers to pixels.
//! The encoder owns its references. In particular a delayed output has the timestamp
//! of the input which produced it, even if it was collected by a later callback.
use peerdesk_core::frame::{Frame, Picture};
use peerdesk_core::{Error, Time};

#[derive(Debug, Clone)]
pub struct Sample {
    pub frame: Frame,
    /// Incremented only on a new desktop image. A refinement keeps the same id.
    pub source: u64,
    pub generation: u64,
    pub captured_at: Time,
    pub offered_at: Time,
    /// Count of inputs applied before the observed source change.
    pub inputs: u32,
    pub view: Option<(u16, u16)>,
    pub scale_permille: u16,
    pub fps: u32,
    pub changed: bool,
    pub stale: bool,
    /// Source refresh outstanding when this sample was queued. A successful
    /// IDR may have served it by the time Encode runs. Native key requests
    /// arrive separately on the encoder callback.
    pub refresh_id: Option<u64>,
    /// Recent full-rate motion was forced to half size by insufficient media
    /// allocation for readable text, even at the office cadence.
    pub text_demand: bool,
}

impl Sample {
    #[must_use]
    pub fn size(&self) -> (u16, u16) {
        let (w, h) = match &self.frame {
            Frame::Rgb(_) => {
                peerdesk_core::scale::encode_size(self.frame.size(), self.scale_permille, self.view)
            }
            // GPU frames arrive at the capture device's actual size. Applying
            // the requested scale here a second time would mislabel the SPS.
            Frame::Gpu(_) => self.frame.size(),
        };
        (w.saturating_add(w & 1) & !1, h.saturating_add(h & 1) & !1)
    }
}

#[derive(Debug)]
pub struct Encoded {
    /// Annex B only. The legacy PeerDesk six-byte header never goes over RTP.
    pub annex_b: Vec<u8>,
    pub width: u16,
    pub height: u16,
    pub rtp_timestamp: u32,
    pub capture_us: i64,
    pub key: bool,
    pub qp: Option<u8>,
}

#[derive(Debug, Clone)]
pub struct Decoded {
    pub rtp_timestamp: u32,
    /// The device identified its input. Otherwise the timestamp is only a render slot.
    pub attributed: bool,
    pub picture: Picture,
    /// Zero means there is no trusted mapping to a sender frame id.
    pub frame_id: u32,
    pub source: Option<u64>,
    pub inputs: Option<u32>,
    pub decode_us: u64,
    pub bytes: usize,
    pub backend: String,
    pub render_ms: i64,
}

pub trait Encoder: Send {
    /// 原生层成功将输出交给 OnEncodedImage 后同步确认。这里的时间戳
    /// 是 Encoded.rtp_timestamp，不含发送端按流加入的随机偏移。
    /// 这不证明 RTP 已出网或已在对端显示。
    fn accepted(&mut self, rtp_timestamp: u32);

    /// An empty result may mean an accepted hardware submission is pending.
    /// The source stays responsible for polling and for the final still picture.
    #[allow(clippy::too_many_arguments)]
    fn encode(
        &mut self,
        sample: &Sample,
        rtp_timestamp: u32,
        capture_us: i64,
        force_key: bool,
        bps: u32,
        fps: f64,
        bandwidth: u32,
    ) -> Result<Option<Encoded>, Error>;
}

pub trait Decoder: Send {
    fn decode(
        &mut self,
        annex_b: &[u8],
        width: u16,
        height: u16,
        rtp_timestamp: u32,
        key: bool,
        render_ms: i64,
    ) -> Result<Option<Decoded>, Error>;
}
