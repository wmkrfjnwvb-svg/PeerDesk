//! One authenticated bidirectional QUIC stream per screen authorization.
//! A cancelled I/O task discards the entire stream, never a prefix of a message.
use super::{Notice, Signal};
use crate::{Link, NetError};
use peerdesk_rtc::Route;
use quinn::{
    ApplicationClose, ConnectionError, ReadError, ReadExactError, RecvStream, SendStream,
    WriteError,
};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;

pub(super) struct Message(pub Signal, pub Vec<u8>);

fn closed(e: impl std::fmt::Display) -> NetError {
    NetError::Closed(e.to_string())
}

// Quinn formats both stream errors as "connection lost" even when the peer
// explicitly closed the connection. Signaling can win the race with Control.
fn application_closed(close: ApplicationClose) -> NetError {
    let reason = close.reason.as_ref();
    if reason == super::MEDIA_LOST.as_bytes() {
        return closed(super::MEDIA_LOST);
    }
    if reason == crate::node::QUIT_REASON.as_bytes() {
        return closed(crate::node::END_PEER_QUIT);
    }
    let ended = crate::reason::PEER_ENDED;
    if reason.is_empty() || reason == b"bye" {
        return closed(ended);
    }
    // Keep the peer's detail without treating arbitrary text as a retry signal.
    NetError::Closed(format!("{ended}：{}", String::from_utf8_lossy(reason)))
}

fn read_closed(e: ReadExactError) -> NetError {
    if let ReadExactError::ReadError(ReadError::ConnectionLost(
        ConnectionError::ApplicationClosed(close),
    )) = e
    {
        application_closed(close)
    } else {
        closed(e)
    }
}

fn write_closed(e: WriteError) -> NetError {
    if let WriteError::ConnectionLost(ConnectionError::ApplicationClosed(close)) = e {
        application_closed(close)
    } else {
        closed(e)
    }
}

pub(super) async fn bind(
    link: &Link,
    host: bool,
    route: &Route,
) -> Result<(SendStream, RecvStream), NetError> {
    let (mut tx, mut rx) = if host {
        link.open_stream().await?
    } else {
        link.accept_stream().await?
    };
    tx.set_priority(10).map_err(closed)?;
    let mut header = Vec::with_capacity(40);
    header.extend_from_slice(b"PDRTC01");
    header.extend_from_slice(&link.session_id()?);
    match route {
        Route::Direct { .. } => header.push(0),
        Route::Relay(grant) => {
            header.push(1);
            header.extend_from_slice(&grant.session);
        }
    }
    tx.write_all(&header).await.map_err(write_closed)?;
    let mut base = [0u8; 24];
    rx.read_exact(&mut base).await.map_err(read_closed)?;
    if header.get(..base.len()) != Some(base.as_slice()) {
        return Err(NetError::Protocol("媒体连接版本、会话或路由不匹配"));
    }
    if let Route::Relay(grant) = route {
        let mut id = [0u8; 16];
        rx.read_exact(&mut id).await.map_err(read_closed)?;
        if id != grant.session {
            return Err(NetError::Protocol("媒体中继会话不匹配"));
        }
    }
    Ok((tx, rx))
}

struct Sequence {
    first: Option<Signal>,
    candidates: u16,
}

impl Sequence {
    fn new(from_host: bool) -> Self {
        Self {
            first: Some(if from_host {
                Signal::Offer
            } else {
                Signal::Answer
            }),
            candidates: 0,
        }
    }

    fn accept(&mut self, kind: Signal, size: usize) -> Result<(), NetError> {
        if size != 0 {
            match self.first {
                Some(expected) if kind == expected && size <= 65_536 => {
                    self.first = None;
                    return Ok(());
                }
                None if kind == Signal::Candidate && size <= 2048 && self.candidates < 128 => {
                    self.candidates += 1;
                    return Ok(());
                }
                _ => {}
            }
        }
        Err(NetError::Protocol("媒体信令方向、数量、顺序或长度无效"))
    }
}

