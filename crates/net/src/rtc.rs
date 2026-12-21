//! 已授权的 QUIC 连接上只有被控端能开这条信令流。媒体不再经过 QUIC。
//! 同步帧回调不等待 UI。流读写归独立任务所有，外层 select 取消不会截断信令。
pub(crate) mod bulk;
pub mod desktop;
mod signaling;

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

pub(crate) fn path_failed(error: &NetError) -> bool {
    matches!(error, NetError::Closed(reason) if reason == MEDIA_LOST)
        || matches!(
            error,
            NetError::Timeout("媒体路径失联" | "WebRTC 控制端建连" | "WebRTC 被控端建连")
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
            Event::State("disconnected") => Notice::Connected(false),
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
        io.spawn(async move {
            if let Err(e) = signaling::write_loop(send, sender, rx).await {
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
        let mut timer = tokio::time::interval(Duration::from_secs(1));
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut driver = Self {
            signaling,
            peer,
            errors,
            next_stats: timer,
            stats: Stats::default(),
            link: Arc::clone(link),
            traffic: bulk::Active::register(*link.peer_fingerprint(), sender),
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
                        Ok(false)
                    } else {
                        Err(NetError::Protocol("原生媒体拒绝信令"))
                    }
                }
                Some(Notice::Connected(true)) => Ok(self.lost_at.take().is_some()),
                Some(Notice::Connected(false)) => {
                    self.lost_at.get_or_insert_with(Instant::now);
                    Ok(false)
                }
                Some(Notice::Stats(summary)) => {
                    if let Some(s) = Stats::parse(&summary, self.stats) {
                        self.stats = s;
                        self.link.record_rtc_bytes(s.tx_bytes, s.rx_bytes);
                        self.traffic.update(s.available_bps);
                    }
                    crate::note!(info, target: "peerdesk::stats", "rtc {summary}");
                    Ok(false)
                }
                Some(Notice::Refresh) => Ok(true),
                None => Err(NetError::Closed("媒体线程已结束".into())),
            },
            _ = self.next_stats.tick() => {
                if self.lost_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(10)) {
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
            // The native connection can disconnect between notification and submission.
            // Never keep an unpublished final state marked as delivered.
            self.desktop.refresh();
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
    let (desktop, encoder) = desktop::Desktop::new(fps, opts.max_bps, opts.policy);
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
