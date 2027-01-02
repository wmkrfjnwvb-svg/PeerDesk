//! 诊断日志：每个模块每秒一行（平均值 / 最大值），加上各模块的决定和原因。
//!
//! 为什么：2026-11-25 用户实测画面糊、帧率低，原来的日志只有一行汇总，
//! 看不出是采集、编码、码率估计、发送、网络还是接收端的哪一步出的问题，也看不出模块之间怎么互相影响
//! （编码慢 → 帧率降 → 每帧预算变大 → 大帧突发丢包 → 码率估计降到底）。
//! 这里只负责汇总和格式化（可以单独测试），数据由被控端、控制端的会话循环交进来。

use peerdesk_core::video::{EncodeTiming, InputPath};

use crate::node::QuicStats;

/// 一个量在这一秒里的总和、最大值、次数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stat {
    sum: u64,
    max: u64,
    n: u64,
}

impl Stat {
    /// 记一个值。
    pub fn add(&mut self, v: u64) {
        self.sum = self.sum.saturating_add(v);
        self.max = self.max.max(v);
        self.n = self.n.saturating_add(1);
    }

    /// 次数。
    #[must_use]
    pub const fn count(&self) -> u64 {
        self.n
    }

    /// 平均值（没有值时为 0）。
    #[must_use]
    pub fn avg(&self) -> u64 {
        self.sum.checked_div(self.n).unwrap_or(0)
    }

    /// 最大值。
    #[must_use]
    pub const fn max(&self) -> u64 {
        self.max
    }

    /// 微秒写成“平均/最大 ms”（保留一位小数）。
    #[must_use]
    pub fn ms(&self) -> String {
        format!("{}/{}", tenth_ms(self.avg()), tenth_ms(self.max))
    }
}

/// 会话循环里的同步操作。单次常常不足 1 µs，聚合时保留纳秒。
/// 计入被抢占的时间，不含等待下一份数据报或定时器的时间。
#[cfg(feature = "media")]
#[derive(Default)]
pub(crate) struct WorkTime(Stat);

#[cfg(feature = "media")]
impl WorkTime {
    /// 复用已量过的单次耗时，分类记录时不再次读时钟。
    pub(crate) fn record_ns(&mut self, ns: u64) {
        self.0.add(ns);
    }

    pub(crate) fn measure<T>(&mut self, work: impl FnOnce() -> T) -> T {
        self.measure_timed(work).0
    }

    /// 单次样本和每秒汇总使用同一对时间戳。
    pub(crate) fn measure_timed<T>(&mut self, work: impl FnOnce() -> T) -> (T, u64) {
        let start = std::time::Instant::now();
        let result = work();
        let ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.record_ns(ns);
        (result, ns)
    }
}

#[cfg(feature = "media")]
impl std::fmt::Display for WorkTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.count() == 0 {
            return f.write_str("0/NA/NA");
        }
        write!(f, "{}/{}/{}", self.0.count(), self.0.avg(), self.0.max())
    }
}

/// 微秒写成毫秒，一位小数。
#[must_use]
pub fn tenth_ms(us: u64) -> String {
    let tenths = (us + 50) / 100;
    format!("{}.{}", tenths / 10, tenths % 10)
}

/// 十分之一毫秒（可以为负，例如延迟趋势在下降）写成“-1.5”这样的毫秒。
#[must_use]
pub fn signed_tenths(v: i32) -> String {
    let a = v.unsigned_abs();
    format!("{}{}.{}", if v < 0 { "-" } else { "" }, a / 10, a % 10)
}

/// 被控端编码这一秒的汇总。
#[derive(Debug, Clone, Default)]
pub struct EncodeWindow {
    /// 编码线程处理一个任务的总时间（含转换、缩放、编码、等硬件交帧）。
    total: Stat,
    scale: Stat,
    convert: Stat,
    encode: Stat,
    bytes: Stat,
    keys: Vec<&'static str>,
    hardware: Option<bool>,
    /// 画面怎么交到编码器手里（“准备画面”量的是哪一步）。
    input: Option<InputPath>,
    size: (u16, u16),
    /// 出的帧的 QP（软件编码是我们给的，硬件编码是码流里读的）。
    qps: Vec<u8>,
    /// 出的帧里填充数据的字节数。
    filler: u64,
    /// 出的帧的预算合计（和 `bytes` 的合计比，看预算用了多少）。
    budget: u64,
    /// 给硬件编码器设属性（码率、QP）失败的次数。
    set_failures: u64,
    submissions: u64,
    empty: u64,
    older: u64,
    polls: u64,
    waiting: Stat,
}

