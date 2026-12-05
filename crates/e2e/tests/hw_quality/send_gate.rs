//! 测量用（不进默认测试）：发送端的“闸门”在哪。
//!
//! 为什么要它（2026-12-05 实测，Windows 被控端 → Mac 控制端，公网直连）：一帧超过 3 个包时，前 3 个包马上到，
//! 其余的落在一个严格 10.000 ms 周期的格子上（4–20 KB 的帧 93% 这样，跨度在 0–10 ms 上均匀分布），格子的时钟
//! 和 Windows 那台机器一致（漂移相差不到 2 ppm）。应用把整帧交给 QUIC 只用 0.01 ms，所以闸门在“交给 QUIC”之后：
//! quinn、tokio、系统的 UDP 发送路径、网卡和它上面的过滤驱动（VPN、安全软件、限速），或者机器外面。
//! 后果是每帧平均多等约 5 ms，码率估计被小帧拉低（#110）。
//!
//! 这里在同一台机器上把能在发送端看到的都量一遍：一串包背靠背交出去（8×1200 B、30×1400 B，每 20–45 ms 一串，
//! 起点对 10 ms 的格子是随机的），记
//! - 每次发送调用用了多久、有没有被挡（`WouldBlock`）、挡了多久、第几个包开始挡；
//! - 有接收端的几种（回环）：每串的到达跨度、最大的间隔出现在第几个包之后、间隔后的到达时刻有没有落在 10 ms 的格子上。
//!
//! 几种发法：
//! 1. 标准库的非阻塞 UDP，发到回环，发送缓冲默认值、4 MB 各一遍；
//! 2. 同上，发到机器外面一个不回包的地址（默认 `192.0.2.1:9`，文档专用地址段，出了默认路由就被丢；
//!    `PEERDESK_GATE_TARGET` 可改）：包真的过网卡，发送缓冲满不满只在这里看得到；
//! 3. tokio 的 UDP（mio 在 Windows 上用 AFD 轮询模拟“可写”通知）发到机器外面：被挡之后等“可写”等多久；
//! 4. quinn-udp 的发送调用（Windows 上是 USO：一次系统调用交 10 段，产品里 quinn 就是这样发的）发到机器外面；
//! 5. 产品的 QUIC 端点（同一套配置）两个，在回环上连起来，发数据报：quinn 什么时候真的把包交给系统、对面什么时候读到。
//!
//! 另外记：`sleep(1 ms)` 实际睡多久（定时器精度）；Windows 上再记网卡的类型和速率、绑在网卡上的组件有几个是第三方的、
//! QoS 策略有没有限速、系统定时器精度，并试着用 `pktmon` 抓这几串包在每一层驱动的时刻（要管理员权限，没有就只打印
//! 失败原因；`pktmon` 已经有人在用时不碰它）。
//!
//! **量不到的**：闸门在套接字以下（驱动、过滤驱动、机器外面）而又不挡发送调用时，发送端这一头什么都看不出来，
//! 只有 `pktmon` 那一段或者机器外面的接收端能看到。几种发法都干净、`pktmon` 也跑不了时，下一步是经我们的中继绕一圈回来量。
//!
//! 仓库和 CI 日志是公开的，那台机器是产品负责人办公室的：打印的内容里 IPv4 地址和网卡物理地址都抹掉，
//! 网卡型号、网卡名、过滤驱动和 VPN、安全软件的名字一律不打印，只有类别和个数。

use std::collections::BTreeMap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use peerdesk_core::crypto::Policy;
use peerdesk_core::proto::Channel;
use peerdesk_net::{Identity, Link, Node};
use socket2::{Domain, Protocol, Socket, Type};

/// 每种发法、每种包串发多少串。
const BURSTS: usize = 150;
/// 包串的形状：（包数，每包字节）。前一种接近 12-05 实测里被拆开的小帧，后一种是大帧。
const SHAPES: [(usize, usize); 2] = [(8, 1200), (30, 1400)];
/// 两串之间隔多久（微秒，均匀随机）：和 10 ms 互质的范围，起点对格子是随机的。
const GAP_US: (u64, u64) = (20_000, 45_000);
/// 一个包被挡住最多等多久就放弃。
const GIVE_UP: Duration = Duration::from_millis(200);
/// 大的发送缓冲（对照）。
const BIG_BUFFER: usize = 4 << 20;
/// 实测里的格子周期。
const TICK_US: f64 = 10_000.0;
/// 到达间隔超过这么多算“拆开了”（实测的到达时刻精度是 250 µs，这里用同一个门槛）。
const SPLIT_US: u64 = 500;

