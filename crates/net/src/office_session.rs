//! Per-session adapters. Pixel work runs on codec threads, never in QUIC dispatch.
use crate::office::{delta, Receiver, Sender};
use peerdesk_core::{
    frame::{Frame, Picture},
    media::{DecodeJob, FrameJob},
    proto::Caps,
    video::{EncodedFrame, FrameHeader, VideoDecoder},
    Error, Time,
};
use std::sync::{
    mpsc::{self, SyncSender},
    Arc,
};

fn enabled(caps: Caps) -> bool {
    caps.h264_proof().is_some() && caps.has(Caps::OFFICE_RGB.with(Caps::PROBE_ID))
}

#[derive(Default)]
pub(crate) struct Probes {
    incoming: Option<mpsc::Receiver<Sender>>,
    ready: Option<Sender>,
}
impl Probes {
    pub(crate) fn cancel(&mut self) {
        self.incoming = None;
        if let Some(mut s) = self.ready.take() {
            s.changed();
        }
    }
    pub(crate) fn fill(
        &mut self,
        body: &mut [u8],
        now: Time,
        media: &peerdesk_core::media::MediaSender,
    ) {
        if let Some(rx) = &self.incoming {
            if let Ok(s) = rx.try_recv() {
                self.ready = Some(s);
                self.incoming = None;
            }
        }
        if let Some(s) = self.ready.as_mut() {
            s.fill_planned(body, now, media);
        }
    }
}
pub(crate) struct Encode {
    start: Time,
    first: Option<SyncSender<Sender>>,
    delta: delta::Sender,
    last: Option<(u32, u64)>,
}
pub(crate) fn sender(caps: Caps, start: Time) -> (Option<Encode>, Probes) {
    if !enabled(caps) {
        return (None, Probes::default());
    }
    let (tx, rx) = mpsc::sync_channel(1);

    (
        Some(Encode {
            start,
            first: Some(tx),
            delta: Default::default(),
            last: None,
        }),
        Probes {
            incoming: Some(rx),
            ready: None,
        },
    )
}
impl Encode {
    pub(crate) fn apply(
        &mut self,
        job: &FrameJob,
        frame: &Frame,
        f: &mut EncodedFrame,
        proof: bool,
        generation: u64,
    ) -> bool {
        let id = job.frame_id;
        let elapsed = job.started.since(self.start);
        let linked = self
            .last
            .take()
            .is_some_and(|(prev, g)| prev.checked_add(1) == Some(id) && g == generation);
        let valid = proof
            && FrameHeader::parse(&f.payload)
                .is_ok_and(|(h, _)| (h.width, h.height) == frame.size());
        let Frame::Rgb(rgb) = frame else {
            return self.reset(f.key);
        };
        if !valid || u64::from(rgb.width()) * u64::from(rgb.height()) > 8_400_000 {
            return self.reset(f.key);
        }
        if !linked {
            if !self.reset(f.key) {
                return false;
            }
            if id != 1 {
                return true;
            }
        }
        if id == 1 {
            if let Some(tx) = self.first.take() {
                let pixels = Arc::clone(rgb);
                let at = job.started.micros();
                let _ = std::thread::Builder::new()
                    .name("office-text".into())
                    .spawn(move || {
                        let mut s = Sender::new(true);
                        s.prepare(1, at, &pixels);
                        let _ = tx.try_send(s);
                    });
            }
        }
        let active = self.delta.active();
        if !active && elapsed > 3_200_000 {
            return self.reset(true);
        }
        self.last = Some((id, generation));
        self.delta.plan(job.tiles);
        if !self.delta.adapt(rgb, f, job.started.since(self.start)) {
            return self.reset(false);
        }
        true
    }
    fn reset(&mut self, key: bool) -> bool {
        let safe = key || !self.delta.active();
        self.delta = Default::default();
        self.last = None;
        safe
    }
}

