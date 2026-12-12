//! 设备在线状态订阅：用进程内的真服务器、真 QUIC 和 UDP（回环地址）。
//! 覆盖：上线、正常下线、断网（死主机）、订阅数量和频率上限、新客户端连老服务器、重连。
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use peerdesk_core::crypto::Policy;
use peerdesk_core::signal::{DeviceId, SignalMsg, FEATURE_WATCH, MAX_WATCH};
use peerdesk_net::rendezvous::{register, Server};
use peerdesk_net::service::SignalService;
use peerdesk_net::stream::{read_kind, read_signal, write_kind, write_signal, StreamKind};
use peerdesk_net::watch::{self, WatchEvent, Watcher};
use peerdesk_net::{Identity, Node};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

fn any() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

struct World {
    server: Server,
    signal: SignalService,
}

fn world() -> World {
    let id = Identity::generate().unwrap();
    let node = Arc::new(Node::bind(any(), &id, &Policy::recommended()).unwrap());
    let server = Server {
        addr: node.local_addr().unwrap(),
        pin: Some(id.fingerprint()),
    };
    World {
        signal: SignalService::start(node, None),
        server,
    }
}

fn node() -> (Arc<Node>, Identity) {
    let id = Identity::generate().unwrap();
    (
        Arc::new(Node::bind(any(), &id, &Policy::recommended()).unwrap()),
        id,
    )
}

/// 开始订阅，事件从通道里收。
fn watcher(server: Server) -> (Watcher, mpsc::UnboundedReceiver<WatchEvent>, Arc<Node>) {
    let (node, _) = node();
    let (tx, rx) = mpsc::unbounded_channel();
    let w = watch::start(Arc::clone(&node), server, move |e| {
        let _ = tx.send(e);
    });
    (w, rx, node)
}

/// 等一个满足条件的事件，返回它和等了多久。
async fn expect(
    rx: &mut mpsc::UnboundedReceiver<WatchEvent>,
    within: Duration,
    what: &str,
    pred: impl Fn(&WatchEvent) -> bool,
) -> (WatchEvent, Duration) {
    let start = Instant::now();
    loop {
        let left = within.saturating_sub(start.elapsed());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Some(e)) if pred(&e) => return (e, start.elapsed()),
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => panic!("{within:?} 内没有等到：{what}"),
        }
    }
}

fn presence_items(msg: SignalMsg) -> Vec<(DeviceId, bool)> {
    let SignalMsg::Presence { items } = msg else {
        panic!("{msg:?}")
    };
    items
}

fn presence_of(id: DeviceId, online: bool) -> impl Fn(&WatchEvent) -> bool {
    move |e| matches!(e, WatchEvent::Presence(items) if items.contains(&(id, online)))
}

#[tokio::test(flavor = "multi_thread")]
async fn host_comes_online_and_the_watcher_sees_it_within_a_second() {
    let w = world();
    let (host, host_id) = node();
    let target = host_id.fingerprint();
    let (watcher, mut events, _node) = watcher(w.server);
    watcher.set(&[target]);
    // 订阅生效，先看到的是“离线”
    expect(&mut events, Duration::from_secs(5), "Live", |e| {
        *e == WatchEvent::Live
    })
    .await;
    expect(
        &mut events,
        Duration::from_secs(1),
        "离线现状",
        presence_of(target, false),
    )
    .await;

    let registered = Instant::now();
    let registration = register(&host, &w.server).await.unwrap();
    expect(
        &mut events,
        Duration::from_secs(1),
        "上线",
        presence_of(target, true),
    )
    .await;
    println!("上线推送延迟：{:?}", registered.elapsed());
    assert!(registered.elapsed() < Duration::from_secs(1));
    assert_eq!(w.signal.online(), 1);
    drop(registration);
}

