//! 已授权的 QUIC 连接上只有被控端能开这条信令流。媒体不再经过 QUIC。
//! 同步帧回调不等待 UI。流读写归独立任务所有，外层 select 取消不会截断信令。
pub(crate) mod bulk;
pub mod desktop;
mod signaling;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use peerdesk_core::video::VideoDecoder;
use peerdesk_rtc::{Codec, Config, Decoded, Event, Events, Peer, Relay, Route, Sample, Signal};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{timeout, Instant, Interval, MissedTickBehavior};

use self::signaling::Message;
use crate::host::HostOptions;
use crate::rendezvous::{media_route, MediaRoute};
use crate::{Link, NetError};

/// Virtual UDP sockets run the normal TLS, datagram and congestion configuration.
/// Use separate ephemeral identities, as two real endpoints would.
#[cfg(feature = "rtc-sim")]
pub fn quic_configs() -> Result<(quinn::ServerConfig, quinn::ClientConfig), NetError> {
    let policy = peerdesk_core::crypto::Policy::recommended();
    let (server, _) = crate::tls::configs(&crate::Identity::generate()?, &policy)?;
    let (_, client) = crate::tls::configs(&crate::Identity::generate()?, &policy)?;
    Ok((server, client))
}

pub(crate) const MEDIA_LOST: &str = "connection lost：WebRTC 媒体路径失联";
const DIRECT_STALLED: &str = "首次媒体直连未取得进展";
const STATS_INTERVAL: Duration = Duration::from_secs(1);
const PATH_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn path_failed(error: &NetError) -> bool {
    matches!(error, NetError::Closed(reason) if reason == MEDIA_LOST)
        || matches!(
            error,
            NetError::Timeout(
                DIRECT_STALLED | "媒体路径失联" | "WebRTC 控制端建连" | "WebRTC 被控端建连"
            )
        )
}

// The signaling or control task may report a closed stream before the
// datagram reader observes the very same QUIC shutdown. Only use transport
// provenance for stream closure. A protocol error or a lone FIN stays local.
pub(crate) fn local_failure(error: &NetError, cause: Option<&quinn::ConnectionError>) -> bool {
    use quinn::ConnectionError as E;
    if !matches!(error, NetError::Closed(_)) || path_failed(error) {
        return true;
    }
    match cause {
        Some(E::ApplicationClosed(close)) => close.reason.as_ref() == MEDIA_LOST.as_bytes(),
        Some(E::TimedOut | E::Reset | E::TransportError(_) | E::ConnectionClosed(_)) => false,
        None | Some(E::LocallyClosed | E::VersionMismatch | E::CidsExhausted) => true,
    }
}

