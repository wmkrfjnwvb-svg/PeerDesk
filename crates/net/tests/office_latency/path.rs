//! 只用于独立实时时钟对照。通过一个本地 UDP 端口双向延迟完整 QUIC 包，
//! 不改变包的先后顺序，不在测量结果里加减假设的 RTT。
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use peerdesk_core::frame::Picture;
use peerdesk_core::screen::Screen;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

pub async fn relay(host: SocketAddr, viewer: SocketAddr, dedicated_timer: bool) -> SocketAddr {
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
    if dedicated_timer {
        // 额外对照运行。模拟器的时钟独立于端点，两种模式都从完整收到 UDP 包
        // 算起每向至少 20 ms，不改 QUIC、应用重绘、输入发送和画面计时。
        // 仍然共用一条 FIFO，不并发发包、不忙等，晚醒按实际墙钟计。
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            while let Some((due, data, to)) = rx.blocking_recv() {
                let target = due.into_std();
                while let Some(wait) = target.checked_duration_since(Instant::now()) {
                    std::thread::sleep(wait);
                }
                if runtime.block_on(sender.send_to(&data, to)).is_err() {
                    break;
                }
            }
        });
        return addr;
    }
    tokio::spawn(async move {
        while let Some((due, data, to)) = rx.recv().await {
            if due > tokio::time::Instant::now() {
                tokio::time::sleep_until(due).await;
            }
            sender.send_to(&data, to).await.unwrap();
            #[cfg(feature = "input-trace")]
            if to == viewer {
                let elapsed = due.elapsed().as_micros();
                if elapsed >= 2_000 {
                    record(Instant::now(), format!("relay,0,{elapsed}"));
                }
            }
        }
    });
    addr
}

#[derive(Default)]
pub struct Trace {
    injected: Vec<(u8, Instant)>,
    ready: Vec<(u8, Instant)>,
    pub picked: Vec<(u8, Instant)>,
    pub shown: Vec<(u8, Instant, Picture, u32)>,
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
        // 定时器追赶可能把相隔 43 ms 的操作挤到一起，短延迟的后一次重绘
        // 反而先完成。全量打印首图测量，再标记不可逐帧对照的样本。
        let mut missing = 0;
        let mut previous = None;
        let mut reordered = 0;
        let mut peak_gap_us = 0;
        for (n, &at) in sent.iter().enumerate() {
            let id = u8::try_from(n + 1).unwrap();
            let time = |v: &[(u8, Instant)]| v.iter().find(|p| p.0 == id).map(|p| p.1);
            let Some((_, shown, picture, _frame_id)) = self.shown.iter().find(|p| p.0 == id) else {
                eprintln!("missing={id}");
                // 未显示的操作也要保留前序时间。用同一起点，便于判断相邻输入
                // 是否追赶、应用是否倒序重绘，以及最新槽位是否被覆盖。
                let offset = |t: Instant| t.duration_since(sent[0]).as_micros();
                eprintln!(
                    "missing_path={id} sent_us={} injected_us={:?} ready_us={:?} picked_us={:?}",
                    offset(at),
                    time(&self.injected).map(offset),
                    time(&self.ready).map(offset),
                    time(&self.picked).map(offset),
                );
                missing += 1;
                continue;
            };
            #[cfg(feature = "input-trace")]
            eprintln!("mapping={id},{_frame_id}");
            let injected = time(&self.injected).unwrap();
            let ready = time(&self.ready).unwrap();
            let picked = time(&self.picked).unwrap();
            assert!(at <= injected && injected <= ready && ready <= picked && picked <= *shown);
            if let Some((last_ready, last_shown)) = previous {
                if ready < last_ready || *shown < last_shown {
                    eprintln!(
                        "order_change={id} draw={} shown={}",
                        ready < last_ready,
                        *shown < last_shown
                    );
                    reordered += 1;
                }
                peak_gap_us =
                    peak_gap_us.max(shown.saturating_duration_since(last_shown).as_micros());
            }
            previous = Some((ready, *shown));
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
        eprintln!("fixture_reordered={reordered} max_first_response_gap_us={peak_gap_us}");
        assert_eq!(missing, 0);
        assert_eq!(reordered, 0, "重绘或首图交付乱序，保留日志并检查首个差异");
    }
}