#[tokio::test(flavor = "multi_thread")]
async fn watching_an_already_online_device_reports_online_at_once() {
    let w = world();
    let (host, host_id) = node();
    let _registration = register(&host, &w.server).await.unwrap();
    let (watcher, mut events, _node) = watcher(w.server);
    watcher.set(&[host_id.fingerprint()]);
    expect(
        &mut events,
        Duration::from_secs(5),
        "在线现状",
        presence_of(host_id.fingerprint(), true),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn clean_disconnect_pushes_offline() {
    let w = world();
    let (host, host_id) = node();
    let target = host_id.fingerprint();
    let (watcher, mut events, _node) = watcher(w.server);
    watcher.set(&[target]);
    let _registration = register(&host, &w.server).await.unwrap();
    expect(
        &mut events,
        Duration::from_secs(5),
        "上线",
        presence_of(target, true),
    )
    .await;
    let closed = Instant::now();
    host.close();
    expect(
        &mut events,
        Duration::from_secs(2),
        "下线",
        presence_of(target, false),
    )
    .await;
    println!("正常关闭到下线推送：{:?}", closed.elapsed());
}

/// 只推给订阅了这台设备的连接，别人的设备上下线不打扰；换订阅集合后旧的不再推。
#[tokio::test(flavor = "multi_thread")]
async fn only_the_watchers_of_a_device_are_told() {
    let w = world();
    let ((a, a_id), (b, b_id)) = (node(), node());
    let (watch_a, mut events_a, _n1) = watcher(w.server);
    let (watch_b, mut events_b, _n2) = watcher(w.server);
    watch_a.set(&[a_id.fingerprint()]);
    watch_b.set(&[b_id.fingerprint()]);
    expect(&mut events_a, Duration::from_secs(5), "Live", |e| {
        *e == WatchEvent::Live
    })
    .await;
    expect(&mut events_b, Duration::from_secs(5), "Live", |e| {
        *e == WatchEvent::Live
    })
    .await;
    let _ra = register(&a, &w.server).await.unwrap();
    expect(
        &mut events_a,
        Duration::from_secs(1),
        "a 上线",
        presence_of(a_id.fingerprint(), true),
    )
    .await;
    let _rb = register(&b, &w.server).await.unwrap();
    expect(
        &mut events_b,
        Duration::from_secs(1),
        "b 上线",
        presence_of(b_id.fingerprint(), true),
    )
    .await;
    // a 的订阅者没有收到 b 的消息
    assert!(events_a.try_recv().is_err(), "只该收到自己关注的设备");
    // 订阅者的连接断开后，服务器清掉它的订阅
    drop(watch_a);
    drop(_n1);
    for _ in 0..50 {
        if w.signal.watching() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(w.signal.watching(), 1);
}

/// 把 UDP 在客户端和服务器之间转发，随时可以“拔网线”：之后两个方向都不再转发，
/// 也没有任何关闭通知——和断网、断电、休眠一样。
struct Cable {
    addr: SocketAddr,
    cut: Arc<AtomicBool>,
}

async fn cable(to: SocketAddr) -> Cable {
    let front = Arc::new(UdpSocket::bind(any()).await.unwrap());
    let back = Arc::new(UdpSocket::bind(any()).await.unwrap());
    let cut = Arc::new(AtomicBool::new(false));
    let client = Arc::new(std::sync::Mutex::new(None::<SocketAddr>));
    {
        let (front, back, cut, client) = (
            Arc::clone(&front),
            Arc::clone(&back),
            Arc::clone(&cut),
            Arc::clone(&client),
        );
        tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            while let Ok((n, from)) = front.recv_from(&mut buf).await {
                *client.lock().unwrap() = Some(from);
                if !cut.load(Ordering::Relaxed) {
                    let _ = back.send_to(&buf[..n], to).await;
                }
            }
        });
    }
    {
        let (front, back, cut, client) = (
            Arc::clone(&front),
            Arc::clone(&back),
            Arc::clone(&cut),
            Arc::clone(&client),
        );
        tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            while let Ok((n, _)) = back.recv_from(&mut buf).await {
                let target = *client.lock().unwrap();
                if let (Some(target), false) = (target, cut.load(Ordering::Relaxed)) {
                    let _ = front.send_to(&buf[..n], target).await;
                }
            }
        });
    }
    Cable {
        addr: front.local_addr().unwrap(),
        cut,
    }
}

