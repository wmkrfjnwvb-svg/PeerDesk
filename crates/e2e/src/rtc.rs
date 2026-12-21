//! One process per WebRTC world. Virtual time belongs to M159 and every packet
//! shares the same physical queues as the original world. No wall-time sleeps.
mod control;
pub mod desktop;
pub mod display;
#[cfg(test)]
mod handshake;
mod marker;
mod metrics;
mod network;
#[cfg(test)]
static NATIVE_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(test)]
mod source_retry;
pub mod text;

use crate::{Action, Phase, Scenario};
use control::Control;
use desktop::{Mode, Scene};
use display::{Display, Refresh};
use metrics::Window;
use network::Fabric;
use peerdesk_media::H264Decoder;
use peerdesk_net::rtc_desktop::{Decoder, Desktop};
use peerdesk_rtc::{
    simulation::{SimPeer, TimedEvents, World},
    Codec, Config, Decoded, Event, Route, Signal,
};
use std::{
    error::Error,
    fs::{self, File},
    io::{BufWriter, Write},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const SECOND: u64 = 1_000_000;
const REFRESH_HZ: u32 = 60;
const PHASES: u64 = 16;

enum Notice {
    Local(Signal, Vec<u8>),
    State(String),
    Failure(String),
    Refresh,
    Picture(Decoded),
    Stats(String),
}
struct Callback {
    host: bool,
    queue: mpsc::SyncSender<(u64, bool, Notice)>,
    overflow: Arc<AtomicBool>,
}
impl TimedEvents for Callback {
    fn at(&self, us: u64, event: Event<'_>) {
        let note = match event {
            Event::Local(kind, bytes) => Notice::Local(kind, bytes.to_vec()),
            Event::State(s) => Notice::State(s.to_owned()),
            Event::Failed(s) => Notice::Failure(s.to_owned()),
            Event::Refresh => Notice::Refresh,
            Event::Presented(d) => Notice::Picture(d.clone()),
            Event::Stats(s) => Notice::Stats(s.to_owned()),
        };
        if self.queue.try_send((us, self.host, note)).is_err() {
            self.overflow.store(true, Ordering::Release);
        }
    }
}

// Record only presence in the single video m-line. The negotiated SDP itself
// includes ICE credentials and must not be persisted in the evidence.
fn has_playout_extension(sdp: &[u8]) -> bool {
    const URI: &str = "http://www.webrtc.org/experiments/rtp-hdrext/playout-delay";
    std::str::from_utf8(sdp).is_ok_and(|text| {
        text.lines().any(|line| {
            line.strip_prefix("a=extmap:")
                .is_some_and(|ext| ext.split_ascii_whitespace().nth(1) == Some(URI))
        })
    })
}

// Presence on the single non-rejected video m-line is diagnostic. The
// simulation also observes actual RTCP block types in both directions.
fn video_feedback(sdp: &[u8], expected: &str) -> bool {
    let Ok(text) = std::str::from_utf8(sdp) else {
        return false;
    };
    let mut lines = text.lines();
    let Some(video) = lines.find_map(|line| line.strip_prefix("m=video ")) else {
        return false;
    };
    if video
        .split_ascii_whitespace()
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0)
        == 0
    {
        return false;
    }
    lines
        .take_while(|line| !line.starts_with("m="))
        .any(|line| {
            let Some((pt, feedback)) = line
                .strip_prefix("a=rtcp-fb:")
                .and_then(|v| v.split_once(' '))
            else {
                return false;
            };
            (pt == "*" || video.split_ascii_whitespace().skip(2).any(|p| p == pt))
                && feedback == expected
        })
}

// Only observe the local video description. The sending offer associates
// media and repair SSRCs. A receive-only answer need not emit an SSRC group.
fn flexfec_evidence(sdp: &[u8]) -> (bool, bool) {
    let Ok(text) = std::str::from_utf8(sdp) else {
        return (false, false);
    };
    let Some(video) = text.lines().find_map(|l| l.strip_prefix("m=video ")) else {
        return (false, false);
    };
    let codec = text.lines().any(|line| {
        let Some(mapping) = line.strip_prefix("a=rtpmap:") else {
            return false;
        };
        let mut fields = mapping.split_ascii_whitespace();
        let Some(pt) = fields.next() else {
            return false;
        };
        video.split_ascii_whitespace().skip(2).any(|id| id == pt)
            && fields
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case("flexfec-03/90000"))
    });
    let group = text.lines().any(|line| {
        let Some(pair) = line.strip_prefix("a=ssrc-group:FEC-FR ") else {
            return false;
        };
        let mut ids = pair.split_ascii_whitespace().map(str::parse::<u32>);
        matches!((ids.next(), ids.next(), ids.next()),
            (Some(Ok(a)), Some(Ok(b)), None) if a != b)
    });
    (codec, group)
}

