//! 2027-01-01 实机反馈的三个复现：Mac 被控端打字慢、丢包网络上窗口最大化卡、Mac 会话开头。世界和来源见 `bench/field-2027-01-01/`。
//!
//! 复现用的世界写死了当时产品的做法，所以量到的数要和日志对得上；还达不到的目标标了 `#[ignore]`，修好后打开。
//! 手动看每个种子：`cargo test -p peerdesk-e2e --release --test field_0101 -- --include-ignored --nocapture`
#![allow(clippy::panic, clippy::unwrap_used, clippy::print_stdout)]

use std::path::Path;

use peerdesk_e2e::encode_output::{EncodeOutput, Spread};
use peerdesk_e2e::{world::World, Action, Outcome, Scenario};

fn runs(name: &str, seeds: u64) -> Vec<(Scenario, Outcome)> {
    let seeds: Vec<u64> = (1..=seeds).collect();
    runs_with(name, &seeds, |_| {})
}

/// 同上，指定种子，并在跑之前改一改设置。
fn runs_with(name: &str, seeds: &[u64], change: fn(&mut Scenario)) -> Vec<(Scenario, Outcome)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("bench/field-2027-01-01");
    let file = World::load(&dir.join(name)).unwrap_or_else(|e| panic!("读取世界失败：{e}"));
    let workers: Vec<_> = seeds
        .iter()
        .map(|&seed| {
            let mut s = file.scenario.clone();
            s.seed = seed;
            change(&mut s);
            std::thread::spawn(move || {
                let o = peerdesk_e2e::run(&s).unwrap_or_else(|e| panic!("仿真失败：{e}"));
                (s, o)
            })
        })
        .collect();
    workers.into_iter().map(|w| w.join().unwrap()).collect()
}

/// 某个时刻在做什么。
fn action_at(s: &Scenario, at_us: u64) -> Option<Action> {
    let mut end = 0;
    s.phases.iter().find_map(|p| {
        end += u64::from(p.frames) * 1_000_000 / u64::from(s.fps);
        (at_us < end).then_some(p.action)
    })
}

fn ms(us: u64) -> f64 {
    f64::from(u32::try_from(us).unwrap()) / 1_000.0
}

/// 每个字从交给编码器到成品被会话取走的中位（毫秒），各种子合起来。
fn typing_encode_ms(change: fn(&mut Scenario)) -> f64 {
    let mut all = Vec::new();
    for (s, o) in runs_with("lan-typing.world", &[1, 2], change) {
        let typed = o
            .stages
            .iter()
            .filter(|w| action_at(&s, w.changed_us) == Some(Action::Typing));
        let (own, whole): (Vec<_>, Vec<_>) = typed.map(|w| (w.encode + w.taken, w.total())).unzip();
        println!("种子 {}：编码加取走 {:?}", s.seed, Spread::of(own.clone()));
        println!("　　　采到到显示 {:?}", Spread::of(whole));
        all.extend(own);
    }
    ms(Spread::of(all).unwrap().p50_us)
}

/// 大帧（10 万字节以上，首图除外）从交给节奏器到最后一个原片发出，各种子里最长的（毫秒）。
fn slowest_large_send_ms() -> f64 {
    let mut worst = 0;
    for (s, o) in runs("lossy-maximize.world", 6) {
        let large: Vec<u64> = o
            .sends
            .iter()
            .filter(|f| f.bytes >= 100_000)
            .filter(|f| action_at(&s, f.taken_us) == Some(Action::Maximizing))
            .filter_map(|f| Some(f.sent_us?.saturating_sub(f.taken_us)))
            .collect();
        println!("种子 {}：大帧发送 {:?}", s.seed, Spread::of(large.clone()));
        worst = worst.max(large.into_iter().max().unwrap_or(0));
    }
    assert!(worst > 0, "世界里没有大帧，量不到");
    ms(worst)
}

/// 日志里 A1 每次操作的“编码”中位约 50 ms，5 秒一行的“提交到回调”平均 35–47 ms，再等 8 ms 左右才取走。
/// 仿真偏低几毫秒到十毫秒：合成的打字每秒 20 个字，比真人密，提交间隔短。
#[test]
fn sparse_typing_on_a_mac_host_waits_for_the_encoder_like_the_field_log() {
    let got = typing_encode_ms(|_| {});
    assert!((35.0..60.0).contains(&got), "和日志对不上：{got} ms");
}