/// 伪随机数（固定种子，每次跑的间隔序列一样）。
struct Lcg(u64);

impl Lcg {
    fn gap(&mut self) -> Duration {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        Duration::from_micros(GAP_US.0 + (self.0 >> 33) % (GAP_US.1 - GAP_US.0))
    }
}

/// 忙等到某个时刻。不用 `sleep`：定时器精度本身是要量的东西，不能让它决定包串的起点。
fn spin_until(at: Instant) {
    while Instant::now() < at {
        std::hint::spin_loop();
    }
}

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// 包的内容：开头是第几串、串里第几个（小端），其余填零。
fn packet(burst: usize, index: usize, size: usize) -> Vec<u8> {
    let mut p = vec![0u8; size.max(8)];
    p[..4].copy_from_slice(&(burst as u32).to_le_bytes());
    p[4..8].copy_from_slice(&(index as u32).to_le_bytes());
    p
}

fn parse(p: &[u8]) -> Option<(usize, usize)> {
    let burst = u32::from_le_bytes(p.get(..4)?.try_into().ok()?);
    let index = u32::from_le_bytes(p.get(4..8)?.try_into().ok()?);
    Some((burst as usize, index as usize))
}

fn quantile(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    sorted[(pct * (sorted.len() - 1) + 50) / 100]
}

/// “p10/p50/p90/最大”，单位毫秒。
fn spread_ms(mut us: Vec<u64>) -> String {
    if us.is_empty() {
        return "（没有）".to_owned();
    }
    us.sort_unstable();
    let ms = |v: u64| v as f64 / 1000.0;
    format!(
        "{:.2}/{:.2}/{:.2}/{:.2} ms",
        ms(quantile(&us, 10)),
        ms(quantile(&us, 50)),
        ms(quantile(&us, 90)),
        ms(quantile(&us, 100))
    )
}

/// 一组时刻（微秒）对周期 `period_us` 的集中程度：0 是均匀，1 是全落在同一个相位上（Rayleigh 统计量）。
fn lattice(times_us: &[u64], period_us: f64) -> f64 {
    if times_us.is_empty() {
        return 0.0;
    }
    let (mut c, mut s) = (0.0f64, 0.0f64);
    for &t in times_us {
        let phase = std::f64::consts::TAU * (t as f64 % period_us) / period_us;
        c += phase.cos();
        s += phase.sin();
    }
    c.hypot(s) / times_us.len() as f64
}

/// 2–20 ms 里集中程度最高的周期（10 µs 一档）。
fn best_period(times_us: &[u64]) -> (f64, f64) {
    let mut best = (0.0, 0.0);
    for step in 200..=2000u32 {
        let period = f64::from(step) * 10.0;
        let r = lattice(times_us, period);
        if r > best.0 {
            best = (r, period);
        }
    }
    best
}

/// 发送这一头的记录。
#[derive(Default)]
struct SendLog {
    /// 每个包的发送调用用了多久（含被挡住等的时间）。
    call_us: Vec<u64>,
    /// 每串从第一个包开始发到最后一个包发完。
    burst_us: Vec<u64>,
    /// 被挡住的包数；每次挡了多久；每串里第一个被挡的是第几个包（从 0 数）。
    blocked: usize,
    blocked_us: Vec<u64>,
    first_blocked: BTreeMap<usize, usize>,
    /// 等了 [`GIVE_UP`] 还发不出去的包数。
    gave_up: usize,
    /// 别的错误（按错误文字计数）。
    errors: BTreeMap<String, usize>,
}

impl SendLog {
    fn print(&self, name: &str) {
        let mut calls = self.call_us.clone();
        calls.sort_unstable();
        println!(
            "  {name} 发送：{} 个包，每次调用 p50/p99/最大 {}/{}/{} µs；整串发完 p10/p50/p90/最大 {}；\
             被挡 {} 个包（放弃 {}），挡了多久 p10/p50/p90/最大 {}；每串第一个被挡的包（第几个: 串数）{:?}；别的错误 {:?}",
            calls.len(),
            quantile(&calls, 50),
            quantile(&calls, 99),
            quantile(&calls, 100),
            spread_ms(self.burst_us.clone()),
            self.blocked,
            self.gave_up,
            spread_ms(self.blocked_us.clone()),
            self.first_blocked,
            self.errors,
        );
    }
}

/// 一次发送的结果。
enum Sent {
    Ok,
    Blocked,
    Failed(String),
}

fn classify(result: std::io::Result<()>) -> Sent {
    match result {
        Ok(()) => Sent::Ok,
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Sent::Blocked,
        Err(e) => Sent::Failed(format!("{:?}：{e}", e.kind())),
    }
}

