//! Product QUIC transport, over the very same virtual wire as ICE/DTLS/SRTP.
//! The application starts at screen authorization. This does not test password,
//! UI consent, OS injection, optional audio or file transfer. A received ACK
//! only retires retransmissions. It can never prove the effect was visible.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::{Buf, Bytes, BytesMut};
use peerdesk_core::input::{InputEvent, InputReceiver, InputSender, KeyState};
use peerdesk_core::proto::{decode_datagram, encode_datagram, Channel, Header};
use peerdesk_core::Time;
use peerdesk_rtc::Signal;
use quinn_proto::{
    Connection, ConnectionHandle, DatagramEvent, Dir, Endpoint, Event, ReadError,
    SendDatagramError, StreamId, WriteError,
};

use super::desktop::Applied;
use crate::Action;

const RESEND_US: u64 = 20_000;

// Direction is always the sender of the payload (true = host), even on input.
#[derive(Debug, Default)]
pub(super) struct Output {
    pub packets: Vec<(bool, Vec<u8>)>,
    pub signals: Vec<(bool, Signal, Vec<u8>)>,
    pub applied: Vec<Applied>,
}

#[derive(Debug, Clone)]
pub(super) struct Issued {
    pub action_id: u64,
    pub issued_us: u64,
    pub injected_us: Option<u64>,
    pub ack_us: Option<u64>,
    pub seq: u32,
    pub action: Action,
}

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Framing used by net::rtc::signaling, independent of QUIC read boundaries.
/// No artificial delay or reliable shortcut when the wire drops a signal.
#[derive(Default)]
struct Pipe {
    id: Option<StreamId>,
    expected: Vec<u8>,
    bound: bool,
    tx: BytesMut,
    rx: BytesMut,
    messages: u16,
}

impl Pipe {
    fn push(&mut self, host: bool, kind: Signal, bytes: &[u8]) -> Result<(), String> {
        let first = if host { Signal::Offer } else { Signal::Answer };
        let valid = if self.messages == 0 {
            kind == first && bytes.len() <= 65_536
        } else {
            kind == Signal::Candidate && self.messages <= 128 && bytes.len() <= 2_048
        };
        if !self.bound
            || !valid
            || bytes.is_empty()
            || bytes.contains(&0)
            || std::str::from_utf8(bytes).is_err()
        {
            return Err("invalid RTC signalling sequence, encoding or size".into());
        }
        let ty = match kind {
            Signal::Offer => 1,
            Signal::Answer => 2,
            Signal::Candidate => 3,
        };
        self.messages += 1;
        self.tx.extend_from_slice(&[ty]);
        self.tx
            .extend_from_slice(&u32::try_from(bytes.len()).map_err(error)?.to_be_bytes());
        self.tx.extend_from_slice(bytes);
        Ok(())
    }

    fn parse(&mut self, host: bool, out: &mut Output) -> Result<(), String> {
        if !self.bound {
            if self.rx.len() < self.expected.len() {
                return Ok(());
            }
            if self.rx.split_to(self.expected.len()).as_ref() != self.expected.as_slice() {
                return Err("signal stream session or relay mismatch".into());
            }
            self.bound = true;
        }
        while let Some(&[ty, a, b, c, d]) = self.rx.first_chunk::<5>() {
            let kind = match ty {
                1 => Signal::Offer,
                2 => Signal::Answer,
                3 => Signal::Candidate,
                _ => return Err("unknown RTC message".into()),
            };
            let len = usize::try_from(u32::from_be_bytes([a, b, c, d])).map_err(error)?;
            if len == 0 || len > 65_536 {
                return Err("invalid RTC message size".into());
            }
            if self.rx.len() < len + 5 {
                return Ok(());
            }
            self.rx.advance(5);
            out.signals
                .push((!host, kind, self.rx.split_to(len).to_vec()));
        }
        Ok(())
    }