struct Connection {
    #[cfg(test)]
    handshake: Option<handshake::Observer>,
    native: World,
    fabric: Fabric,
    control: Control,
    queue: mpsc::Receiver<(u64, bool, Notice)>,
    overflow: Arc<AtomicBool>,
    peers: [SimPeer; 2],
    connected: [bool; 2],
    signaling_start: u64,
    decode_errors: u64,
    log: BufWriter<File>,
    wire: BufWriter<File>,
    playout: BufWriter<File>,
}

impl Connection {
    fn open(s: &Scenario, out: &Path, relay: bool, ipv6: bool, encoder: Codec) -> Result<Self> {
        let (fabric, [a, b]) = Fabric::new(relay, ipv6);
        let mut control = Control::new(ipv6)?;
        if let Route::Relay(g) = &a {
            control.set_relay(g.session)
        }
        let mut native = World::open(Box::new(fabric.clone()), relay, ipv6)?;
        // A local offer can be emitted synchronously from attach. Production
        // opens its ordered QUIC stream before creating either media endpoint.
        let mut signaling_start = 0;
        loop {
            let t = signaling_start;
            native.step_to(t)?;
            let incoming = fabric.incoming(t)?;
            if t == 0 {
                fabric.register();
            }
            let output = control.tick(t, incoming)?;
            if !output.signals.is_empty() || !output.applied.is_empty() {
                return Err("media or input before transport setup".into());
            }
            for (from_host, packet) in output.packets {
                fabric.send(from_host, packet);
            }
            if control.connected() {
                break;
            }
            signaling_start += 1000;
            if signaling_start >= 15 * SECOND {
                return Err("QUIC stream setup timeout".into());
            }
        }
        let (tx, queue) = mpsc::sync_channel(512);
        let overflow = Arc::new(AtomicBool::new(false));
        let cb = |host| {
            Box::new(Callback {
                host,
                queue: tx.clone(),
                overflow: overflow.clone(),
            })
        };
        let decoder = Codec::Receive(Box::new(Decoder::new(Box::new(H264Decoder::new()?))));
        let viewer = native.attach(
            Config {
                route: b,
                fps: 60,
                max_bps: 30_000_000,
                start_bps: 1_000_000,
            },
            decoder,
            cb(false),
        )?;
        let max_bps = u32::try_from(s.max_bps)?;
        let host = native.attach(
            Config {
                route: a,
                fps: s.fps,
                max_bps,
                start_bps: u32::try_from(s.start_bps)?.min(max_bps),
            },
            encoder,
            cb(true),
        )?;
        let mut log = BufWriter::new(File::create(out.join("rtc.tsv"))?);
        writeln!(log, "world_us\thost\tevent\tvalue")?;
        let mut wire = BufWriter::new(File::create(out.join("wire.tsv"))?);
        writeln!(wire, "world_us\thost\tvalue")?;
        let mut playout = BufWriter::new(File::create(out.join("playout.tsv"))?);
        writeln!(playout, "world_us\tevent\tvalue")?;
        Ok(Self {
            #[cfg(test)]
            handshake: None,
            wire,
            playout,
            native,
            fabric,
            control,
            queue,
            overflow,
            signaling_start,
            decode_errors: 0,
            peers: [host, viewer],
            connected: [false; 2],
            log,
        })
    }

