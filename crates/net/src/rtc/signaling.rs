//! One authenticated bidirectional QUIC stream per screen authorization.
//! A cancelled I/O task discards the entire stream, never a prefix of a message.
use super::{Notice, Signal};
use crate::{Link, NetError};
use peerdesk_rtc::Route;
use quinn::{RecvStream, SendStream};
use tokio::sync::mpsc;

pub(super) struct Message(pub Signal, pub Vec<u8>);

fn closed(e: impl std::fmt::Display) -> NetError {
    NetError::Closed(e.to_string())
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
    tx.write_all(&header).await.map_err(closed)?;
    let mut base = [0u8; 24];
    rx.read_exact(&mut base).await.map_err(closed)?;
    if header.get(..base.len()) != Some(base.as_slice()) {
        return Err(NetError::Protocol("媒体连接版本、会话或路由不匹配"));
    }
    if let Route::Relay(grant) = route {
        let mut id = [0u8; 16];
        rx.read_exact(&mut id).await.map_err(closed)?;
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
        rx.read_exact(&mut header).await.map_err(closed)?;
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
        rx.read_exact(&mut payload).await.map_err(closed)?;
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
        tx.write_all(&[ty, a, b, c, d]).await.map_err(closed)?;
        tx.write_all(&payload).await.map_err(closed)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