    fn service(
        &mut self,
        conn: &mut Connection,
        host: bool,
        relay: Option<[u8; 16]>,
        out: &mut Output,
    ) -> Result<(), String> {
        let id = if let Some(id) = self.id {
            id
        } else {
            let id = if host {
                conn.streams().open(Dir::Bi)
            } else {
                conn.streams().accept(Dir::Bi)
            };
            let Some(id) = id else { return Ok(()) };
            conn.send_stream(id).set_priority(10).map_err(error)?;
            let mut session = [0u8; 16];
            conn.crypto_session()
                .export_keying_material(&mut session, b"peerdesk session record", b"")
                .map_err(|_| "QUIC session id unavailable")?;
            self.expected.extend_from_slice(b"PDRTC01");
            self.expected.extend_from_slice(&session);
            self.expected.push(u8::from(relay.is_some()));
            if let Some(session) = relay {
                self.expected.extend_from_slice(&session);
            }
            self.tx.extend_from_slice(&self.expected);
            self.id = Some(id);
            id
        };
        while !self.tx.is_empty() {
            match conn.send_stream(id).write(&self.tx) {
                Ok(0) | Err(WriteError::Blocked) => break,
                Ok(n) => self.tx.advance(n),
                Err(e) => return Err(error(e)),
            }
        }
        let mut rx = conn.recv_stream(id);
        let mut chunks = rx.read(true).map_err(error)?;
        loop {
            match chunks.next(usize::MAX) {
                Ok(Some(chunk)) => {
                    self.rx.extend_from_slice(&chunk.bytes);
                    self.parse(host, out)?;
                }
                Err(ReadError::Blocked) => break,
                Err(e) => return Err(error(e)),
                Ok(None) => return Err("unexpected RTC stream EOF".into()),
            }
        }
        let _ = chunks.finalize();
        Ok(())
    }
}

struct Side {
    host: bool,
    remote: SocketAddr,
    endpoint: Endpoint,
    connection: Option<(ConnectionHandle, Connection)>,
    connected: bool,
    pipe: Pipe,
    seq: u32,
    too_large: u64,
}

impl Side {
    fn new(host: bool, ipv6: bool, endpoint: Endpoint) -> Self {
        let peer = if host { 2u8 } else { 1u8 };
        let remote = if ipv6 {
            SocketAddr::from(([0x2001, 0xdb8, 0, 0, 0, 0, 0, u16::from(peer)], 41522))
        } else {
            SocketAddr::from(([198, 18, 0, peer], 41522))
        };
        Self {
            host,
            remote,
            endpoint,
            connection: None,
            connected: false,
            pipe: Pipe::default(),
            seq: 0,
            too_large: 0,
        }
    }

    fn receive(&mut self, now: Instant, data: &[u8], out: &mut Output) -> Result<(), String> {
        let mut buf = Vec::new();
        let Some(event) =
            self.endpoint
                .handle(now, self.remote, None, None, BytesMut::from(data), &mut buf)
        else {
            return Ok(());
        };
        match event {
            DatagramEvent::NewConnection(incoming) => {
                if !self.host || self.connection.is_some() {
                    self.endpoint.ignore(incoming);
                    return Err("unexpected second QUIC peer".into());
                }
                self.connection = Some(
                    self.endpoint
                        .accept(incoming, now, &mut buf, None)
                        .map_err(|e| error(e.cause))?,
                );
            }
            DatagramEvent::ConnectionEvent(ch, event) => {
                let (expected, conn) = self.connection.as_mut().ok_or("missing QUIC peer")?;
                if *expected != ch {
                    return Err("incorrect QUIC handle".into());
                }
                conn.handle_event(event);
            }
            DatagramEvent::Response(tx) => {
                buf.truncate(tx.size);
                out.packets.push((self.host, buf));
            }
        }
        Ok(())
    }