/// 被控端断网（没有关闭通知）：订阅者多久看到“离线”。这个时间由 QUIC 的空闲超时决定
/// （服务器一直收不到这台设备的任何包，到时候认为连接死了），见 `tls.rs` 的 `IDLE_TIMEOUT_MS`。
#[tokio::test(flavor = "multi_thread")]
async fn dead_host_goes_offline_within_the_idle_timeout() {
    let w = world();
    let wire = cable(w.server.addr).await;
    let via_cable = Server {
        addr: wire.addr,
        pin: w.server.pin,
    };
    let (host, host_id) = node();
    let target = host_id.fingerprint();
    let (watcher, mut events, _node) = watcher(w.server);
    watcher.set(&[target]);
    let _registration = register(&host, &via_cable).await.unwrap();
    expect(
        &mut events,
        Duration::from_secs(5),
        "上线",
        presence_of(target, true),
    )
    .await;
    // 让保活跑一会儿，再拔线
    tokio::time::sleep(Duration::from_secs(3)).await;
    let cut_at = Instant::now();
    wire.cut.store(true, Ordering::Relaxed);
    let (_, _) = expect(
        &mut events,
        Duration::from_secs(20),
        "断网后下线",
        presence_of(target, false),
    )
    .await;
    let took = cut_at.elapsed();
    println!("断网到订阅者看到离线：{took:?}");
    assert!(
        took >= Duration::from_secs(5),
        "{took:?}：不该比保活间隔快这么多，测试线缆可能没断"
    );
    assert!(took <= Duration::from_secs(15), "{took:?}");
    assert_eq!(w.signal.online(), 0);
}

/// 裸连接：自己发信令，用来测服务器对订阅的限制。
async fn raw(server: &Server) -> (peerdesk_net::Link, quinn::SendStream, quinn::RecvStream) {
    let (node, _) = node();
    let link = node
        .connect(server.addr, server.pin.as_ref())
        .await
        .unwrap();
    // 节点要活到测试结束：交给后台任务保管
    tokio::spawn(async move {
        let _node = node;
        tokio::time::sleep(Duration::from_secs(60)).await;
    });
    let (mut send, recv) = link.open_stream().await.unwrap();
    write_kind(&mut send, StreamKind::Signal).await.unwrap();
    (link, send, recv)
}

#[tokio::test(flavor = "multi_thread")]
async fn server_advertises_watch_support_in_the_node_list() {
    let w = world();
    let (_link, mut send, mut recv) = raw(&w.server).await;
    write_signal(&mut send, &SignalMsg::Nodes).await.unwrap();
    let reply = read_signal(&mut recv).await.unwrap();
    let SignalMsg::NodeList { features, .. } = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(features & FEATURE_WATCH, FEATURE_WATCH);
}

#[tokio::test(flavor = "multi_thread")]
async fn watching_more_than_the_cap_is_refused() {
    let w = world();
    let (link, mut send, mut recv) = raw(&w.server).await;
    // 恰好 256 个可以
    let ids: Vec<DeviceId> = (0..MAX_WATCH)
        .map(|i| {
            let mut id = [0u8; 32];
            id[..2].copy_from_slice(&u16::try_from(i).unwrap().to_be_bytes());
            id
        })
        .collect();
    write_signal(&mut send, &SignalMsg::Watch { ids })
        .await
        .unwrap();
    let items = presence_items(read_signal(&mut recv).await.unwrap());
    assert_eq!(items.len(), MAX_WATCH);
    assert!(items.iter().all(|(_, online)| !online));
    // 257 个：手写字节（正常的编码会把多的截掉）。服务器当作协议错误，关掉连接。
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let mut body = vec![13u8];
    body.extend_from_slice(&u16::try_from(MAX_WATCH + 1).unwrap().to_be_bytes());
    body.resize(3 + (MAX_WATCH + 1) * 32, 7);
    let mut framed = u16::try_from(body.len()).unwrap().to_be_bytes().to_vec();
    framed.extend_from_slice(&body);
    send.write_all(&framed).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), link.closed())
        .await
        .expect("超过上限的订阅应当被拒绝，并且断开连接");
    assert_eq!(w.signal.watching(), 0, "断开后订阅清掉");
}

#[tokio::test(flavor = "multi_thread")]
async fn watching_too_often_is_silently_ignored() {
    let w = world();
    let (host, host_id) = node();
    let (other, other_id) = node();
    let (_link, mut send, mut recv) = raw(&w.server).await;
    let (a, b) = (host_id.fingerprint(), other_id.fingerprint());
    write_signal(&mut send, &SignalMsg::Watch { ids: vec![a] })
        .await
        .unwrap();
    assert!(matches!(
        read_signal(&mut recv).await.unwrap(),
        SignalMsg::Presence { .. }
    ));
    // 紧接着再订阅：被忽略，没有应答
    write_signal(&mut send, &SignalMsg::Watch { ids: vec![b] })
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(400), read_signal(&mut recv))
            .await
            .is_err(),
        "太频繁的订阅不该有应答"
    );
    // 订阅集合还是第一次的：a 上线会推送，b 上线不会
    let _rb = register(&other, &w.server).await.unwrap();
    let _ra = register(&host, &w.server).await.unwrap();
    let pushed = tokio::time::timeout(Duration::from_secs(2), read_signal(&mut recv))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(presence_items(pushed), vec![(a, true)]);
    // 隔够一秒，订阅生效：马上收到 b 的现状
    tokio::time::sleep(Duration::from_millis(1100)).await;
    write_signal(&mut send, &SignalMsg::Watch { ids: vec![b] })
        .await
        .unwrap();
    let pushed = tokio::time::timeout(Duration::from_secs(2), read_signal(&mut recv))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(presence_items(pushed), vec![(b, true)]);
}

