//! 离散输入后的低色数画面。单包能容纳整幅无损画面才选用。
//! P4R1 只在明确协商的前台会话里用，接收端不需要前一帧或预测输入。
use peerdesk_core::{
    frame::{Frame, Picture},
    media::FrameJob,
    proto::Caps,
    screen::Screen,
    time::Time,
    video::{Codec, EncodedFrame, FrameHeader, VideoDecoder, FRAME_HEADER_LEN},
    Error,
};
use std::sync::Arc;

const TAG: &[u8; 4] = b"P4R1";
const LIMIT: usize = 8_400_000;
const MAX: usize = 896;
const RECT: usize = 11;
const INVALID: Error = Error::Inconsistent("invalid full colour frame");

// 只在双方主动参加的试验中声明。旧端不会仅凭试验开关收到新格式。
pub(crate) fn advertise(caps: Caps, trial: bool) -> Caps {
    let base = Caps(caps.0 & !Caps::YUV444.0);
    if trial
        && std::env::var_os("PEERDESK_DISABLE_OFFICE").is_none()
        && std::env::var_os("PEERDESK_LOSSLESS_INPUT").is_some_and(|v| v == "1" || v == "auto")
    {
        base.with(Caps::YUV444)
    } else {
        base
    }
}

pub(crate) fn continuation(previous: Option<(u64, Time)>, generation: u64, captured: Time) -> bool {
    previous.is_some_and(|(prior, since)| {
        generation == prior
            && captured >= since
            && captured.since(since) <= peerdesk_core::media::planner::Deadline::TARGET_US
    })
}

pub(crate) fn enabled(caps: Caps) -> bool {
    caps.has(
        Caps::LATENCY_TRIAL
            .with(Caps::H264)
            .with(Caps::YUV444)
            .with(Caps::INPUT_STAMP),
    )
}

// 可逆 4:4:4 颜色变换。中心通道和两路色差均按模 256 存储，不作色度抽样。
fn color(word: u32) -> [u8; 3] {
    let [b, g, r, _] = word.to_le_bytes();
    [g, b.wrapping_sub(g), r.wrapping_sub(g)]
}

fn pixel([y, u, v]: [u8; 3]) -> u32 {
    u32::from_le_bytes([u.wrapping_add(y), y, v.wrapping_add(y), 0])
}

fn area(w: u16, h: u16) -> Option<usize> {
    let n = usize::from(w) * usize::from(h);
    (1..=LIMIT).contains(&n).then_some(n)
}

pub(crate) fn encode(job: &FrameJob, frame: &Frame) -> Option<EncodedFrame> {
    let Frame::Rgb(rgb) = frame else { return None };
    let size = frame.size();
    if job.frame_id <= 1
        || job.delayed_window.is_some()
        || job.burst_limit.is_some()
        || peerdesk_core::scale::encode_size(size, job.scale_permille, job.view) != size
    {
        return None;
    }
    let payload = pack(rgb, job.budget.min(MAX))?;
    Some(EncodedFrame {
        payload,
        key: true,
        qp: None,
    })
}

fn pack(rgb: &Screen, limit: usize) -> Option<Vec<u8>> {
    let (width, height) = (rgb.width(), rgb.height());
    area(width, height)?;
    let bg = *rgb.pixels().first()?;
    let header = FrameHeader {
        codec: Codec::Tile,
        key: true,
        width,
        height,
    };
    let mut bytes = header.frame(TAG);
    bytes.extend(color(bg));
    if bytes.len() > limit {
        return None;
    }
    // 相邻相同行只扫描一遍。密集纹理一旦写满当帧预算就结束。
    let mut rows = rgb.pixels().chunks_exact(usize::from(width)).peekable();
    let mut y = 0u16;
    while let Some(row) = rows.next() {
        let mut count = 1u16;
        while rows.next_if(|next| *next == row).is_some() {
            count += 1;
        }
        let mut x = 0u16;
        for run in row.chunk_by(|a, b| a == b) {
            let len = u16::try_from(run.len()).ok()?;
            let word = *run.first()?;
            if word != bg {
                if bytes.len() + RECT > limit {
                    return None;
                }
                for value in [x, y, len, count] {
                    bytes.extend(value.to_le_bytes());
                }
                bytes.extend(color(word));
            }
            x += len;
        }
        y += count;
    }
    Some(bytes)
}

