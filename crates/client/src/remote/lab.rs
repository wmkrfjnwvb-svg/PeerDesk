//! 命令行的测量任务，给 F4 的量尺 `scripts/flow-lab.sh` 用（docs/research/F4-flow-control.md）：
//! - 不要画面、只开文件连接：下载（`--get`）、上传（`--put`），可以同时，每秒报一次进度；
//! - 不要画面、只开终端连接：每隔一段时间打一个字母，量回显（`--terminal-echo`）；
//! - 远程画面里每隔一段时间打一个字母（`--type-every`）：打的字和“操作到画面”的统计在这里。
//!
//! 和图形界面点“文件”“终端”时一样，被控端不采集、不编码；量的是真实二进制在真实连接上的表现。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use peerdesk_core::crypto::Policy;
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Purpose;
use peerdesk_net::controller;
use peerdesk_net::files::{FileResult, Progress};
use peerdesk_net::{Identity, Link, NetError};

use super::{enter, session, ConnectArgs, DEFAULT_SECONDS};
use crate::{parse_number, EXIT_OK};

/// 连上以后做什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Task {
    /// 远程画面（默认）。
    Picture,
    /// 只开文件连接（不要画面），下载、上传。
    Files(Files),
    /// 只开终端连接（不要画面），每隔这么久打一个字，量回显用了多久。
    Echo(Duration),
}

/// 文件连接上要做的传输：下载、上传至少有一个，两个都有时同时传。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Files {
    pub(super) get: Option<Get>,
    pub(super) put: Option<Put>,
}

/// 把被控端上 `dir` 里的 `name`（文件或文件夹）下载到本机的 `into`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Get {
    pub(super) dir: String,
    pub(super) name: String,
    pub(super) into: PathBuf,
}

/// 把本机 `dir` 里的 `name`（文件或文件夹）上传到被控端的 `to`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Put {
    pub(super) dir: PathBuf,
    pub(super) name: String,
    pub(super) to: String,
}

/// 命令行里和测量任务有关的选项：先收集，最后一起检查（[`Flags::task`]）。
#[derive(Debug, Default)]
pub(super) struct Flags {
    get: Option<String>,
    into: Option<PathBuf>,
    put: Option<PathBuf>,
    put_to: Option<String>,
    echo: Option<Duration>,
}

/// 选项的值。
fn value(flag: &str, it: &mut std::slice::Iter<'_, String>) -> Result<String, String> {
    it.next()
        .cloned()
        .ok_or_else(|| format!("{flag} 需要一个值"))
}

/// `--type-every`、`--terminal-echo` 的间隔：1 到 10000 毫秒。
pub(super) fn parse_interval(flag: &str, value: Option<&String>) -> Result<Duration, String> {
    let ms: u64 = parse_number(flag, value)?;
    if ms == 0 || ms > 10_000 {
        return Err(format!("{flag} 的范围是 1 到 10000 毫秒"));
    }
    Ok(Duration::from_millis(ms))
}