// 仅在单个回环测试中启用。画面、QUIC 处理和独立线程共用 Instant，结束后才写日志。
#[cfg(feature = "input-trace")]
pub use timeline::{record, Watch};

#[cfg(feature = "input-trace")]
mod timeline {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    static POINTS: Mutex<Vec<(Instant, String)>> = Mutex::new(Vec::new());

    pub fn record(at: Instant, text: String) {
        #[cfg(target_os = "linux")]
        let cpu = {
            use rustix::time::{clock_gettime, ClockId};
            let ts = clock_gettime(ClockId::ThreadCPUTime);
            (ts.tv_sec * 1_000_000 + ts.tv_nsec / 1_000).to_string()
        };
        #[cfg(not(target_os = "linux"))]
        let cpu = "";
        let point = format!("{text},{cpu}");
        #[cfg(target_os = "linux")]
        let mut point = point;
        // 仅在同步取图和编解码任务内做差分，不能跨 await 比较线程。
        // 采样之后再取得缓冲锁，不把日志写入时间误当成一次上下文切换。
        #[cfg(target_os = "linux")]
        if let Some((stage, _)) = text.split_once(',') {
            use nix::sys::resource::{getrusage, UsageWho};
            use std::fmt::Write;
            if matches!(
                stage,
                "read_start"
                    | "read"
                    | "encode_start"
                    | "convert"
                    | "encode_end"
                    | "decode_start"
                    | "h264"
                    | "nv12"
                    | "decode_end"
            ) {
                if let (Ok(usage), Ok(core)) = (
                    getrusage(UsageWho::RUSAGE_THREAD),
                    nix::sched::sched_getcpu(),
                ) {
                    let _ = write!(
                        point,
                        ",{core},{},{},{},{}",
                        usage.minor_page_faults(),
                        usage.major_page_faults(),
                        usage.voluntary_context_switches(),
                        usage.involuntary_context_switches()
                    );
                }
            }
        }
        POINTS.lock().unwrap().push((at, point));
    }

    // 虚拟机拿不到物理 CPU 的累计时钟滴答。仅作同窗证据，不能折算为单个线程的暂停时间。
    fn steal(file: &mut Option<std::fs::File>) -> Option<u64> {
        use std::io::{Read, Seek};
        let file = file.as_mut()?;
        let mut buf = [0; 256];
        file.rewind().ok()?;
        let n = file.read(&mut buf).ok()?;
        std::str::from_utf8(&buf[..n])
            .ok()?
            .lines()
            .next()?
            .split_whitespace()
            .nth(8)?
            .parse()
            .ok()
    }

    pub struct Watch(std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>);

    impl Watch {
        pub fn start() -> Self {
            POINTS.lock().unwrap().clear();
            let (tx, rx) = std::sync::mpsc::channel();
            let handle = std::thread::spawn(move || {
                let mut file = std::fs::File::open("/proc/stat").ok();
                let mut prev = steal(&mut file);
                let mut last = Instant::now();
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                    rx.recv_timeout(Duration::from_millis(2))
                {
                    let ticks = steal(&mut file);
                    let now = Instant::now();
                    let gap = now.duration_since(last).as_micros();
                    if gap >= 5_000 {
                        let lost = ticks
                            .zip(prev)
                            .map_or_else(String::new, |(t, p)| t.saturating_sub(p).to_string());
                        record(now, format!("watch,{lost},{gap}"));
                    }
                    prev = ticks;
                    last = now;
                }
            });
            Self(tx, handle)
        }

        pub fn finish(self, first: Instant) {
            drop(self.0);
            self.1.join().unwrap();
            let mut points = std::mem::take(&mut *POINTS.lock().unwrap());
            points.sort_by_key(|p| p.0);
            for (at, point) in points {
                if at >= first {
                    eprintln!("point={},{point}", at.duration_since(first).as_micros());
                }
            }
        }
    }
}
