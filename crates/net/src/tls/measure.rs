//! Optional local measurement. No timing assertions on shared CI runners.
use super::*;
use bytes::Bytes;
use quinn::Endpoint;
use std::time::Instant;

#[derive(Default)]
struct Samples {
    handshake: Vec<u128>,
    bytes: Vec<u128>,
    echo: Vec<u128>,
    stream: Vec<u128>,
}

pub(super) fn benchmark_pair(
    identity: &Identity,
    hybrid: bool,
) -> (quinn::ServerConfig, quinn::ClientConfig) {
    let mut provider = provider_for(&Policy::recommended()).unwrap();
    if !hybrid {
        Arc::make_mut(&mut provider).kx_groups = rustls::crypto::ring::default_provider().kx_groups;
    }
    // Fresh configs and endpoints mean no session tickets or connection reuse.
    quic_pair(identity, provider).unwrap()
}

async fn run(identity: &Identity, hybrid: bool, samples: &mut Samples) {
    let (sc, cc) = benchmark_pair(identity, hybrid);
    let bind = "127.0.0.1:0".parse().unwrap();
    let server = Endpoint::server(sc, bind).unwrap();
    let mut client = Endpoint::client(bind).unwrap();
    client.set_default_client_config(cc);
    let addr = server.local_addr().unwrap();
    let start = Instant::now();
    let (c, s) = tokio::join!(client.connect(addr, "peerdesk").unwrap(), async {
        server.accept().await.unwrap().await
    });
    let (c, s) = (c.unwrap(), s.unwrap());
    samples.handshake.push(start.elapsed().as_nanos());
    samples
        .bytes
        .push((c.stats().udp_tx.bytes + s.stats().udp_tx.bytes).into());
    let msg = Bytes::from_static(&[0x55; 128]);
    for _ in 0..32 {
        let start = Instant::now();
        c.send_datagram(msg.clone()).unwrap();
        s.send_datagram(s.read_datagram().await.unwrap()).unwrap();
        assert_eq!(c.read_datagram().await.unwrap(), msg);
        samples.echo.push(start.elapsed().as_nanos());
    }
    let payload = vec![42; 1024 * 1024];
    let start = Instant::now();
    let (_, received) = tokio::join!(
        async {
            let mut send = c.open_uni().await.unwrap();
            send.write_all(&payload).await.unwrap();
            send.finish().unwrap();
        },
        async {
            s.accept_uni()
                .await
                .unwrap()
                .read_to_end(payload.len())
                .await
                .unwrap()
        }
    );
    samples.stream.push(start.elapsed().as_nanos());
    assert_eq!(received, payload);
    c.close(0u32.into(), b"");
    s.close(0u32.into(), b"");
}

#[tokio::test]
#[ignore = "manual release benchmark on loopback"]
async fn quic_hybrid_ab() {
    let identity = Identity::generate().unwrap();
    let mut results = [Samples::default(), Samples::default()];
    for round in 0..210 {
        for hybrid in [round % 2 == 0, round % 2 != 0] {
            let mut warmup = Samples::default();
            let samples = if round < 10 {
                &mut warmup
            } else {
                &mut results[usize::from(hybrid)]
            };
            tokio::time::timeout(Duration::from_secs(5), run(&identity, hybrid, samples))
                .await
                .unwrap();
        }
    }
    for (label, mut r) in ["X25519", "X25519MLKEM768"].into_iter().zip(results) {
        for (metric, data) in [
            ("handshake_ns", &mut r.handshake),
            ("udp_bytes", &mut r.bytes),
            ("echo_ns", &mut r.echo),
            ("stream_1mib_ns", &mut r.stream),
        ] {
            data.sort_unstable();
            let n = data.len();
            eprintln!(
                "{label} {metric} n={n} p50={} p95={}",
                data[n / 2],
                data[n * 95 / 100]
            );
        }
    }
}
