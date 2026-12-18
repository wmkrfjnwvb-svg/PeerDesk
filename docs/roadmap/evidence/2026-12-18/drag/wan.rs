use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use peerdesk_core::crypto::Policy;
use peerdesk_core::frame::{Frame, Picture};
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Caps;
use peerdesk_core::session::SessionConfig;
use peerdesk_net::controller::{self, ControllerOptions, ScreenSink};
use peerdesk_net::host::{self, HostOptions, InputSink, ScreenSource};
use peerdesk_net::{Identity, Node};
use tokio::sync::mpsc;

fn config(id: &Identity, policy: &Policy, caps: Caps) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: caps
            .with(Caps::TRANSPORT_CC)
            .with(Caps::H264_SAME_SOURCE)
            .with(Caps::FEC_RS)
            .with(Caps::PROBE_TRAIN)
            .with(Caps::PROBE_ID)
            .with(Caps::VIEW_SIZE),
        policy: policy.clone(),
        auth: peerdesk_core::auth::Auth::Open,
        binding: Vec::new(),
    }
}

use peerdesk_core::screen::Screen;
use std::io::Read;
use tokio::net::UdpSocket;
type Transit = (Instant, Vec<u8>, SocketAddr);

fn output_socket(sock: Arc<UdpSocket>) -> mpsc::Sender<Transit> {
    let (tx, mut rx) = mpsc::channel::<Transit>(16384);
    tokio::spawn(async move {
        while let Some((at, data, to)) = rx.recv().await {
            if at > Instant::now() {
                tokio::time::sleep_until(at.into()).await;
            }
            sock.send_to(&data, to).await.unwrap();
        }
    });
    tx
}