/// 客户端自己也限频：连着改订阅集合，服务器看到的订阅间隔不小于限频，一条也不会被忽略，
/// 最后服务器那边的订阅集合就是客户端最后设的那个。
#[tokio::test(flavor = "multi_thread")]
async fn the_client_paces_its_own_subscriptions() {
    let w = world();
    let (host, host_id) = node();
    let target = host_id.fingerprint();
    let (watcher, mut events, _node) = watcher(w.server);
    watcher.set(&[[1; 32]]);
    expect(&mut events, Duration::from_secs(5), "Live", |e| {
        *e == WatchEvent::Live
    })
    .await;
    // 快速改三次，最后一次才是真的设备
    watcher.set(&[[2; 32]]);
    watcher.set(&[[3; 32]]);
    watcher.set(&[target]);
    let _registration = register(&host, &w.server).await.unwrap();
    expect(
        &mut events,
        Duration::from_secs(4),
        "最后一次订阅生效",
        presence_of(target, true),
    )
    .await;
}

// ---- 老服务器、重连 ----

/// 读一条原始的信令消息体（不解码：老服务器遇到不认识的消息就会出错）。
async fn raw_message(recv: &mut quinn::RecvStream) -> Option<Vec<u8>> {
    let mut len = [0u8; 2];
    recv.read_exact(&mut len).await.ok()?;
    let mut body = vec![0u8; usize::from(u16::from_be_bytes(len))];
    recv.read_exact(&mut body).await.ok()?;
    Some(body)
}

/// 一个替身服务器：只会回节点列表。`old` 为真时学老服务器——节点列表没有 features 字节，
/// 收到不认识的消息（Watch）就把连接关掉；否则声明支持订阅，收到订阅后过一会儿主动断开，
/// 看客户端会不会重连、重发订阅。
struct Stand {
    server: Server,
    watches: Arc<AtomicUsize>,
    connections: Arc<AtomicUsize>,
}