impl Flags {
    /// 是这里的选项就读走它的值，返回 `true`；不是返回 `false`（由调用方处理）。
    pub(super) fn take(
        &mut self,
        flag: &str,
        it: &mut std::slice::Iter<'_, String>,
    ) -> Result<bool, String> {
        match flag {
            "--get" => self.get = Some(value(flag, it)?),
            "--into" => self.into = Some(value(flag, it)?.into()),
            "--put" => self.put = Some(value(flag, it)?.into()),
            "--put-to" => self.put_to = Some(value(flag, it)?),
            "--terminal-echo" => self.echo = Some(parse_interval(flag, it.next())?),
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// 检查选项的组合，得出要做的任务。
    pub(super) fn task(self) -> Result<Task, String> {
        let files = self.get.is_some() || self.put.is_some();
        if self.echo.is_some() && (files || self.into.is_some() || self.put_to.is_some()) {
            return Err("--terminal-echo 不能和 --get、--put 一起用".into());
        }
        if self.into.is_some() && self.get.is_none() {
            return Err("--into 只能和 --get 一起用".into());
        }
        if self.put.is_some() != self.put_to.is_some() {
            return Err("--put 和 --put-to 要一起给：上传哪个文件、传到被控端的哪个目录".into());
        }
        if let Some(every) = self.echo {
            return Ok(Task::Echo(every));
        }
        if !files {
            return Ok(Task::Picture);
        }
        let get = match self.get {
            Some(remote) => {
                let path = Path::new(&remote);
                let (Some(dir), Some(name)) = (
                    path.parent().and_then(Path::to_str),
                    path.file_name().and_then(|n| n.to_str()),
                ) else {
                    return Err(format!(
                        "--get 要给被控端上一个文件或文件夹的完整路径：{remote}"
                    ));
                };
                Some(Get {
                    dir: dir.to_owned(),
                    name: name.to_owned(),
                    into: self.into.unwrap_or_else(|| PathBuf::from(".")),
                })
            }
            None => None,
        };
        let put = match (self.put, self.put_to) {
            (Some(local), Some(to)) => {
                let Some(name) = local.file_name().and_then(|n| n.to_str()) else {
                    return Err(format!(
                        "--put 要给本机上一个文件或文件夹：{}",
                        local.display()
                    ));
                };
                let dir = match local.parent() {
                    Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
                    Some(_) | None => PathBuf::from("."),
                };
                Some(Put {
                    name: name.to_owned(),
                    dir,
                    to,
                })
            }
            (Some(_) | None, Some(_) | None) => None,
        };
        Ok(Task::Files(Files { get, put }))
    }
}

/// 不要画面的会话：`--get`、`--put` 只开文件连接，`--terminal-echo` 只开终端连接量回显。
pub(super) async fn quiet_session(
    link: Link,
    identity: &Identity,
    policy: &Policy,
    args: &ConnectArgs,
    out: &mut dyn Write,
) -> Result<u8, NetError> {
    let purpose = match args.task {
        Task::Echo(_) => Purpose::TERMINAL,
        Task::Files(_) | Task::Picture => Purpose::FILES,
    };
    let (tx, mut handed) = tokio::sync::mpsc::unbounded_channel();
    let session = tokio::spawn(controller::run_quiet(
        link,
        controller::QuietOptions {
            session: session(identity, policy, args.auth.clone()),
            purpose,
            on_established: None,
            on_link: Some(controller::LinkHook(Arc::new(move |link| {
                if let Some(link) = link {
                    let _ = tx.send(link);
                }
            }))),
        },
    ));
    // 握手完成后会话交出连接；握手失败时会话先结束（通道随之关闭），报它的错
    let Some(link) = handed.recv().await else {
        let report = session
            .await
            .map_err(|e| NetError::Io(format!("会话任务意外结束：{e}")))??;
        return Err(NetError::Connect(format!("会话没有建立：{}", report.end)));
    };
    let limit = args.seconds.map(Duration::from_secs);
    let done = match &args.task {
        Task::Files(files) => transfer(&link, files, limit, out).await,
        Task::Echo(every) => {
            let total = limit.unwrap_or(Duration::from_secs(DEFAULT_SECONDS));
            echo(&link, *every, total).await.map(|line| {
                let _ = writeln!(out, "{line}");
            })
        }
        Task::Picture => Ok(()),
    };
    // 做完了：关掉连接，会话随之结束（被控端看到连接关闭，结束这条连接）
    link.close("bye");
    let report = session
        .await
        .map_err(|e| NetError::Io(format!("会话任务意外结束：{e}")))??;
    let _ = writeln!(out, "会话结束      {}", report.end);
    let _ = writeln!(out, "往返延迟      {} us", report.rtt.as_micros());
    done.map(|()| EXIT_OK)
}

/// 下载、上传的进度多久报一次。
const PROGRESS_EVERY: Duration = Duration::from_secs(1);

/// 在一条文件连接上下载、上传（两个都有时同时）；每秒报一次进度（下载是“进度”，上传是“上传进度”），
/// 到了时长上限就取消（没传完的 `.part` 两边都会删掉）。
async fn transfer(
    link: &Link,
    files: &Files,
    limit: Option<Duration>,
    out: &mut dyn Write,
) -> Result<(), NetError> {
    let (down, up) = (Progress::default(), Progress::default());
    let started = Instant::now();
    let download = async {
        let Some(get) = &files.get else {
            return Ok(None);
        };
        std::fs::create_dir_all(&get.into)
            .map_err(|e| NetError::Io(format!("建不了目录 {}：{e}", get.into.display())))?;
        let names = std::slice::from_ref(&get.name);
        peerdesk_net::browse::download(link, &get.dir, names, &get.into, &down)
            .await
            .map(Some)
    };
    let upload = async {
        let Some(put) = &files.put else {
            return Ok(None);
        };
        let names = std::slice::from_ref(&put.name);
        peerdesk_net::browse::upload(link, &put.dir, names, &put.to, &up)
            .await
            .map(Some)
    };
    let both = async { tokio::join!(download, upload) };
    tokio::pin!(both);
    let mut tick = tokio::time::interval(PROGRESS_EVERY);
    tick.tick().await;
    let deadline = async {
        match limit {
            Some(limit) => tokio::time::sleep(limit).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(deadline);
    let mut cancelled = false;
    let (got, put) = loop {
        tokio::select! {
            results = &mut both => break results,
            _ = tick.tick() => {
                let ms = started.elapsed().as_millis();
                if files.get.is_some() {
                    let _ = writeln!(out, "进度          {ms} ms {} 字节", down.get().0);
                }
                if files.put.is_some() {
                    let _ = writeln!(out, "上传进度      {ms} ms {} 字节", up.get().0);
                }
                let _ = out.flush();
            }
            () = &mut deadline, if !cancelled => {
                let _ = writeln!(out, "到达时长上限，取消传输");
                down.cancel();
                up.cancel();
                cancelled = true;
            }
        }
    };
    let took = started.elapsed();
    let (got, put) = (got?, put?);
    summary(out, "下载", got.as_deref(), &down, took);
    summary(out, "上传", put.as_deref(), &up, took);
    Ok(())
}

/// 一个方向传完（或取消）以后的汇总：字节数、用时、平均速率，每个文件的结果。没有这个方向时不写。
fn summary(
    out: &mut dyn Write,
    what: &str,
    results: Option<&[FileResult]>,
    progress: &Progress,
    took: Duration,
) {
    let Some(results) = results else {
        return;
    };
    let bytes = progress.get().0;
    let mbps = bytes as f64 * 8.0 / took.as_secs_f64().max(1e-3) / 1e6;
    let _ = writeln!(
        out,
        "{what}          {bytes} 字节，用时 {} ms，平均 {mbps:.1} Mbps",
        took.as_millis()
    );
    for file in results {
        let _ = writeln!(out, "  {} {:?}", file.path, file.outcome);
    }
}

/// 一次回显最多等多久；等不到算“没等到”。
const ECHO_LIMIT: Duration = Duration::from_secs(2);
/// 打开终端后，输出停下来这么久才开始量（提示符、登录脚本的输出都出完了）。
const ECHO_SETTLE: Duration = Duration::from_millis(500);
/// 打开终端后最多等多久第一次输出（提示符）。
const ECHO_FIRST: Duration = Duration::from_secs(10);

/// 终端事件里有多少字节输出、要确认到哪里（不确认主机就认为本机跟不上，跳到最新屏幕）。
/// 终端结束、被拒绝时返回原因。
fn output_of(
    event: Option<peerdesk_net::term::TermEvent>,
) -> Result<(usize, Option<u64>), NetError> {
    use peerdesk_net::term::TermEvent;
    match event {
        Some(TermEvent::Output { at, bytes }) => {
            let len = bytes.len();
            Ok((
                len,
                Some(at.saturating_add(u64::try_from(len).unwrap_or(u64::MAX))),
            ))
        }
        Some(TermEvent::Snapshot { at, bytes, .. }) => Ok((bytes.len(), Some(at))),
        Some(TermEvent::Opened { .. }) => Ok((0, None)),
        Some(TermEvent::Refused { reason, .. }) => Err(NetError::Connect(reason)),
        Some(TermEvent::Exit { code }) => {
            Err(NetError::Closed(format!("终端里的 shell 退出了（{code}）")))
        }
        Some(TermEvent::Closed(why)) => Err(NetError::Closed(why)),
        None => Err(NetError::Closed("终端的事件通道关了".into())),
    }
}

/// 读一个终端事件：确认输出，返回字节数（见 [`output_of`]）。
fn take_output(
    event: Option<peerdesk_net::term::TermEvent>,
    input: &peerdesk_net::term::TermInput,
) -> Result<usize, NetError> {
    let (len, ack) = output_of(event)?;
    if let Some(at) = ack {
        input.ack(at);
    }
    Ok(len)
}

/// `--terminal-echo`：开一个终端，等提示符出完，然后每隔 `every` 打一个字母，量从发出到收到回显
/// 用了多久，一共量 `total` 这么久；返回汇总的一行。每 [`LETTERS_PER_LINE`] 个字母清一次这一行（Ctrl+U），
/// 清行的输出不算回显。
async fn echo(link: &Link, every: Duration, total: Duration) -> Result<String, NetError> {
    use peerdesk_term::proto::{CellSize, Theme};
    let cell = CellSize {
        width: 9,
        height: 18,
    };
    let mut term = peerdesk_net::term::open(link, 100, 30, cell, Theme::default()).await?;
    let input = term.input.clone();
    // 等提示符，再等输出停下来
    let first = tokio::time::timeout(ECHO_FIRST, term.events.recv())
        .await
        .map_err(|_| NetError::Timeout("等终端的提示符"))?;
    take_output(first, &input)?;
    drain(&mut term.events, &input, ECHO_SETTLE).await?;
    let (mut samples, mut lost) = (Vec::new(), 0u32);
    let end = tokio::time::Instant::now() + total;
    let mut tick = tokio::time::interval(every);
    // 一次回显等得比间隔久时，下一次在它之后隔一个间隔再打，不连着补
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut n = 0u32;
    loop {
        tick.tick().await;
        if tokio::time::Instant::now() >= end {
            break;
        }
        // 上一次等回显时没读完的输出先读掉
        drain(&mut term.events, &input, Duration::ZERO).await?;
        let sent = tokio::time::Instant::now();
        input.input(letter(n).to_string().as_bytes());
        let mut echoed = false;
        while let Ok(event) = tokio::time::timeout_at(sent + ECHO_LIMIT, term.events.recv()).await {
            if take_output(event, &input)? > 0 {
                echoed = true;
                break;
            }
        }
        if echoed {
            samples.push(u64::try_from(sent.elapsed().as_micros()).unwrap_or(u64::MAX));
        } else {
            lost = lost.saturating_add(1);
        }
        if n % LETTERS_PER_LINE == LETTERS_PER_LINE - 1 {
            // Ctrl+U：清掉这一行，行不会越来越长
            input.input(&[0x15]);
        }
        n = n.wrapping_add(1);
    }
    input.close();
    Ok(format!(
        "终端回显      {}，没等到 {lost} 次",
        Spread::of(&samples).describe()
    ))
}

/// 读掉终端事件，直到 `quiet` 这么久没有新事件（`quiet` 为 0 时只读已经到了的）。
async fn drain(
    events: &mut tokio::sync::mpsc::Receiver<peerdesk_net::term::TermEvent>,
    input: &peerdesk_net::term::TermInput,
    quiet: Duration,
) -> Result<(), NetError> {
    loop {
        let event = if quiet.is_zero() {
            match events.try_recv() {
                Ok(event) => Some(event),
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => return Ok(()),
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => None,
            }
        } else {
            match tokio::time::timeout(quiet, events.recv()).await {
                Ok(event) => event,
                Err(_) => return Ok(()),
            }
        };
        take_output(event, input)?;
    }
}

/// `--type-every`、`--terminal-echo` 每打多少个字母换一行：行不会越来越长（终端的行缓冲有上限，满了就不再回显）。
pub(super) const LETTERS_PER_LINE: u32 = 40;

/// 第 `n` 次打的字母：a 到 z 轮着打。
fn letter(n: u32) -> char {
    char::from(b'a'.saturating_add(u8::try_from(n % 26).unwrap_or(0)))
}

/// `--type-every` 第 `n` 次打的字：a 到 z 轮着打，每 [`LETTERS_PER_LINE`] 个后面回车。
pub(super) fn letter_events(n: u32) -> Vec<InputEvent> {
    let mut events = vec![InputEvent::Text(letter(n).to_string())];
    if n % LETTERS_PER_LINE == LETTERS_PER_LINE - 1 {
        events.extend(enter());
    }
    events
}

/// 超过这么久才看到的画面算一次卡顿（微秒），和端到端测试的定义一样（`peerdesk_e2e::FREEZE_US`）。
const SLOW_US: u64 = 200_000;

/// 一组延迟（微秒）：次数、中位、p95、最大，超过 [`SLOW_US`] 的次数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Spread {
    count: usize,
    p50: u64,
    p95: u64,
    max: u64,
    slow: usize,
}

impl Spread {
    fn of(samples: &[u64]) -> Self {
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        Self {
            count: sorted.len(),
            p50: percentile(&sorted, 50),
            p95: percentile(&sorted, 95),
            max: sorted.last().copied().unwrap_or(0),
            slow: sorted.iter().filter(|us| **us > SLOW_US).count(),
        }
    }

    /// “N 次，中位 X ms，p95 Y ms，最大 Z ms，超过 200 ms 的 K 次”。
    fn describe(&self) -> String {
        format!(
            "{} 次，中位 {} ms，p95 {} ms，最大 {} ms，超过 {} ms 的 {} 次",
            self.count,
            tenth_ms(self.p50),
            tenth_ms(self.p95),
            tenth_ms(self.max),
            SLOW_US / 1000,
            self.slow
        )
    }
}

/// 排好序的样本的第 `pct` 百分位（最近秩法）；没有样本时为 0。
fn percentile(sorted: &[u64], pct: usize) -> u64 {
    let rank = sorted.len().saturating_mul(pct).div_ceil(100);
    sorted.get(rank.saturating_sub(1)).copied().unwrap_or(0)
}

/// 微秒写成带一位小数的毫秒。
fn tenth_ms(us: u64) -> String {
    format!("{}.{}", us / 1000, us % 1000 / 100)
}

/// 报告里操作到画面的那一行（对方老版本、没有操作时说清楚）。
pub(super) fn reaction_line(samples: &[u64], unanswered: u32) -> String {
    if samples.is_empty() && unanswered == 0 {
        return "操作到画面    没有（没有操作，或者对方不随帧带输入序号）".to_owned();
    }
    format!(
        "操作到画面    {}，没等到画面 {unanswered} 次",
        Spread::of(samples).describe()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(args: &[&str]) -> Result<Task, String> {
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let mut flags = Flags::default();
        let mut it = args.iter();
        while let Some(flag) = it.next() {
            assert!(flags.take(flag, &mut it)?, "{flag}");
        }
        flags.task()
    }

    #[test]
    fn tasks_are_read_from_the_flags_and_checked() {
        assert_eq!(flags(&[]).unwrap(), Task::Picture);
        assert_eq!(
            flags(&["--terminal-echo", "50"]).unwrap(),
            Task::Echo(Duration::from_millis(50))
        );
        let get = |into: &str| Get {
            dir: "/srv".into(),
            name: "a.bin".into(),
            into: PathBuf::from(into),
        };
        assert_eq!(
            flags(&["--get", "/srv/a.bin", "--into", "dl"]).unwrap(),
            Task::Files(Files {
                get: Some(get("dl")),
                put: None
            })
        );
        assert_eq!(
            flags(&["--get", "/srv/a.bin"]).unwrap(),
            Task::Files(Files {
                get: Some(get(".")),
                put: None
            })
        );
        let put = |dir: &str| Put {
            dir: PathBuf::from(dir),
            name: "b.bin".into(),
            to: "/tmp/up".into(),
        };
        assert_eq!(
            flags(&["--put", "data/b.bin", "--put-to", "/tmp/up"]).unwrap(),
            Task::Files(Files {
                get: None,
                put: Some(put("data"))
            })
        );
        // 相对路径没有目录时就是当前目录；上传、下载可以同时
        assert_eq!(
            flags(&[
                "--put",
                "b.bin",
                "--put-to",
                "/tmp/up",
                "--get",
                "/srv/a.bin"
            ])
            .unwrap(),
            Task::Files(Files {
                get: Some(get(".")),
                put: Some(put("."))
            })
        );
        for bad in [
            &["--get"][..],
            &["--get", "/"],
            &["--into"],
            &["--into", "d"],
            &["--put"],
            &["--put", "/"],
            &["--put", "a"],
            &["--put-to", "/x"],
            &["--terminal-echo"],
            &["--terminal-echo", "0"],
            &["--terminal-echo", "10001"],
            &["--get", "/a", "--terminal-echo", "5"],
            &["--terminal-echo", "5", "--into", "d"],
            &["--terminal-echo", "5", "--put", "a", "--put-to", "/x"],
        ] {
            assert!(flags(bad).is_err(), "{bad:?}");
        }
        let mut other = Flags::default();
        let none: Vec<String> = Vec::new();
        assert!(!other.take("--seconds", &mut none.iter()).unwrap());
    }

    #[test]
    fn letters_cycle_and_a_line_ends_every_forty() {
        assert_eq!(letter_events(0), vec![InputEvent::Text("a".into())]);
        assert_eq!(letter_events(27), vec![InputEvent::Text("b".into())]);
        let end = letter_events(LETTERS_PER_LINE - 1);
        assert_eq!(end.len(), 3);
        assert_eq!(end[1..], enter());
    }

    #[test]
    fn spreads_are_nearest_rank_percentiles_in_tenths_of_ms() {
        let s = Spread::of(&[300_000, 1_000, 2_000, 150_000]);
        assert_eq!(
            (s.count, s.p50, s.p95, s.max, s.slow),
            (4, 2_000, 300_000, 300_000, 1)
        );
        assert_eq!(
            s.describe(),
            "4 次，中位 2.0 ms，p95 300.0 ms，最大 300.0 ms，超过 200 ms 的 1 次"
        );
        let twenty: Vec<u64> = (1..=20).collect();
        assert_eq!(percentile(&twenty, 95), 19);
        assert_eq!(percentile(&twenty, 50), 10);
        assert_eq!(percentile(&[], 95), 0);
        assert_eq!(tenth_ms(12_345), "12.3");
        assert!(reaction_line(&[], 0).contains("没有"));
        assert!(reaction_line(&[], 2).ends_with("没等到画面 2 次"));
    }

    #[test]
    fn terminal_events_say_how_much_output_and_where_to_ack() {
        use peerdesk_net::term::TermEvent;
        use peerdesk_term::proto::RefuseCode;
        let output = TermEvent::Output {
            at: 10,
            bytes: vec![1, 2],
        };
        assert_eq!(output_of(Some(output)).unwrap(), (2, Some(12)));
        let snapshot = TermEvent::Snapshot {
            at: 7,
            skipped_lines: 0,
            bytes: vec![1],
        };
        assert_eq!(output_of(Some(snapshot)).unwrap(), (1, Some(7)));
        let opened = TermEvent::Opened {
            id: 1,
            shell: "sh".into(),
        };
        assert_eq!(output_of(Some(opened)).unwrap(), (0, None));
        let refused = TermEvent::Refused {
            code: RefuseCode::NoPermission,
            reason: "不行".into(),
        };
        assert!(matches!(output_of(Some(refused)), Err(NetError::Connect(r)) if r == "不行"));
        assert!(
            matches!(output_of(Some(TermEvent::Exit { code: 3 })), Err(NetError::Closed(r)) if r.contains('3'))
        );
        assert!(matches!(
            output_of(Some(TermEvent::Closed("断了".into()))),
            Err(NetError::Closed(_))
        ));
        assert!(matches!(output_of(None), Err(NetError::Closed(_))));
    }
}