/// 发一串：每个包调用 `send` 直到成功，被挡住就原地重试（忙等），记下各项耗时。
fn send_burst(
    log: &mut SendLog,
    burst: usize,
    (count, size): (usize, usize),
    mut send: impl FnMut(&[u8]) -> Sent,
) {
    let start = Instant::now();
    let mut first_blocked = None;
    for index in 0..count {
        let payload = packet(burst, index, size);
        let before = Instant::now();
        let mut blocked_at = None;
        loop {
            match send(&payload) {
                Sent::Ok => break,
                Sent::Blocked => {
                    let since = *blocked_at.get_or_insert_with(Instant::now);
                    first_blocked.get_or_insert(index);
                    if since.elapsed() > GIVE_UP {
                        log.gave_up += 1;
                        break;
                    }
                    std::hint::spin_loop();
                }
                Sent::Failed(why) => {
                    *log.errors.entry(why).or_default() += 1;
                    break;
                }
            }
        }
        if let Some(since) = blocked_at {
            log.blocked += 1;
            log.blocked_us.push(micros(since.elapsed()));
        }
        log.call_us.push(micros(before.elapsed()));
    }
    if let Some(index) = first_blocked {
        *log.first_blocked.entry(index).or_default() += 1;
    }
    log.burst_us.push(micros(start.elapsed()));
}

/// 接收这一头的记录：（第几串，串里第几个，到达时刻）。
type Arrivals = Vec<(usize, usize, u64)>;

fn print_arrivals(name: &str, arrivals: &Arrivals, (count, _): (usize, usize)) {
    let mut by_burst: BTreeMap<usize, Vec<u64>> = BTreeMap::new();
    for &(burst, _, at) in arrivals {
        by_burst.entry(burst).or_default().push(at);
    }
    let (mut spans, mut gaps, mut after_gap) = (Vec::new(), Vec::new(), Vec::new());
    let mut before_gap: BTreeMap<usize, usize> = BTreeMap::new();
    let mut complete = 0;
    for times in by_burst.values_mut() {
        times.sort_unstable();
        complete += usize::from(times.len() == count);
        let (Some(first), Some(last)) = (times.first(), times.last()) else {
            continue;
        };
        spans.push(last - first);
        // 最大的间隔在第几个包之后
        let widest = times
            .windows(2)
            .enumerate()
            .max_by_key(|(_, w)| w[1] - w[0]);
        if let Some((at, w)) = widest {
            if w[1] - w[0] >= SPLIT_US {
                gaps.push(w[1] - w[0]);
                after_gap.push(w[1]);
                *before_gap.entry(at + 1).or_default() += 1;
            }
        }
    }
    let split = gaps.len();
    // 拆开的串太少时格子没有意义（一两个时刻怎么算都“集中”）
    let on_lattice = if split >= 20 {
        let (best_r, best_us) = best_period(&after_gap);
        format!(
            "间隔后的到达时刻对 10 ms 格子的集中程度 {:.2}（0 均匀、1 全在格子上），2–20 ms 里最集中的周期 {:.2} ms（{best_r:.2}）",
            lattice(&after_gap, TICK_US),
            best_us / 1000.0,
        )
    } else {
        "拆开的不到 20 串，不算格子".to_owned()
    };
    println!(
        "  {name} 到达：{BURSTS} 串里收齐 {complete} 串（收到 {} 个包）；跨度 p10/p50/p90/最大 {}；\
         拆开（有 ≥ {:.1} ms 的间隔）{split} 串，间隔 p10/p50/p90/最大 {}，间隔前到了几个包（个数: 串数）{:?}；{on_lattice}",
        arrivals.len(),
        spread_ms(spans),
        SPLIT_US as f64 / 1000.0,
        spread_ms(gaps),
        before_gap,
    );
}

/// 开一个 UDP 端口（IPv4），可选地改发送缓冲；返回端口和系统报的发送缓冲大小。
fn open(bind: SocketAddr, send_buffer: Option<usize>) -> std::io::Result<(UdpSocket, usize)> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.bind(&bind.into())?;
    if let Some(bytes) = send_buffer {
        socket.set_send_buffer_size(bytes)?;
    }
    let _ = socket.set_recv_buffer_size(BIG_BUFFER);
    let size = socket.send_buffer_size()?;
    Ok((socket.into(), size))
}

fn loopback() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

fn any() -> SocketAddr {
    ([0, 0, 0, 0], 0).into()
}

/// 机器外面不回包的地址。
fn outside() -> SocketAddr {
    std::env::var("PEERDESK_GATE_TARGET")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| ([192, 0, 2, 1], 9).into())
}