fn route(link: &Link) -> Result<Route, NetError> {
    if !link.peer_caps().rtc_h264() {
        return Err(NetError::Protocol("未协商 WebRTC H.264"));
    }
    match media_route(link) {
        MediaRoute::Direct => {
            let stun = std::env::var("PEERDESK_STUN")
                .ok()
                .filter(|v| !v.is_empty())
                .or_else(|| link.stun_server().map(|addr| format!("stun:{addr}")));
            if stun.as_ref().is_some_and(|v| {
                !v.starts_with("stun:")
                    || v.len() > 256
                    || v.bytes()
                        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
            }) {
                return Err(NetError::Protocol("无效的 STUN 地址"));
            }
            Ok(Route::Direct { stun })
        }
        MediaRoute::Relay(grant) => Ok(Route::Relay(Relay {
            addr: grant.addr,
            side: grant.side,
            session: grant.session,
            ticket: grant.ticket,
        })),
        MediaRoute::RelayUnavailable => Err(NetError::Protocol(
            "中继未授权独立媒体通道，请升级服务端并重新连接",
        )),
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Stats {
    pub tx_bytes: u64,
    pub rx_bytes: u64,
    pub rtt_ms: Option<u64>,
    pub frames_sent: Option<u64>,
    pub loss_permille: Option<u16>,
    received: Option<u32>,
    lost: Option<i32>,
    available_bps: Option<u64>,
}

impl Stats {
    fn parse(s: &str, previous: Self) -> Option<Self> {
        let number = |name: &str| {
            s.split_ascii_whitespace()
                .find_map(|entry| entry.strip_prefix(name)?.parse::<u64>().ok())
        };
        let received = number("packets_received=").and_then(|n| u32::try_from(n).ok());
        let lost = s
            .split_ascii_whitespace()
            .find_map(|part| part.strip_prefix("packets_lost=")?.parse::<i32>().ok());
        // RFC 3550, Appendix A.3. A reset or a silent interval is unmeasured.
        // Late packets can lower cumulative loss. They do not create negative loss.
        let loss_permille = (|| {
            let delivered = i64::from(received?.checked_sub(previous.received?)?);
            let missing = i64::from(lost?) - i64::from(previous.lost?);
            let expected = delivered + missing;
            if expected <= 0 {
                return None;
            }
            u16::try_from((missing.max(0) * 1000 + expected / 2) / expected).ok()
        })();
        Some(Self {
            received,
            lost,
            loss_permille,
            frames_sent: number("frames_sent="),
            tx_bytes: number("tx_bytes=")?,
            rx_bytes: number("rx_bytes=")?,
            rtt_ms: number("rtt_ms="),
            available_bps: number("available_bps="),
        })
    }
}

/// Only the viewer that can offer a relay may shorten its first direct ICE
/// attempt. An ICE check need not appear in the transport byte counts, so
/// require candidates in both directions and several fresh observations.
#[derive(Default, Debug)]
struct DirectStartup {
    local: Arc<AtomicU32>,
    sampled_local: u32,
    remote: u32,
    quiet: Option<(Instant, Instant)>,
    progress: bool,
    longest_rtt: Duration,
}

impl DirectStartup {
    fn for_route(sender: bool, fallback_available: bool, route: &Route) -> Option<Self> {
        (!sender && fallback_available && matches!(route, Route::Direct { .. })).then(Self::default)
    }

    fn remote_candidate(&mut self) {
        self.remote += 1;
        self.quiet = None;
    }

    fn stalled(&mut self, now: Instant, rtt: Duration, stats: Option<Stats>) -> bool {
        self.longest_rtt = self.longest_rtt.max(rtt);
        let Some(s) = stats else {
            // Missing transport counters are not measurements of zero traffic.
            self.quiet = None;
            return false;
        };
        if s.tx_bytes != 0 || s.rx_bytes != 0 || s.rtt_ms.is_some() || s.available_bps.is_some() {
            // Selected pair or DTLS traffic: give the original deadline even
            // if the next stats snapshot loses the pair or resets counters.
            self.progress = true;
        }
        let local = self.local.load(Ordering::Acquire);
        if self.progress || local == 0 || self.remote == 0 {
            return false;
        }
        if self.sampled_local != local
            || self
                .quiet
                .is_some_and(|(_, last)| now.duration_since(last) > 2 * STATS_INTERVAL)
        {
            self.sampled_local = local;
            self.quiet = None;
        }
        let (since, last) = self.quiet.get_or_insert((now, now));
        *last = now;
        // Allow several ICE retransmissions, longer on slow QUIC paths.
        // The normal ten-second timeout remains the upper bound.
        let wait = Duration::from_secs(4).max(self.longest_rtt.saturating_mul(8));
        now.duration_since(*since) >= wait
    }
}

/// Passive simulation of the viewer's silence predicate. No path choice,
/// relay grant or timeout is issued here. Keep using the live stats parser.
#[cfg(feature = "rtc-sim")]
#[derive(Debug)]
pub struct StartupProbe {
    start: Instant,
    attempt: DirectStartup,
    previous: Stats,
}

#[cfg(feature = "rtc-sim")]
impl StartupProbe {
    pub fn viewer_with_fallback() -> Option<Self> {
        Some(Self {
            start: Instant::now(),
            attempt: DirectStartup::for_route(false, true, &Route::Direct { stun: None })?,
            previous: Stats::default(),
        })
    }

    pub fn accepted_candidate(&mut self, from_host: bool) {
        if from_host {
            self.attempt.remote_candidate();
        } else {
            self.attempt.local.fetch_add(1, Ordering::Release);
        }
    }

    /// Returns (transport byte counters available, silence predicate met).
    pub fn sample(&mut self, elapsed: Duration, rtt: Duration, report: &str) -> (bool, bool) {
        let parsed = Stats::parse(report, self.previous);
        if let Some(s) = parsed {
            self.previous = s;
        }
        (
            parsed.is_some(),
            self.attempt.stalled(self.start + elapsed, rtt, parsed),
        )
    }
}

enum Notice {
    Remote(Signal, Vec<u8>),
    Connected(bool),
    Refresh,
    Stats(String),
}

struct Callbacks {
    local: mpsc::Sender<Message>,
    inbox: mpsc::Sender<Notice>,
    error: mpsc::Sender<NetError>,
    frames: watch::Sender<Option<Decoded>>,
}

impl Events for Callbacks {
    fn on_event(&self, event: Event<'_>) {
        let notice = match event {
            Event::Local(signal, data) => {
                if self.local.try_send(Message(signal, data.to_vec())).is_err() {
                    let _ = self
                        .error
                        .try_send(NetError::Protocol("本地媒体信令队列已满"));
                }
                return;
            }
            Event::State("connected") => Notice::Connected(true),
            Event::State("new" | "connecting" | "disconnected") => Notice::Connected(false),
            Event::State("failed") => {
                let _ = self.error.try_send(NetError::Closed(MEDIA_LOST.into()));
                return;
            }
            Event::State("closed") => {
                let _ = self
                    .error
                    .try_send(NetError::Closed("WebRTC 连接已终止".into()));
                return;
            }
            Event::State(_) => return,
            Event::Presented(picture) => {
                // At most the latest image waits for the consumer. This is after decode.
                self.frames.send_replace(Some(picture.clone()));
                return;
            }
            Event::Failed(reason) => {
                let message = reason
                    .strip_prefix("relay-quota retry_seconds=")
                    .and_then(|v| v.parse::<u32>().ok())
                    .map(crate::viewer::free_limit_text)
                    .unwrap_or_else(|| format!("媒体错误 {reason}"));
                let _ = self.error.try_send(NetError::Connect(message));
                return;
            }
            Event::Refresh => Notice::Refresh,
            Event::Stats(summary) => Notice::Stats(summary.to_owned()),
        };
        if self.inbox.try_send(notice).is_err() {
            let _ = self.error.try_send(NetError::Protocol("媒体事件队列已满"));
        }
    }
}

/// Keep both halves of the signaling stream alive until the control Bye exchange
/// finishes. Neither the native media peer nor its authorization outlives stop().
pub(crate) struct Signaling {
    _io: JoinSet<()>,
    // Closing either channel also ends its I/O loop, independently of JoinSet.
    _local: mpsc::Sender<Message>,
    inbox: mpsc::Receiver<Notice>,
}

struct Connection {
    signaling: Signaling,
    peer: Peer,
    errors: mpsc::Receiver<NetError>,
    next_stats: Interval,
    stats: Stats,
    link: Arc<Link>,
    traffic: bulk::Active,
    startup: Option<DirectStartup>,
    lost_at: Option<Instant>,
}

impl Connection {
    async fn start(
        link: &Arc<Link>,
        config: Config,
        codec: Codec,
    ) -> Result<(Self, watch::Receiver<Option<Decoded>>), NetError> {
        let sender = matches!(codec, Codec::Send(_));
        let (send, recv) = signaling::bind(link, sender, &config.route).await?;
        let (error, errors) = mpsc::channel(1);
        let (tx, inbox) = mpsc::channel(144);
        let (local, rx) = mpsc::channel(132);
        let (frames, images) = watch::channel(None);
        let mut io = JoinSet::new();
        let (tx_read, error_read, error_write) = (tx.clone(), error.clone(), error.clone());
        io.spawn(async move {
            if let Err(e) = signaling::read_loop(recv, sender, tx_read).await {
                let _ = error_read.try_send(e);
            }
        });
        let startup =
            DirectStartup::for_route(sender, link.media_fallback_available, &config.route);
        let local_candidates = startup.as_ref().map(|s| Arc::clone(&s.local));
        io.spawn(async move {
            if let Err(e) = signaling::write_loop(send, sender, rx, local_candidates).await {
                let _ = error_write.try_send(e);
            }
        });
        let signaling = Signaling {
            _io: io,
            _local: local.clone(),
            inbox,
        };
        let callbacks = Box::new(Callbacks {
            local,
            inbox: tx,
            error,
            frames,
        });
        let peer = Peer::open(config, codec, callbacks).map_err(|e| NetError::Connect(e.into()))?;
        let mut timer = tokio::time::interval(STATS_INTERVAL);
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut driver = Self {
            signaling,
            peer,
            errors,
            next_stats: timer,
            stats: Stats::default(),
            link: Arc::clone(link),
            traffic: bulk::Active::register(*link.peer_fingerprint(), sender),
            startup,
            lost_at: Some(Instant::now()),
        };
        while driver.lost_at.is_some() {
            driver.service().await?;
        }
        crate::note!(info, "WebRTC 桌面 H.264 媒体就绪");
        Ok((driver, images))
    }

    /// One complete notice per poll. Cancellation never consumes part of a packet.
    async fn service(&mut self) -> Result<bool, NetError> {
        tokio::select! {
            biased;
            failure = self.errors.recv() => {
                Err(failure.unwrap_or_else(|| NetError::Closed("媒体回调已结束".into())))
            }
            next = self.signaling.inbox.recv() => match next {
                Some(Notice::Remote(ty, payload)) => {
                    if self.peer.signal(ty, &payload) {
                        if ty == Signal::Candidate {
                            if let Some(startup) = &mut self.startup {
                                startup.remote_candidate();
                            }
                        }
                        Ok(false)
                    } else {
                        Err(NetError::Protocol("原生媒体拒绝信令"))
                    }
                }
                Some(Notice::Connected(true)) => {
                    self.startup = None;
                    Ok(self.lost_at.take().is_some())
                }
                Some(Notice::Connected(false)) => {
                    self.lost_at.get_or_insert_with(Instant::now);
                    Ok(false)
                }
                Some(Notice::Stats(summary)) => {
                    let parsed = Stats::parse(&summary, self.stats);
                    if let Some(s) = parsed {
                        self.stats = s;
                        self.link.record_rtc_bytes(s.tx_bytes, s.rx_bytes);
                        self.traffic.update(s.available_bps);
                    }
                    crate::note!(info, target: "peerdesk::stats", "rtc {summary}");
                    if let Some(startup) = &mut self.startup {
                        let rtt = self.link.rtt();
                        if startup.stalled(Instant::now(), rtt, parsed)
                            && self.signaling.inbox.is_empty()
                            && self.errors.is_empty()
                            && !self.link.is_closed()
                        {
                            crate::note!(info, "媒体直连未取得进展，候选本地 {} 对端 {}，QUIC 最长往返 {}ms",
                                startup.sampled_local, startup.remote, startup.longest_rtt.as_millis());
                            return Err(NetError::Timeout(DIRECT_STALLED));
                        }
                    }
                    Ok(false)
                }
                Some(Notice::Refresh) => Ok(true),
                None => Err(NetError::Closed("媒体线程已结束".into())),
            },
            _ = self.next_stats.tick() => {
                if self.lost_at.is_some_and(|t| t.elapsed() >= PATH_TIMEOUT) {
                    return Err(NetError::Timeout("媒体路径失联"));
                }
                self.peer.request_stats();
                Ok(false)
            }
        }
    }
}

pub(crate) struct Host {
    pub(crate) desktop: desktop::Desktop,
    session: Connection,
}

impl Host {
    pub(crate) fn video_busy(&self, busy: bool) {
        self.session.traffic.video(busy);
    }

    pub(crate) fn stop(self) -> Signaling {
        self.session.signaling
    }

    pub(crate) fn submit(&mut self, sample: Sample) -> Result<(), NetError> {
        if self.session.lost_at.is_some() {
            return Ok(());
        }
        if !self.session.peer.submit(sample) {
            // This is before OnFrame. Connection recovery and native requests
            // still refresh independently through Connection::service.
            self.desktop.not_submitted();
        }
        Ok(())
    }

    pub(crate) fn stats(&self) -> Stats {
        self.session.stats
    }

    pub(crate) async fn failed(&mut self) -> NetError {
        loop {
            match self.session.service().await {
                Err(e) => return e,
                Ok(true) => self.desktop.refresh(),
                Ok(false) => {}
            }
        }
    }
}

pub(crate) async fn start_host(link: &Arc<Link>, opts: &HostOptions) -> Result<Host, NetError> {
    let fps = opts.fps.clamp(1, 60);
    let max_bps = u32::try_from(opts.max_bps)
        .ok()
        .filter(|v| *v > 0 && *v <= i32::MAX as u32)
        .ok_or(NetError::Protocol("媒体码率上限无效"))?;
    let config = Config {
        route: route(link)?,
        fps,
        max_bps,
        start_bps: u32::try_from(opts.start_bps)
            .unwrap_or(max_bps)
            .clamp(1, max_bps),
    };
    let mut policy = opts.policy;
    policy.start_bps = u64::from(config.start_bps);
    let (desktop, encoder) = desktop::Desktop::new(fps, opts.max_bps, policy);
    let (session, _) = timeout(
        Duration::from_secs(15),
        Connection::start(link, config, Codec::Send(Box::new(encoder))),
    )
    .await
    .map_err(|_| NetError::Timeout("WebRTC 被控端建连"))??;
    Ok(Host { desktop, session })
}

pub(crate) struct Viewer {
    session: Connection,
    images: watch::Receiver<Option<Decoded>>,
}

impl Viewer {
    pub(crate) fn stop(self) -> Signaling {
        self.session.signaling
    }

    pub(crate) fn stats(&self) -> Stats {
        self.session.stats
    }

    pub(crate) async fn recv(&mut self) -> Result<Decoded, NetError> {
        loop {
            tokio::select! {
                biased;
                event = self.session.service() => { event?; }
                result = self.images.changed() => {
                    result.map_err(|_| NetError::Closed("媒体接收已停止".into()))?;
                    if let Some(frame) = self.images.borrow_and_update().as_ref() {
                        return Ok(frame.clone());
                    }
                }
            }
        }
    }
}

pub(crate) async fn start_viewer(
    link: &Arc<Link>,
    decoder: Box<dyn VideoDecoder>,
) -> Result<Viewer, NetError> {
    let config = Config {
        route: route(link)?,
        fps: 60,
        max_bps: 30_000_000,
        start_bps: 1_000_000,
    };
    let decoder = Codec::Receive(Box::new(desktop::Decoder::new(decoder)));
    let (session, images) = timeout(
        Duration::from_secs(15),
        Connection::start(link, config, decoder),
    )
    .await
    .map_err(|_| NetError::Timeout("WebRTC 控制端建连"))??;
    Ok(Viewer { session, images })
}

#[cfg(test)]
#[path = "../tests/support/picture.rs"]
mod picture;

#[cfg(test)]
#[path = "../tests/support/view_only.rs"]
mod view_only;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_direct_viewer_with_a_relay_alternative_shortens_startup() {
        let direct = Route::Direct { stun: None };
        let relay = Route::Relay(Relay {
            addr: ([127, 0, 0, 1], 3478).into(),
            session: [1; 16],
            side: 0,
            ticket: [0; peerdesk_core::relay::TICKET_LEN],
        });
        assert!(DirectStartup::for_route(false, true, &direct).is_some());
        assert!(DirectStartup::for_route(true, true, &direct).is_none());
        assert!(DirectStartup::for_route(false, false, &direct).is_none());
        assert!(DirectStartup::for_route(false, true, &relay).is_none());
        assert!(path_failed(&NetError::Timeout(DIRECT_STALLED)));
        assert!(!path_failed(&NetError::Protocol("原生媒体拒绝信令")));
    }

    #[test]
    fn wait_for_both_directions_and_restart_after_late_candidates() {
        let origin = Instant::now();
        let silent = Stats::parse("path=direct tx_bytes=0 rx_bytes=0", Stats::default());
        let stalled = |attempt: &mut DirectStartup, seconds| {
            attempt.stalled(
                origin + Duration::from_secs(seconds),
                Duration::from_millis(105),
                silent,
            )
        };
        for local in [true, false] {
            let mut one_side = DirectStartup::default();
            let mut both = DirectStartup::default();
            both.remote_candidate();
            both.local.store(1, Ordering::Release);
            if local {
                one_side.local.store(1, Ordering::Release);
            } else {
                one_side.remote_candidate();
            }
            for t in 1..=9 {
                if t == 5 {
                    if local {
                        both.local.store(2, Ordering::Release);
                    } else {
                        both.remote_candidate();
                    }
                }
                assert!(!stalled(&mut one_side, t));
                assert_eq!(stalled(&mut both, t), t == 9);
            }
        }
    }

    #[test]
    fn initial_direct_wait_preserves_slow_progress_and_unknown_transport() {
        let origin = Instant::now();
        let silent = Stats::parse("path=direct tx_bytes=0 rx_bytes=0", Stats::default());
        for sample in [
            "path=direct",
            "tx_bytes=0",
            "rx_bytes=0",
            "tx_bytes=1 rx_bytes=0",
            "tx_bytes=0 rx_bytes=1",
            "tx_bytes=0 rx_bytes=0 rtt_ms=0",
            "tx_bytes=0 rx_bytes=0 available_bps=300000",
        ] {
            let mut attempt = DirectStartup::default();
            attempt.remote_candidate();
            attempt.local.store(1, Ordering::Release);
            let observation = Stats::parse(sample, Stats::default());
            for second in 1..=9 {
                let now = origin + Duration::from_secs(second);
                let report = if second == 5 { observation } else { silent };
                assert!(
                    !attempt.stalled(now, Duration::from_millis(89), report),
                    "{sample}"
                );
            }
        }
        let mut attempt = DirectStartup::default();
        attempt.remote_candidate();
        attempt.local.store(1, Ordering::Release);
        for second in 1..=7 {
            let now = origin + Duration::from_secs(second);
            let rtt = Duration::from_millis(if second == 2 { 750 } else { 50 });
            assert_eq!(attempt.stalled(now, rtt, silent), second == 7);
        }
        // Two snapshots separated by a blocked stats callback are insufficient.
        let mut gap = DirectStartup::default();
        gap.remote_candidate();
        gap.local.store(1, Ordering::Release);
        assert!(!gap.stalled(origin, Duration::ZERO, silent));
        assert!(!gap.stalled(origin + Duration::from_secs(5), Duration::ZERO, silent));
    }

    #[test]
    fn loss_is_measured_in_rtp_intervals() {
        let sample = |previous, received: u32, lost: i32| {
            Stats::parse(&format!("tx_bytes=10 rx_bytes=20 packets_received={received} packets_lost={lost} frames_sent=32"), previous).unwrap()
        };
        let first = sample(Stats::default(), 400, -2);
        assert_eq!(first.loss_permille, None);
        assert_eq!(first.frames_sent, Some(32));
        assert_eq!(sample(first, 498, 0).loss_permille, Some(20));
        assert_eq!(sample(first, 400, -2).loss_permille, None);
        assert_eq!(sample(first, 402, -3).loss_permille, Some(0));
        assert_eq!(sample(first, 0, 0).loss_permille, None);
        assert_eq!(sample(first, 400, 3).loss_permille, Some(1000));
    }
}

#[cfg(test)]
#[path = "../tests/misbehave/established.rs"]
mod misbehave_rtc;