// 两个方向各用一个 FIFO。包长按实际 UDP 载荷加 IPv4、UDP 共 28 B 计。
// 排队时间上限 200 ms，传播时延另算。计时与编码、注入和解码共享单调时钟。
async fn delayed(host: SocketAddr, any: SocketAddr, ctrl: SocketAddr, delay: u64) -> SocketAddr {
    let mbps = std::env::args().nth(3).unwrap().parse::<u64>().unwrap();
    assert!(mbps > 0);
    let sock = Arc::new(UdpSocket::bind(any).await.unwrap());
    let addr = sock.local_addr().unwrap();
    let tx = [output_socket(sock.clone()), output_socket(sock.clone())];
    tokio::spawn(async move {
        let mut data = vec![0; 65535];
        let mut tail = [Instant::now(); 2];
        let mut lost = [0u64; 2];
        let mut bytes = [0u64; 2];
        let mut peak = [0u128; 2];
        let mut finish = [0u64; 2];
        let start = Instant::now();
        loop {
            let (n, from) = sock.recv_from(&mut data).await.unwrap();
            let (i, to) = if from == host {
                (0, ctrl)
            } else if from == ctrl {
                (1, host)
            } else {
                continue;
            };
            let now = Instant::now();
            let service = Duration::from_nanos(((n as u64 + 28) * 8000).div_ceil(mbps));
            let done = tail[i].max(now) + service;
            if done.duration_since(now) > Duration::from_millis(200) {
                lost[i] += 1;
            } else {
                tail[i] = done;
                bytes[i] += n as u64 + 28;
                peak[i] = peak[i].max(done.duration_since(now).as_micros());
                tx[i]
                    .try_send((done + Duration::from_millis(delay), data[..n].to_vec(), to))
                    .unwrap();
            }
            if now.duration_since(start).as_secs() >= finish[i] + 1 {
                finish[i] = now.duration_since(start).as_secs();
                eprintln!(
                    "fifo,{i},{},{},{},{}",
                    finish[i], bytes[i], peak[i], lost[i]
                );
            }
        }
    });
    addr
}
type Shared = Arc<Mutex<State>>;
#[derive(Default)]
struct State {
    input: Vec<(usize, Instant)>,
    capture: Vec<(usize, Instant)>,
    shown: Vec<(usize, Instant, u16, u16, i64)>,
}
struct Source(Shared, Vec<Screen>);
impl ScreenSource for Source {
    fn frame(&mut self) -> Option<Frame> {
        let mut state = self.0.lock().unwrap();
        let id = state.input.last().map_or(0, |x| x.0);
        state.capture.push((id, Instant::now()));
        drop(state);
        Some(Frame::rgb(self.1[id].clone()))
    }
}
struct Input(Shared);
impl InputSink for Input {
    fn inject(&mut self, event: &InputEvent) {
        if let InputEvent::MouseMove { x, y: 30000 } = *event {
            self.0
                .lock()
                .unwrap()
                .input
                .push(((x / 1000) as usize, Instant::now()));
        }
    }
}
fn luma(p: u32) -> i32 {
    let [b, g, r, _] = p.to_le_bytes();
    16 + ((66 * i32::from(r) + 129 * i32::from(g) + 25 * i32::from(b)) >> 8)
}
fn grid() -> impl Iterator<Item = (usize, usize)> {
    (70..1400)
        .step_by(13)
        .flat_map(|y| (6..2240).step_by(13).map(move |x| (x, y)))
}
struct Watch(Shared, Vec<Vec<i32>>);
impl ScreenSink for Watch {
    fn present(&mut self, picture: &Picture) {
        let now = Instant::now();
        let (w, h) = picture.size();
        let mut id = 0;
        for i in 0..60 {
            let x = (i * 32 + 16) * usize::from(w) / 2240;
            let y = 48 * usize::from(h) / 1400;
            let k = y * usize::from(w) + x;
            let dark = match picture {
                Picture::Nv12(img) => img.planes().0[k] < 96,
                Picture::Rgb(img) => ((img.pixels()[k] >> 8) & 255) < 96,
                _ => panic!("no visible pixels"),
            };
            if !dark {
                break;
            }
            id += 1;
        }
        let error = grid()
            .zip(&self.1[id])
            .map(|((x, y), reference)| {
                let i = (y * usize::from(h) / 1400) * usize::from(w) + x * usize::from(w) / 2240;
                let value = match picture {
                    Picture::Nv12(img) => i32::from(img.planes().0[i]),
                    Picture::Rgb(img) => luma(img.pixels()[i]),
                    _ => unreachable!(),
                };
                i64::from(value - reference).pow(2)
            })
            .sum();
        self.0.lock().unwrap().shown.push((id, now, w, h, error));
    }
}
#[tokio::main(flavor = "multi_thread", worker_threads = 3)]
async fn main() {
    let delay = std::env::args().nth(1).unwrap().parse::<u64>().unwrap();
    let mut f = std::fs::File::open("drag.rgb").unwrap();
    let mut frames = Vec::new();
    let mut buf = vec![0u8; 2240 * 1400 * 4];
    for _ in 0..=60 {
        f.read_exact(&mut buf).unwrap();
        let p = buf
            .chunks_exact(4)
            .map(|p| u32::from_le_bytes(p.try_into().unwrap()))
            .collect();
        frames.push(Screen::from_pixels(2240, 1400, p).unwrap());
    }
    let reference = frames
        .iter()
        .map(|img| {
            grid()
                .map(|(x, y)| luma(img.pixels()[y * 2240 + x]))
                .collect()
        })
        .collect();
    let warm = std::env::args()
        .nth(2)
        .map(|s| s.parse::<u64>().unwrap())
        .unwrap_or(6000);
    let ctrl_caps = Caps::H264.with(Caps::INPUT_STAMP);
    let shared = Arc::new(Mutex::new(State::default()));
    let any: SocketAddr = ([127, 0, 0, 1], 0).into();
    let policy = Policy::recommended();
    let (host_id, ctrl_id) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let host_node = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl_node = Node::bind(any, &ctrl_id, &policy).unwrap();
    let pin = host_id.fingerprint();
    let addr = host_node.local_addr().unwrap();
    let addr = delayed(addr, any, ctrl_node.local_addr().unwrap(), delay).await;
    let (c, h) = tokio::join!(ctrl_node.connect(addr, Some(&pin)), host_node.accept());
    let (host_link, ctrl_link) = (h.unwrap().unwrap(), c.unwrap());

    let recv = std::env::temp_dir().join(format!("peerdesk-reaction-{}", std::process::id()));
    let host_caps = Caps::H264.with(Caps::INPUT_STAMP);
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions {
            ..HostOptions::new(config(&host_id, &policy, host_caps), 60, recv)
        },
        Box::new(Source(shared.clone(), frames)),
        Box::new(Input(shared.clone())),
    ));

    let (tx, rx) = mpsc::channel(128);
    let total = Duration::from_millis(warm + 6600);
    let ctrl_task = tokio::spawn(controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: config(&ctrl_id, &policy, ctrl_caps),
            deadline_us: 200_000,
            duration: Some(total),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(Watch(shared.clone(), reference)),
        rx,
        None,
    ));

    let origin = Instant::now();
    let mut sent = Vec::new();
    for batch in 0..3 {
        let start = origin + Duration::from_millis(warm + batch * 1600);
        tokio::time::sleep_until(start.into()).await;
        tx.send(InputEvent::MouseButton {
            button: 0,
            down: true,
        })
        .await
        .unwrap();
        for i in 1..=20 {
            tokio::time::sleep_until((start + Duration::from_millis(i * 40)).into()).await;
            let id = (batch * 20 + i) as usize;
            sent.push((id, Instant::now()));
            tx.send(InputEvent::MouseMove {
                x: (id * 1000) as u16,
                y: 30000,
            })
            .await
            .unwrap();
        }
        tx.send(InputEvent::MouseButton {
            button: 0,
            down: false,
        })
        .await
        .unwrap();
    }
    let ctrl = ctrl_task.await.unwrap();
    host_task.abort();
    let state = shared.lock().unwrap();
    println!("stage,id,us,w,h,sse");
    for (stage, ids) in [
        ("send", &sent),
        ("inject", &state.input),
        ("capture", &state.capture),
    ] {
        for (id, t) in ids {
            println!(
                "{stage},{id},{},0,0,0",
                t.duration_since(origin).as_micros()
            );
        }
    }
    for (id, t, w, h, error) in &state.shown {
        println!(
            "display,{id},{},{w},{h},{error}",
            t.duration_since(origin).as_micros()
        );
    }
    assert!(ctrl.is_ok(), "controller exited");
    assert_eq!(state.shown.last().unwrap().0, 60);
}