/// 按节拍发 [`BURSTS`] 串。
fn run_bursts(mut one: impl FnMut(usize)) {
    let mut rng = Lcg(0x1205);
    let mut next = Instant::now();
    for burst in 0..BURSTS {
        spin_until(next);
        one(burst);
        next = Instant::now() + rng.gap();
    }
}

/// 发法 1：标准库的非阻塞 UDP 发到回环，另一个线程收。
fn std_to_loopback(shape: (usize, usize), send_buffer: Option<usize>) {
    let (rx, _) = open(loopback(), None).unwrap();
    let to = rx.local_addr().unwrap();
    rx.set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let (tx, buffer) = open(loopback(), send_buffer).unwrap();
    tx.set_nonblocking(true).unwrap();
    let origin = Instant::now();
    let stop = Arc::new(AtomicBool::new(false));
    let receiver = std::thread::spawn({
        let stop = Arc::clone(&stop);
        move || {
            let mut got = Arrivals::new();
            let mut buf = vec![0u8; 2048];
            while !stop.load(Ordering::Relaxed) {
                if let Ok(n) = rx.recv(&mut buf) {
                    let at = micros(origin.elapsed());
                    got.extend(parse(&buf[..n]).map(|(b, i)| (b, i, at)));
                }
            }
            got
        }
    });
    let mut log = SendLog::default();
    run_bursts(|burst| {
        send_burst(&mut log, burst, shape, |p| {
            classify(tx.send_to(p, to).map(drop))
        });
    });
    std::thread::sleep(Duration::from_millis(300));
    stop.store(true, Ordering::Relaxed);
    let got = receiver.join().unwrap();
    let name = format!("标准库 UDP → 回环（发送缓冲 {buffer} B）");
    log.print(&name);
    print_arrivals(&name, &got, shape);
}

/// 发法 2：标准库的非阻塞 UDP 发到机器外面（没有接收端，只看发送这一头）。
fn std_to_outside(shape: (usize, usize), send_buffer: Option<usize>) {
    let (tx, buffer) = open(any(), send_buffer).unwrap();
    tx.set_nonblocking(true).unwrap();
    let to = outside();
    let mut log = SendLog::default();
    run_bursts(|burst| {
        send_burst(&mut log, burst, shape, |p| {
            classify(tx.send_to(p, to).map(drop))
        });
    });
    log.print(&format!("标准库 UDP → 机器外面（发送缓冲 {buffer} B）"));
}

/// 发法 3：tokio 的 UDP 发到机器外面：被挡之后等“可写”通知。
fn tokio_to_outside(runtime: &tokio::runtime::Runtime, shape: (usize, usize)) {
    let (tx, buffer) = open(any(), None).unwrap();
    tx.set_nonblocking(true).unwrap();
    let to = outside();
    let (blocked, waits, bursts, errors) = runtime.block_on(async move {
        let tx = tokio::net::UdpSocket::from_std(tx).unwrap();
        let (mut blocked, mut waits, mut bursts) = (0usize, Vec::new(), Vec::new());
        let mut errors: BTreeMap<String, usize> = BTreeMap::new();
        let mut rng = Lcg(0x1205);
        let mut next = Instant::now();
        for burst in 0..BURSTS {
            spin_until(next);
            let start = Instant::now();
            for index in 0..shape.0 {
                let payload = packet(burst, index, shape.1);
                loop {
                    match classify(tx.try_send_to(&payload, to).map(drop)) {
                        Sent::Ok => break,
                        Sent::Blocked => {
                            blocked += 1;
                            let since = Instant::now();
                            let woke = tokio::time::timeout(GIVE_UP, tx.writable()).await;
                            waits.push(micros(since.elapsed()));
                            if woke.is_err() {
                                break;
                            }
                        }
                        Sent::Failed(why) => {
                            *errors.entry(why).or_default() += 1;
                            break;
                        }
                    }
                }
            }
            bursts.push(micros(start.elapsed()));
            next = Instant::now() + rng.gap();
        }
        (blocked, waits, bursts, errors)
    });
    println!(
        "  tokio UDP → 机器外面（发送缓冲 {buffer} B）发送：整串发完 p10/p50/p90/最大 {}；被挡 {blocked} 次，\
         等“可写”通知 p10/p50/p90/最大 {}；别的错误 {errors:?}",
        spread_ms(bursts),
        spread_ms(waits),
    );
}

