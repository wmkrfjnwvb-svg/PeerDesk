//! 本机 QUIC 大帧基准。用两个回环端点和固定速率的双向延迟队列，分开观察
//! QUIC 待组包空间、转发器实际排队和后继首片延后。没有编码、解码、纠错或真实公网。
//! 只输出测量值，不对机器调度抖动设 CI 时限。

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::Duration;

use peerdesk_core::{crypto::Policy, proto::Channel};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::time::{sleep, sleep_until, timeout, Instant};

use crate::{Identity, Node};

const ONE_WAY: Duration = Duration::from_millis(20);
const BODY: usize = 1100;
const FOLLOW: usize = 750;

/// 只允许本测试创建的两个回环地址互通。各方向独立串行化，服务时间按 UDP 载荷计。
async fn relay(
    socket: UdpSocket,
    ends: [SocketAddr; 2],
    mbps: u64,
    markers: mpsc::UnboundedSender<(Instant, u128)>,
) {
    let mut free = [Instant::now(); 2];
    let mut pending: [VecDeque<(Instant, Vec<u8>)>; 2] = Default::default();
    let mut buf = [0; 2048];
    loop {
        let next = pending.iter().filter_map(|q| q.front().map(|v| v.0)).min();
        tokio::select! {
            recv = socket.recv_from(&mut buf) => {
                let (n, addr) = recv.unwrap();
                let Some(i) = ends.iter().position(|a| *a==addr) else { continue };
                let now = Instant::now();
                let wait = free[i].saturating_duration_since(now);
                // 后继载荷尺寸与大帧各片不同。后续以接收端内容和唯一性校验，歧义留空。
                if i==0 && (FOLLOW..FOLLOW + 140).contains(&n) {
                    let _ = markers.send((now,wait.as_micros()));
                }
                let service = Duration::from_micros((n as u64*8).div_ceil(mbps));
                free[i] = now.max(free[i]) + service;
                pending[i].push_back((free[i]+ONE_WAY,buf[..n].to_vec()));
            }
            _ = sleep_until(next.unwrap_or_else(Instant::now)), if next.is_some() => {
                for (i,q) in pending.iter_mut().enumerate() {
                    while q.front().is_some_and(|v| v.0<=Instant::now()) {
                        let (_,bytes)=q.pop_front().unwrap();
                        socket.send_to(&bytes,ends[1-i]).await.unwrap();
                    }
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "本机测量，运行 cargo test --release -p peerdesk-net --lib large_frame_loopback -- --ignored --nocapture"]
async fn large_frame_loopback() {
    let any = SocketAddr::from(([127, 0, 0, 1], 0));
    let policy = Policy::recommended();
    for mbps in [1000, 21, 10] {
        let a = Node::bind(any, &Identity::generate().unwrap(), &policy).unwrap();
        let b = Node::bind(any, &Identity::generate().unwrap(), &policy).unwrap();
        let socket = UdpSocket::bind(any).await.unwrap();
        let addr = socket.local_addr().unwrap();
        let (markers, mut observed) = mpsc::unbounded_channel();
        let forwarding = tokio::spawn(relay(
            socket,
            [a.local_addr().unwrap(), b.local_addr().unwrap()],
            mbps,
            markers,
        ));
        let (tx, rx) = timeout(Duration::from_secs(5), async {
            tokio::join!(a.connect(addr, Some(b.fingerprint())), b.accept())
        })
        .await
        .unwrap();
        let tx = tx.unwrap();
        let rx = rx.unwrap().unwrap();
        let (events, mut arrival) = mpsc::unbounded_channel();
        let receiver = tokio::spawn(async move {
            while let Ok((_, p)) = rx.recv().await {
                if events.send((Instant::now(), p.len(), p[0])).is_err() {
                    break;
                }
            }
        });
        sleep(Duration::from_millis(150)).await;
        // 约 161 kB / 293 kB，加上小帧对照。同一速率的各轮复用连接。
        for trial in 0u8..15 {
            let (count, span_us, head_gap_us) = [
                (3usize, 0u64, 25_099u64),
                (147, 25_097, 25_099),
                (266, 44_625, 45_972),
            ][usize::from(trial) % 3];
            let mut marker_times = Vec::new();
            while observed.try_recv().is_ok() {}
            let before = tx.datagram_queue_bytes();
            let start = Instant::now();
            let mut target = 0;
            for j in 0..count {
                let t = span_us * j as u64 / (count - 1) as u64;
                if t >= target + 2_000 || j + 1 == count && t > 0 {
                    target = t;
                    sleep_until(start + Duration::from_micros(t)).await;
                }
                tx.send(Channel::Video, &[trial; BODY]).unwrap();
            }
            let submitted = start.elapsed().as_micros();
            let tail = tx.datagram_queue_bytes();
            let deadline = start + Duration::from_micros(head_gap_us);
            if deadline > Instant::now() {
                sleep_until(deadline).await;
            }
            let next = tx.datagram_queue_bytes();
            let sent = Instant::now();
            tx.send(Channel::Video, &[trial; FOLLOW]).unwrap();
            let mut first = None;
            let mut seen = 0;
            let end = timeout(Duration::from_secs(3), async {
                loop {
                    let (t, size, id) = arrival.recv().await.unwrap();
                    if id != trial {
                        continue;
                    }
                    if size == FOLLOW {
                        break t;
                    }
                    assert_eq!(size, BODY);
                    seen += 1;
                    first.get_or_insert(t);
                }
            })
            .await
            .unwrap();
            while let Ok((time, wait)) = observed.try_recv() {
                if time >= sent && time <= end {
                    marker_times.push((time, wait))
                }
            }
            let (relay_start, queued) = if let [(t, delay)] = marker_times.as_slice() {
                (
                    t.duration_since(sent).as_micros().to_string(),
                    delay.to_string(),
                )
            } else {
                ("NA".to_owned(), "NA".to_owned())
            };
            let tx_gap = sent.duration_since(start).as_micros();
            let rx_gap = end.duration_since(first.unwrap()).as_micros();
            println!("LOOP,{mbps},{trial},{count},{seen},{before},{submitted},{tail},{tx_gap},{next},{relay_start},{queued},{rx_gap}");
            sleep(Duration::from_millis(100)).await;
        }
        tx.close("done");
        forwarding.abort();
        receiver.abort();
        a.close();
        b.close();
    }
}