impl EncodeWindow {
    /// 记一次编码任务。`bytes` 是编出来的帧大小（这次没有出帧时为 `None`）。
    pub fn add(&mut self, took_us: u64, t: &EncodeTiming, bytes: Option<usize>) {
        self.total.add(took_us);
        match (t.submitted, t.completed) {
            (Some(id), output) => {
                self.submissions += 1;
                self.empty += u64::from(output.is_none());
                self.older += u64::from(output.is_some_and(|old| old != id));
                self.waiting.add(t.wait_us);
            }
            (None, Some(_)) => self.polls += 1,
            (None, None) => {}
        }
        if t.width > 0 {
            self.scale.add(t.scale_us);
            self.convert.add(t.convert_us);
            self.encode.add(t.encode_us);
            self.hardware = Some(t.hardware);
            self.input = Some(t.input);
            self.size = (t.width, t.height);
        }
        if let Some(b) = bytes {
            self.bytes.add(u64::try_from(b).unwrap_or(u64::MAX));
            self.qps.extend(t.qp);
            self.filler = self.filler.saturating_add(u64::from(t.filler_bytes));
            self.budget = self.budget.saturating_add(u64::from(t.budget_bytes));
        }
        self.set_failures = self.set_failures.saturating_add(u64::from(t.set_failures));
        if !t.key_reason.is_empty() {
            self.keys.push(t.key_reason);
        }
    }

    /// 这一秒的一行；这一秒没有编码任务时为 `None`。取完清零。
    pub fn take_line(&mut self) -> Option<String> {
        if self.total.count() == 0 {
            return None;
        }
        let mut w = std::mem::take(self);
        // 画质这一段（docs/research/H-hw-encoder-quality.md）：QP 中位数和最大值、预算用了多少、填充数据、设属性失败
        w.qps.sort_unstable();
        let qp = w.qps.get(w.qps.len() / 2).zip(w.qps.last()).map_or_else(
            || "QP 读不出".to_owned(),
            |(mid, max)| format!("QP {mid}/{max}"),
        );
        let used = w
            .bytes
            .avg()
            .saturating_mul(w.bytes.count())
            .saturating_mul(100)
            .checked_div(w.budget)
            .map_or_else(|| "—".to_owned(), |p| format!("{p}%"));
        let yes_no = |v: Option<bool>, yes: &str, no: &str| match v {
            Some(true) => yes.to_owned(),
            Some(false) => no.to_owned(),
            None => "—".to_owned(),
        };
        let keys = if w.keys.is_empty() {
            "无".to_owned()
        } else {
            w.keys.join("、")
        };
        let callback = if w.submissions + w.polls > 0 {
            format!(
                " vt_jobs={} vt_no_output={} vt_older={} vt_poll_output={} vt_worker_wait_ms={}",
                w.submissions,
                w.empty,
                w.older,
                w.polls,
                w.waiting.ms()
            )
        } else {
            String::new()
        };
        // “准备画面”是交给编码器之前的那一步，是什么看后面的交法：CPU 转颜色、显卡画面读回内存，或在显卡上拷给编码器
        Some(format!(
            "编码 任务 {} 次（其中转换并编码 {} 次）：总耗时 {} ms，缩放 {} ms，准备画面 {} ms，编码器 {} ms；\
             出帧 {} 个，帧大小 {}/{} KB；尺寸 {}×{}，{}，{}；关键帧 {} 个（{}）；\
             {qp}，用了预算的 {used}，填充数据 {} B，设属性失败 {} 次{callback}",
            w.total.count(),
            w.encode.count(),
            w.total.ms(),
            w.scale.ms(),
            w.convert.ms(),
            w.encode.ms(),
            w.bytes.count(),
            w.bytes.avg() / 1024,
            w.bytes.max() / 1024,
            w.size.0,
            w.size.1,
            yes_no(w.hardware, "硬件编码", "软件编码"),
            w.input.map_or("—", InputPath::describe),
            w.keys.len(),
            keys,
            w.filler,
            w.set_failures,
        ))
    }
}