/// 反馈那个版本以后，回调唤醒默认打开了（`PEERDESK_VT_CALLBACK`）。
fn wake_on_callback(s: &mut Scenario) {
    s.encode_output = EncodeOutput::VtAsync;
}

/// 编完就取走，不再等节拍：38.9 → 32.3 毫秒，剩下的全是编码器自己的时间。
#[test]
fn waking_on_the_callback_leaves_only_the_encoder_time() {
    let got = typing_encode_ms(wake_on_callback);
    assert!(got <= 33.0, "编码加取走 {got} ms");
}

/// 目标：同一天 Windows 被控端（QSV）是 12.7 ms，Mac 连续提交时是 14 ms，加一次取走不该超过 30 ms。
#[test]
#[ignore = "今天达不到：取走的等待已经没有了，还剩 Mac 硬编稀疏提交慢，量到 32.3 毫秒"]
fn sparse_typing_leaves_the_mac_encoder_within_30_ms() {
    let got = typing_encode_ms(wake_on_callback);
    assert!(got <= 30.0, "编码加取走 {got} ms");
}

/// 目标：链路 45 Mbps，25 万字节的帧连校验片不到 70 ms 就能发完。日志里有一帧 24 万字节发了 1215 ms：
/// 固定比例的随机丢包被当成限速器，大帧按估出来的低速率发（见 `set_limiter_proof`）。
#[test]
fn random_loss_does_not_throttle_large_frames() {
    let got = slowest_large_send_ms();
    assert!(got <= 150.0, "最慢的大帧发了 {got} ms");
}

/// Mac 会话开头，各种子最慢的（毫秒）。
#[derive(Debug, Default)]
struct MacStart {
    /// 第一幅画面显示。
    first: f64,
    /// 第二幅画面显示：第一次看见画面在动（或者变清楚）。
    second: f64,
    /// 第一幅清晰画面显示。
    clear: f64,
}

/// `change` 里要打开 `trace`。
fn mac_start(seeds: u64, change: fn(&mut Scenario)) -> MacStart {
    let seeds: Vec<u64> = (1..=seeds).collect();
    let mut worst = MacStart::default();
    for (s, o) in runs_with("mac-start.world", &seeds, change) {
        let mut csv = Vec::new();
        o.frame_path.as_ref().unwrap().write(&mut csv).unwrap();
        let text = String::from_utf8(csv).unwrap();
        let mut lines = text.lines();
        let head: Vec<&str> = lines.next().unwrap().split(',').collect();
        let col = |name: &str| head.iter().position(|h| *h == name).unwrap();
        let (shown, db) = (col("shown_us"), col("luma_psnr_db"));
        let pictures: Vec<(u64, f64)> = lines
            .filter_map(|l| {
                let f: Vec<&str> = l.split(',').collect();
                Some((f.get(shown)?.parse().ok()?, f.get(db)?.parse().ok()?))
            })
            .collect();
        let clear = pictures.iter().find(|p| p.1 >= peerdesk_e2e::SHARP_DB);
        let got = MacStart {
            first: ms(pictures.first().unwrap().0),
            second: ms(pictures.get(1).unwrap().0),
            clear: ms(clear.unwrap().0),
        };
        println!("种子 {}：{got:?}", s.seed);
        worst.first = worst.first.max(got.first);
        worst.second = worst.second.max(got.second);
        worst.clear = worst.clear.max(got.clear);
    }
    worst
}

/// 没有清晰起步（手机控制端就是），首帧也不量链路，整帧按 1750 kbps 放行。
fn plain(s: &mut Scenario) {
    (s.trace, s.sharp_start, s.start_train) = (true, false, false);
}

/// 同上，第一个关键帧照以前按最低码率交。
fn plain_poor_key(s: &mut Scenario) {
    plain(s);
    s.hw_key_room = false;
}

/// 连上就在滚动。
fn scrolling(s: &mut Scenario) {
    for p in &mut s.phases {
        p.action = Action::Scrolling;
    }
}

/// 日志里首个关键帧按 1750 kbps 放行，发了 451–918 ms，之后再补清晰；真正的链路有 20–30 Mbps。
/// 关键帧之后连丢 15、7、3、1 帧，第二幅要再等三百毫秒以上。
#[test]
fn a_mac_session_opens_slowly_like_the_field_log() {
    let still = mac_start(3, plain_poor_key);
    assert!((450.0..950.0).contains(&still.first), "{still:?}");
    assert!(still.clear > 1_000.0, "{still:?}");
    let moving = mac_start(3, |s| {
        plain_poor_key(s);
        scrolling(s);
    });
    for got in [still, moving] {
        assert!(got.second - got.first > 250.0, "{got:?}");
    }
}