/// 发法 4：quinn-udp 的发送调用（一次交好几段，Windows 上是 USO）发到机器外面。
fn quinn_udp_to_outside(shape: (usize, usize)) {
    let (tx, buffer) = open(any(), None).unwrap();
    let state = match quinn_udp::UdpSocketState::new((&tx).into()) {
        Ok(state) => state,
        Err(e) => {
            println!("  quinn-udp → 机器外面：打不开（{e}）");
            return;
        }
    };
    // quinn 一次最多交 10 段（`MAX_TRANSMIT_SEGMENTS`）
    let segments = state.max_gso_segments().clamp(1, 10);
    let to = outside();
    let mut log = SendLog::default();
    let (count, size) = shape;
    run_bursts(|burst| {
        // 一“包”是一次系统调用交的几段
        let calls = count.div_ceil(segments);
        send_burst(&mut log, burst, (calls, size), |first| {
            let mut batch = Vec::with_capacity(segments * size);
            for _ in 0..segments {
                batch.extend_from_slice(first);
            }
            let transmit = quinn_udp::Transmit {
                destination: to,
                ecn: None,
                contents: &batch,
                segment_size: Some(size),
                src_ip: None,
            };
            classify(state.try_send((&tx).into(), &transmit))
        });
    });
    log.print(&format!(
        "quinn-udp → 机器外面（发送缓冲 {buffer} B，一次调用交 {segments} 段，下面的“包”是一次调用）"
    ));
}

/// 发法 5：产品的 QUIC 端点在回环上连起来发数据报。
fn quic_on_loopback(runtime: &tokio::runtime::Runtime, shape: (usize, usize)) {
    // 端点的发送、关闭都要在运行时的上下文里
    let _inside = runtime.enter();
    let pair = runtime.block_on(async {
        let policy = Policy::recommended();
        let a = Node::bind(loopback(), &Identity::generate()?, &policy)?;
        let b = Node::bind(loopback(), &Identity::generate()?, &policy)?;
        let (tx, rx) = tokio::join!(b.connect(a.local_addr()?, None), a.accept());
        let rx = rx.ok_or_else(|| peerdesk_net::NetError::Closed("端点已关闭".into()))??;
        Ok::<_, peerdesk_net::NetError>((a, b, tx?, rx))
    });
    let (a, b, tx, rx) = match pair {
        Ok(pair) => pair,
        Err(e) => {
            println!("  产品的 QUIC 端点 → 回环：连不上（{e}）");
            return;
        }
    };
    // 等路径 MTU 探测走完再量：包长随它变
    runtime.block_on(tokio::time::sleep(Duration::from_secs(2)));
    let origin = Instant::now();
    let stop = Arc::new(AtomicBool::new(false));
    let receiver = runtime.spawn({
        let stop = Arc::clone(&stop);
        async move {
            let mut got = Arrivals::new();
            while !stop.load(Ordering::Relaxed) {
                if let Ok(Ok((_, payload))) =
                    tokio::time::timeout(Duration::from_millis(100), rx.recv()).await
                {
                    let at = micros(origin.elapsed());
                    got.extend(parse(&payload).map(|(b, i)| (b, i, at)));
                }
            }
            got
        }
    });
    let size = shape.1.min(tx.max_payload());
    let shape = (shape.0, size);
    let mut log = SendLog::default();
    // 交给 QUIC 之后，quinn 过多久才把这一串都交给系统（看它的 UDP 发包计数）
    let mut emitted = Vec::new();
    run_bursts(|burst| {
        let before = tx.quic_stats().udp_sent;
        let start = Instant::now();
        send_burst(&mut log, burst, shape, |p| send_datagram(&tx, p));
        while tx.quic_stats().udp_sent < before + shape.0 as u64 && start.elapsed() < GIVE_UP {
            std::hint::spin_loop();
        }
        emitted.push(micros(start.elapsed()));
    });
    std::thread::sleep(Duration::from_millis(300));
    stop.store(true, Ordering::Relaxed);
    let got = runtime.block_on(receiver).unwrap();
    let stats = tx.quic_stats();
    let name = format!("产品的 QUIC 端点 → 回环（每包 {size} B）");
    log.print(&name);
    println!(
        "  {name} quinn 把整串交给系统 p10/p50/p90/最大 {}；拥塞窗口 {} KB，MTU {}，UDP 发 {} 个，丢 {} 个",
        spread_ms(emitted),
        stats.cwnd / 1024,
        stats.mtu,
        stats.udp_sent,
        stats.lost_packets,
    );
    print_arrivals(&name, &got, shape);
    tx.close("done");
    a.close();
    b.close();
}

fn send_datagram(link: &Link, payload: &[u8]) -> Sent {
    match link.send(Channel::Video, payload) {
        Ok(()) => Sent::Ok,
        Err(e) => Sent::Failed(e.to_string()),
    }
}

