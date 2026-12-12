//! 固定带宽预算的无损回送。每拍送入最新画面，未获准编码的变化留到下一拍。
use super::{Result, Screen, UsageMode, ViewLimit, HZ};
use peerdesk_core::{
    frame::{Nv12, Picture},
    media::{DecodeWorker, MediaReceiver, MediaSender, SenderConfig},
    policy::ContentPolicy,
    time::Time,
    video::{FrameHeader, VideoDecoder, VideoEncoder},
};
use peerdesk_media::{
    annexb::{nal_type, nal_units, NAL_IDR},
    screen_to_i420,
    slice_qp::SliceQp,
    H264Decoder, H264Encoder, HardwareEncoder,
};

fn software_only(
    _: u32,
    _: u32,
    _: u32,
    _: u64,
) -> std::result::Result<Box<dyn HardwareEncoder>, String> {
    Err("设计稿像素比较只测软件后端".into())
}

pub(super) struct Pipe {
    pub tx: MediaSender,
    rx: MediaReceiver,
    decode: DecodeWorker,
    // 记录真实码流中的片头。只用于排查停补位置，不参与质量评分。
    reader: SliceQp,
    pub slice_qp: Option<u8>,
    pub payload_bytes: usize,
    pub key: bool,
    seq: u32,
    dirty: bool,
}

impl Pipe {
    pub fn new(mode: UsageMode, bps: u64, view: Option<ViewLimit>) -> Result<Self> {
        let policy = ContentPolicy::OFFICE.with_mode(mode);
        let config = SenderConfig {
            policy,
            fps: policy.sending_fps(u32::from(HZ)),
            start_bps: bps,
            min_bps: bps,
            max_bps: bps,
            ..SenderConfig::default()
        };
        let enc = H264Encoder::with_max_bps(config.fps, bps)
            .with_policy(&policy)
            .with_hardware(software_only);
        let mut tx = MediaSender::new(config, Box::new(enc));
        tx.set_view(view.map(ViewLimit::request));
        Ok(Self {
            tx,
            rx: MediaReceiver::detached(Time::ZERO, config.deadline_us),
            decode: DecodeWorker::new(Box::new(H264Decoder::new()?)),
            reader: SliceQp::new(),
            slice_qp: None,
            payload_bytes: 0,
            key: false,
            seq: 0,
            dirty: false,
        })
    }

    pub fn step(&mut self, tick: u16, source: &Screen, changed: bool) -> Result<Option<Screen>> {
        let now = Time(u64::from(tick) * 1_000_000 / u64::from(HZ));
        self.tx.on_tick(now);
        self.dirty |= changed;
        if !self
            .tx
            .frame_gate(now, self.dirty || self.tx.wants_frame(), false)
        {
            return Ok(None);
        }
        let packets = self.tx.on_frame(now, source, self.dirty, 0)?;
        if packets.is_empty() {
            return Ok(None);
        }
        let mut shown = None;
        for packet in packets {
            self.seq += 1;
            self.tx.on_packet_sent(now, self.seq, &packet);
            for job in
                self.rx
                    .on_datagram_deferred(now, now, self.seq, packet.flags, &packet.body)?
            {
                if shown.is_some() || job.frame_id != self.tx.stats().frames {
                    return Err("同步回送帧号与当前原稿不匹配".into());
                }
                self.payload_bytes = job.data.len();
                self.key = job.header.key;
                self.slice_qp = self.reader.frame(&job.data).qp;
                let picture = self.decode.decode(&job)?.ok_or("软件回解未交出画面")?;
                shown = Some(picture.to_screen()?);
                self.rx.decode_succeeded();
            }
        }
        if shown.is_none() {
            return Err("发送了画面但未能组装解码".into());
        }
        self.tx.on_feedback(now, &self.rx.feedback(now));
        self.dirty = false;
        Ok(shown)
    }
}

/// 单独测 RGB → I420 → NV12 → RGB 的损失。没有压缩。
pub(super) fn sampled(input: &Screen) -> Result<Screen> {
    let (w, h, y, u, v) = screen_to_i420(input);
    let nv12 = Nv12::from_i420(
        u16::try_from(w)?,
        u16::try_from(h)?,
        (&y, w),
        (&u, w / 2),
        (&v, w / 2),
    )?;
    Ok(Picture::Nv12(nv12.into()).to_screen()?)
}

/// 独立单帧参照，不与会话共享参考帧或改变会话的码控。
pub(super) fn reference(input: &Screen, qp: u8) -> Result<(Screen, usize)> {
    let mut encoder = H264Encoder::new(u32::from(HZ))
        .with_hardware(software_only)
        .with_startup_qp(Some(qp));
    let frame = encoder
        .encode(1, input, true, 1_000_000)?
        .ok_or("独立参考缺帧")?;
    let (header, data) = FrameHeader::parse(&frame.payload)?;
    if !nal_units(data).iter().any(|nal| nal_type(nal) == NAL_IDR)
        || SliceQp::new().frame(data).qp != Some(qp)
    {
        return Err(format!("独立参考未实际产生 QP{qp} IDR").into());
    }
    Ok((
        H264Decoder::new()?
            .decode_picture(&header, data)?
            .ok_or("参考解码失败")?
            .to_screen()?,
        data.len(),
    ))
}