type Padding = (Time, Vec<u8>);
pub(crate) struct Receive {
    start: Time,
    pending: mpsc::Receiver<Padding>,
    patch: Receiver,
    display: delta::Display,
    pub(crate) overlay: bool,
    previous: Option<Picture>,
}
type Pipeline = (
    Box<dyn VideoDecoder>,
    Option<Receive>,
    Option<SyncSender<Padding>>,
);
pub(crate) fn receiver(decoder: Box<dyn VideoDecoder>, caps: Caps, start: Time) -> Pipeline {
    if !enabled(caps) {
        return (decoder, None, None);
    }
    let (tx, pending) = mpsc::sync_channel(32);
    let display = delta::Display::default();

    (
        display.wrap(decoder, true),
        Some(Receive {
            start,
            pending,
            display,
            overlay: false,
            previous: None,
            patch: Receiver::default(),
        }),
        Some(tx),
    )
}
impl Receive {
    // Retain the native surface without a readback until a strip actually arrives.
    pub(crate) fn before_decode(&mut self, job: &DecodeJob) {
        self.overlay = false;
        if let Some(p) = self.previous.take() {
            if !job.header.key && job.data.starts_with(delta::TAG) {
                if let Ok(rgb) = p.to_screen() {
                    self.display.update(&Arc::new(rgb));
                }
            }
        }
    }
    pub(crate) fn present(
        &mut self,
        job: &DecodeJob,
        result: Result<Option<Picture>, Error>,
    ) -> Result<Option<Picture>, Error> {
        let Ok(Some(picture)) = result else {
            self.patch.stop();
            return result;
        };
        if self.display.active() {
            self.patch.stop();
            return Ok(Some(picture));
        }
        let now = job.assembled_at.since(self.start);
        if now > 3_200_000 {
            self.patch.stop();
        }
        if job.frame_id > 1 {
            while let Ok((at, body)) = self.pending.try_recv() {
                self.patch.receive(&body);
                self.patch.startup_packet(at.since(self.start), true, &body);
            }
        }
        if job.data.len() >= 16 * peerdesk_core::proto::MAX_DATAGRAM {
            self.patch.mark_large(job.frame_id);
        }
        self.patch
            .advance(job.frame_id, (job.header.key, job.hint), picture.size());
        self.patch.before_present(now, job.frame_id);
        if !self.patch.has_overlay() {
            if now <= 4_000_000 {
                self.previous = Some(picture.clone());
            }
            return Ok(Some(picture));
        }
        let rgb = match &picture {
            Picture::Rgb(rgb) => Arc::clone(rgb),
            Picture::Nv12(_) | Picture::Gpu(_) => Arc::new(picture.to_screen()?),
            Picture::Presented { .. } | Picture::Described(_) => return Ok(Some(picture)),
        };
        let shown = self.patch.compose(job.frame_id, rgb);
        self.overlay = true;
        self.display.update(&shown);
        Ok(Some(Picture::Rgb(shown)))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::content::{Action, RealisticDesktop};
    use peerdesk_core::{
        media::{DecodeWorker, MediaSender, SenderConfig},
        screen::Screen,
        video::Codec,
    };

    struct Reference(Screen);
    impl VideoDecoder for Reference {
        fn synchronous_pixels(&self) -> bool {
            true
        }
        fn screen(&self) -> Option<&Screen> {
            Some(&self.0)
        }
        fn decode(&mut self, h: &FrameHeader, _: &[u8]) -> Result<Option<&Screen>, Error> {
            assert!(h.key, "strip reached ordinary decoder");
            Ok(Some(&self.0))
        }
    }
    #[test]
    fn new_wire_requires_both_endpoints_and_proof() {
        for bit in [
            Caps::H264,
            Caps::H264_SAME_SOURCE,
            Caps::PROBE_ID,
            Caps::OFFICE_RGB,
        ] {
            let old = Caps(Caps::ALL.0 & !bit.0);
            assert!(sender(old.common(Caps::ALL), Time::ZERO).0.is_none());
            assert!(!enabled(Caps::ALL.common(old)));
        }
    }
    #[test]
    fn negotiated_worker_decodes_exposure_and_resyncs_on_capture_change() {
        let mut desk = RealisticDesktop::new(1440, 900, 1).unwrap();
        let (encoder, _) = sender(Caps::ALL, Time::ZERO);
        let mut encoder = encoder.unwrap();
        let (dec, rx, _) = receiver(
            Box::new(Reference(desk.screen().clone())),
            Caps::ALL,
            Time::ZERO,
        );
        let mut rx = rx.unwrap();
        let mut worker = DecodeWorker::new(dec);
        let mut media = MediaSender::detached(SenderConfig::default(), Codec::H264);
        let mut job = media.start_frame(Time::ZERO, 1000);
        for (id, t) in [(1, 0), (2, 2_500_000), (3, 2_550_000), (4, 2_600_000)] {
            if id > 1 {
                desk.step(Action::Scrolling).unwrap();
            }
            let header = FrameHeader {
                codec: Codec::H264,
                key: id == 1,
                width: 1440,
                height: 900,
            };
            let mut f = EncodedFrame {
                payload: header.frame(&[0; 1024]),
                key: header.key,
                qp: Some(32),
            };
            job.frame_id = id;
            job.started = Time(t);
            let accepted = encoder.apply(
                &job,
                &Frame::rgb(desk.screen().clone()),
                &mut f,
                true,
                u64::from(id == 4),
            );
            if id == 4 {
                assert!(!accepted);
                break;
            }
            assert!(accepted);
            let (_, body) = FrameHeader::parse(&f.payload).unwrap();
            assert_eq!(body.len(), 1024);
            assert_eq!(body.starts_with(delta::TAG), id > 1);
            let input = DecodeJob {
                frame_id: id,
                ref_frame: id - 1,
                assembled_at: Time(t),
                first_seen: Time(t),
                hint: None,
                header,
                data: body.to_vec(),
            };
            rx.before_decode(&input);
            let shown = rx.present(&input, worker.decode(&input)).unwrap().unwrap();
            assert_eq!(shown.to_screen().unwrap().diff(desk.screen()), 0);
        }
    }
}
