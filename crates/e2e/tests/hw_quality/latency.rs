//! 测量用（Windows，不进默认测试）：Media Foundation 编码器的**编码延迟**——交进去的一帧多久、晚几帧才交出来。
//!
//! 为什么（2026-11-29 办公室 Quick Sync 实测，`hw_quality` 场景 C 连续滚动 20 Mbps）：Quick Sync 的 QP 中位 27、
//! PSNR 只有 13.7 dB，系统自带的软件 MFT（同步）QP 24、PSNR 40.3 dB。QP 差不多、PSNR 差这么多，最可能是硬件编码器
//! 交出来的是之前的帧（画面在滚，晚一帧就整幅错开）。这对产品就是每次操作多一帧以上的延迟。先量清楚，不改编码逻辑。
//!
//! 量的是产品的 `MfEncoder`（`peerdesk_media::MfLatencyProbe` 只是让交出的帧带上样本时间）：交帧时同样等编码器要输入，
//! 交完同样最多等 20 ms（`OUTPUT_WAIT`），一次只交出一个帧。每帧记交进去的时刻和样本时间，每个交出的帧按样本时间
//! （`GetSampleTime`）对回是哪一帧，记下拿到的时刻。Chrome 也是按样本时间对输出的
//! （`media_foundation_video_encode_accelerator_win.cc` 取输出时比较 `GetSampleTime`，跳过的当成编码器内部丢了）。
//!
//! 两种节奏，硬件编码器和系统自带的软件 MFT 各跑一遍：
//! - **每拍都交**（60 Hz，滚动的画面）：像产品一样只在交帧时取（`encode` 一次只交出一个帧，不另外问），看稳定下来
//!   之后晚几帧。交完最后一帧再看还攒着几帧：只问（不交帧）多久出来，还是要排空才出来。
//! - **隔 500 ms 交一帧**（打两个字，模拟点一下等画面）：交完每 1 ms 问一次，看这一帧是 `encode` 当次就交出来、
//!   不交帧也会自己出来（多久），还是问 300 ms 都不出、要排空才出来。最要紧的是这一种：交了一帧之后没有下一帧时，
//!   用户等的就是它。
//!
//! 只量不判（没有门槛）。运行：`cargo test --release -p peerdesk-e2e --test hw_quality encode_latency -- --ignored --nocapture`。

use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use peerdesk_e2e::{Action, RealisticDesktop};
use peerdesk_media::{EncodedSample, MfLatencyProbe};

use super::{quantile, size_from_env, FPS};

/// 每拍都交时交多少帧（2 秒）。
const TICK_FRAMES: usize = 120;
/// 每拍都交时轮着用的画面数（滚动，每帧都变；事先转好 NV12，不占交帧的时间）。
const RING: usize = 24;
/// 隔一阵交一帧时交多少帧。
const SPARSE_FRAMES: usize = 10;
/// 隔多久交一帧。
const SPARSE_GAP: Duration = Duration::from_millis(500);
/// 不交帧、只问的时候最多问多久（之后排空）。
const ASK_FOR: Duration = Duration::from_millis(300);
/// 码率（20 Mbps，和场景 C 一样；质量模式下编码器不看它）。
const BPS: u64 = 20_000_000;

/// 交出的帧是怎么拿到的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    /// 交这一帧的那次 `encode` 当次就交出来了。
    SameCall,
    /// 之后交别的帧时 `encode` 交出来的。
    LaterCall,
    /// 不交帧、只问（`poll`）问到的：编码器自己交出来的。
    Asked,
    /// 排空之后才交出来。
    Drained,
}

/// 交出来的一帧，对回之后。
struct Seen {
    /// 第几帧。
    index: usize,
    /// 交进去（开始调 `encode`）到拿到的毫秒数。
    ms: f64,
    /// 拿到它的时候，它后面又交了几帧（晚了几帧）。
    late: usize,
    how: How,
}

/// 交进去的帧和交出来的帧的账。
#[derive(Default)]
struct Ledger {
    /// 样本时间 → （第几帧，开始交它的时刻）。
    sent: HashMap<i64, (usize, Instant)>,
    /// 最近交进去的是第几帧。
    last: usize,
    seen: Vec<Seen>,
    /// 交出来的帧对不上样本时间（编码器没带时间，或者带的不是我们给的）。
    unmatched: usize,
    /// 编码器没收的帧（`MF_E_NOTACCEPTING`）。
    rejected: usize,
    /// 每次 `encode` 本身用的毫秒数。
    calls: Vec<f64>,
}

impl Ledger {
    /// 交一帧，记下它的样本时间和 `encode` 当次交出的帧。返回当次交出的是不是这一帧。
    fn encode(&mut self, enc: &mut MfLatencyProbe, index: usize, nv12: &[u8]) -> bool {
        let at = Instant::now();
        let (time, got) = enc.encode(nv12, BPS, index == 0).unwrap();
        self.calls.push(ms_since(at));
        match time {
            Some(t) => {
                let _ = self.sent.insert(t, (index, at));
                self.last = index;
            }
            None => self.rejected += 1,
        }
        got.is_some_and(|s| {
            let how = if time.is_some() && s.time == time {
                How::SameCall
            } else {
                How::LaterCall
            };
            self.take(&s, how) == Some(index)
        })
    }