    fn advance(
        &mut self,
        t: u64,
        desktop: &mut Desktop,
        mut picture: impl FnMut(u64, Decoded),
    ) -> Result<Vec<desktop::Applied>> {
        self.native.step_to(t)?;
        if self.overflow.load(Ordering::Acquire) {
            return Err("simulation event queue overflow".into());
        }
        for (at, host, note) in self.queue.try_iter() {
            if at > t {
                return Err("native callback ahead of clock".into());
            }
            match note {
                Notice::Local(kind, bytes) => {
                    if matches!(kind, Signal::Offer | Signal::Answer) {
                        writeln!(
                            self.playout,
                            "{at}\t{kind:?}\t{}",
                            has_playout_extension(&bytes)
                        )?;
                        let (codec, group) = flexfec_evidence(&bytes);
                        writeln!(self.playout, "{at}\tflexfec_{kind:?}\t{codec}")?;
                        writeln!(self.playout, "{at}\tfec_fr_{kind:?}\t{group}")?;
                        for (label, name) in [("ccfb", "ack ccfb"), ("twcc", "transport-cc")] {
                            writeln!(
                                self.playout,
                                "{at}\t{label}_{kind:?}\t{}",
                                video_feedback(&bytes, name)
                            )?;
                        }
                    }
                    self.control.signal(host, kind, bytes)?;
                }
                Notice::State(s) => {
                    writeln!(self.log, "{at}\t{host}\tstate\t{s}")?;
                    let index = usize::from(!host);
                    match s.as_str() {
                        "connected" => {
                            self.connected[index] = true;
                            #[cfg(test)]
                            if !host {
                                if let Some(observer) = &mut self.handshake {
                                    observer.viewer_ready = true;
                                }
                            }
                            desktop.refresh();
                        }
                        "new" | "connecting" | "disconnected" => self.connected[index] = false,
                        "closed" | "failed" => return Err(format!("connection {s} at {at}").into()),
                        _ => {}
                    }
                }
                Notice::Refresh => {
                    writeln!(self.log, "{at}\t{host}\trefresh\tnative")?;
                    desktop.refresh();
                }
                Notice::Failure(s) => return Err(format!("native error at {at}: {s}").into()),
                Notice::Picture(d) => {
                    writeln!(self.log,"{at}\t{host}\tdecoded\tframe={} source={:?} rtp={} bytes={} decode_wall_us={} backend={}",
                        d.frame_id,d.source,d.rtp_timestamp,d.bytes,d.decode_us,d.backend)?;
                    picture(at, d);
                }
                Notice::Stats(stats) if stats.starts_with("sim_wire=") => {
                    writeln!(self.wire, "{at}\t{host}\t{stats}")?;
                }
                Notice::Stats(stats) if !host && stats.starts_with("sim_playout=") => {
                    writeln!(self.playout, "{at}\tdecode\t{stats}")?;
                }
                Notice::Stats(stats) => {
                    #[cfg(test)]
                    if !host && !self.connected[1] && stats.starts_with("path=direct") {
                        if let Some(observer) = &mut self.handshake {
                            observer.report(
                                t - self.signaling_start,
                                at - self.signaling_start,
                                self.control.viewer_rtt(),
                                &stats,
                            )?;
                        }
                    }
                    if !host && stats == "sim_decode_rejected=1" {
                        self.decode_errors += 1;
                    }
                    writeln!(self.log, "{at}\t{host}\tstats\t{stats}")?;
                }
            }
        }
        let output = self.control.tick(t, self.fabric.incoming(t)?)?;
        for (from_host, kind, bytes) in output.signals {
            if !self
                .peers
                .get_mut(usize::from(from_host))
                .ok_or("invalid peer")?
                .signal(kind, &bytes)
            {
                return Err("signaling rejected".into());
            }
            #[cfg(test)]
            if kind == Signal::Candidate {
                if let Some(observer) = &mut self.handshake {
                    observer.accepted(t - self.signaling_start, from_host)?;
                }
            }
        }
        for (host, bytes) in output.packets {
            self.fabric.send(host, bytes);
        }
        Ok(output.applied)
    }

    fn establish(&mut self, s: &Scenario, desktop: &mut Desktop) -> Result<u64> {
        for us in (self.signaling_start..=self.signaling_start + 15 * SECOND).step_by(1000) {
            self.advance(us, desktop, |_, _| {})?;
            if self.connected == [true; 2] && self.control.connected() && self.fabric.idle() {
                self.fabric.begin(us, &s.network, s.seed)?;
                writeln!(self.log, "{us}\ttrue\ttrace_start\tideal_handshake")?;
                return Ok(us);
            }
        }
        Err("QUIC/ICE/DTLS establishment timeout".into())
    }
}