fn stand(old: bool) -> Stand {
    let id = Identity::generate().unwrap();
    let node = Arc::new(Node::bind(any(), &id, &Policy::recommended()).unwrap());
    let server = Server {
        addr: node.local_addr().unwrap(),
        pin: Some(id.fingerprint()),
    };
    let (watches, connections) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (w, c) = (Arc::clone(&watches), Arc::clone(&connections));
    tokio::spawn(async move {
        while let Some(Ok(link)) = node.accept().await {
            c.fetch_add(1, Ordering::Relaxed);
            let w = Arc::clone(&w);
            tokio::spawn(async move {
                let (mut send, mut recv) = link.accept_stream().await.unwrap();
                assert_eq!(read_kind(&mut recv).await.unwrap(), StreamKind::Signal);
                while let Some(body) = raw_message(&mut recv).await {
                    match body.first().copied() {
                        Some(11) => {
                            let mut reply = SignalMsg::NodeList {
                                nodes: vec![],
                                features: FEATURE_WATCH,
                            }
                            .encode();
                            if old {
                                reply.pop();
                            }
                            let mut framed =
                                u16::try_from(reply.len()).unwrap().to_be_bytes().to_vec();
                            framed.extend_from_slice(&reply);
                            send.write_all(&framed).await.unwrap();
                        }
                        Some(13) if !old => {
                            w.fetch_add(1, Ordering::Relaxed);
                            write_signal(
                                &mut send,
                                &SignalMsg::Presence {
                                    items: vec![([1; 32], true)],
                                },
                            )
                            .await
                            .unwrap();
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            link.close("服务器重启了");
                            return;
                        }
                        // 老服务器：不认识的消息，关掉连接。
                        Some(_) | None => {
                            w.fetch_add(1, Ordering::Relaxed);
                            link.close("unknown message");
                            return;
                        }
                    }
                }
            });
        }
    });
    Stand {
        server,
        watches,
        connections,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn new_client_against_an_old_server_says_unsupported_and_never_sends_watch() {
    let old = stand(true);
    let (watcher, mut events, _node) = watcher(old.server);
    watcher.set(&[[1; 32]]);
    expect(&mut events, Duration::from_secs(5), "Unsupported", |e| {
        *e == WatchEvent::Unsupported
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        old.watches.load(Ordering::Relaxed),
        0,
        "老服务器不认识 Watch：客户端不能发"
    );
    assert_eq!(old.connections.load(Ordering::Relaxed), 1, "没有反复重连");
}

/// 反过来作证：老服务器遇到 Watch 确实会关连接（这就是必须看 features 的原因）。
#[tokio::test(flavor = "multi_thread")]
async fn an_old_server_closes_the_connection_on_an_unknown_message() {
    let old = stand(true);
    let (link, mut send, _recv) = raw(&old.server).await;
    write_signal(&mut send, &SignalMsg::Watch { ids: vec![[1; 32]] })
        .await
        .unwrap();
    let why = tokio::time::timeout(Duration::from_secs(3), link.closed())
        .await
        .unwrap();
    assert!(why.contains("unknown message"), "{why}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_subscription_reconnects_and_resubscribes() {
    let s = stand(false);
    let (watcher, mut events, _node) = watcher(s.server);
    watcher.set(&[[1; 32]]);
    expect(&mut events, Duration::from_secs(5), "第一次 Live", |e| {
        *e == WatchEvent::Live
    })
    .await;
    expect(&mut events, Duration::from_secs(5), "断开", |e| {
        matches!(e, WatchEvent::Lost(_))
    })
    .await;
    // 退避 1 秒后重连、重发订阅，Live 再来一次
    expect(&mut events, Duration::from_secs(6), "第二次 Live", |e| {
        *e == WatchEvent::Live
    })
    .await;
    assert!(s.watches.load(Ordering::Relaxed) >= 2);
    assert!(s.connections.load(Ordering::Relaxed) >= 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_to_watch_means_no_connection() {
    let w = world();
    let (watcher, mut events, _node) = watcher(w.server);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(events.try_recv().is_err());
    assert_eq!(w.signal.watching(), 0);
    // 再设空集合也不连；设了设备才连
    watcher.set(&[]);
    watcher.set(&[[5; 32]]);
    expect(&mut events, Duration::from_secs(5), "Live", |e| {
        *e == WatchEvent::Live
    })
    .await;
    assert_eq!(w.signal.watching(), 1);
    // 清空订阅：服务器那边清掉
    watcher.set(&[]);
    for _ in 0..40 {
        if w.signal.watching() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("清空订阅后服务器应当不再记着它");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreachable_server_is_reported_and_retried() {
    // 没有任何东西在监听的地址
    let dead = {
        let s = UdpSocket::bind(any()).await.unwrap();
        s.local_addr().unwrap()
    };
    let (watcher, mut events, _node) = watcher(Server {
        addr: dead,
        pin: None,
    });
    watcher.set(&[[1; 32]]);
    expect(&mut events, Duration::from_secs(8), "连不上", |e| {
        matches!(e, WatchEvent::Lost(_))
    })
    .await;
}

/// 老客户端（不认识订阅）连新服务器：登记、连接、节点列表照旧，节点列表末尾多出来的功能字节被它忽略；
/// 有人在订阅它的时候也一样。
#[tokio::test(flavor = "multi_thread")]
async fn an_old_client_is_served_as_before_while_someone_watches() {
    let w = world();
    let (watcher, mut events, _node) = watcher(w.server);
    watcher.set(&[[7; 32]]);
    expect(&mut events, Duration::from_secs(5), "Live", |e| {
        *e == WatchEvent::Live
    })
    .await;

    // 老客户端的登记：只发 Register，只认识 Registered
    let (link, mut send, mut recv) = raw(&w.server).await;
    let _ = link;
    write_signal(&mut send, &SignalMsg::Register { locals: vec![] })
        .await
        .unwrap();
    let reply = read_signal(&mut recv).await.unwrap();
    assert!(matches!(reply, SignalMsg::Registered { .. }), "{reply:?}");

    // 老客户端问节点列表：多出来的 features 字节，按老格式读（去掉末尾）一样合法
    let (_link2, mut send2, mut recv2) = raw(&w.server).await;
    write_signal(&mut send2, &SignalMsg::Nodes).await.unwrap();
    let mut len = [0u8; 2];
    recv2.read_exact(&mut len).await.unwrap();
    let mut body = vec![0u8; usize::from(u16::from_be_bytes(len))];
    recv2.read_exact(&mut body).await.unwrap();
    assert_eq!(body.pop(), Some(FEATURE_WATCH));
    assert!(matches!(
        SignalMsg::decode(&body).unwrap(),
        SignalMsg::NodeList { features: 0, .. }
    ));
    // 连接不存在的设备：照旧回 NotFound
    write_signal(
        &mut send2,
        &SignalMsg::Connect {
            target: [7; 32],
            locals: vec![],
            account: String::new(),
        },
    )
    .await
    .unwrap();
    assert_eq!(read_signal(&mut recv2).await.unwrap(), SignalMsg::NotFound);
}

/// 服务器对节点列表的问题回了别的东西：当作断了，报原因，不是卡住。
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_answers_nonsense_is_reported_as_lost() {
    let id = Identity::generate().unwrap();
    let node = Arc::new(Node::bind(any(), &id, &Policy::recommended()).unwrap());
    let server = Server {
        addr: node.local_addr().unwrap(),
        pin: Some(id.fingerprint()),
    };
    tokio::spawn(async move {
        while let Some(Ok(link)) = node.accept().await {
            tokio::spawn(async move {
                let (mut send, mut recv) = link.accept_stream().await.unwrap();
                read_kind(&mut recv).await.unwrap();
                while raw_message(&mut recv).await.is_some() {
                    write_signal(&mut send, &SignalMsg::NotFound).await.unwrap();
                }
            });
        }
    });
    let (watcher, mut events, _node) = watcher(server);
    watcher.set(&[[1; 32]]);
    let (lost, _) = expect(&mut events, Duration::from_secs(5), "Lost", |e| {
        matches!(e, WatchEvent::Lost(_))
    })
    .await;
    assert!(
        matches!(&lost, WatchEvent::Lost(why) if why.contains("节点列表")),
        "{lost:?}"
    );
}

/// 没有视频和反馈的文件会话也必须识别断网，不能等到 QUIC 空闲超时才提示。
#[cfg(feature = "media")]
#[tokio::test]
async fn a_silent_file_session_notices_a_cut_cable_before_quic_times_out() {
    use peerdesk_core::auth::Auth;
    use peerdesk_core::crypto::Suite;
    use peerdesk_core::proto::{Caps, Control, Purpose};
    use peerdesk_core::session::SessionConfig;
    use peerdesk_net::controller::{self, EstablishedHook, QuietOptions};
    use peerdesk_net::stream::{read_control, write_control};

    let (host, host_id) = node();
    let (client, client_id) = node();
    let wire = cable(host.local_addr().unwrap()).await;
    let pin = host_id.fingerprint();
    let (outgoing, incoming) = tokio::join!(client.connect(wire.addr, Some(&pin)), host.accept());
    let peer = incoming.unwrap().unwrap();
    let (ready, mut established) = mpsc::unbounded_channel();
    let opts = QuietOptions {
        session: SessionConfig {
            device_id: client_id.device_id(),
            region: "test".into(),
            caps: Caps::FILE_BROWSE,
            policy: Policy::recommended(),
            auth: Auth::Open,
            binding: vec![],
        },
        purpose: Purpose::FILES,
        on_established: Some(EstablishedHook(Arc::new(move |_, _| {
            ready.send(()).unwrap()
        }))),
        on_link: None,
    };
    let task = tokio::spawn(controller::run_quiet(outgoing.unwrap(), opts));
    let (mut tx, mut rx) = peer.accept_stream().await.unwrap();
    assert_eq!(read_kind(&mut rx).await.unwrap(), StreamKind::Control);
    assert!(matches!(
        read_control(&mut rx).await.unwrap(),
        Control::Hello {
            purpose: Purpose::FILES,
            ..
        }
    ));
    write_control(
        &mut tx,
        &Control::Accept {
            suite: Suite::Aes256Gcm,
            session_id: 1,
            caps: Caps::FILE_BROWSE,
            name: String::new(),
            purpose: Purpose::FILES,
        },
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), established.recv())
        .await
        .unwrap()
        .unwrap();
    wire.cut.store(true, Ordering::Relaxed);
    let report = tokio::time::timeout(Duration::from_secs(8), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(report.honored);
    assert_eq!(report.end, "connection lost：3 秒没有收到对端的数据");
}
