//! QUIC 的安全网窗口在真实连接上：中间放一个限速、加延迟的转发，量一幅大画面会不会被自己的窗口挡住，
//! 和发得比链路快很多时还拦不拦得住。
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use peerdesk_core::crypto::Policy;
use peerdesk_core::proto::Channel;
use peerdesk_net::{Identity, Link, Node};
use tokio::net::UdpSocket;
use tokio::time::{sleep, sleep_until, timeout, Instant};

/// 单向延迟：往返 40 毫秒，和实机的中继差不多。
const ONE_WAY: Duration = Duration::from_millis(20);
const PART: usize = 1_100;

/// 转发：去被控端对面的方向限速 `bps`，不丢包；回来只加延迟。返回控制端要连的地址和瓶颈里最长排过多久（微秒）。
async fn path(host: SocketAddr, bps: u64) -> (SocketAddr, Arc<AtomicU64>) {
    let any: SocketAddr = ([127, 0, 0, 1], 0).into();
    let front = Arc::new(UdpSocket::bind(any).await.unwrap());
    let back = Arc::new(UdpSocket::bind(any).await.unwrap());
    let addr = front.local_addr().unwrap();
    let longest = Arc::new(AtomicU64::new(0));
    let (found, mut ctrl) = tokio::sync::watch::channel(None);
    tokio::spawn({
        let (front, back) = (front.clone(), back.clone());
        async move {
            let mut buf = vec![0; 65_536];
            while let Ok((n, from)) = front.recv_from(&mut buf).await {
                found.send_replace(Some(from));
                let (back, data) = (back.clone(), buf.get(..n).unwrap().to_vec());
                tokio::spawn(async move {
                    sleep(ONE_WAY).await;
                    let _ = back.send_to(&data, host).await;
                });
            }
        }
    });
    let (queue, mut out) = tokio::sync::mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
    tokio::spawn({
        let longest = longest.clone();
        async move {
            let mut buf = vec![0; 65_536];
            let mut free = Instant::now();
            while let Ok(n) = back.recv(&mut buf).await {
                let now = Instant::now();
                free = free.max(now) + Duration::from_micros(n as u64 * 8_000_000 / bps);
                let waited = u64::try_from((free - now).as_micros()).unwrap();
                longest.fetch_max(waited, Ordering::Relaxed);
                let _ = queue.send((free + ONE_WAY, buf.get(..n).unwrap().to_vec()));
            }
        }
    });
    tokio::spawn(async move {
        while let Some((at, data)) = out.recv().await {
            sleep_until(at).await;
            let to = *ctrl.wait_for(Option::is_some).await.unwrap();
            let _ = front.send_to(&data, to.unwrap()).await;
        }
    });
    (addr, longest)
}

async fn links(bps: u64) -> (Link, Link, Arc<AtomicU64>, [Node; 2]) {
    let policy = Policy::recommended();
    let (host_id, ctrl_id) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let any = ([127, 0, 0, 1], 0).into();
    let host_node = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl_node = Node::bind(any, &ctrl_id, &policy).unwrap();
    let (addr, longest) = path(host_node.local_addr().unwrap(), bps).await;
    let pin = host_id.fingerprint();
    let (ctrl, host) = tokio::join!(ctrl_node.connect(addr, Some(&pin)), host_node.accept());
    (
        host.unwrap().unwrap(),
        ctrl.unwrap(),
        longest,
        [host_node, ctrl_node],
    )
}

/// 按 `bps` 的节奏发 `parts` 片。
async fn paced(link: &Link, parts: usize, bps: u64) {
    let start = Instant::now();
    for i in 0..parts {
        sleep_until(start + Duration::from_micros((i * PART) as u64 * 8_000_000 / bps)).await;
        link.send(Channel::Video, &[1; PART]).unwrap();
    }
}

/// 打字时每秒只有几十 KB，链路其实宽得多。这段时间量到的送达速率不是链路的速率，
/// 不能拿它收窗口：不然换窗口的那一幅大画面会被自己的窗口挡住。
#[tokio::test(flavor = "multi_thread")]
async fn a_large_picture_after_typing_is_not_held_back() {
    let (host, ctrl, _, _nodes) = links(30_000_000).await;
    let reader = tokio::spawn(async move {
        let mut got = 0;
        while let Ok(Ok((_, body))) = timeout(Duration::from_secs(3), ctrl.recv()).await {
            if body.len() == PART {
                got += 1;
            }
            if got == 227 {
                break;
            }
        }
        (got, Instant::now())
    });
    for _ in 0..70 {
        host.send(Channel::Video, &[0; 300]).unwrap();
        sleep(Duration::from_millis(30)).await;
    }
    let before = host.quic_stats().cwnd;
    let start = Instant::now();
    paced(&host, 227, 20_000_000).await;
    let (got, end) = reader.await.unwrap();
    let took = end - start;
    println!(
        "窗口 {before} 字节，到了 {got} 片，用了 {took:?}（按节奏发完要 100 毫秒，加单程 20 毫秒）"
    );
    assert_eq!(got, 227, "一片都没有被挤掉");
    assert!(
        before >= 20_000_000 / 8 * 40 / 1000 * 2,
        "至少两个往返的量：{before}"
    );
}

/// 发得比链路快十几倍：窗口被顶满，这时量到的才是链路的速率，照样收得下来。
#[tokio::test(flavor = "multi_thread")]
async fn a_sender_far_above_the_link_is_still_stopped() {
    let (host, ctrl, longest, _nodes) = links(1_500_000).await;
    let reader = tokio::spawn(async move { while ctrl.recv().await.is_ok() {} });
    paced(&host, 20_000_000 / 8 / PART * 6, 20_000_000).await;
    let window = host.quic_stats().cwnd;
    println!(
        "窗口 {window} 字节，瓶颈最长排了 {} 毫秒",
        longest.load(Ordering::Relaxed) / 1000
    );
    // 按不含排队的往返算，4 倍也只有 30 KB，落在下限；以前按平滑往返，涨到 1.2 MB、排 6 秒
    assert!(window <= 2 * peerdesk_net::safety::MIN_WINDOW, "{window}");
    host.close("完");
    reader.abort();
}