struct Screen {
    display: Display,
    refresh: Vec<Refresh>,
}
fn frame_time(frame: u64, fps: u32) -> u64 {
    frame * SECOND / u64::from(fps)
}
struct Workload {
    timeline: Vec<(u64, Phase, u32)>,
    windows: Vec<Window>,
    duration: u64,
    phases: Vec<Phase>,
}
fn event_list(s: &Scenario, mode: Mode) -> Workload {
    let rate = s.fps;
    let original: u64 = s.phases.iter().map(|p| u64::from(p.frames)).sum();
    let mut phases = s.phases.clone();
    if mode == Mode::Text {
        phases.clear();
        let mut left = original;
        for (action, count) in [
            (Action::Typing, 1),
            (Action::Idle, 1),
            (Action::Scrolling, 3),
            (Action::Idle, 1),
            (Action::Switching, 1),
            (Action::Idle, 1),
        ]
        .into_iter()
        .cycle()
        {
            if left == 0 {
                break;
            }
            let frames = (count * rate).min(u32::try_from(left).unwrap_or(u32::MAX));
            phases.push(Phase { action, frames });
            left -= u64::from(frames);
        }
    }
    let mut events = Vec::new();
    let mut windows = Vec::new();
    let mut n = 0;
    phases.retain(|p| p.frames > 0);
    for &phase in &phases {
        let start_us = frame_time(n, rate);
        for i in 0..phase.frames {
            events.push((frame_time(n, rate), phase, i));
            n += 1;
        }
        if matches!(
            phase.action,
            Action::Scrolling | Action::Dragging | Action::Video
        ) {
            windows.push(Window {
                start_us,
                end_us: frame_time(n, rate),
            });
        }
    }
    Workload {
        timeline: events,
        windows,
        duration: frame_time(n, rate),
        phases,
    }
}

fn submit_input(phase: Phase, i: u32) -> bool {
    match phase.action {
        Action::Idle | Action::Video => false,
        Action::Switching | Action::Minimizing => i == 0,
        Action::Typing => i % 3 == 0,
        Action::Pointer | Action::Dragging | Action::Scrolling => true,
    }
}

