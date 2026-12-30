//! 两条 FIFO，各自按完整加密 UDP 数据报的字节数串行化。丢包发生在线路之后，
//! 不归还已占用的带宽。网络状态只留在中继，端点看不到速率、丢包编号和延迟。
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Profile {
    Steady,
    Step,
    Loss,
}

impl Profile {
    pub(super) fn selected() -> Self {
        match std::env::var("PEERDESK_CROSS_LINK").as_deref() {
            Ok("steady") | Err(std::env::VarError::NotPresent) => Self::Steady,
            Ok("step") => Self::Step,
            Ok("loss") => Self::Loss,
            value => panic!("未知网络 {value:?}"),
        }
    }
}

#[derive(Debug)]
pub(super) struct Lane {
    free: Instant,
    packets: u64,
    active: u64,
    bytes: u64,
    slow: u64,
    pub lost: u64,
    overflow: u64,
    peak_us: u128,
}

impl Lane {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            free: now,
            packets: 0,
            active: 0,
            bytes: 0,
            slow: 0,
            lost: 0,
            overflow: 0,
            peak_us: 0,
        }
    }

    pub(super) fn offer(
        &mut self,
        profile: Profile,
        start: Option<Instant>,
        now: Instant,
        bytes: u64,
    ) -> Option<Instant> {
        self.packets += 1;
        self.bytes += bytes;
        let offset = start.and_then(|t| now.checked_duration_since(t));
        // 到达时选定本包速率，按每向 120 ms 待发送队列上限丢尾。
        let slow =
            profile == Profile::Step && offset.is_some_and(|d| (2..6).contains(&d.as_secs()));
        self.slow += u64::from(slow);
        let mbps = if slow { 2 } else { 12 };
        let queue = self.free.saturating_duration_since(now);
        self.peak_us = self.peak_us.max(queue.as_micros());
        if queue >= Duration::from_millis(120) {
            self.overflow += 1;
            return None;
        }
        self.free = self.free.max(now) + Duration::from_nanos((bytes * 8_000).div_ceil(mbps));
        if offset.is_some() {
            self.active += 1;
            if profile == Profile::Loss && self.active.is_multiple_of(100) {
                self.lost += 1;
                return None;
            }
        }
        Some(self.free + Duration::from_millis(20))
    }

    fn report(&self, side: &str) {
        eprintln!(
            "relay={side},{},{},{},{},{},{},{}",
            self.packets,
            self.bytes,
            self.active,
            self.slow,
            self.lost,
            self.overflow,
            self.peak_us
        );
    }
}

type Packet = (Instant, Vec<u8>);

fn sender(socket: Arc<UdpSocket>, to: SocketAddr) -> (mpsc::Sender<Packet>, JoinHandle<()>) {
    let (tx, mut rx) = mpsc::channel::<Packet>(2048);
    let runtime = tokio::runtime::Handle::current();
    let handle = tokio::task::spawn_blocking(move || {
        while let Some((due, bytes)) = rx.blocking_recv() {
            while let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            assert_eq!(
                runtime.block_on(socket.send_to(&bytes, to)).unwrap(),
                bytes.len()
            );
        }
    });
    (tx, handle)
}

pub(super) struct Relay {
    pub addr: SocketAddr,
    pub start: Arc<OnceLock<Instant>>,
    stop: oneshot::Sender<()>,
    receive: JoinHandle<(Lane, Lane)>,
    send: [JoinHandle<()>; 2],
}

impl Relay {
    pub(super) async fn new(host: SocketAddr, viewer: SocketAddr, profile: Profile) -> Self {
        let socket = Arc::new(UdpSocket::bind(("127.0.0.1", 0)).await.unwrap());
        let addr = socket.local_addr().unwrap();
        let (up, up_handle) = sender(socket.clone(), host);
        let (down, down_handle) = sender(socket.clone(), viewer);
        let start = Arc::new(OnceLock::new());
        let origin = start.clone();
        let (stop, mut done) = oneshot::channel();
        let receive = tokio::spawn(async move {
            let mut buf = vec![0; 65536];
            let mut uplink = Lane::new(Instant::now());
            let mut downlink = Lane::new(Instant::now());
            loop {
                let (len, from) = tokio::select! {
                    _ = &mut done => break,
                    packet = socket.recv_from(&mut buf) => packet.unwrap(),
                };
                let (lane, tx) = if from == host {
                    (&mut downlink, &down)
                } else if from == viewer {
                    (&mut uplink, &up)
                } else {
                    continue;
                };
                let now = Instant::now();
                if let Some(due) = lane.offer(
                    profile,
                    origin.get().copied(),
                    now,
                    u64::try_from(len).unwrap(),
                ) {
                    tx.send((due, buf[..len].to_vec())).await.unwrap();
                }
            }
            (uplink, downlink)
        });
        Self {
            addr,
            start,
            stop,
            receive,
            send: [up_handle, down_handle],
        }
    }

    pub(super) async fn finish(self) {
        let _ = self.stop.send(());
        let (up, down) = self.receive.await.unwrap();
        up.report("up");
        down.report("down");
        for send in self.send {
            send.await.unwrap();
        }
    }
}