/// QUIC 层这一秒的变化：应用交了多少、QUIC 实际发了多少（差的是还排在发送缓冲里的，加上缓冲满了被挤掉的；
/// 库不单独报后者，所以另写此刻还排着多少）、
/// 收到多少、应用读了多少（差的是读得慢被丢的）、QUIC 判定网络丢了多少。
/// 末尾是套接字读到的包：对端发了而这里是 0，就是包没到本机；读到了却没交给这条连接，是 QUIC 没认出来。
#[must_use]
pub fn quic_line(prev: &QuicStats, now: &QuicStats) -> String {
    let d = |a: u64, b: u64| b.saturating_sub(a);
    format!(
        "QUIC 应用交出 {} 个数据报，实际发出 {}（没发出约 {}，超 MTU {}，此刻还排着 {} KB）；收到 {}，应用读走 {}；\
         网络丢包 {} 个（{} KB），拥塞事件 {} 次，拥塞窗口 {} KB，UDP 发 {} 收 {}，MTU {}；\
         套接字读到 {} 个（{} KB），对端地址来的 {} 个，没认出的约 {} 个，解开 {} 帧",
        d(prev.app_sent, now.app_sent),
        d(prev.datagram_frames_sent, now.datagram_frames_sent),
        d(prev.app_sent, now.app_sent)
            .saturating_sub(d(prev.datagram_frames_sent, now.datagram_frames_sent))
            .saturating_sub(d(prev.app_too_large, now.app_too_large)),
        d(prev.app_too_large, now.app_too_large),
        now.queued_bytes / 1024,
        d(prev.datagram_frames_received, now.datagram_frames_received),
        d(prev.app_read, now.app_read),
        d(prev.lost_packets, now.lost_packets),
        d(prev.lost_bytes, now.lost_bytes) / 1024,
        d(prev.congestion_events, now.congestion_events),
        now.cwnd / 1024,
        d(prev.udp_sent, now.udp_sent),
        d(prev.udp_received, now.udp_received),
        now.mtu,
        d(prev.socket_packets, now.socket_packets),
        d(prev.socket_bytes, now.socket_bytes) / 1024,
        d(prev.peer_packets, now.peer_packets),
        d(prev.peer_packets, now.peer_packets)
            .saturating_sub(d(prev.udp_received, now.udp_received)),
        d(prev.frames_received, now.frames_received),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_average_and_max() {
        let mut s = Stat::default();
        assert_eq!((s.avg(), s.max(), s.ms()), (0, 0, "0.0/0.0".to_owned()));
        s.add(1_000);
        s.add(3_050);
        assert_eq!((s.count(), s.avg(), s.max()), (2, 2_025, 3_050));
        assert_eq!(s.ms(), "2.0/3.1");
        assert_eq!(tenth_ms(149), "0.1");
        assert_eq!(
            (signed_tenths(-15), signed_tenths(32)),
            ("-1.5".to_owned(), "3.2".to_owned())
        );
    }

    #[test]
    fn async_jobs_count_previous_and_polled_results_separately() {
        let mut w = EncodeWindow::default();
        for (submitted, completed) in [(Some(10), None), (Some(11), Some(10)), (None, Some(11))] {
            w.add(
                8000,
                &EncodeTiming {
                    submitted,
                    completed,
                    ..EncodeTiming::default()
                },
                completed.map(|_| 32),
            );
        }
        assert!(w
            .take_line()
            .unwrap()
            .contains("vt_jobs=2 vt_no_output=1 vt_older=1 vt_poll_output=1"));
        assert!(w.take_line().is_none());
    }

    #[test]
    fn encode_window_line() {
        let mut w = EncodeWindow::default();
        assert!(w.take_line().is_none(), "这一秒没有编码");
        let t = EncodeTiming {
            scale_us: 30_000,
            convert_us: 20_000,
            encode_us: 10_000,
            wait_us: 0,
            input: InputPath::Cpu,
            dropped: false,
            hardware: true,
            nv12_direct: false,
            width: 1872,
            height: 1170,
            key_reason: "控制端窗口大小变了",
            qp: Some(31),
            filler_bytes: 500,
            budget_bytes: 200 * 1024,
            set_failures: 1,
            ..EncodeTiming::default()
        };
        w.add(65_000, &t, Some(80 * 1024));
        // 只取硬件攒着的帧（没有转换）；设属性失败不出帧也要算
        w.add(
            1_000,
            &EncodeTiming {
                set_failures: 2,
                ..EncodeTiming::default()
            },
            None,
        );
        let line = w.take_line().unwrap();
        for part in [
            "任务 2 次（其中转换并编码 1 次）",
            "缩放 30.0/30.0 ms",
            "准备画面 20.0/20.0 ms",
            "编码器 10.0/10.0 ms",
            "出帧 1 个，帧大小 80/80 KB",
            "尺寸 1872×1170，硬件编码，CPU 转换颜色",
            "关键帧 1 个（控制端窗口大小变了）",
            "QP 31/31，用了预算的 40%，填充数据 500 B，设属性失败 3 次",
        ] {
            assert!(line.contains(part), "{part} 不在：{line}");
        }
        assert!(w.take_line().is_none(), "取完清零");
        let mut soft = EncodeWindow::default();
        soft.add(
            5_000,
            &EncodeTiming {
                width: 2,
                height: 2,
                nv12_direct: true,
                input: InputPath::Readback,
                ..EncodeTiming::default()
            },
            None,
        );
        let line = soft.take_line().unwrap();
        assert!(
            line.contains("软件编码，显卡画面读回内存再交")
                && line.contains("关键帧 0 个（无）")
                && line.contains("QP 读不出，用了预算的 —"),
            "{line}"
        );
        // 显卡上拷给编码器：“准备画面”是拷贝的时间，后面写明是这条路
        let mut copy = EncodeWindow::default();
        copy.add(
            6_000,
            &EncodeTiming {
                width: 2,
                height: 2,
                convert_us: 300,
                nv12_direct: true,
                hardware: true,
                input: InputPath::GpuCopy,
                ..EncodeTiming::default()
            },
            None,
        );
        let line = copy.take_line().unwrap();
        assert!(
            line.contains("准备画面 0.3/0.3 ms")
                && line.contains("硬件编码，显卡画面在显卡上拷给编码器"),
            "{line}"
        );
        let mut empty = EncodeWindow::default();
        empty.add(1, &EncodeTiming::default(), None);
        assert!(empty.take_line().unwrap().contains("尺寸 0×0，—，—"));
    }

    #[test]
    fn quic_line_shows_where_datagrams_went() {
        let prev = QuicStats::default();
        let now = QuicStats {
            app_sent: 100,
            app_too_large: 2,
            datagram_frames_sent: 90,
            datagram_frames_received: 80,
            app_read: 75,
            lost_packets: 5,
            lost_bytes: 6_000,
            congestion_events: 1,
            cwnd: 64 * 1024,
            udp_sent: 95,
            udp_received: 85,
            mtu: 1200,
            socket_packets: 100,
            socket_bytes: 50 * 1024,
            peer_packets: 92,
            queued_bytes: 3 * 1024,
            frames_received: 88,
        };
        let line = quic_line(&prev, &now);
        for part in [
            "应用交出 100 个数据报，实际发出 90（没发出约 8，超 MTU 2，此刻还排着 3 KB）",
            "收到 80，应用读走 75",
            "网络丢包 5 个（5 KB），拥塞事件 1 次，拥塞窗口 64 KB",
            "MTU 1200；套接字读到 100 个（50 KB），对端地址来的 92 个，没认出的约 7 个，解开 88 帧",
        ] {
            assert!(line.contains(part), "{part} 不在：{line}");
        }
    }
}

#[cfg(all(test, feature = "media"))]
#[test]
fn synchronous_work_preserves_result_and_distinguishes_missing_samples() {
    let mut work = WorkTime::default();
    assert_eq!(work.to_string(), "0/NA/NA");
    let failure: Result<(), u8> = work.measure(|| Err(7));
    assert_eq!(failure, Err(7));
    assert_eq!(work.0.count(), 1);
    assert_eq!(work.0.avg(), work.0.max());
    let completed = std::mem::take(&mut work);
    assert!(completed.to_string().starts_with("1/"));
    assert_eq!(work.to_string(), "0/NA/NA");
    let (value, elapsed) = work.measure_timed(|| 23);
    assert_eq!(value, 23);
    assert_eq!(work.to_string(), format!("1/{elapsed}/{elapsed}"));
    let mut subset = WorkTime::default();
    subset.record_ns(elapsed);
    assert_eq!(subset.to_string(), work.to_string());
    subset.record_ns(0);
    assert_eq!(subset.to_string(), format!("2/{}/{elapsed}", elapsed / 2));
    assert_eq!(work.0.count(), 1);
}