    fn service(
        &mut self,
        now: Instant,
        relay: Option<[u8; 16]>,
        out: &mut Output,
    ) -> Result<(), String> {
        let Some((ch, conn)) = self.connection.as_mut() else {
            return Ok(());
        };
        if conn.poll_timeout().is_some_and(|due| now >= due) {
            conn.handle_timeout(now);
        }
        while let Some(event) = conn.poll_endpoint_events() {
            if let Some(reply) = self.endpoint.handle_event(*ch, event) {
                conn.handle_event(reply);
            }
        }
        while let Some(event) = conn.poll() {
            match event {
                Event::Connected => self.connected = true,
                Event::ConnectionLost { reason } => {
                    return Err(format!("QUIC disconnected: {reason}"))
                }
                Event::HandshakeDataReady
                | Event::DatagramReceived
                | Event::DatagramsUnblocked
                | Event::Stream(_) => {}
            }
        }
        if self.connected {
            self.pipe.service(conn, self.host, relay, out)?;
        }
        Ok(())
    }

    fn send_input(&mut self, now_us: u64, data: &[u8]) -> Result<(), String> {
        let (_, conn) = self
            .connection
            .as_mut()
            .ok_or("input without QUIC connection")?;
        let header = Header {
            channel: Channel::Input,
            flags: 0,
            conn_id: 0,
            seq: self.seq,
            send_time: Time(now_us),
        };
        self.seq = self.seq.wrapping_add(1);
        let packet = encode_datagram(&header, data).map_err(error)?;
        match conn.datagrams().send(Bytes::from(packet), true) {
            Ok(()) => Ok(()),
            Err(SendDatagramError::TooLarge) => {
                // Link::send_raw drops this packet; the input resend timer
                // remains armed. Record this separately from a wire loss.
                self.too_large += 1;
                Ok(())
            }
            Err(e) => Err(error(e)),
        }
    }

    fn next_input(&mut self) -> Result<Option<Vec<u8>>, String> {
        let Some((_, conn)) = self.connection.as_mut() else {
            return Ok(None);
        };
        let Some(packet) = conn.datagrams().recv() else {
            return Ok(None);
        };
        let (header, data) = decode_datagram(&packet).map_err(error)?;
        if header.channel != Channel::Input {
            return Err("unexpected QUIC application datagram".into());
        }
        Ok(Some(data.to_vec()))
    }

    fn flush(&mut self, now: Instant, out: &mut Output) {
        let Some((_, conn)) = self.connection.as_mut() else {
            return;
        };
        let mut buf = Vec::new();
        // max_datagrams = 1: no GSO super-packets on the simulated wire.
        while let Some(tx) = conn.poll_transmit(now, 1, &mut buf) {
            buf.truncate(tx.size);
            out.packets.push((self.host, std::mem::take(&mut buf)));
        }
    }
}

pub(super) struct Control {
    epoch: Instant,
    last_us: u64,
    next_resend: Option<u64>,
    bound_us: Option<u64>,
    retransmits: u64,
    gap_releases: u64,
    host: Side,
    viewer: Side,
    relay: Option<[u8; 16]>,
    sender: InputSender,
    receiver: InputReceiver,
    keys: KeyState,
    dragging: bool,
    issued: Vec<Issued>,
    awaiting_input: BTreeMap<u32, (usize, InputEvent)>,
    awaiting_ack: usize,
}

impl Control {
    pub fn new(ipv6: bool) -> Result<Self, String> {
        let (server, client) = peerdesk_net::rtc::quic_configs().map_err(error)?;
        let host = Side::new(
            true,
            ipv6,
            Endpoint::new(Arc::default(), Some(Arc::new(server)), true, None),
        );
        let mut viewer = Side::new(false, ipv6, Endpoint::new(Arc::default(), None, true, None));
        let epoch = Instant::now();
        viewer.connection = Some(
            viewer
                .endpoint
                .connect(epoch, client, viewer.remote, "peerdesk")
                .map_err(error)?,
        );
        Ok(Self {
            epoch,
            last_us: 0,
            next_resend: None,
            bound_us: None,
            retransmits: 0,
            gap_releases: 0,
            host,
            viewer,
            relay: None,
            sender: InputSender::new(),
            receiver: InputReceiver::new(),
            keys: KeyState::new(),
            dragging: false,
            issued: Vec::new(),
            awaiting_input: BTreeMap::new(),
            awaiting_ack: 0,
        })
    }