pub(super) async fn read_loop(
    mut rx: RecvStream,
    host: bool,
    tx: mpsc::Sender<Notice>,
) -> Result<(), NetError> {
    let mut sequence = Sequence::new(!host);
    loop {
        let mut header = [0u8; 5];
        rx.read_exact(&mut header).await.map_err(read_closed)?;
        let [ty, a, b, c, d] = header;
        let kind = match ty {
            1 => Signal::Offer,
            2 => Signal::Answer,
            3 => Signal::Candidate,
            _ => return Err(NetError::Protocol("未知媒体信令")),
        };
        let length = usize::try_from(u32::from_be_bytes([a, b, c, d]))
            .map_err(|_| NetError::Protocol("媒体信令过长"))?;
        sequence.accept(kind, length)?;
        let mut payload = vec![0; length];
        rx.read_exact(&mut payload).await.map_err(read_closed)?;
        if payload.contains(&0) || std::str::from_utf8(&payload).is_err() {
            return Err(NetError::Protocol("媒体信令编码无效"));
        }
        if tx.send(Notice::Remote(kind, payload)).await.is_err() {
            return Ok(());
        }
    }
}

pub(super) async fn write_loop(
    mut tx: SendStream,
    host: bool,
    mut rx: mpsc::Receiver<Message>,
    local_candidates: Option<Arc<AtomicU32>>,
) -> Result<(), NetError> {
    let mut sequence = Sequence::new(host);
    while let Some(Message(kind, payload)) = rx.recv().await {
        sequence.accept(kind, payload.len())?;
        let ty = match kind {
            Signal::Offer => 1,
            Signal::Answer => 2,
            Signal::Candidate => 3,
        };
        let length =
            u32::try_from(payload.len()).map_err(|_| NetError::Protocol("媒体信令过长"))?;
        let [a, b, c, d] = length.to_be_bytes();
        tx.write_all(&[ty, a, b, c, d])
            .await
            .map_err(write_closed)?;
        tx.write_all(&payload).await.map_err(write_closed)?;
        // A queued candidate can still be blocked on QUIC flow control.
        // Count it only once the entire message has entered the stream.
        if let (Signal::Candidate, Some(count)) = (kind, &local_candidates) {
            count.fetch_add(1, Ordering::Release);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signaling_errors(error: ConnectionError) -> [NetError; 2] {
        [
            read_closed(ReadExactError::ReadError(ReadError::ConnectionLost(
                error.clone(),
            ))),
            write_closed(WriteError::ConnectionLost(error)),
        ]
    }

    #[test]
    fn application_close_retains_the_reason_on_both_signaling_halves() {
        use crate::reason::{network_lost, PEER_ENDED};
        use crate::rtc::{path_failed, MEDIA_LOST};

        for (reason, expected) in [
            ("gone", "对端结束会话：gone"),
            ("timed out", "对端结束会话：timed out"),
            ("", PEER_ENDED),
            ("bye", PEER_ENDED),
            (crate::node::QUIT_REASON, crate::node::END_PEER_QUIT),
            (MEDIA_LOST, MEDIA_LOST),
        ] {
            let close = ApplicationClose {
                error_code: quinn::VarInt::from_u32(0),
                reason: reason.into(),
            };
            let cause = ConnectionError::ApplicationClosed(close);
            for error in signaling_errors(cause.clone()) {
                assert_eq!(
                    crate::rtc::local_failure(&error, Some(&cause)),
                    reason == MEDIA_LOST
                );
                assert!(crate::rtc::local_failure(&error, None));
                assert!(crate::rtc::local_failure(
                    &NetError::Protocol("invalid signal"),
                    Some(&cause)
                ));
                assert_eq!(error, NetError::Closed(expected.into()));
                assert_eq!(path_failed(&error), reason == MEDIA_LOST);
                assert_eq!(network_lost(&error.to_string()), reason == MEDIA_LOST);
            }
        }
    }

    #[test]
    fn transport_loss_still_reconnects_without_requesting_media_fallback() {
        for cause in [ConnectionError::TimedOut, ConnectionError::Reset] {
            for error in signaling_errors(cause.clone()) {
                assert!(!crate::rtc::local_failure(&error, Some(&cause)));
                assert!(crate::reason::network_lost(&error.to_string()));
                assert!(!crate::rtc::path_failed(&error));
            }
        }
    }

    #[tokio::test]
    #[allow(clippy::unwrap_used)]
    async fn signaling_fin_without_control_bye_is_an_error_on_a_live_link() {
        use crate::stream::{read_control, write_control};
        use crate::{Identity, Node};
        use peerdesk_core::crypto::Policy;
        use peerdesk_core::proto::Control;
        use std::time::Duration;

        tokio::time::timeout(Duration::from_secs(5), async {
            let policy = Policy::recommended();
            let addr = ([127, 0, 0, 1], 0).into();
            let id = Identity::generate().unwrap();
            let host = Node::bind(addr, &id, &policy).unwrap();
            let viewer = Node::bind(addr, &Identity::generate().unwrap(), &policy).unwrap();
            let pin = id.fingerprint();
            let (client, server) = tokio::join!(
                viewer.connect(host.local_addr().unwrap(), Some(&pin)),
                host.accept()
            );
            let (host, viewer) = (server.unwrap().unwrap(), client.unwrap());
            let (mut request, mut response) = viewer.open_stream().await.unwrap();
            let ping = Control::Ping { nonce: 7 };
            write_control(&mut request, &ping).await.unwrap();
            let (mut reply, mut incoming) = host.accept_stream().await.unwrap();
            assert_eq!(read_control(&mut incoming).await.unwrap(), ping);

            let route = Route::Direct { stun: None };
            let (h, v) = tokio::join!(bind(&host, true, &route), bind(&viewer, false, &route));
            let (_h_tx, h_rx) = h.unwrap();
            let (mut v_tx, _v_rx) = v.unwrap();
            // A complete Answer followed by FIN at a message boundary is still
            // unexpected during a live session. Control remains usable.
            v_tx.write_all(&[2, 0, 0, 0, 1, b'a']).await.unwrap();
            v_tx.finish().unwrap();
            let (tx, mut rx) = mpsc::channel(1);
            assert!(matches!(
                read_loop(h_rx, true, tx).await,
                Err(NetError::Closed(_))
            ));
            assert!(matches!(
                rx.try_recv(),
                Ok(Notice::Remote(Signal::Answer, _))
            ));
            let pong = Control::Pong { nonce: 7 };
            write_control(&mut reply, &pong).await.unwrap();
            assert_eq!(read_control(&mut response).await.unwrap(), pong);
        })
        .await
        .unwrap();
    }

    #[test]
    fn one_description_then_bounded_trickle_per_generation() {
        for host in [false, true] {
            let mut seq = Sequence::new(host);
            let (expected, wrong) = if host {
                (Signal::Offer, Signal::Answer)
            } else {
                (Signal::Answer, Signal::Offer)
            };
            assert!(seq.accept(Signal::Candidate, 10).is_err());
            assert!(seq.accept(expected, 0).is_err());
            assert!(seq.accept(wrong, 12).is_err());
            assert!(seq.accept(expected, 65_537).is_err());
            assert!(seq.accept(expected, 65_536).is_ok());
            assert!(seq.accept(expected, 1).is_err());
            assert!(seq.accept(Signal::Candidate, 2049).is_err());
            for _ in 0..128 {
                assert!(seq.accept(Signal::Candidate, 2048).is_ok());
            }
            assert!(seq.accept(Signal::Candidate, 1).is_err());
        }
    }
}