fn merge(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

/// A measured sub-verdict is scoped to the supplied scene. The campaign
/// additionally requires coverage, quality comparisons and physical gates.
pub fn run(s: &Scenario, out: &Path, mode: Mode, relay: bool, ipv6: bool) -> Result<Option<bool>> {
    if !(1..=60).contains(&s.fps) || s.phases.is_empty() {
        return Err("unsupported source rate or empty world".into());
    }
    let Workload {
        timeline,
        windows,
        duration,
        phases,
    } = event_list(s, mode);
    let end = duration + 2 * SECOND;
    let mut scene = Scene::new(s, mode, 1)?;
    let mut policy = s.policy.clone();
    policy.start_bps = s.start_bps;
    let (mut desktop, encoder) = Desktop::new(s.fps, s.max_bps, policy);
    let mut connection = Connection::open(s, out, relay, ipv6, Codec::Send(Box::new(encoder)))?;
    let base = connection.establish(s, &mut desktop)?;
    let r = connection.fabric.initial_rtt_us()?;
    let mut screens = (0..PHASES)
        .map(|p| {
            Display::new_phase(REFRESH_HZ, p, PHASES).map(|display| Screen {
                display,
                refresh: Vec::new(),
            })
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut waits = BufWriter::new(File::create(out.join("refine-waits.tsv"))?);
    writeln!(waits, "offered_us\tsource\tdebt_bit_us\trate_bps")?;
    let mut accepted = BufWriter::new(File::create(out.join("accepted.tsv"))?);
    writeln!(
        accepted,
        "observed_us\tsource\tframe\tbackend\tencode_wall_us\tbudget\tsize\tscale\tclass\tau_bytes\trate_bps\tqp"
    )?;
    let mut events = timeline.into_iter().peekable();
    let mut now = 0;
    let mut stats = 0;
    let mut last_push = None;
    let mut lost_at = None;
    let mut minimizing = false;
    loop {
        let mut changed = false;
        while let Some((_, phase, i)) = events.next_if(|e| e.0 == now) {
            if i == 0 {
                minimizing = false;
            }
            if mode == Mode::Original
                || matches!(phase.action, Action::Idle | Action::Video)
                || (phase.action == Action::Minimizing && minimizing)
            {
                changed |= scene.step(now, phase)?;
            } else if submit_input(phase, i) {
                let id = connection.control.inject(base + now, phase.action)?;
                if phase.action == Action::Minimizing {
                    scene.animation(id, phase.frames);
                }
                if phase.action == Action::Dragging && i + 1 == phase.frames {
                    connection.control.end_drag(base + now)?;
                }
            }
        }
        let applications = connection.advance(base + now, &mut desktop, |at, d| {
            for screen in &mut screens {
                screen.display.present(at - base, d.clone());
            }
        })?;
        if connection.connected != [true; 2] {
            let lost = *lost_at.get_or_insert(now);
            if now - lost >= 10 * SECOND {
                return Err("media connection lost for 10s".into());
            }
        } else {
            lost_at = None;
        }
        for mut applied in applications {
            applied.issued_us = applied
                .issued_us
                .checked_sub(base)
                .ok_or("input preceded trace")?;
            applied.injected_us = applied
                .injected_us
                .checked_sub(base)
                .ok_or("injection preceded trace")?;
            let moved = scene.inject(applied)?;
            if applied.action == Action::Minimizing {
                minimizing = moved;
            }
            writeln!(
                connection.log,
                "{}\ttrue\tapplied\tid={} moved={moved}",
                base + now,
                applied.action_id
            )?;
            changed |= moved;
        }
        if now >= stats {
            for peer in &mut connection.peers {
                peer.stats();
            }
            stats += SECOND;
        }
        if changed || now >= desktop.next_due().0 {
            if let Some(sample) = scene.offer(&mut desktop, now, None, connection.control.inputs())
            {
                let at = base + now;
                let (source, changed, refresh) = (sample.source, sample.changed, sample.refresh_id);
                if !connection.connected[0] {
                    writeln!(connection.log, "{at}\ttrue\tunconnected\tsource={source}")?;
                    desktop.refresh();
                } else if connection.peers[0].submit(sample) {
                    last_push = Some(at);
                } else {
                    // Report the observed times. A boolean rejection alone
                    // cannot distinguish a timestamp collision from no sink.
                    writeln!(
                        connection.log,
                        "{at}\ttrue\tpush_rejected\ttrace_us={now} source={source} changed={changed} refresh={refresh:?} previous_us={last_push:?}"
                    )?;
                    desktop.not_submitted();
                }
            }
        }
        for (offered, source, debt, rate) in desktop.take_refine_waits() {
            writeln!(waits, "{}\t{source}\t{debt}\t{rate}", offered.0)?;
        }
        for record in desktop.take_records() {
            let peerdesk_core::record::FrameOutcome::Sent { bytes } = record.frame.outcome else {
                return Err("unaccepted access unit in sent records".into());
            };
            writeln!(
                accepted,
                "{now}\t{}\t{}\t{}\t{}\t{:?}\t{:?}\t{:?}\t{:?}\t{bytes}\t{:?}\t{:?}",
                record.source,
                record.frame.frame_id,
                record.backend,
                record.took_us,
                record.frame.budget_bytes,
                record.frame.size,
                record.frame.scale_permille,
                record.frame.class,
                record.frame.rate_bps,
                record.frame.qp
            )?;
        }
        let mut next = (now + 1000).min(stats).min(end).min(desktop.next_due().0);
        if let Some(event) = events.peek() {
            next = next.min(event.0);
        }
        for screen in &mut screens {
            if screen.display.next_due() == now {
                screen.refresh.push(screen.display.tick(now, &scene)?);
            }
            screen.display.observe(now, &scene)?;
            next = next.min(screen.display.next_due());
            if let Some(at) = screen.display.next_observation() {
                next = next.min(at);
            }
        }
        if now == end {
            break;
        }
        if next <= now {
            return Err(format!("non-advancing simulation at {now} us").into());
        }
        now = next;
    }
    waits.flush()?;
    accepted.flush()?;
    connection
        .control
        .write(File::create(out.join("control.tsv"))?)?;
    connection.log.flush()?;
    connection.wire.flush()?;
    connection.playout.flush()?;
    connection
        .fabric
        .write(File::create(out.join("network.tsv"))?)?;
    connection
        .fabric
        .write_datagrams(BufWriter::new(File::create(out.join("datagrams.tsv"))?))?;
    scene.write(File::create(out.join("sources.csv"))?)?;
    if mode == Mode::Text {
        scene.write_reference(File::create(out.join("text-reference.csv"))?)?;
    }
    let mut issued = connection.control.issued().to_vec();
    for event in &mut issued {
        event.issued_us -= base;
        event.injected_us = event.injected_us.map(|t| t - base);
        event.ack_us = event.ack_us.map(|t| t - base);
    }
    let mut verdict = Some(true);
    let mut summary = File::create(out.join("metrics.tsv"))?;
    writeln!(
        summary,
        "phase\tr_us_initial\tcadence\tinput\tstrict30\ttiming\tdisplay\tscope\tinput_required"
    )?;
    let mut weighted = metrics::Weighted::default();
    for (i, screen) in screens.iter().enumerate() {
        let dir = out.join(format!("phase-{i:02}"));
        fs::create_dir(&dir)?;
        let mut metrics = metrics::evaluate(&screen.refresh, &issued, &windows, s.fps, Some(r));
        metrics.observe_sources(&scene);
        metrics.requirements(
            &phases,
            screen.display.startup(),
            Some(connection.decode_errors),
        );
        weighted.add(&metrics);
        metrics.write(File::create(dir.join("timing.txt"))?)?;
        screen
            .display
            .write(File::create(dir.join("display.csv"))?)?;
        screen
            .display
            .write_rows(File::create(dir.join("text.csv"))?)?;
        screen
            .display
            .write_slots(File::create(dir.join("slots.csv"))?)?;
        let a = metrics.verdict();
        let b = screen.display.verdict();
        let timing = if mode == Mode::Original {
            metrics.cadence()
        } else {
            a
        };
        writeln!(
            summary,
            "{i}\t{r}\t{:?}\t{:?}\t{:?}\t{timing:?}\t{b:?}\t{}\t{}",
            metrics.cadence(),
            metrics.input(),
            metrics.strict30(),
            metrics.scope(),
            metrics.input_required()
        )?;
        verdict = merge(
            verdict,
            if mode == Mode::Original {
                timing
            } else {
                merge(timing, b)
            },
        );
    }
    weighted.write(File::create(out.join("timing-all.txt"))?)?;
    Ok(verdict)
}

#[cfg(test)]
mod playout_tests {
    use super::*;

    #[test]
    fn flexfec_does_not_infer_repair_from_the_codec_or_an_unused_mapping() {
        let video = "m=video 9 UDP/TLS/RTP/SAVPF 96 118\r\na=rtpmap:118 flexfec-03/90000\r\n";
        assert_eq!(flexfec_evidence(video.as_bytes()), (true, false));
        let group = "a=ssrc-group:FEC-FR 41 42\r\n";
        assert_eq!(
            flexfec_evidence(format!("{video}{group}").as_bytes()),
            (true, true)
        );
        let unused = video.replace("rtpmap:118", "rtpmap:99");
        let invalid = "a=ssrc-group:FEC-FR 41 41\r\na=ssrc-group:FID 41 42\r\n";
        assert_eq!(
            flexfec_evidence(format!("{unused}{invalid}").as_bytes()),
            (false, false)
        );
        assert_eq!(flexfec_evidence(&[0xff]), (false, false));
    }

    #[test]
    fn feedback_matches_only_the_active_video_section() {
        let sdp = b"m=video 9 UDP/TLS/RTP/SAVPF 96\r\na=rtcp-fb:* ack ccfb\r\na=rtcp-fb:97 transport-cc\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtcp-fb:* transport-cc\r\n";
        assert!(video_feedback(sdp, "ack ccfb"));
        assert!(!video_feedback(sdp, "transport-cc"));
        assert!(video_feedback(
            b"m=video 9 X 96\na=rtcp-fb:96 transport-cc\n",
            "transport-cc"
        ));
        assert!(!video_feedback(
            b"m=video 0 X 96\na=rtcp-fb:* ack ccfb\n",
            "ack ccfb"
        ));
        assert!(!video_feedback(&[0xff], "ack ccfb"));
    }

    #[test]
    fn playout_observation_uses_negotiated_uri_without_exposing_sdp() {
        let uri = "http://www.webrtc.org/experiments/rtp-hdrext/playout-delay";
        for id in ["3", "17/recvonly", "7/sendonly"] {
            assert!(has_playout_extension(
                format!("m=video\r\na=extmap:{id} {uri}\r\n").as_bytes()
            ));
        }
        assert!(!has_playout_extension(
            format!("a=ice-ufrag:{uri}").as_bytes()
        ));
        assert!(!has_playout_extension(
            format!("a=extmap:8 {uri}-other").as_bytes()
        ));
        assert!(!has_playout_extension(&[0xff]));
    }
}