    /// Lifetime counters include ideal bootstrap. Fabric wire totals start
    /// only after the trace is installed. Do not combine these byte counts.
    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out,"scope\tpeer\tremote\tbound_us\tsignals\tinput_datagrams\tlocal_oversize\tinput_resends\tsynthetic_release\tunacked\tquic_udp_sent_bytes\tquic_udp_received_bytes\tquic_lost_packets\tquic_sent_packets\trtt_us\tmtu")?;
        for side in [&self.host, &self.viewer] {
            let (_, c) = side
                .connection
                .as_ref()
                .ok_or_else(|| io::Error::other("missing QUIC peer"))?;
            let stats = c.stats();
            let who = if side.host { "host" } else { "viewer" };
            let bound = self
                .bound_us
                .map_or_else(|| "NA".to_string(), |t| t.to_string());
            let (resends, gaps, unacked) = if side.host {
                (
                    "NA".to_string(),
                    self.gap_releases.to_string(),
                    "NA".to_string(),
                )
            } else {
                (
                    self.retransmits.to_string(),
                    "NA".to_string(),
                    self.sender.pending().to_string(),
                )
            };
            writeln!(out,"including_bootstrap\t{who}\t{}\t{bound}\t{}\t{}\t{}\t{resends}\t{gaps}\t{unacked}\t{}\t{}\t{}\t{}\t{}\t{}",side.remote,side.pipe.messages,side.seq,side.too_large,stats.udp_tx.bytes,stats.udp_rx.bytes,stats.path.lost_packets,stats.path.sent_packets,stats.path.rtt.as_micros(),stats.path.current_mtu)?;
        }
        Ok(())
    }

    pub fn set_relay(&mut self, session: [u8; 16]) {
        self.relay = Some(session);
    }

    #[cfg(test)]
    pub(super) fn viewer_rtt(&self) -> Duration {
        let (_, conn) = self.viewer.connection.as_ref().expect("missing viewer");
        assert!(self.connected() && !conn.is_closed());
        conn.stats().path.rtt
    }

    pub fn connected(&self) -> bool {
        self.host.pipe.bound && self.viewer.pipe.bound
    }

    pub fn signal(&mut self, from_host: bool, kind: Signal, data: Vec<u8>) -> Result<(), String> {
        let side = if from_host {
            &mut self.host
        } else {
            &mut self.viewer
        };
        side.pipe.push(from_host, kind, &data)
    }

    pub fn inputs(&self) -> u32 {
        self.receiver.next_expected()
    }

    pub fn issued(&self) -> &[Issued] {
        &self.issued
    }

    fn send_pending(&mut self, now_us: u64) -> Result<(), String> {
        if let Some(payload) = self.sender.packet().map_err(error)? {
            self.viewer.send_input(now_us, &payload)?;
        }
        Ok(())
    }

    fn drag_button(&mut self, now_us: u64, down: bool) -> Result<(), String> {
        self.sender
            .push(InputEvent::MouseButton { button: 0, down });
        self.dragging = down;
        self.send_pending(now_us)
    }

    /// A final button-up is retransmitted but does not itself cause a new
    /// desktop image. Once a drag has started its moves require held state.
    pub fn end_drag(&mut self, now_us: u64) -> Result<(), String> {
        if !self.dragging || now_us < self.last_us {
            return Err("release outside drag sequence".into());
        }
        self.last_us = now_us;
        self.drag_button(now_us, false)
    }

    /// Only callbacks that survive the wire can mutate the remote desktop.
    pub fn inject(&mut self, now_us: u64, action: Action) -> Result<u64, String> {
        if !self.connected() || now_us < self.last_us {
            return Err("input outside established monotonic session".into());
        }
        self.last_us = now_us;
        if action == Action::Dragging && !self.dragging {
            self.drag_button(now_us, true)?;
        } else if action != Action::Dragging && self.dragging {
            return Err("missing final drag release".into());
        }
        let action_id = u64::try_from(self.issued.len()).map_err(error)? + 1;
        let x = u16::try_from(action_id.wrapping_mul(1237) % 65536).map_err(error)?;
        let (event, release) = match action {
            Action::Typing => (InputEvent::Text("a".into()), None),
            Action::Scrolling => (InputEvent::Wheel { dx: 0, dy: -120 }, None),
            Action::Pointer | Action::Dragging => (InputEvent::MouseMove { x, y: 32_768 }, None),
            Action::Switching | Action::Minimizing => (
                InputEvent::MouseButton {
                    button: 0,
                    down: true,
                },
                Some(InputEvent::MouseButton {
                    button: 0,
                    down: false,
                }),
            ),
            Action::Idle | Action::Video => {
                return Err("passive action cannot witness input".into())
            }
        };
        let seq = self.sender.next_seq();
        self.awaiting_input
            .insert(seq, (self.issued.len(), event.clone()));
        self.issued.push(Issued {
            action_id,
            issued_us: now_us,
            injected_us: None,
            ack_us: None,
            seq,
            action,
        });
        self.sender.push(event);
        self.send_pending(now_us)?;
        if let Some(release) = release {
            self.sender.push(release);
            self.send_pending(now_us)?;
        }
        Ok(action_id)
    }

    fn apply(&mut self, now_us: u64, out: &mut Output) -> Result<(), String> {
        while let Some(payload) = self.host.next_input()? {
            let events = self.receiver.on_packet(&payload).map_err(error)?;
            let next = self.receiver.next_expected();
            // on_packet prepends a synthetic ReleaseAll on an unrecoverable gap.
            // Walking back from next gives each real event its exact wire seq.
            let mut seq = next.wrapping_sub(u32::try_from(events.len()).map_err(error)?);
            for event in events {
                self.keys.apply(&event);
                if event == InputEvent::ReleaseAll {
                    self.gap_releases += 1;
                } else {
                    if let Some((index, expected)) = self.awaiting_input.remove(&seq) {
                        let issued = self.issued.get_mut(index).ok_or("input ledger mismatch")?;
                        if expected != event || issued.seq != seq || issued.issued_us > now_us {
                            return Err("input sequence or time mismatch".into());
                        }
                        issued.injected_us = Some(now_us);
                        // After an input gap the real receiver releases stuck
                        // buttons. A delivered pointer move is no longer a drag.
                        if issued.action != Action::Dragging || !self.keys.is_idle() {
                            out.applied.push(Applied {
                                action_id: issued.action_id,
                                action: issued.action,
                                issued_us: issued.issued_us,
                                injected_us: now_us,
                                seq,
                            });
                        }
                    }
                }
                seq = seq.wrapping_add(1);
            }
            self.host.send_input(now_us, &next.to_be_bytes())?;
        }
        while let Some(payload) = self.viewer.next_input()? {
            let next = u32::from_be_bytes(payload.as_slice().try_into().map_err(error)?);
            self.sender.ack(next);
            while let Some(issued) = self.issued.get_mut(self.awaiting_ack) {
                let distance = next.wrapping_sub(issued.seq);
                if distance == 0 || distance > u32::MAX / 2 {
                    break;
                }
                // A sequence jump also acknowledges skipped events. Those never
                // become injected actions, even if the cumulative ACK arrived.
                issued.ack_us = issued.injected_us.map(|_| now_us);
                self.awaiting_ack += 1;
            }
        }
        Ok(())
    }

    pub fn tick(&mut self, now_us: u64, incoming: Vec<(bool, Vec<u8>)>) -> Result<Output, String> {
        if now_us < self.last_us {
            return Err("QUIC time reversal".into());
        }
        self.last_us = now_us;
        let now = self
            .epoch
            .checked_add(Duration::from_micros(now_us))
            .ok_or("QUIC clock overflow")?;
        let mut out = Output::default();
        for (from_host, data) in incoming {
            let side = if from_host {
                &mut self.viewer
            } else {
                &mut self.host
            };
            side.receive(now, &data, &mut out)?;
        }
        self.host.service(now, self.relay, &mut out)?;
        self.viewer.service(now, self.relay, &mut out)?;
        self.apply(now_us, &mut out)?;
        if self.connected() {
            self.bound_us.get_or_insert(now_us);
            let due = *self.next_resend.get_or_insert(now_us + RESEND_US);
            if due <= now_us {
                self.next_resend = Some(due + ((now_us - due) / RESEND_US + 1) * RESEND_US);
                if self.sender.pending() > 0 {
                    self.retransmits += 1;
                    self.send_pending(now_us)?;
                }
            }
        }
        self.host.flush(now, &mut out);
        self.viewer.flush(now, &mut out);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_header_is_bound_and_fragmentation_preserves_direction() {
        let mut source = Pipe {
            bound: true,
            ..Pipe::default()
        };
        let mut target = Pipe {
            expected: vec![9, 8],
            ..Pipe::default()
        };
        assert!(source.push(true, Signal::Answer, b"wrong role").is_err());
        source.push(true, Signal::Offer, b"hello").unwrap();
        assert!(source.push(true, Signal::Offer, b"again").is_err());
        source.push(true, Signal::Candidate, b"ice").unwrap();
        let mut output = Output::default();
        for b in [9, 8].into_iter().chain(source.tx) {
            target.rx.extend_from_slice(&[b]);
            target.parse(false, &mut output).unwrap();
        }
        assert_eq!(
            output.signals,
            vec![
                (true, Signal::Offer, b"hello".to_vec()),
                (true, Signal::Candidate, b"ice".to_vec()),
            ]
        );
    }

    #[test]
    fn genuine_quic_handshake_then_lost_input_retires_only_after_ack() {
        let mut control = Control::new(true).unwrap();
        control.set_relay([3; 16]);
        let mut inbound = Vec::new();
        let mut now = 0;
        for _ in 0..2_000 {
            let out = control.tick(now, inbound).unwrap();
            inbound = out.packets;
            now += 1_000;
            if control.connected() {
                break;
            }
        }
        assert!(control.connected());
        control
            .signal(true, Signal::Offer, b"offer".to_vec())
            .unwrap();
        let mut received = Vec::new();
        for _ in 0..100 {
            let out = control.tick(now, inbound).unwrap();
            inbound = out.packets;
            received.extend(out.signals);
            now += 1_000;
        }
        assert_eq!(received, vec![(true, Signal::Offer, b"offer".to_vec())]);
        let id = control.inject(now, Action::Typing).unwrap();
        let sent = now;
        let mut applied = Vec::new();
        for _ in 0..300 {
            let out = control.tick(now, inbound).unwrap();
            inbound = out
                .packets
                .into_iter()
                .filter(|(from_host, _)| *from_host || now >= sent + RESEND_US)
                .collect();
            applied.extend(out.applied);
            now += 1_000;
        }
        assert_eq!(applied.len(), 1);
        let event = applied.first().unwrap();
        assert_eq!(event.action_id, id);
        assert!(event.injected_us >= sent + RESEND_US);
        assert_eq!(control.inputs(), 1);
        assert_eq!(control.sender.pending(), 0);
        assert!(control.issued().first().unwrap().ack_us.is_some());
        let drag = control.inject(now, Action::Dragging).unwrap();
        control.end_drag(now).unwrap();
        let mut moves = Vec::new();
        for _ in 0..100 {
            let out = control.tick(now, inbound).unwrap();
            inbound = out.packets;
            moves.extend(out.applied);
            now += 1_000;
        }
        assert_eq!(moves.len(), 1);
        assert_eq!(moves.first().unwrap().action_id, drag);
        assert!(control.keys.is_idle());
        assert_eq!(control.inputs(), 4);
        assert!(control.tick(0, Vec::new()).is_err());
    }
}
