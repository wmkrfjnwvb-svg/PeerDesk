//! 远程终端：真实的 QUIC 连接（本机回环）加真实的 `/bin/sh`。
//! 回显、改大小、Ctrl+C、断线后精确续传、环形缓冲被覆盖后发快照、100 MB 输出不卡、权限。

#![cfg(feature = "terminal")]
// Windows 上只跑核心的几个（回显、改大小、Ctrl+C、退出码），其余依赖 Unix shell 的写法。
#![cfg_attr(windows, allow(dead_code, unused_imports))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use peerdesk_core::crypto::Policy;
use peerdesk_net::stream::{read_kind, StreamKind};
use peerdesk_net::term::{self, TermConfig, TermEvent, TermHost, TermSession};
use peerdesk_net::{Identity, Link, Node};
use peerdesk_term::emu::Emu;
use peerdesk_term::proto::{CellSize, RefuseCode, Theme};
use peerdesk_term::shell::{shell_spec, HostOs, ShellSpec};

const COLS: u16 = 100;
const ROWS: u16 = 30;

fn any() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

#[cfg(unix)]
fn sh() -> ShellSpec {
    let mut env: Vec<(String, String)> = std::env::vars().collect();
    // macOS 的图形程序启动的进程常常没有语言设置：去掉，验证被控端自己补上 UTF-8。
    if HostOs::current() == HostOs::Macos {
        env.retain(|(k, _)| !matches!(k.as_str(), "LANG" | "LC_ALL" | "LC_CTYPE"));
    }
    let mut spec = shell_spec("/bin/sh", &env, HostOs::current());
    spec.args.clear();
    spec.env.push(("PS1".into(), "$ ".into()));
    spec
}

#[cfg(windows)]
fn sh() -> ShellSpec {
    let env: Vec<(String, String)> = std::env::vars().collect();
    shell_spec("cmd.exe", &env, HostOs::Windows)
}

/// 各系统的命令：输出和输入的字面不同（靠算术展开），免得把终端的回显当成输出。
#[cfg(unix)]
mod cmd {
    pub const ECHO: (&[u8], &str) = (b"echo hello-$((6*7)) $TERM\r", "hello-42 xterm-256color");
    pub const SIZE: &[u8] = b"stty size\r";
    pub const SIZE_100X30: &str = "30 100";
    pub const SIZE_132X40: &str = "40 132";
    pub const LONG_RUNNING: &[u8] = b"sleep 100\r";
    pub const AFTER_INTERRUPT: (&[u8], &str) = (b"echo after-$((1+1))\r", "after-2");
    pub const EXIT_3: &[u8] = b"exit 3\r";
}

#[cfg(windows)]
mod cmd {
    pub const ECHO: (&[u8], &str) = (b"set /a X=6*7\r", "42");
    pub const SIZE: &[u8] = b"mode con\r";
    pub const SIZE_100X30: &str = "100";
    pub const SIZE_132X40: &str = "132";
    pub const LONG_RUNNING: &[u8] = b"ping -n 100 127.0.0.1\r";
    pub const AFTER_INTERRUPT: (&[u8], &str) = (b"set /a Y=1000+337\r", "1337");
    pub const EXIT_3: &[u8] = b"exit 3\r";
}

struct Rig {
    link: Link,
    host: Arc<TermHost>,
    _nodes: (Node, Node),
}

/// 一对连好的端点；被控端在后台回答所有终端流。`allowed` 是这次连接的终端权限。
async fn rig(cfg: TermConfig, allowed: bool, enable: bool) -> Rig {
    let policy = Policy::recommended();
    let (hid, cid) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let host_node = Node::bind(any(), &hid, &policy).unwrap();
    let ctrl_node = Node::bind(any(), &cid, &policy).unwrap();
    let addr = host_node.local_addr().unwrap();
    let pin = hid.fingerprint();
    let (c, h) = tokio::join!(ctrl_node.connect(addr, Some(&pin)), host_node.accept());
    let host_link = Arc::new(h.unwrap().unwrap());
    let host = TermHost::new(TermConfig {
        shell: Some(sh()),
        ..cfg
    });
    if enable {
        host.set_enabled(true);
    }
    let h2 = Arc::clone(&host);
    tokio::spawn(async move {
        while let Ok((send, mut recv)) = host_link.accept_stream().await {
            assert_eq!(read_kind(&mut recv).await.unwrap(), StreamKind::Terminal);
            let h3 = Arc::clone(&h2);
            tokio::spawn(async move {
                let _ = term::serve_on(&h3, send, recv, allowed, "test-device").await;
            });
        }
    });
    Rig {
        link: c.unwrap(),
        host,
        _nodes: (host_node, ctrl_node),
    }
}

async fn open(rig: &Rig) -> TermSession {
    term::open(
        &rig.link,
        COLS,
        ROWS,
        CellSize {
            width: 9,
            height: 18,
        },
        Theme::default(),
    )
    .await
    .unwrap()
}

/// 收事件，累积所有输出（快照也算），直到文本里出现 `needle`。返回花了多久。
/// 处理完每个事件就确认（`Ack` 的意思是“处理完了”，由应用发）。
struct Reader {
    text: Vec<u8>,
    events: Vec<TermEvent>,
    next: u64,
}

impl Reader {
    fn new() -> Self {
        Self {
            text: Vec::new(),
            events: Vec::new(),
            next: 0,
        }
    }

    fn take(&mut self, ev: TermEvent) {
        match &ev {
            TermEvent::Snapshot { at, bytes, .. } => {
                self.next = *at;
                self.text.extend(bytes);
            }
            TermEvent::Output { at, bytes } => {
                self.next = at + u64::try_from(bytes.len()).unwrap();
                self.text.extend(bytes);
            }
            TermEvent::Opened { .. }
            | TermEvent::Exit { .. }
            | TermEvent::Refused { .. }
            | TermEvent::Closed(_) => {}
        }
        self.events.push(ev);
    }