/// `sleep(1 ms)` 实际睡了多久：线程的和 tokio 的。
fn timer_precision(runtime: &tokio::runtime::Runtime) {
    let ask = Duration::from_millis(1);
    let thread: Vec<u64> = (0..200)
        .map(|_| {
            let t = Instant::now();
            std::thread::sleep(ask);
            micros(t.elapsed())
        })
        .collect();
    let tokio: Vec<u64> = runtime.block_on(async {
        let mut v = Vec::new();
        for _ in 0..200 {
            let t = Instant::now();
            tokio::time::sleep(ask).await;
            v.push(micros(t.elapsed()));
        }
        v
    });
    println!(
        "  定时器：sleep(1 ms) 实际 p10/p50/p90/最大——线程 {}，tokio {}",
        spread_ms(thread),
        spread_ms(tokio)
    );
}

/// 抹掉一行里的 IPv4 地址（文档专用的 192.0.2.x 留着）和网卡物理地址。
fn redact(line: &str) -> String {
    let is_mac = |t: &str| {
        t.len() == 17
            && t.bytes().enumerate().all(|(i, b)| {
                if i % 3 == 2 {
                    b == b'-' || b == b':'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
    };
    let ipv4_prefix = |t: &str| -> Option<usize> {
        // 开头是不是 a.b.c.d（后面可以跟 .端口、:端口、/前缀）：返回地址占了多少字节
        let mut end = 0;
        for (n, part) in t.split('.').take(4).enumerate() {
            let digits = part.bytes().take_while(u8::is_ascii_digit).count();
            let last = n == 3;
            if digits == 0 || digits > 3 || (!last && digits != part.len()) {
                return None;
            }
            part[..digits].parse::<u8>().ok()?;
            end += digits + usize::from(!last);
            if last {
                return Some(end);
            }
        }
        None
    };
    line.split(' ')
        .map(|token| {
            let core = token.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            if is_mac(core) {
                return token.replace(core, "xx-xx-xx-xx-xx-xx");
            }
            match ipv4_prefix(core) {
                Some(len) if !core.starts_with("192.0.2.") => {
                    token.replace(&core[..len], "x.x.x.x")
                }
                Some(_) | None => token.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn addresses_are_redacted() {
    assert_eq!(
        redact("IP 192.168.1.23.51234 > 192.0.2.1.9: UDP, length 1200"),
        "IP x.x.x.x.51234 > 192.0.2.1.9: UDP, length 1200"
    );
    assert_eq!(
        redact("00-1A-2B-3C-4D-5E > aa:bb:cc:dd:ee:ff, 10.0.0.7/24 03:32:30.881 1.5 ms"),
        "xx-xx-xx-xx-xx-xx > xx-xx-xx-xx-xx-xx, x.x.x.x/24 03:32:30.881 1.5 ms"
    );
}

#[test]
fn lattice_tells_a_tick_from_noise() {
    // 落在 10 ms 格子上（带 ±0.3 ms 的抖动）的时刻：集中程度接近 1，最集中的周期是 10 ms
    let mut rng = Lcg(7);
    let jitter = |rng: &mut Lcg| micros(rng.gap()) % 600;
    let ticks: Vec<u64> = (0..200u64)
        .map(|k| k * 30_000 + 4_000 + jitter(&mut rng))
        .collect();
    assert!(lattice(&ticks, TICK_US) > 0.95);
    // 10 ms 的格子对它的约数（5 ms、2.5 ms、2 ms）也集中，所以只要求找到的周期不比 10 ms 差
    assert!(best_period(&ticks).0 >= lattice(&ticks, TICK_US));
    // 均匀的时刻：集中程度低
    let uniform: Vec<u64> = (0..200u64)
        .map(|k| k * 30_000 + micros(rng.gap()))
        .collect();
    assert!(lattice(&uniform, TICK_US) < 0.3);
}

/// 跑一条命令，打印它的输出（抹掉地址，最多 `limit` 行）。
#[cfg(windows)]
fn show(title: &str, program: &str, args: &[&str], limit: usize) -> bool {
    println!("  —— {title}");
    match std::process::Command::new(program).args(args).output() {
        Ok(out) => {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            for line in lines.iter().take(limit) {
                println!("    {}", redact(line.trim_end()));
            }
            if lines.len() > limit {
                println!("    （还有 {} 行没打印）", lines.len() - limit);
            }
            out.status.success()
        }
        Err(e) => {
            println!("    跑不了：{e}");
            false
        }
    }
}

#[cfg(windows)]
fn powershell(title: &str, script: &str, limit: usize) {
    let script = format!(
        "[Console]::OutputEncoding=[Text.Encoding]::UTF8; & {{ {script} }} | Out-String -Width 220"
    );
    show(
        title,
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", &script],
        limit,
    );
}

/// 网卡和绑在上面的组件，只打印类别和个数：仓库和 CI 日志是公开的，那是产品负责人办公室的机器，
/// 网卡型号、网卡的名字（VPN 常把自己的名字写在里面）、过滤驱动和安全软件的名字都不能出现。
/// - 网卡按序号叫，只说类型（Wi-Fi、以太网、虚拟）、状态、速率、是不是默认路由走的那块；
/// - 绑定的组件（协议、客户端、NDIS 过滤驱动都在里面）只数个数，按组件编号是不是 `ms_` 开头分成系统自带和第三方；
///   系统自带的 QoS 数据包计划程序（`ms_pacer`，能限速）单独说开没开；
/// - 默认路由那块网卡再列和发包有关的高级属性（属性名是通用的：中断合并、分段卸载、节能、流控）；
/// - QoS 策略只说有几条、几条设了限速。
///
/// 看不到的：WFP 的过滤（安全软件常用，不绑在网卡上）要管理员权限才列得出来，这里不查。
#[cfg(windows)]
const MACHINE_SCRIPT: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
$def = (Get-NetRoute -DestinationPrefix '0.0.0.0/0' | Sort-Object { $_.RouteMetric + $_.InterfaceMetric } | Select-Object -First 1).InterfaceIndex
$i = 0
foreach ($a in (Get-NetAdapter | Sort-Object InterfaceIndex)) {
  $i++
  $kind = if ($a.Virtual) { '虚拟' } elseif ($a.PhysicalMediaType -match '802\.11') { 'Wi-Fi' } elseif ($a.PhysicalMediaType -match '802\.3') { '以太网' } else { '其他' }
  $isDef = $a.InterfaceIndex -eq $def
  $b = @(Get-NetAdapterBinding -Name $a.Name | Where-Object Enabled)
  $ms = @($b | Where-Object { $_.ComponentID -like 'ms_*' }).Count
  $pacer = @($b | Where-Object { $_.ComponentID -eq 'ms_pacer' }).Count
  "网卡 $i：$kind，状态 $($a.Status)，速率 $($a.LinkSpeed)，默认路由走它：$(if ($isDef) { '是' } else { '否' })；开着的绑定 $($b.Count) 个（系统自带 $ms 个，第三方 $($b.Count - $ms) 个）；系统的 QoS 数据包计划程序：$(if ($pacer) { '开' } else { '关' })"
  if ($isDef) {
    Get-NetAdapterAdvancedProperty -Name $a.Name | Where-Object { $_.DisplayName -match 'Interrupt|Offload|Green|Energy|Flow|Segment|中断|卸载|节能|流控|分段' } | ForEach-Object { "    $($_.DisplayName)：$($_.DisplayValue)" }
  }
}
$q = @(Get-NetQosPolicy)
"QoS 策略 $($q.Count) 条，其中设了限速的 $(@($q | Where-Object { $_.ThrottleRateActionBitsPerSecond -gt 0 }).Count) 条"
"#;

/// 系统定时器精度（`NtQueryTimerResolution`，100 ns 为单位：最粗、最细、现在）。
#[cfg(windows)]
const TIMER_SCRIPT: &str = r#"
$s = '[DllImport("ntdll.dll")] public static extern int NtQueryTimerResolution(out uint a, out uint b, out uint c);'
$t = Add-Type -MemberDefinition $s -Name Timer -Namespace PeerDeskGate -PassThru
[uint32]$a = 0; [uint32]$b = 0; [uint32]$c = 0
[void]$t::NtQueryTimerResolution([ref]$a, [ref]$b, [ref]$c)
"$a $b $c"
"#;

/// Windows：网卡、绑定的组件、QoS 策略（都只有类别和个数）、定时器精度。
#[cfg(windows)]
fn machine() {
    powershell(
        "网卡和绑定的组件（只有类别和个数，不打印名字）",
        MACHINE_SCRIPT,
        80,
    );
    powershell(
        "系统定时器精度（100 ns 为单位：最粗、最细、现在）",
        TIMER_SCRIPT,
        5,
    );
}

/// 跑一条 `pktmon` 命令，返回（成功没有，输出里非空的行数）。不打印输出：里面可能有别人的过滤条件。
#[cfg(windows)]
fn pktmon_lines(args: &[&str]) -> (bool, usize) {
    match std::process::Command::new("pktmon").args(args).output() {
        Ok(out) => (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|l| !l.trim().is_empty())
                .count(),
        ),
        Err(_) => (false, 0),
    }
}

/// Windows：用 `pktmon` 抓几串发到机器外面的包在每一层驱动的时刻（要管理员权限）。
///
/// 不动不是自己建的东西：`pktmon` 已经在抓、或者已经有过滤条件（别人在用）时整段跳过。`pktmon` 去掉过滤条件
/// 只有“全部去掉”这一条命令，所以只有开始时一条都没有，结束时去掉的才只是我们加的那条。
/// 只打印每个包经过每一层的那些行（层用编号表示）；各层的名字清单（`pktmon comp list`）里有网卡型号和
/// 过滤驱动的名字，不打印。哪两层之间隔了一拍看得出来，编号对应哪个驱动要在那台机器上自己查。
#[cfg(windows)]
fn packet_monitor() {
    println!("  —— pktmon：包经过每一层驱动的时刻");
    // 没在抓的时候 `pktmon status` 只有一行“没有在运行”；一条过滤条件都没有时 `pktmon filter list` 也只有一行。
    // 多于一行就当成有人在用（宁可少量这一段）。
    let (status_ok, status_lines) = pktmon_lines(&["status"]);
    if !status_ok {
        println!("    pktmon 用不了（多半是没有管理员权限），这一段跳过");
        return;
    }
    if status_lines > 1 {
        println!("    pktmon 已经在抓包（不是我们开的），这一段跳过");
        return;
    }
    let (list_ok, list_lines) = pktmon_lines(&["filter", "list"]);
    if !list_ok || list_lines > 1 {
        println!("    pktmon 里已经有过滤条件（不是我们加的）或者列不出来，这一段跳过");
        return;
    }
    let (tx, _) = open(any(), None).unwrap();
    tx.set_nonblocking(true).unwrap();
    let port = tx.local_addr().unwrap().port().to_string();
    let dir = std::env::temp_dir();
    let etl = dir.join("peerdesk-gate.etl");
    let txt = dir.join("peerdesk-gate.txt");
    let (etl_s, txt_s) = (etl.to_string_lossy(), txt.to_string_lossy());
    // 只抓这个端口的 UDP，每个包只留前 64 字节
    let (added, _) = pktmon_lines(&["filter", "add", "peerdesk-gate", "-t", "UDP", "-p", &port]);
    if !added {
        println!("    加不上过滤条件，这一段跳过");
        return;
    }
    let (started, _) = pktmon_lines(&["start", "-c", "--pkt-size", "64", "-f", &etl_s]);
    if started {
        let to = outside();
        let mut log = SendLog::default();
        let mut rng = Lcg(0x1205);
        for burst in 0..5 {
            send_burst(&mut log, burst, SHAPES[0], |p| {
                classify(tx.send_to(p, to).map(drop))
            });
            std::thread::sleep(rng.gap());
        }
        std::thread::sleep(Duration::from_millis(200));
        let _ = pktmon_lines(&["stop"]);
        let (converted, _) = pktmon_lines(&["etl2txt", &etl_s, "-o", &txt_s]);
        if converted {
            println!("    5 串 8×1200 B 的包（Component 后面是层的编号）：");
            let text = std::fs::read(&txt).unwrap_or_default();
            for line in String::from_utf8_lossy(&text).lines().take(600) {
                println!("    {}", redact(line.trim_end()));
            }
        } else {
            println!("    抓到了但转不成文字（这个版本的 pktmon 没有 etl2txt）");
        }
    } else {
        println!("    开始不了（这个版本的 pktmon 可能不认这些参数）");
    }
    // 开始时一条过滤条件都没有，这里去掉的只有我们加的那条
    let _ = pktmon_lines(&["filter", "remove"]);
    let _ = std::fs::remove_file(&etl);
    let _ = std::fs::remove_file(&txt);
}

#[test]
#[ignore = "测量用，约 2 分钟，会往机器外面一个不回包的地址发约 30 MB 的包：cargo test --release -p peerdesk-e2e --test hw_quality send_gate -- --ignored --nocapture"]
fn where_is_the_send_gate() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    println!(
        "发送闸门（每种发法 {BURSTS} 串，机器外面的地址 {}）：",
        outside()
    );
    timer_precision(&runtime);
    #[cfg(windows)]
    machine();
    for shape in SHAPES {
        println!("包串 {}×{} B：", shape.0, shape.1);
        std_to_loopback(shape, None);
        std_to_loopback(shape, Some(BIG_BUFFER));
        std_to_outside(shape, None);
        std_to_outside(shape, Some(BIG_BUFFER));
        tokio_to_outside(&runtime, shape);
        quinn_udp_to_outside(shape);
        quic_on_loopback(&runtime, shape);
    }
    #[cfg(windows)]
    packet_monitor();
}