    /// 记下交出来的一帧，返回它是第几帧（对不上时为 `None`）。
    fn take(&mut self, s: &EncodedSample, how: How) -> Option<usize> {
        let Some((index, at)) = s.time.and_then(|t| self.sent.get(&t)).copied() else {
            self.unmatched += 1;
            return None;
        };
        self.seen.push(Seen {
            index,
            ms: ms_since(at),
            late: self.last.saturating_sub(index),
            how,
        });
        Some(index)
    }

    /// 不交帧，每 1 ms 问一次，问 `limit` 那么久或者问到第 `want` 帧为止。返回问到没有。
    fn ask(&mut self, enc: &mut MfLatencyProbe, limit: Duration, want: Option<usize>) -> bool {
        let started = Instant::now();
        while started.elapsed() < limit {
            match enc.poll().unwrap() {
                Some(s) => {
                    if self.take(&s, How::Asked).is_some_and(|i| Some(i) == want) {
                        return true;
                    }
                }
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        false
    }

    /// 排空，把交出来的都取走。返回里面有没有第 `want` 帧。
    fn drain(&mut self, enc: &mut MfLatencyProbe, want: Option<usize>) -> bool {
        enc.drain().unwrap();
        let mut found = false;
        while let Some(s) = enc.poll().unwrap() {
            found |= self.take(&s, How::Drained).is_some_and(|i| Some(i) == want);
        }
        found
    }

    fn of(&self, how: &[How]) -> Vec<&Seen> {
        self.seen.iter().filter(|s| how.contains(&s.how)).collect()
    }
}

fn ms_since(at: Instant) -> f64 {
    at.elapsed().as_secs_f64() * 1000.0
}

/// p50 / p90 / 最大（毫秒）。
fn spread(v: &[f64]) -> String {
    if v.is_empty() {
        return "—".to_owned();
    }
    let max = v.iter().copied().fold(0.0, f64::max);
    format!(
        "{:.1} / {:.1} / {:.1} ms",
        quantile(v.to_vec(), 50),
        quantile(v.to_vec(), 90),
        max
    )
}

fn percent(part: usize, whole: usize) -> String {
    format!("{:.0}%", part as f64 * 100.0 / whole.max(1) as f64)
}

/// 每拍都交（60 Hz），像产品一样只在交帧时取；交完最后一帧再看还攒着的。
fn every_tick(enc: &mut MfLatencyProbe, ring: &[Vec<u8>]) -> String {
    let mut book = Ledger::default();
    let mut same = 0;
    let started = Instant::now();
    for (i, nv12) in ring.iter().cycle().take(TICK_FRAMES).enumerate() {
        let due = Duration::from_micros(i as u64 * 1_000_000 / u64::from(FPS));
        if let Some(wait) = due.checked_sub(started.elapsed()) {
            std::thread::sleep(wait);
        }
        same += usize::from(book.encode(enc, i, nv12));
    }
    let in_calls = book.of(&[How::SameCall, How::LaterCall]).len();
    let _ = book.ask(enc, ASK_FOR, None);
    let _ = book.drain(enc, None);
    let by_call = book.of(&[How::SameCall, How::LaterCall]);
    let ms: Vec<f64> = by_call.iter().map(|s| s.ms).collect();
    let late = |n: usize| by_call.iter().filter(|s| s.late == n).count();
    let more = by_call.iter().filter(|s| s.late >= 3).count();
    let tail_asked = book.of(&[How::Asked]);
    let tail_drained = book.of(&[How::Drained]);
    let submitted = book.sent.len();
    format!(
        "  每拍都交（{FPS} Hz，{TICK_FRAMES} 帧滚动画面，像产品一样只在交帧时取）：编码器收了 {submitted} 帧（没收 {}），\
         交帧时交出 {in_calls} 帧，对不上样本时间 {} 帧\n    \
         交进去到拿到 p50/p90/最大 {}；晚 0 帧 {}，晚 1 帧 {}，晚 2 帧 {}，晚 3 帧以上 {}\n    \
         encode() 当次交出的就是这一帧：{}（{same}/{submitted}）；encode() 本身用时 p50/p90/最大 {}\n    \
         交完最后一帧还攒着 {} 帧：不交帧、只问 {} ms 内出来 {} 帧（{}），排空才出来 {} 帧（{}）",
        book.rejected,
        book.unmatched,
        spread(&ms),
        percent(late(0), by_call.len()),
        percent(late(1), by_call.len()),
        percent(late(2), by_call.len()),
        percent(more, by_call.len()),
        percent(same, submitted),
        spread(&book.calls),
        tail_asked.len() + tail_drained.len(),
        ASK_FOR.as_millis(),
        tail_asked.len(),
        spread(&tail_asked.iter().map(|s| s.ms).collect::<Vec<_>>()),
        tail_drained.len(),
        spread(&tail_drained.iter().map(|s| s.ms).collect::<Vec<_>>()),
    )
}

/// 隔一阵交一帧：交完每 1 ms 问一次，问不到就排空。
fn sparse(enc: &mut MfLatencyProbe, frames: &[Vec<u8>]) -> String {
    let mut book = Ledger::default();
    for (i, nv12) in frames.iter().enumerate() {
        let at = Instant::now();
        // 当次没交出来：不交帧、只问；问不到再排空（产品在画面停下一阵之后也是这样排空的）
        if !book.encode(enc, i, nv12) && !book.ask(enc, ASK_FOR, Some(i)) {
            let _ = book.drain(enc, Some(i));
        }
        if let Some(rest) = (at + SPARSE_GAP).checked_duration_since(Instant::now()) {
            std::thread::sleep(rest);
        }
    }
    let own = |how: How| book.of(&[how]);
    let (same, later, asked, drained) = (
        own(How::SameCall),
        own(How::LaterCall),
        own(How::Asked),
        own(How::Drained),
    );
    let ms = |v: &[&Seen]| spread(&v.iter().map(|s| s.ms).collect::<Vec<_>>());
    let never = (0..frames.len())
        .filter(|i| !book.seen.iter().any(|s| s.index == *i))
        .count();
    let mut each = String::new();
    for i in 0..frames.len() {
        let text = book.seen.iter().find(|s| s.index == i).map_or_else(
            || "不出".to_owned(),
            |s| {
                let how = match s.how {
                    How::SameCall => "当次",
                    How::LaterCall => "下一次交帧",
                    How::Asked => "问到",
                    How::Drained => "排空",
                };
                format!("{how} {:.0}", s.ms)
            },
        );
        let _ = write!(each, "{}{text}", if i == 0 { "" } else { "，" });
    }
    format!(
        "  隔 {} ms 交一帧（{} 帧，打两个字，交完每 1 ms 问一次）：编码器没收 {} 帧，对不上样本时间 {} 帧\n    \
         encode() 当次就交出这一帧 {}/{}（{}）；不交帧、编码器自己交出来 {}/{}（交进去之后 {}）；\
         问 {} ms 还不出、排空才出来 {}/{}（{}）；下一次交帧才出来 {}；都不出 {never}\n    各帧（ms）：{each}",
        SPARSE_GAP.as_millis(),
        frames.len(),
        book.rejected,
        book.unmatched,
        same.len(),
        frames.len(),
        ms(&same),
        asked.len(),
        frames.len(),
        ms(&asked),
        ASK_FOR.as_millis(),
        drained.len(),
        frames.len(),
        ms(&drained),
        later.len(),
    )
}

#[test]
#[ignore = "测量用，要 Windows 的 Media Foundation，按真实时间跑约 20 秒：cargo test --release -p peerdesk-e2e --test hw_quality encode_latency -- --ignored --nocapture"]
fn encode_latency_of_media_foundation_encoders() {
    let size = size_from_env();
    // 事先转好 NV12（和产品转换画面同一套代码），交帧的时间里不算转换
    let mut desk = RealisticDesktop::new(size.0, size.1, 1).unwrap();
    let mut ring = Vec::new();
    let (mut w, mut h) = (0, 0);
    for _ in 0..RING {
        let _ = desk.step(Action::Scrolling).unwrap();
        let (fw, fh, nv12) = peerdesk_media::screen_to_nv12(desk.screen());
        (w, h) = (fw, fh);
        ring.push(nv12);
    }
    let mut desk = RealisticDesktop::new(size.0, size.1, 1).unwrap();
    let mut typed = Vec::new();
    for _ in 0..SPARSE_FRAMES {
        // 打字每 3 帧出一个字：6 帧是两个字
        for _ in 0..6 {
            let _ = desk.step(Action::Typing).unwrap();
        }
        typed.push(peerdesk_media::screen_to_nv12(desk.screen()).2);
    }
    println!(
        "# Media Foundation 编码器的编码延迟：{w}×{h}，{FPS} 帧，{} Mbps",
        BPS / 1_000_000
    );
    type Open = fn(u32, u32, u32, u64) -> Result<MfLatencyProbe, String>;
    type Run = fn(&mut MfLatencyProbe, &[Vec<u8>]) -> String;
    let openers: [(&str, Open); 2] = [
        ("本机硬件编码器", MfLatencyProbe::hardware),
        ("系统自带的软件 H.264 MFT（同步）", MfLatencyProbe::software),
    ];
    let cadences: [(Run, &[Vec<u8>]); 2] = [(every_tick, &ring), (sparse, &typed)];
    for (label, open) in openers {
        // 两种节奏各用一个新开的编码器，互不影响
        let mut text = String::new();
        let mut name = String::new();
        for (run, frames) in cadences {
            match open(w, h, FPS, BPS) {
                Ok(mut enc) => {
                    name = enc.name().to_owned();
                    let _ = writeln!(text, "{}", run(&mut enc, frames));
                }
                Err(why) => {
                    let _ = writeln!(text, "  打不开：{why}");
                }
            }
        }
        println!("\n## 编码延迟：{label}：{name}\n{text}");
    }
}