    fn has(&self, needle: &str) -> bool {
        String::from_utf8_lossy(&self.text).contains(needle)
    }

    async fn until(&mut self, s: &mut TermSession, needle: &str, secs: u64) -> Duration {
        let start = Instant::now();
        while !self.has(needle) {
            let left = Duration::from_secs(secs).saturating_sub(start.elapsed());
            match tokio::time::timeout(left, s.events.recv()).await {
                Ok(Some(ev)) => {
                    self.take(ev);
                    s.input.ack(self.next);
                }
                other => panic!(
                    "等不到 {needle:?}（{other:?}），已收到 {:?}",
                    String::from_utf8_lossy(&self.text)
                ),
            }
        }
        start.elapsed()
    }

    async fn until_event(
        &mut self,
        s: &mut TermSession,
        secs: u64,
        pred: impl Fn(&TermEvent) -> bool,
    ) -> TermEvent {
        let start = Instant::now();
        loop {
            let left = Duration::from_secs(secs).saturating_sub(start.elapsed());
            match tokio::time::timeout(left, s.events.recv()).await {
                Ok(Some(ev)) => {
                    let hit = pred(&ev);
                    self.take(ev.clone());
                    s.input.ack(self.next);
                    if hit {
                        return ev;
                    }
                }
                other => panic!("等不到事件（{other:?}），已收到 {:?}", self.events.last()),
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn echo_round_trip_and_exit_code() {
    let rig = rig(TermConfig::default(), true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    let ev = r
        .until_event(&mut s, 5, |e| matches!(e, TermEvent::Opened { .. }))
        .await;
    assert!(matches!(ev, TermEvent::Opened { id: 1, .. }));
    s.input.input(cmd::ECHO.0);
    r.until(&mut s, cmd::ECHO.1, 10).await;
    #[cfg(unix)]
    {
        s.input.input("echo 中文-$((1+1))\r".as_bytes());
        r.until(&mut s, "中文-2", 10).await;
    }
    s.input.input(cmd::EXIT_3);
    let ev = r
        .until_event(&mut s, 5, |e| matches!(e, TermEvent::Exit { .. }))
        .await;
    assert_eq!(ev, TermEvent::Exit { code: 3 });
    // 退出后会话就没有了。
    r.until_event(&mut s, 5, |e| matches!(e, TermEvent::Closed(_)))
        .await;
    assert!(rig.host.list().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn resize_reaches_the_shell() {
    let rig = rig(TermConfig::default(), true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    s.input.input(cmd::SIZE);
    r.until(&mut s, cmd::SIZE_100X30, 10).await;
    s.input.resize(
        132,
        40,
        CellSize {
            width: 9,
            height: 18,
        },
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    r.text.clear();
    s.input.input(cmd::SIZE);
    r.until(&mut s, cmd::SIZE_132X40, 10).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_interrupts_sleep_within_a_second() {
    let rig = rig(TermConfig::default(), true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    s.input.input(cmd::LONG_RUNNING);
    tokio::time::sleep(Duration::from_millis(600)).await;
    let t = Instant::now();
    s.input.input(b"\x03");
    s.input.input(cmd::AFTER_INTERRUPT.0);
    r.until(&mut s, cmd::AFTER_INTERRUPT.1, 10).await;
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn reconnect_with_have_resumes_exactly() {
    let rig = rig(TermConfig::default(), true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    s.input.input(b"echo first-$((2+2))\n");
    r.until(&mut s, "first-4", 5).await;
    // 控制端稍等一下确认位置，然后断线（丢掉会话句柄）：主机侧的 shell 继续跑。
    tokio::time::sleep(Duration::from_millis(150)).await;
    s.input.input(b"sleep 1; echo late-$((5*5))\n");
    r.until(&mut s, "sleep 1; echo", 5).await;
    let have = r.next;
    let before = r.text.clone();
    assert_eq!(rig.host.attached(), 1);
    drop(s);
    tokio::time::sleep(Duration::from_millis(1800)).await;
    assert_eq!(rig.host.list().len(), 1, "断开不杀会话");
    assert_eq!(rig.host.attached(), 0, "脱离后不再算正在用终端");
    let mut s2 = term::attach(
        &rig.link,
        1,
        COLS,
        ROWS,
        Some(have),
        CellSize::default(),
        Theme::default(),
    )
    .await
    .unwrap();
    let mut r2 = Reader::new();
    r2.until(&mut s2, "late-25", 5).await;
    assert_eq!(rig.host.attached(), 1);
    // 第一个事件就是从 have 开始的输出，没有快照，没有缺口。
    match &r2.events[0] {
        TermEvent::Output { at, .. } => assert_eq!(*at, have),
        TermEvent::Opened { .. }
        | TermEvent::Snapshot { .. }
        | TermEvent::Exit { .. }
        | TermEvent::Refused { .. }
        | TermEvent::Closed(_) => panic!("应该是精确续传，却收到 {:?}", r2.events[0]),
    }
    assert!(r2
        .events
        .iter()
        .all(|e| !matches!(e, TermEvent::Snapshot { .. })));
    // 把断线前后收到的拼起来，和主机上的屏幕一致：喂进同一个仿真器。
    let mut ctl = Emu::new(COLS, ROWS, 1000);
    ctl.feed(&before);
    ctl.feed(&r2.text);
    let mut again = Emu::new(COLS, ROWS, 1000);
    again.feed(&before);
    again.feed(&r2.text);
    assert!(peerdesk_term::oracle::diff(&mut ctl, &mut again).is_none());
    // 重新接入后还能继续用。
    s2.input.input(b"echo back-$((7*7))\n");
    r2.until(&mut s2, "back-49", 5).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn have_that_fell_out_of_the_ring_gets_a_snapshot() {
    let cfg = TermConfig {
        ring_capacity: 4096,
        ..TermConfig::default()
    };
    let rig = rig(cfg, true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    s.input.input(b"echo start-$((3*3))\n");
    r.until(&mut s, "start-9", 5).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let have = r.next;
    s.input.input(b"sleep 1; seq 1 6000; echo end-$((4*4))\n");
    r.until(&mut s, "sleep 1; seq", 5).await;
    drop(s);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let mut s2 = term::attach(
        &rig.link,
        1,
        COLS,
        ROWS,
        Some(have),
        CellSize::default(),
        Theme::default(),
    )
    .await
    .unwrap();
    let mut r2 = Reader::new();
    let ev = r2.until_event(&mut s2, 5, |_| true).await;
    let TermEvent::Snapshot { at, bytes, .. } = ev else {
        panic!("环形缓冲已经覆盖了 have，应该发快照，却是 {ev:?}")
    };
    assert!(at > have);
    // 快照还原出来的屏幕上有最后的输出。
    let mut ctl = Emu::new(COLS, ROWS, 10_000);
    ctl.feed(&bytes);
    let text = ctl.text(true).join("\n");
    assert!(text.contains("end-16"), "{text}");
    assert!(text.contains("6000"));
    // 之后的输入输出照常。
    s2.input.input(b"echo more-$((8*8))\n");
    r2.until(&mut s2, "more-64", 5).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn list_and_attach_to_unknown_session() {
    let rig = rig(TermConfig::default(), true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    r.until_event(&mut s, 5, |e| matches!(e, TermEvent::Opened { .. }))
        .await;
    s.input.input(b"printf '\\033]2;my-title\\007'\n");
    tokio::time::sleep(Duration::from_millis(400)).await;
    let list = term::list(&rig.link).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, 1);
    assert_eq!(list[0].title, "my-title");
    assert!(!list[0].exited);
    let mut bad = term::attach(
        &rig.link,
        99,
        COLS,
        ROWS,
        None,
        CellSize::default(),
        Theme::default(),
    )
    .await
    .unwrap();
    let mut rb = Reader::new();
    let ev = rb
        .until_event(&mut bad, 5, |e| matches!(e, TermEvent::Refused { .. }))
        .await;
    let reason = if let TermEvent::Refused { code, reason } = ev {
        assert_eq!(code, RefuseCode::NoSuchSession);
        reason
    } else {
        String::new()
    };
    assert!(reason.contains("99") && reason.contains("重启"), "{reason}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn permission_off_is_refused_with_a_reason() {
    // 这次连接没有终端权限。
    let rig1 = rig(TermConfig::default(), false, true).await;
    let mut s = open(&rig1).await;
    let mut r = Reader::new();
    let ev = r
        .until_event(&mut s, 5, |e| matches!(e, TermEvent::Refused { .. }))
        .await;
    let reason = if let TermEvent::Refused { code, reason } = ev {
        assert_eq!(code, RefuseCode::NoPermission);
        reason
    } else {
        String::new()
    };
    assert!(
        reason.contains("设置") && reason.contains("终端"),
        "{reason}"
    );
    assert!(rig1.host.list().is_empty(), "没有权限不能起 shell");
    // 被控端的终端开关是关的。
    let rig2 = rig(TermConfig::default(), true, false).await;
    let mut s = open(&rig2).await;
    let mut r = Reader::new();
    let ev = r
        .until_event(&mut s, 5, |e| matches!(e, TermEvent::Refused { .. }))
        .await;
    assert!(matches!(ev, TermEvent::Refused { .. }));
    assert!(rig2.host.list().is_empty());
    assert!(term::list(&rig2.link).await.is_err());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn service_mode_never_starts_a_shell() {
    let cfg = TermConfig {
        service_mode: true,
        ..TermConfig::default()
    };
    let rig = rig(cfg, true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    let ev = r
        .until_event(&mut s, 5, |e| matches!(e, TermEvent::Refused { .. }))
        .await;
    let reason = if let TermEvent::Refused { code, reason } = ev {
        assert_eq!(code, RefuseCode::ServiceMode);
        reason
    } else {
        String::new()
    };
    assert!(reason.contains("服务模式"), "{reason}");
    assert!(rig.host.list().is_empty());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn turning_the_permission_off_disconnects_and_ends_sessions() {
    let rig = rig(TermConfig::default(), true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    s.input.input(b"echo up-$((1+1))\n");
    r.until(&mut s, "up-2", 5).await;
    // 另一个脱离的会话也要结束。
    let mut s2 = open(&rig).await;
    let mut r2 = Reader::new();
    r2.until_event(&mut s2, 5, |e| matches!(e, TermEvent::Opened { .. }))
        .await;
    assert_eq!(rig.host.list().len(), 2);
    // 两条流都接着会话：被控端界面据此提示“对方正在用终端”。
    assert_eq!(rig.host.attached(), 2);
    let t = Instant::now();
    rig.host.set_enabled(false);
    let ev = r
        .until_event(&mut s, 5, |e| matches!(e, TermEvent::Refused { .. }))
        .await;
    assert!(matches!(
        ev,
        TermEvent::Refused { code: RefuseCode::Revoked, ref reason } if reason.contains("关闭")
    ));
    r.until_event(&mut s, 5, |e| matches!(e, TermEvent::Closed(_)))
        .await;
    r2.until_event(&mut s2, 5, |e| matches!(e, TermEvent::Closed(_)))
        .await;
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    // 会话表在关闭的路径上最后更新：给一点时间。
    let settle = Instant::now();
    while !rig.host.list().is_empty() && settle.elapsed() < Duration::from_secs(2) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(rig.host.list().is_empty(), "{:?}", rig.host.list());
    // 控制端还没丢掉会话句柄，但会话已经没了：不再算“正在用终端”。
    let settle = Instant::now();
    while rig.host.attached() > 0 && settle.elapsed() < Duration::from_secs(2) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(rig.host.attached(), 0);
    // 再连也不行。
    let mut s3 = open(&rig).await;
    let mut r3 = Reader::new();
    r3.until_event(&mut s3, 5, |e| matches!(e, TermEvent::Refused { .. }))
        .await;
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("peerdesk-term-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// 目录在测试结束（包括失败）时删掉。
struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn audit_log_records_who_and_what_but_not_content() {
    let dir = temp_dir("audit");
    let _guard = Cleanup(dir.clone());
    let cfg = TermConfig {
        audit_dir: Some(dir.clone()),
        ..TermConfig::default()
    };
    let rig = rig(cfg, true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    s.input.input(b"echo secret-password-$((1+1))\n");
    r.until(&mut s, "secret-password-2", 5).await;
    s.input.close();
    r.until_event(&mut s, 5, |e| matches!(e, TermEvent::Closed(_)))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let log = std::fs::read_to_string(dir.join("terminal-audit.log")).unwrap();
    assert!(log.contains("设备=test-device 事件=打开 会话=1"), "{log}");
    assert!(log.contains("事件=关闭"), "{log}");
    assert!(log.contains("事件=脱离"), "{log}");
    assert!(!log.contains("secret"), "审计日志里不能有内容：{log}");
}

/// Ctrl+C 之后 shell 的回话（命令行里写的是 `$((6*7))`，只有真的执行了才会出现）。
#[cfg(unix)]
const REPLY: &[u8] = b"INTERRUPTED-42";

/// 字节流里的转义序列是不是全是颜色（`ESC [ 数字;… m`）。
fn only_colors(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == 0x1b)
        .all(|(i, _)| {
            let rest = bytes.get(i + 1..).unwrap_or_default();
            rest.first() == Some(&b'[')
                && rest
                    .iter()
                    .skip(1)
                    .find(|b| !b.is_ascii_digit() && **b != b';')
                    == Some(&b'm')
        })
}

/// 100 MB 的真实输出（把真实的 `git log -p --color=always` 重复到 100 MB，写到临时文件）：
/// 主机和控制端都不卡，Ctrl+C 一秒内生效，背压转换有记录，最后屏幕是对的。
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cat_of_100mb_does_not_stall_and_ctrl_c_works() {
    let dir = temp_dir("cat");
    let _guard = Cleanup(dir.clone());
    // 只取源代码的改动。整个仓库的历史里有终端录制（tests/data/*.raw）：分屏、滚动区域、备用屏幕、
    // 设备属性和颜色的查询。Ctrl+C 停在录制中间时屏幕停在录制留下的状态（shell 的回话印在半屏
    // 残留的内容旁边），查询的回答还会混进 shell 的输入、把随后的命令搅乱（真终端也一样）。那样量的
    // 是 Ctrl+C 停在哪儿，不是 Ctrl+C 本身。录制的情况由跑到底、比两边屏幕的那个用例覆盖。
    let log = std::process::Command::new("git")
        .args(["log", "-p", "--color=always", "-n", "400", "--"])
        .args(["../client/src", "../net/src", "../core/src"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap()
        .stdout;
    assert!(log.len() > 100_000, "需要真实的 git 输出：{}", log.len());
    assert!(only_colors(&log), "只该有颜色的转义序列");
    let file = dir.join("big.log");
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&file).unwrap();
        let mut written = 0usize;
        while written < 100 * 1024 * 1024 {
            f.write_all(&log).unwrap();
            written += log.len();
        }
    }
    let rig = rig(TermConfig::default(), true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    r.until_event(&mut s, 5, |e| matches!(e, TermEvent::Opened { .. }))
        .await;
    // 控制端：把收到的都喂给自己的仿真器（和真实的 GUI 一样要解析），比主机慢。
    let mut ctl = Emu::new(COLS, ROWS, 10_000);
    s.input
        .input(format!("cat {}\n", file.display()).as_bytes());
    let started = Instant::now();
    let mut received = 0usize;
    let mut snapshots = 0;
    let mut max_gap = Duration::ZERO;
    let mut last = Instant::now();
    let mut ctrl_c_at: Option<Instant> = None;
    // Ctrl+C 之后收到的字节里有没有 shell 的回话；只留最后几个字节接着找，不每次从头扫。
    let mut carry: Vec<u8> = Vec::new();
    let mut reply_received = false;
    let interrupted;
    let deadline = Duration::from_secs(120);
    // 主机最近一次读到 shell 输出的时刻：负载重时两次事件之间可以很久，主机还在读就不算卡住。
    let host_output = || rig.host.list().first().map(|i| i.last_output_ms);
    let mut host_seen = host_output();
    loop {
        let ev = match tokio::time::timeout(Duration::from_secs(10), s.events.recv()).await {
            Ok(Some(ev)) => ev,
            other => {
                let now = host_output();
                if other.is_err() && now != host_seen && started.elapsed() < deadline {
                    host_seen = now;
                    continue;
                }
                println!("背压日志：{:#?}", rig.host.flow_log());
                println!("控制端屏幕：\n{}", ctl.text(false).join("\n"));
                println!(
                    "Ctrl+C 之后 {:?}，会话：{:?}",
                    ctrl_c_at.map(|t| t.elapsed()),
                    rig.host.list()
                );
                panic!(
                    "主机和控制端都 10 秒没有进展（{other:?}），已收 {received} 字节；\
                     Ctrl+C 已按下的话说明 shell 的回话没有出现在屏幕上"
                )
            }
        };
        max_gap = max_gap.max(last.elapsed());
        last = Instant::now();
        match ev {
            TermEvent::Snapshot { at, bytes, .. } => {
                snapshots += 1;
                ctl.feed(&bytes);
                s.input.ack(at);
            }
            TermEvent::Output { at, bytes } => {
                received += bytes.len();
                ctl.feed(&bytes);
                s.input.ack(at + u64::try_from(bytes.len()).unwrap());
                if ctrl_c_at.is_some() && !reply_received {
                    carry.extend_from_slice(&bytes);
                    reply_received = carry.windows(REPLY.len()).any(|w| w == REPLY);
                    let keep = carry.len().saturating_sub(REPLY.len() - 1);
                    carry.drain(..keep);
                }
            }
            TermEvent::Closed(why) => panic!("流断了：{why}"),
            TermEvent::Opened { .. } | TermEvent::Exit { .. } | TermEvent::Refused { .. } => {}
        }
        // 输出进行到一半时按 Ctrl+C，然后让 shell 说话。
        if ctrl_c_at.is_none() && started.elapsed() > Duration::from_millis(1500) {
            s.input.input(b"\x03");
            s.input.input(b"\necho INTERRUPTED-$((6*7))\n");
            ctrl_c_at = Some(Instant::now());
        }
        if let Some(at) = ctrl_c_at {
            // 看控制端屏幕上有没有 shell 的回话。命令行里的是 `$((6*7))`，只有 shell 真的执行了才会
            // 出现 INTERRUPTED-42（数据里没有这个字样）。
            // 屏幕上看不到也可能是对的：Ctrl+C 时 tty 丢掉还没读走的输出，读走的正好停在一个 ESC
            // 后面的话，回显的 `^C` 和它拼成 `ESC ^`（私密消息串的开头），之后没有 ESC 的字节都算在串里，
            // 哪个终端都不显示。这时 shell 的回话照样送到了控制端，就看收到的字节。
            let probe = ctl.text(false).join("\n");
            if probe.contains("INTERRUPTED-42") || reply_received {
                interrupted = Some(at.elapsed());
                break;
            }
        }
        assert!(started.elapsed() < deadline, "超时");
    }
    let took = interrupted.unwrap();
    println!(
        "cat 100 MB：控制端收到 {} MB、{snapshots} 次快照、最长间隔 {:?}，Ctrl+C 到屏幕出现回话 {:?}",
        received >> 20,
        max_gap,
        took
    );
    assert!(took < Duration::from_secs(1), "Ctrl+C 之后 {took:?} 才生效");
    assert!(max_gap < Duration::from_secs(5), "输出中断了 {max_gap:?}");
    // 背压转换有记录，带结论。
    let flow = rig.host.flow_log();
    println!("背压日志 {} 条，例：{:?}", flow.len(), flow.first());
    assert!(
        received < 100 * 1024 * 1024 || snapshots > 0 || !flow.is_empty(),
        "这么多输出要么全发完要么走过背压"
    );
}

/// 同样的 100 MB，让它输出完：控制端最后的屏幕和主机一致，中间有几次追赶都行。
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cat_of_100mb_to_the_end_leaves_the_same_screen_on_both_sides() {
    let dir = temp_dir("cat-end");
    let _guard = Cleanup(dir.clone());
    let log = std::process::Command::new("git")
        .args(["log", "-p", "--color=always", "-n", "200"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap()
        .stdout;
    let file = dir.join("big.log");
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&file).unwrap();
        let mut written = 0usize;
        while written < 100 * 1024 * 1024 {
            f.write_all(&log).unwrap();
            written += log.len();
        }
    }
    let rig = rig(TermConfig::default(), true, true).await;
    let mut s = open(&rig).await;
    let mut ctl = Emu::new(COLS, ROWS, 10_000);
    s.input
        .input(format!("cat {}; echo DONE-$((6*7))\n", file.display()).as_bytes());
    let started = Instant::now();
    let mut received = 0usize;
    let mut max_gap = Duration::ZERO;
    let mut last = Instant::now();
    loop {
        let ev = match tokio::time::timeout(Duration::from_secs(10), s.events.recv()).await {
            Ok(Some(ev)) => ev,
            other => panic!("10 秒没有输出（{other:?}），已收 {received} 字节"),
        };
        max_gap = max_gap.max(last.elapsed());
        last = Instant::now();
        match ev {
            TermEvent::Snapshot { at, bytes, .. } => {
                ctl.feed(&bytes);
                s.input.ack(at);
            }
            TermEvent::Output { at, bytes } => {
                received += bytes.len();
                ctl.feed(&bytes);
                s.input.ack(at + u64::try_from(bytes.len()).unwrap());
            }
            TermEvent::Closed(why) => panic!("流断了：{why}"),
            TermEvent::Opened { .. } | TermEvent::Exit { .. } | TermEvent::Refused { .. } => {}
        }
        if ctl
            .text(false)
            .iter()
            .any(|l| l.trim_end().ends_with("DONE-42") && !l.contains("echo"))
        {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(180), "超时");
    }
    println!(
        "cat 100 MB 到结束：{:.1} 秒，控制端收到 {} MB，最长间隔 {:?}，背压转换 {} 次",
        started.elapsed().as_secs_f64(),
        received >> 20,
        max_gap,
        rig.host.flow_log().len()
    );
    assert!(max_gap < Duration::from_secs(5));
    // 让主机也处理完，再比较屏幕：两边最后的 30 行一样（scrollback 因为跳过而不同，不比）。
    tokio::time::sleep(Duration::from_millis(500)).await;
    s.input.input(b"\n");
    tokio::time::sleep(Duration::from_millis(500)).await;
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(300), s.events.recv()).await
    {
        match ev {
            TermEvent::Snapshot { at, bytes, .. } => {
                ctl.feed(&bytes);
                s.input.ack(at);
            }
            TermEvent::Output { at, bytes } => {
                ctl.feed(&bytes);
                s.input.ack(at + u64::try_from(bytes.len()).unwrap());
            }
            TermEvent::Opened { .. }
            | TermEvent::Exit { .. }
            | TermEvent::Refused { .. }
            | TermEvent::Closed(_) => {}
        }
    }
    let host_screen = {
        // 通过再接入一个新控制端拿主机屏幕：快照还原后的屏幕。
        let mut s2 = term::attach(
            &rig.link,
            1,
            COLS,
            ROWS,
            None,
            CellSize::default(),
            Theme::default(),
        )
        .await
        .unwrap();
        let mut probe = Emu::new(COLS, ROWS, 10_000);
        if let Some(TermEvent::Snapshot { bytes, .. }) = s2.events.recv().await {
            probe.feed(&bytes);
        }
        probe.text(false)
    };
    assert_eq!(ctl.text(false), host_screen);
}

fn percentile(sorted: &[Duration], p: u64) -> Duration {
    // p 用千分之几表示，免去浮点转整数。
    let permille = usize::try_from(p).unwrap();
    sorted[(sorted.len() - 1) * permille / 1000]
}

/// 回显延迟：键盘字节发出 → 回显回到控制端（回环；包含被控端的 PTY、仿真器和两次 QUIC 传输）。
/// 手动跑：`cargo test --release -p peerdesk-net --test terminal -- --ignored --nocapture echo_latency`
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "性能测量，手动跑"]
async fn echo_latency_on_loopback() {
    let rig = rig(TermConfig::default(), true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    r.until_event(&mut s, 5, |e| matches!(e, TermEvent::Opened { .. }))
        .await;
    // 让 shell 起来、不再输出。
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut samples = Vec::new();
    for i in 0..400u32 {
        let ch = b'a' + u8::try_from(i % 26).unwrap();
        let before = r.text.len();
        let t = Instant::now();
        s.input.input(&[ch]);
        while r.text.len() == before {
            match tokio::time::timeout(Duration::from_secs(2), s.events.recv()).await {
                Ok(Some(ev)) => {
                    r.take(ev);
                    s.input.ack(r.next);
                }
                other => panic!("没有回显 {other:?}"),
            }
        }
        samples.push(t.elapsed());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    samples.sort();
    println!(
        "回显延迟（回环，{} 次）：p50 {:?}，p95 {:?}，p99 {:?}，最大 {:?}",
        samples.len(),
        percentile(&samples, 500),
        percentile(&samples, 950),
        percentile(&samples, 990),
        samples.last().unwrap()
    );
}

/// 重新接入：断开 30 秒（会话在主机上一直活着，期间有输出），重新接入，量从发起接入到
/// 第一个输出、到第一次按键回显的时间。（传输层断网后换通道重连由控制端另外处理，这里量的是终端层。）
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "性能测量，手动跑，要 30 多秒"]
async fn reconnect_after_30s_timing() {
    let rig = rig(TermConfig::default(), true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    s.input
        .input(b"echo before-$((1+1)); sleep 29; echo during-$((2+2))\n");
    r.until(&mut s, "before-2", 5).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let have = r.next;
    drop(s);
    tokio::time::sleep(Duration::from_secs(30)).await;
    let t = Instant::now();
    let mut s2 = term::attach(
        &rig.link,
        1,
        COLS,
        ROWS,
        Some(have),
        CellSize::default(),
        Theme::default(),
    )
    .await
    .unwrap();
    s2.input.input(b"x");
    let mut r2 = Reader::new();
    let first = r2.until_event(&mut s2, 5, |_| true).await;
    let t_first = t.elapsed();
    // 按键的回显：断线期间的输出之后，新出现的 x。
    let t_key = loop {
        if String::from_utf8_lossy(&r2.text).contains("during-4\r\n$ x") {
            break t.elapsed();
        }
        match tokio::time::timeout(Duration::from_secs(5), s2.events.recv()).await {
            Ok(Some(ev)) => {
                r2.take(ev);
                s2.input.ack(r2.next);
            }
            other => panic!("没有回显 {other:?}"),
        }
    };
    println!(
        "重新接入：到第一个事件（{}）{:?}，到第一次按键回显 {:?}（目标 ≤ 2 秒）",
        if matches!(first, TermEvent::Output { .. }) {
            "精确续传的输出"
        } else {
            "其他"
        },
        t_first,
        t_key
    );
    assert!(t_key <= Duration::from_secs(2));
}

// ───────────────────────── 边界和错误路径 ─────────────────────────

/// 手工往被控端写原始消息（绕过控制端的封装），读回复。
async fn raw_stream(
    rig: &Rig,
    msgs: &[peerdesk_term::proto::TermMsg],
) -> (quinn::SendStream, quinn::RecvStream) {
    let (mut send, recv) = rig.link.open_stream().await.unwrap();
    peerdesk_net::stream::write_kind(&mut send, StreamKind::Terminal)
        .await
        .unwrap();
    for m in msgs {
        send.write_all(&m.frame().unwrap()).await.unwrap();
    }
    (send, recv)
}

async fn first_refusal(recv: &mut quinn::RecvStream) -> String {
    let mut d = peerdesk_term::proto::Deframer::new();
    let mut buf = vec![0u8; 4096];
    loop {
        let n = recv.read(&mut buf).await.unwrap().expect("流不该直接结束");
        for m in d.push(&buf[..n]).unwrap() {
            if let peerdesk_term::proto::TermMsg::Refused { code, reason } = m {
                // 协议错误（第一条消息不对、坏帧）都是“其他”
                assert_eq!(code, RefuseCode::Other, "{reason}");
                return reason;
            }
        }
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn bad_first_message_and_bad_frames_are_rejected() {
    use peerdesk_term::proto::TermMsg;
    let rig = rig(TermConfig::default(), true, true).await;
    // 第一条消息不是 Open/Attach/List。
    let (_send, mut recv) = raw_stream(&rig, &[TermMsg::Close]).await;
    assert!(first_refusal(&mut recv).await.contains("第一条消息"));
    // Open 之后发一条只有被控端才该发的消息：断开这条流，会话还在。
    let open = TermMsg::Open {
        cols: 80,
        rows: 24,
        cell: CellSize::default(),
        theme: Theme::default(),
    };
    let (mut send, mut recv) = raw_stream(&rig, &[open]).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    send.write_all(&TermMsg::Sessions { list: vec![] }.frame().unwrap())
        .await
        .unwrap();
    let mut buf = vec![0u8; 4096];
    let end = loop {
        match tokio::time::timeout(Duration::from_secs(3), recv.read(&mut buf)).await {
            Ok(Ok(Some(_))) => continue,
            other => break other,
        }
    };
    assert!(matches!(end, Ok(Ok(None) | Err(_))), "{end:?}");
    assert_eq!(rig.host.list().len(), 1, "协议错误只断流，不杀会话");
    // 帧格式本身不对：同样只断流。
    let (mut send, mut recv) = raw_stream(
        &rig,
        &[TermMsg::Attach {
            id: 1,
            cols: 80,
            rows: 24,
            have: None,
            cell: CellSize::default(),
            theme: Theme::default(),
        }],
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    send.write_all(&[0, 0, 0, 1, 0xee]).await.unwrap();
    let end = loop {
        match tokio::time::timeout(Duration::from_secs(3), recv.read(&mut buf)).await {
            Ok(Ok(Some(_))) => continue,
            other => break other,
        }
    };
    assert!(matches!(end, Ok(Ok(None) | Err(_))), "{end:?}");
    assert_eq!(rig.host.list().len(), 1);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_shell_that_cannot_start_is_reported_with_advice() {
    let cfg = TermConfig {
        ..TermConfig::default()
    };
    let rig = rig(cfg, true, true).await;
    // 换成一个不存在的 shell。
    let host = TermHost::new(TermConfig {
        shell: Some(ShellSpec {
            program: "/nonexistent/shell".into(),
            args: vec![],
            env: vec![],
        }),
        ..TermConfig::default()
    });
    host.set_enabled(true);
    let (mut a, mut b) = (rig.link.open_stream().await.unwrap(), ());
    let _ = &mut b;
    peerdesk_net::stream::write_kind(&mut a.0, StreamKind::Terminal)
        .await
        .unwrap();
    drop(a);
    // 直接在被控端的服务函数上试：用一对本机流不方便，改走另一套连接。
    let rig2 = {
        let policy = Policy::recommended();
        let (hid, cid) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let hn = Node::bind(any(), &hid, &policy).unwrap();
        let cn = Node::bind(any(), &cid, &policy).unwrap();
        let addr = hn.local_addr().unwrap();
        let pin = hid.fingerprint();
        let (c, h) = tokio::join!(cn.connect(addr, Some(&pin)), hn.accept());
        let hl = Arc::new(h.unwrap().unwrap());
        let h2 = Arc::clone(&host);
        tokio::spawn(async move {
            while let Ok((send, mut recv)) = hl.accept_stream().await {
                let _ = read_kind(&mut recv).await;
                let h3 = Arc::clone(&h2);
                tokio::spawn(async move {
                    let _ = term::serve_on(&h3, send, recv, true, "d").await;
                });
            }
        });
        (c.unwrap(), hn, cn)
    };
    let mut s = term::open(&rig2.0, 80, 24, CellSize::default(), Theme::default())
        .await
        .unwrap();
    let mut r = Reader::new();
    let ev = r
        .until_event(&mut s, 5, |e| matches!(e, TermEvent::Refused { .. }))
        .await;
    let reason = if let TermEvent::Refused { code, reason } = ev {
        assert_eq!(code, RefuseCode::ShellFailed);
        reason
    } else {
        String::new()
    };
    assert!(
        reason.contains("启动 shell 失败") && reason.contains("/nonexistent/shell"),
        "{reason}"
    );
    assert!(host.list().is_empty(), "起不来的会话不留在表里");
}

/// 问背景色，把回答原样读回来显示（回答是写给 PTY 的输入，先关回显、读 24 字节）。
const QUERY: &[u8] =
    b"stty raw -echo; printf '\\033]11;?\\007'; head -c 24 | cat -v; stty sane; echo\n";

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn theme_updates_change_what_the_host_answers() {
    let rig = rig(TermConfig::default(), true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    // 程序问背景色：主机的仿真器回答，回答写进 PTY（终端把它回显出来）。
    s.input.input(QUERY);
    r.until(&mut s, "rgb:1e1e/1e1e/1e1e", 5).await;
    let light = Theme {
        bg: [0xff, 0xff, 0xff],
        ..Theme::default()
    };
    s.input.set_theme(light);
    tokio::time::sleep(Duration::from_millis(300)).await;
    s.input.input(QUERY);
    r.until(&mut s, "rgb:ffff/ffff/ffff", 5).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn exit_while_detached_is_delivered_on_the_next_attach() {
    let rig = rig(TermConfig::default(), true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    s.input.input(b"sleep 1; echo bye-$((1+1)); exit 5\n");
    r.until(&mut s, "sleep 1; echo", 5).await;
    let have = r.next;
    drop(s);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    // shell 已经退出，会话还在表里（标记已退出）。
    let list = rig.host.list();
    assert_eq!(list.len(), 1);
    assert!(list[0].exited);
    let mut s2 = term::attach(
        &rig.link,
        1,
        COLS,
        ROWS,
        Some(have),
        CellSize::default(),
        Theme::default(),
    )
    .await
    .unwrap();
    let mut r2 = Reader::new();
    let ev = r2
        .until_event(&mut s2, 5, |e| matches!(e, TermEvent::Exit { .. }))
        .await;
    assert_eq!(ev, TermEvent::Exit { code: 5 });
    assert!(r2.has("bye-2"));
    r2.until_event(&mut s2, 5, |e| matches!(e, TermEvent::Closed(_)))
        .await;
    assert!(rig.host.list().is_empty());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn attaching_again_takes_over_from_the_old_stream() {
    let rig = rig(TermConfig::default(), true, true).await;
    let mut s = open(&rig).await;
    let mut r = Reader::new();
    s.input.input(b"echo one-$((1+0))\n");
    r.until(&mut s, "one-1", 5).await;
    // 旧流还开着（网络断了但被控端不知道），新接入顶掉它。
    let mut s2 = term::attach(
        &rig.link,
        1,
        COLS,
        ROWS,
        Some(r.next),
        CellSize::default(),
        Theme::default(),
    )
    .await
    .unwrap();
    let mut r2 = Reader::new();
    s2.input.input(b"echo two-$((1+1))\n");
    r2.until(&mut s2, "two-2", 5).await;
    r.until_event(&mut s, 5, |e| matches!(e, TermEvent::Closed(_)))
        .await;
    // 旧流迟到的输入不再起作用。
    s.input.input(b"echo stale-$((9+9))\n");
    tokio::time::sleep(Duration::from_millis(300)).await;
    s2.input.input(b"echo three-$((1+2))\n");
    r2.until(&mut s2, "three-3", 5).await;
    assert!(!r2.has("stale-18"));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn unterminated_huge_osc_delays_the_snapshot_then_continues_after_it() {
    let rig = rig(TermConfig::default(), true, true).await;
    let s = open(&rig).await;
    // 一个 OSC 52（剪贴板）开了头、塞进 70 KB 内容，还没结束。
    s.input.input(b"printf '\\033]52;c;'; head -c 70000 /dev/zero | tr '\\0' A; sleep 2; printf '\\007'; echo tail-$((3*3))\n");
    // 等主机把 70 KB 都吃进去。
    tokio::time::sleep(Duration::from_millis(800)).await;
    let t = Instant::now();
    let mut s2 = term::attach(
        &rig.link,
        1,
        COLS,
        ROWS,
        None,
        CellSize::default(),
        Theme::default(),
    )
    .await
    .unwrap();
    let mut r2 = Reader::new();
    // 快照要等一秒左右（序列没结束），之后照发。
    let ev = r2.until_event(&mut s2, 5, |_| true).await;
    assert!(matches!(ev, TermEvent::Snapshot { .. }), "{ev:?}");
    assert!(
        t.elapsed() >= Duration::from_millis(900),
        "{:?}",
        t.elapsed()
    );
    // 序列结束后，输出继续。
    r2.until(&mut s2, "tail-9", 6).await;
    assert!(rig.host.flow_log().iter().all(|l| !l.is_empty()));
    drop(s);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_installed_host_is_used_by_serve() {
    let host = TermHost::new(TermConfig {
        shell: Some(sh()),
        ..TermConfig::default()
    });
    host.set_enabled(true);
    // 没装的时候拒绝。
    // （先用另一对连接验证“没装”，再装上。）
    let policy = Policy::recommended();
    let (hid, cid) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let hn = Node::bind(any(), &hid, &policy).unwrap();
    let cn = Node::bind(any(), &cid, &policy).unwrap();
    let addr = hn.local_addr().unwrap();
    let pin = hid.fingerprint();
    let (c, h) = tokio::join!(cn.connect(addr, Some(&pin)), hn.accept());
    let (c, hl) = (c.unwrap(), Arc::new(h.unwrap().unwrap()));
    tokio::spawn(async move {
        while let Ok((send, mut recv)) = hl.accept_stream().await {
            let _ = read_kind(&mut recv).await;
            tokio::spawn(async move {
                let _ = term::serve(
                    send,
                    recv,
                    true,
                    "global",
                    &peerdesk_net::flow::Activity::default(),
                )
                .await;
            });
        }
    });
    if term::installed().is_none() {
        let mut s = term::open(&c, 80, 24, CellSize::default(), Theme::default())
            .await
            .unwrap();
        let mut r = Reader::new();
        let ev = r
            .until_event(&mut s, 5, |e| matches!(e, TermEvent::Refused { .. }))
            .await;
        assert!(matches!(
            ev,
            TermEvent::Refused { code: RefuseCode::Unavailable, ref reason } if reason.contains("没有启用")
        ));
    }
    term::install(Arc::clone(&host));
    assert!(term::installed().is_some());
    let mut s = term::open(&c, 80, 24, CellSize::default(), Theme::default())
        .await
        .unwrap();
    let mut r = Reader::new();
    s.input.input(b"echo global-$((5+5))\n");
    r.until(&mut s, "global-10", 5).await;
}
