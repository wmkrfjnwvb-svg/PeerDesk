//! Synthetic symmetric link, local UDP sockets only. The queue serializes packets
//! per direction without holding up reads or adding one sleep per packet.
use super::*;
use bytes::Bytes;
use quinn::Endpoint;
use std::{collections::VecDeque, net::SocketAddr};
use tokio::{
    net::UdpSocket,
    time::{sleep_until, Instant},
};

async fn forward(sock: UdpSocket, client: SocketAddr, server: SocketAddr) {
    let mut next = [Instant::now(); 2];
    let mut queue = VecDeque::<(Instant, SocketAddr, Vec<u8>)>::new();
    let mut buf = [0; 2048];
    loop {
        let deadline = queue.front().map(|packet| packet.0);
        tokio::select! {
            biased;
            _ = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                let (_, dst, bytes) = queue.pop_front().unwrap();
                sock.send_to(&bytes, dst).await.unwrap();
            }
            msg = sock.recv_from(&mut buf) => {
                let (n, src) = msg.unwrap();
                let (dst, busy) = if src == client {
                    (server, &mut next[0])
                } else {
                    assert_eq!(src, server);
                    (client, &mut next[1])
                };
                // 5,000,000 bits/s = 1,600 ns per byte. 20 ms of propagation each way.
                *busy = Instant::now().max(*busy) + Duration::from_nanos(u64::try_from(n).unwrap() * 1600);
                let arrival = *busy + Duration::from_millis(20);
                let at = queue.partition_point(|packet| packet.0 <= arrival);
                queue.insert(at, (arrival, dst, buf[..n].to_vec()));
            }
        }
    }
}

async fn sample(identity: &Identity, hybrid: bool) -> (u128, u128) {
    let (sc, cc) = measure::benchmark_pair(identity, hybrid);
    let bind = "127.0.0.1:0".parse().unwrap();
    let server = Endpoint::server(sc, bind).unwrap();
    let mut client = Endpoint::client(bind).unwrap();
    client.set_default_client_config(cc);
    let socket = UdpSocket::bind(bind).await.unwrap();
    let proxy = socket.local_addr().unwrap();
    let task = tokio::spawn(forward(
        socket,
        client.local_addr().unwrap(),
        server.local_addr().unwrap(),
    ));
    let start = Instant::now();
    let (c, s) = tokio::join!(client.connect(proxy, "peerdesk").unwrap(), async {
        server.accept().await.unwrap().await
    });
    let (c, s) = (c.unwrap(), s.unwrap());
    let handshake = start.elapsed().as_micros();
    // Let the handshake ACKs drain before measuring interactive traffic.
    tokio::time::sleep(Duration::from_millis(90)).await;
    let msg = Bytes::from_static(&[0x55; 128]);
    let start = Instant::now();
    c.send_datagram(msg.clone()).unwrap();
    s.send_datagram(s.read_datagram().await.unwrap()).unwrap();
    assert_eq!(c.read_datagram().await.unwrap(), msg);
    let echo = start.elapsed().as_micros();
    task.abort();
    (handshake, echo)
}

#[tokio::test]
#[ignore = "manual release benchmark with artificial link delay and bandwidth"]
async fn office_hybrid_ab() {
    let identity = Identity::generate().unwrap();
    let mut results = [(Vec::new(), Vec::new()), (Vec::new(), Vec::new())];
    for round in 0..55 {
        for hybrid in [round % 2 == 0, round % 2 != 0] {
            let (h, e) = tokio::time::timeout(Duration::from_secs(4), sample(&identity, hybrid))
                .await
                .unwrap();
            if round >= 5 {
                let pair = &mut results[usize::from(hybrid)];
                pair.0.push(h);
                pair.1.push(e);
            }
        }
    }
    for (name, (mut h, mut e)) in ["X25519", "X25519MLKEM768"].into_iter().zip(results) {
        h.sort_unstable();
        e.sort_unstable();
        eprintln!(
            "{name} n=50 handshake_us p50={} p95={} echo_us p50={} p95={}",
            h[25], h[47], e[25], e[47]
        );
    }
}
