//! 只用于独立实时时钟对照。通过一个本地 UDP 端口双向延迟完整 QUIC 包，
//! 不改变包的先后顺序，不在测量结果里加减假设的 RTT。
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use peerdesk_core::frame::Picture;
use peerdesk_core::screen::Screen;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

pub async fn relay(host: SocketAddr, viewer: SocketAddr) -> SocketAddr {
    let socket = Arc::new(UdpSocket::bind(("127.0.0.1", 0)).await.unwrap());
    let addr = socket.local_addr().unwrap();
    let sender = socket.clone();
    let (tx, mut rx) = mpsc::channel::<(tokio::time::Instant, Vec<u8>, SocketAddr)>(2048);
    tokio::spawn(async move {
        let mut buf = vec![0; 65536];
        while let Ok((n, from)) = socket.recv_from(&mut buf).await {
            let to = if from == host {
                viewer
            } else if from == viewer {
                host
            } else {
                continue;
            };
            let due = tokio::time::Instant::now() + Duration::from_millis(20);
            if tx.send((due, buf[..n].to_vec(), to)).await.is_err() {
                break;
            }
        }
    });
    tokio::spawn(async move {
        while let Some((due, data, to)) = rx.recv().await {
            if due > tokio::time::Instant::now() {
                tokio::time::sleep_until(due).await;
            }
            sender.send_to(&data, to).await.unwrap();
        }
    });
    addr
}

#[derive(Default)]
pub struct Trace {
    injected: Vec<(u8, Instant)>,
    ready: Vec<(u8, Instant)>,
    pub picked: Vec<(u8, Instant)>,
    pub shown: Vec<(u8, Instant, Picture)>,
}

pub fn draw(desk: Arc<Mutex<super::Desk>>, id: u8, notify: bool) {
    let at = Instant::now();
    desk.lock().unwrap().trace.injected.push((id, at));
    tokio::spawn(async move {
        // 变化就绪与输入分离。1–15 ms 的应用响应覆盖不同的节拍相位。
        tokio::time::sleep_until((at + Duration::from_millis(1 + u64::from(id) * 7 % 15)).into())
            .await;
        let wake = {
            let mut state = desk.lock().unwrap();
            state.trace.ready.push((id, Instant::now()));
            state.value = id;
            state.wake.clone().unwrap()
        };
        if notify {
            wake();
        }
    });
}

// 相同的细线图和操作标记。逐幅亮度 PSNR 在会话结束后才计算，避免阻塞解码。
pub fn detail(image: &mut Screen, id: u8) {
    for i in 0..12u16 {
        let width = 180 + (i * 193 + u16::from(id) * 17) % 400;
        image.fill(23, 153 + i * 15, width, 2, 0x4a4a4a);
    }
}

fn quality(picture: &Picture, id: u8) -> f64 {
    let reference = super::screen(id, true);
    let output = picture.to_screen().unwrap();
    let shown = output
        .upscale(reference.width(), reference.height())
        .unwrap();
    let y = |p: u32| {
        0.299 * f64::from((p >> 16) & 255)
            + 0.587 * f64::from((p >> 8) & 255)
            + 0.114 * f64::from(p & 255)
    };
    let sum = reference
        .pixels()
        .iter()
        .zip(shown.pixels())
        .map(|(&a, &b)| (y(a) - y(b)).powi(2))
        .sum::<f64>();
    let mse = sum / (f64::from(reference.width()) * f64::from(reference.height()));
    (10.0 * (255.0 * 255.0 / mse).log10()).min(99.0)
}

impl Trace {
    pub fn report(&self, sent: &[Instant]) {
        let mut missing = 0;
        for (n, &at) in sent.iter().enumerate() {
            let id = u8::try_from(n + 1).unwrap();
            let time = |v: &[(u8, Instant)]| v.iter().find(|p| p.0 == id).map(|p| p.1);
            let Some((_, shown, picture)) = self.shown.iter().find(|p| p.0 == id) else {
                eprintln!("missing={id}");
                missing += 1;
                continue;
            };
            let injected = time(&self.injected).unwrap();
            let ready = time(&self.ready).unwrap();
            let picked = time(&self.picked).unwrap();
            assert!(at <= injected && injected <= ready && ready <= picked && picked <= *shown);
            eprintln!(
                "sample={id},{},{},{},{},{},{},{:.6}",
                at.duration_since(sent[0]).as_micros(),
                injected.duration_since(at).as_micros(),
                ready.duration_since(injected).as_micros(),
                picked.duration_since(ready).as_micros(),
                shown.duration_since(picked).as_micros(),
                shown.duration_since(at).as_micros(),
                quality(picture, id)
            );
        }
        assert_eq!(missing, 0);
    }
}
