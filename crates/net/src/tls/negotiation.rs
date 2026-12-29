use super::*;
use rustls::{ClientConnection, NamedGroup, ProtocolVersion, ServerConnection};

fn negotiate(server: CryptoProvider, client: CryptoProvider) -> Result<NamedGroup, rustls::Error> {
    let (sc, _) = tls_pair(&Identity::generate().unwrap(), Arc::new(server)).unwrap();
    let (_, cc) = tls_pair(&Identity::generate().unwrap(), Arc::new(client)).unwrap();
    let mut c = ClientConnection::new(Arc::new(cc), "peerdesk".try_into().unwrap())?;
    let mut s = ServerConnection::new(Arc::new(sc))?;
    for _ in 0..6 {
        let mut buf = Vec::new();
        c.write_tls(&mut buf).unwrap();
        s.read_tls(&mut &buf[..]).unwrap();
        s.process_new_packets()?;
        buf.clear();
        s.write_tls(&mut buf).unwrap();
        c.read_tls(&mut &buf[..]).unwrap();
        c.process_new_packets()?;
        if !c.is_handshaking() && !s.is_handshaking() {
            assert_eq!(c.protocol_version(), Some(ProtocolVersion::TLSv1_3));
            assert_eq!(c.alpn_protocol(), Some(ALPN));
            let group = c.negotiated_key_exchange_group().unwrap().name();
            assert_eq!(group, s.negotiated_key_exchange_group().unwrap().name());
            return Ok(group);
        }
    }
    panic!("TLS handshake stalled");
}

#[test]
fn mutual_tls_requires_hybrid_in_both_directions() {
    let old = rustls::crypto::ring::default_provider;
    assert_eq!(
        negotiate(hybrid_provider(), hybrid_provider()).unwrap(),
        NamedGroup::X25519MLKEM768
    );
    assert!(negotiate(old(), hybrid_provider()).is_err());
    assert!(negotiate(hybrid_provider(), old()).is_err());
}

#[test]
fn external_vendor_policy_is_separate() {
    assert_eq!(
        negotiate(hybrid_provider(), third_party_provider()).unwrap(),
        NamedGroup::X25519MLKEM768
    );
    assert_eq!(
        negotiate(
            rustls::crypto::ring::default_provider(),
            third_party_provider()
        )
        .unwrap(),
        NamedGroup::X25519
    );
}

#[tokio::test]
async fn quic_rejects_a_legacy_peer_before_application_data() {
    for legacy_server in [false, true] {
        let pair = |legacy| {
            let provider = if legacy {
                rustls::crypto::ring::default_provider()
            } else {
                hybrid_provider()
            };
            quic_pair(&Identity::generate().unwrap(), Arc::new(provider)).unwrap()
        };
        let (sc, _) = pair(legacy_server);
        let (_, cc) = pair(!legacy_server);
        let bind = "127.0.0.1:0".parse().unwrap();
        let server = quinn::Endpoint::server(sc, bind).unwrap();
        let mut client = quinn::Endpoint::client(bind).unwrap();
        client.set_default_client_config(cc);
        let (c, s) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                client
                    .connect(server.local_addr().unwrap(), "peerdesk")
                    .unwrap(),
                async { server.accept().await.unwrap().await }
            )
        })
        .await
        .unwrap();
        for err in [c.unwrap_err(), s.unwrap_err()] {
            assert!(handshake_error(err).to_string().contains("X25519MLKEM768"));
        }
    }
    assert!(matches!(
        handshake_error(quinn::ConnectionError::Reset),
        NetError::Connect(_)
    ));
}