fn unpack(h: &FrameHeader, data: &[u8], spare: Option<Screen>) -> Option<Screen> {
    if h.codec != Codec::Tile || !h.key || data.len() > MAX - FRAME_HEADER_LEN {
        return None;
    }
    let mut left = area(h.width, h.height)?;
    let (base, body) = data.strip_prefix(TAG)?.split_first_chunk::<3>()?;
    let (rects, tail) = body.as_chunks::<RECT>();
    if !tail.is_empty() {
        return None;
    }
    let bg = pixel(*base);
    let mut screen = spare
        .filter(|s| {
            s.width() == h.width && s.height() == h.height && s.pixels().first() == Some(&bg)
        })
        .unwrap_or_else(|| Screen::new(h.width, h.height, bg));
    for &[x0, x1, y0, y1, w0, w1, h0, h1, a, b, c] in rects {
        let [x, y, w, rows] = [[x0, x1], [y0, y1], [w0, w1], [h0, h1]].map(u16::from_le_bytes);
        if w == 0 || rows == 0 || x.checked_add(w)? > h.width || y.checked_add(rows)? > h.height {
            return None;
        }
        left = left.checked_sub(usize::from(w) * usize::from(rows))?;
        screen.fill(x, y, w, rows, pixel([a, b, c]));
    }
    Some(screen)
}

pub(crate) struct Decoder {
    inner: Box<dyn VideoDecoder>,
    output: Option<Arc<Screen>>,
    spare: Option<Screen>,
}

impl Decoder {
    pub(crate) fn wrap(inner: Box<dyn VideoDecoder>) -> Box<dyn VideoDecoder> {
        Box::new(Self {
            inner,
            output: None,
            spare: None,
        })
    }
    fn select(&mut self, h: &FrameHeader, data: &[u8]) -> Result<bool, Error> {
        if h.codec == Codec::Tile {
            self.output = Some(Arc::new(unpack(h, data, self.spare.take()).ok_or(INVALID)?));
            return Ok(true);
        }
        if self.output.is_some() && !h.key {
            return Err(INVALID);
        }
        self.spare = None;
        self.output = None;
        Ok(false)
    }
}