/// 第一个关键帧就按够用的码率交：一样大、一样早到，之后不丢帧，下一幅紧跟着就到。
#[test]
fn a_mac_session_without_sharp_start_loses_no_frames_after_the_first_key() {
    let still = mac_start(3, plain);
    let moving = mac_start(3, |s| {
        plain(s);
        scrolling(s);
    });
    for got in [still, moving] {
        assert!((450.0..950.0).contains(&got.first), "{got:?}");
        assert!(got.second - got.first < 60.0, "{got:?}");
    }
}

/// 没有清晰起步时也拿首帧最前 8 个包量链路，剩下的按量到的送：首幅从 0.74 秒到 0.1 秒。
#[test]
fn a_mac_session_without_sharp_start_measures_the_link_with_its_first_frame() {
    let still = mac_start(3, |s| (s.trace, s.sharp_start) = (true, false));
    let moving = mac_start(3, |s| {
        (s.trace, s.sharp_start) = (true, false);
        scrolling(s);
    });
    for got in [still, moving] {
        assert!(got.first < 200.0, "{got:?}");
        assert!(got.second - got.first < 60.0, "{got:?}");
        assert!(got.clear < 800.0, "{got:?}");
    }
}

/// 清晰起步：首帧最前 16 个包量出链路，第一幅显示出来的就是清晰的。
#[test]
fn a_sharp_start_opens_a_mac_session_with_a_clear_picture() {
    let got = mac_start(3, |s| (s.trace, s.sharp_start) = (true, true));
    assert!(got.clear <= 400.0, "{got:?}");
    assert!(got.first >= got.clear, "先显示了粗的：{got:?}");
}

/// 每个种子最长的一次等待，取平均（毫秒）。
fn mean_longest_wait_ms(change: fn(&mut Scenario)) -> f64 {
    let outcomes = runs_with("lost-receipts.world", &[5, 7, 8, 9, 12], change);
    let total: f64 = outcomes
        .iter()
        .map(|(s, o)| {
            println!(
                "种子 {}：最长等 {} ms，补关键帧 {}",
                s.seed, o.max_wait_ms, o.recoveries
            );
            o.max_wait_ms
        })
        .sum();
    total / 5.0
}

/// 画面已经到了，只是确认丢在回来的路上，后面的画面不该为它等到到期（日志里等了 1.5 秒，见 `set_ack_probe`）。
/// 种子是 16 个里挑出来的丢了确认的那几个。种子 7 催的那一次也丢了，要等第二次（423 毫秒），所以看平均。
#[test]
fn a_lost_receipt_does_not_hold_back_the_next_picture() {
    let before = mean_longest_wait_ms(|s| s.ack_probe = false);
    assert!(before >= 450.0, "没有复现：{before} ms");
    let after = mean_longest_wait_ms(|_| {});
    assert!(after <= 270.0, "平均最长等了 {after} ms");
}

/// 容量估计往下降时的最低点（kbps）。
fn lowest_capacity_kbps(change: fn(&mut Scenario)) -> u64 {
    let lowered = |line: &String| {
        let mut words = line.split_once("容量 ")?.1.split(' ');
        let from: u64 = words.next()?.parse().ok()?;
        let to: u64 = words.nth(1)?.parse().ok()?;
        (to < from).then_some(to)
    };
    let outcomes = runs_with("lan-wakeups.world", &[2], change);
    let lines = outcomes.iter().flat_map(|(_, o)| &o.trace);
    lines.filter_map(lowered).min().unwrap_or(u64::MAX)
}

/// 100 Mbps 的局域网上，几 KB 的帧被晚醒的收端拉长几毫秒，容量不该掉到几 Mbps
/// （日志里 30 → 4 Mbps，后面的大帧跟着慢发，见 `set_size_proof`）。
#[test]
fn late_wakeups_on_a_lan_do_not_collapse_the_capacity() {
    let before = lowest_capacity_kbps(|s| (s.trace, s.size_proof) = (true, false));
    assert!(before <= 5_000, "没有复现：{before} kbps");
    let after = lowest_capacity_kbps(|s| s.trace = true);
    assert!(after >= 20_000, "最低 {after} kbps");
}