impl VideoDecoder for Decoder {
    fn decode_picture(&mut self, h: &FrameHeader, data: &[u8]) -> Result<Option<Picture>, Error> {
        if self.select(h, data)? {
            return Ok(self.output.clone().map(Picture::Rgb));
        }
        self.inner.decode_picture(h, data)
    }
    fn decode(&mut self, h: &FrameHeader, data: &[u8]) -> Result<Option<&Screen>, Error> {
        if self.select(h, data)? {
            return Ok(self.output.as_deref());
        }
        self.inner.decode(h, data)
    }
    fn prepare_output(&mut self) {
        // 交付后队列空闲时才准备一幅独占的纯色底。尺寸或颜色变化时不用旧底。
        if let Some(s) = &self.output {
            if s.pixels().len() <= 1920 * 1080 && self.spare.is_none() {
                self.spare = s
                    .pixels()
                    .first()
                    .map(|&bg| Screen::new(s.width(), s.height(), bg));
            }
        } else {
            self.inner.prepare_output();
        }
    }
    fn synchronous_pixels(&self) -> bool {
        self.inner.synchronous_pixels()
    }
    fn backend(&self) -> String {
        if self.output.is_some() {
            "4:4:4 无损".to_owned()
        } else {
            self.inner.backend()
        }
    }
    fn screen(&self) -> Option<&Screen> {
        self.output.as_deref().or_else(|| self.inner.screen())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use peerdesk_core::media::{MediaSender, SenderConfig};

    #[test]
    fn a_second_paint_cannot_extend_the_operation() {
        let active = Some((7, Time(1000)));
        assert!(continuation(active, 7, Time(61_000)));
        assert!(!continuation(active, 7, Time(61_001)));
        assert!(!continuation(active, 8, Time(4_000)));
        assert!(!continuation(active, 7, Time(999)));
        assert!(!continuation(None, 7, Time(1_000)));
    }

    #[test]
    fn explicit_and_symmetric_only() {
        let both = Caps::ALL.with_latency_trial(true).with(Caps::YUV444);
        assert!(enabled(both));
        for cap in [
            Caps::YUV444,
            Caps::LATENCY_TRIAL,
            Caps::H264,
            Caps::INPUT_STAMP,
        ] {
            assert!(!enabled(both.common(Caps(both.0 & !cap.0))));
        }
        assert!(!enabled(advertise(both, false)));
    }

    #[test]
    fn respects_the_first_key_scale_and_single_packet_budget() {
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        let mut job = tx.start_frame(Time::ZERO, 40_000);
        let image = Frame::rgb(Screen::new(640, 360, 0xff0080));
        job.budget = MAX;
        job.scale_permille = peerdesk_core::scale::FULL_PERMILLE;
        assert!(encode(&job, &image).is_none());
        job.frame_id = 2;
        let coded = encode(&job, &image).unwrap();
        assert!(coded.key);
        assert_eq!(coded.payload.len(), FRAME_HEADER_LEN + 7);
        job.scale_permille = 500;
        assert!(encode(&job, &image).is_none());
        job.scale_permille = 1000;
        job.burst_limit = Some(MAX);
        assert!(encode(&job, &image).is_none());
        job.burst_limit = None;
        job.budget = coded.payload.len() - 1;
        assert!(encode(&job, &image).is_none());
        let dense = Screen::from_pixels(256, 1, (0..256).collect()).unwrap();
        assert!(pack(&dense, MAX).is_none());
        assert!(pack(&Screen::new(0, 0, 0), MAX).is_none());
    }

    #[test]
    fn checked_bounds_and_exact_pixels() {
        let mut rgb = Screen::new(67, 31, 0x00ff81);
        rgb.fill(1, 2, 66, 29, 0xff0080);
        rgb.fill(2, 4, 20, 3, 0x99ff00);
        let bytes = pack(&rgb, MAX).unwrap();
        assert!(pack(&rgb, bytes.len() - 1).is_none());
        let (mut h, data) = FrameHeader::parse(&bytes).unwrap();
        assert_eq!(unpack(&h, data, Some(Screen::new(1, 1, 0))).unwrap(), rgb);
        for len in [0, 3, 6, 8, data.len() - 1] {
            assert!(unpack(&h, &data[..len], None).is_none());
        }
        for pos in [0, 7, 9, 11, 13] {
            let mut bad = data.to_vec();
            bad[pos..pos + 2].fill(255);
            assert!(unpack(&h, &bad, None).is_none());
        }
        let mut excessive = data.to_vec();
        excessive.extend(&data[7..]);
        assert!(unpack(&h, &excessive, None).is_none());
        assert!(unpack(&h, &vec![0; MAX], None).is_none());
        h.key = false;
        assert!(unpack(&h, data, None).is_none());
        h.key = true;
        h.width = u16::MAX;
        h.height = u16::MAX;
        assert!(unpack(&h, data, None).is_none());
    }

    struct Video;
    impl VideoDecoder for Video {
        fn decode(&mut self, _: &FrameHeader, _: &[u8]) -> Result<Option<&Screen>, Error> {
            Ok(None)
        }
        fn screen(&self) -> Option<&Screen> {
            None
        }
        fn synchronous_pixels(&self) -> bool {
            true
        }
    }

    #[test]
    fn spare_does_not_reuse_presented_pixels_and_video_requires_key() {
        let mut decoder = Decoder::wrap(Box::new(Video));
        assert!(decoder.synchronous_pixels());
        let mut rgb = Screen::new(64, 32, 0x0180ff);
        rgb.fill(1, 1, 7, 3, 0xffffff);
        let bytes = pack(&rgb, MAX).unwrap();
        let (mut h, data) = FrameHeader::parse(&bytes).unwrap();
        let Some(Picture::Rgb(first)) = decoder.decode_picture(&h, data).unwrap() else {
            panic!("missing rgb")
        };
        decoder.prepare_output();
        decoder.prepare_output();
        assert_eq!(decoder.screen(), Some(&rgb));
        assert_eq!(decoder.backend(), "4:4:4 无损");
        let plain = Screen::new(64, 32, 0x0180ff);
        assert_eq!(decoder.decode(&h, &data[..7]).unwrap(), Some(&plain));
        assert_eq!(*first, rgb);
        decoder.prepare_output();
        assert!(decoder.decode(&h, b"bad").is_err());
        h.codec = Codec::H264;
        h.key = false;
        assert!(decoder.decode(&h, &[]).is_err());
        h.key = true;
        assert!(decoder.decode_picture(&h, &[]).unwrap().is_none());
        assert!(decoder.screen().is_none());
        assert_eq!(decoder.backend(), Video.backend());
        decoder.prepare_output();
    }
}
