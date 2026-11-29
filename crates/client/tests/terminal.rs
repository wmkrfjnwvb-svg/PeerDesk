//! 控制端的终端走完整条链路：真实的 QUIC 连接（本机回环）、真实的 `/bin/sh`、真实的 `TermSession`，
//! 控制端用界面里的同一套代码（后台连接、标签的状态机、仿真器、按键编码、分段排版）。
//! 打 `echo 中文`，看画出来的格子：中文正好占两格、位置对。再断开、带 `have` 接回，接着用。

#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{Key, Modifiers};
use peerdesk::gui::terminal::cells::build_row;
use peerdesk::gui::terminal::colors::{Resolver, Scheme};
use peerdesk::gui::terminal::connect::{Connector, Open};
use peerdesk::gui::terminal::tab::{Link as TabLink, Phase, Request, Tab};
use peerdesk::gui::terminal::view::TermView;
use peerdesk_core::crypto::Policy;
use peerdesk_net::stream::{read_kind, StreamKind};
use peerdesk_net::term::{self, TermConfig, TermHost};
use peerdesk_net::{Identity, Node};
use peerdesk_term::alacritty_terminal::index::Line;
use peerdesk_term::proto::CellSize;
use peerdesk_term::shell::{shell_spec, HostOs};

fn any() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

/// 被控端：回答这条连接上的终端流，shell 是 `/bin/sh`。
async fn rig() -> (Arc<peerdesk_net::Link>, Arc<TermHost>, (Node, Node)) {
    let policy = Policy::recommended();
    let (hid, cid) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let host_node = Node::bind(any(), &hid, &policy).unwrap();
    let ctrl_node = Node::bind(any(), &cid, &policy).unwrap();
    let addr = host_node.local_addr().unwrap();
    let pin = hid.fingerprint();
    let (c, h) = tokio::join!(ctrl_node.connect(addr, Some(&pin)), host_node.accept());
    let host_link = Arc::new(h.unwrap().unwrap());
    let env: Vec<(String, String)> = std::env::vars().collect();
    let mut spec = shell_spec("/bin/sh", &env, HostOs::current());
    spec.args.clear();
    spec.env.push(("PS1".into(), "$ ".into()));
    let host = TermHost::new(TermConfig {
        shell: Some(spec),
        ..TermConfig::default()
    });
    host.set_enabled(true);
    let h2 = Arc::clone(&host);
    tokio::spawn(async move {
        while let Ok((send, mut recv)) = host_link.accept_stream().await {
            assert_eq!(read_kind(&mut recv).await.unwrap(), StreamKind::Terminal);
            let h3 = Arc::clone(&h2);
            tokio::spawn(async move {
                let _ = term::serve_on(&h3, send, recv, true, "test").await;
            });
        }
    });
    (Arc::new(c.unwrap()), host, (host_node, ctrl_node))
}

/// 照窗口那样执行标签要的请求，等它的结果。
async fn run_request(
    view: &mut TermView,
    connector: &Connector,
    link: &Arc<peerdesk_net::Link>,
    req: Request,
) {
    let ((cols, rows), cell) = view.request_size();
    let open = Open {
        size: (cols, rows),
        cell,
        theme: Scheme::DARK.to_theme(),
        attach: match req {
            Request::Open => None,
            Request::Attach(id) => Some((id, view.have())),
        },
    };
    let rx = connector.open(Arc::clone(link), open);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(result) = rx.try_recv() {
            match result {
                Ok(io) => view.attach_io(Instant::now(), io),
                Err(why) => view.request_failed(Instant::now(), why),
            }
            return;
        }
        assert!(Instant::now() < deadline, "请求没有结果");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// 屏幕上的字（宽字符后面的占位格不算，和画出来的一样）。
fn screen_text(view: &TermView) -> Vec<String> {
    screen(view)
}

/// 屏幕上的字（宽字符后面的占位格不算，和画出来的一样）。
fn screen(view: &TermView) -> Vec<String> {
    use peerdesk_term::alacritty_terminal::term::cell::Flags;
    let grid = view.emu().term().grid();
    (0..i32::from(view.size().1))
        .map(|l| {
            grid[Line(l)]
                .into_iter()
                .filter(|c| !c.flags.contains(Flags::WIDE_CHAR_SPACER))
                .map(|c| c.c)
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

/// 一直收、解析，直到屏幕上出现 `needle`。
async fn until(view: &mut TermView, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut clock = Instant::now;
    loop {
        view.pump(Instant::now(), Duration::from_millis(4), &mut clock);
        if screen(view).iter().any(|l| l.contains(needle)) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "等不到 {needle:?}，屏幕：{:?}",
            screen(view)
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn typing_echo_chinese_renders_wide_cells_and_reattach_resumes() {
    let (link, host, _nodes) = rig().await;
    let connector = Connector::new(Arc::new(|| {})).unwrap();
    let mut view = TermView::new("loopback", Tab::open(), Scheme::DARK);
    let cell = CellSize {
        width: 8,
        height: 17,
    };
    view.layout((80, 24), cell, Instant::now());
    let key = Arc::as_ptr(&link) as usize;
    let req = view.poll(Instant::now(), TabLink::Up(key)).unwrap();
    assert_eq!(req, Request::Open);
    run_request(&mut view, &connector, &link, req).await;
    until(&mut view, "$").await;
    assert_eq!(view.tab().phase(), &Phase::Live);
    assert_eq!(view.tab().id(), Some(1));
    assert_eq!(host.attached(), 1, "被控端知道有人接着终端");

    // 打字：文字走 Text，回车走按键编码
    assert!(view.text("echo 中文"));
    assert!(view.key(Key::Enter, Modifiers::NONE));
    // 一帧的输入事件处理完（界面每帧都这么做）
    view.end_of_events();
    until(&mut view, "中文").await;
    // 输出那一行（不是回显的命令行）
    let lines = screen(&view);
    let row = lines
        .iter()
        .position(|l| l == "中文")
        .unwrap_or_else(|| panic!("没有输出行：{lines:?}"));
    let grid = view.emu().term().grid();
    let colors = view.emu().term().colors();
    let spec = build_row(
        grid[Line(i32::try_from(row).unwrap())].into_iter(),
        &Resolver::new(&Scheme::DARK, colors),
    );
    assert_eq!(spec.texts.len(), 1);
    let run = &spec.texts[0];
    assert_eq!(
        (run.col, run.width, run.cells, run.text.as_str()),
        (0, 2, 4, "中文")
    );
    // 回显的那一行：命令在提示符后面，“中”从第 7 列开始（"$ echo " 占 7 格）
    let echo = lines.iter().position(|l| l.contains("echo 中文")).unwrap();
    let spec = build_row(
        grid[Line(i32::try_from(echo).unwrap())].into_iter(),
        &Resolver::new(&Scheme::DARK, colors),
    );
    let wide: Vec<_> = spec.texts.iter().filter(|t| t.width == 2).collect();
    assert_eq!((wide[0].col, wide[0].text.as_str()), (7, "中文"));

    // 断开（丢掉流）：被控端的 shell 接着跑；标签进入重连，用 have 接回，一个字节不丢
    let have = view.have().unwrap();
    view.restart(false);
    assert_eq!(view.tab().phase(), &Phase::Connecting);
    let req = view.poll(Instant::now(), TabLink::Up(key)).unwrap();
    assert_eq!(req, Request::Attach(1));
    assert_eq!(view.have(), Some(have));
    run_request(&mut view, &connector, &link, req).await;
    // 接回后马上能输入（精确续传时会话可能没有新输出，流开好就算在线）
    assert_eq!(view.tab().phase(), &Phase::Live);
    assert!(view.text("echo again-$((6*7))"));
    view.key(Key::Enter, Modifiers::NONE);
    until(&mut view, "again-42").await;
    // 接回是精确续传：原来的内容还在，没有快照（没有清屏重画）
    assert!(screen(&view).iter().any(|l| l == "中文"));
    assert_eq!(view.skip(), None);

    // 改大小（防抖之后发给被控端）、换配色：走真实的 TermInput
    view.end_of_events();
    view.layout((90, 24), cell, Instant::now());
    view.layout((90, 24), cell, Instant::now() + Duration::from_millis(150));
    assert_eq!(view.size(), (90, 24));
    view.set_scheme(Scheme::LIGHT);
    view.text("stty size");
    view.key(Key::Enter, Modifiers::NONE);
    view.end_of_events();
    until(&mut view, "24 90").await;

    // 结束会话：被控端杀掉 shell
    assert!(view.end_session());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !host.list().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(host.list().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn listing_sessions_and_refusals_come_back_with_reasons() {
    let (link, host, _nodes) = rig().await;
    let connector = Connector::new(Arc::new(|| {})).unwrap();
    let wait = |rx: std::sync::mpsc::Receiver<
        Result<
            Vec<peerdesk_term::proto::SessionInfo>,
            peerdesk::gui::terminal::connect::ListFailure,
        >,
    >| async move {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(r) = rx.try_recv() {
                return r;
            }
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    assert_eq!(
        wait(connector.list(Arc::clone(&link))).await.unwrap(),
        vec![]
    );
    // 关掉终端权限：列会话也被拒，原因是被控端给的
    host.set_enabled(false);
    let why = wait(connector.list(Arc::clone(&link))).await.unwrap_err();
    assert_eq!(
        why.code,
        Some(peerdesk_term::proto::RefuseCode::NoPermission)
    );
    assert_eq!(why.details, term::NOT_ALLOWED);
    // 新开也被拒：标签进入“被拒”，带着原因
    let mut view = TermView::new("loopback", Tab::open(), Scheme::LIGHT);
    view.layout((80, 24), CellSize::default(), Instant::now());
    let req = view
        .poll(Instant::now(), TabLink::Up(Arc::as_ptr(&link) as usize))
        .unwrap();
    run_request(&mut view, &connector, &link, req).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut clock = Instant::now;
    while !matches!(view.tab().phase(), Phase::Refused(_)) {
        view.pump(Instant::now(), Duration::from_millis(4), &mut clock);
        assert!(Instant::now() < deadline, "{:?}", view.tab().phase());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        view.tab().phase(),
        &Phase::Refused(peerdesk::gui::terminal::tab::Refusal {
            code: peerdesk_term::proto::RefuseCode::NoPermission,
            reason: term::NOT_ALLOWED.into(),
        })
    );
    assert!(format!("{connector:?}").contains("Connector"));
    // 连接断了：列会话的失败没有种类，原文是网络错误
    link.close("测试");
    let why = wait(connector.list(Arc::clone(&link))).await.unwrap_err();
    assert_eq!(why.code, None);
    assert!(!why.details.is_empty());
    // 新开也开不了：原文交给标签（标签进入“断开”，说打不开连接）
    let rx = connector.open(
        Arc::clone(&link),
        Open {
            size: (80, 24),
            cell: CellSize::default(),
            theme: Scheme::DARK.to_theme(),
            attach: None,
        },
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let failed = loop {
        if let Ok(r) = rx.try_recv() {
            break r;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    assert!(failed.is_err());
}

/// 测试用的临时目录，测试失败也会删掉。
struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 界面那条路走一遍 100 MB 的 `cat`（真实的 `git log -p --color` 拼起来），中途按 Ctrl+C：
/// 量从按下到控制端屏幕上出现 shell 的回话要多久，以及帧时间、帧间隔最长多少。
/// 控制端和界面一样：每帧解析最多 4 ms、在没有窗口的 egui 里画、按 60 帧每秒的节奏。
/// 手动跑：`cargo test -p peerdesk --test terminal -- --ignored --nocapture ctrl_c`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "量 Ctrl+C 生效时间，手动跑"]
#[allow(clippy::print_stderr)]
async fn ctrl_c_during_a_100mb_cat_shows_the_prompt_quickly() {
    use eframe::egui::{self, CentralPanel, Frame, Pos2, RawInput, Rect};
    use peerdesk::gui::terminal::render::{self, RowCache};

    let dir = TempDir(std::env::temp_dir().join(format!("peerdesk-cat-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    // 只取源代码的改动：仓库里的终端录制（tests/data/*.raw）带着设备属性、颜色这些查询，cat 出来时
    // 被控端的仿真器会照实回答，回答进了 shell 的输入，Ctrl+C 之后命令行上是一串乱码（真终端也一样），
    // 量的就不是 Ctrl+C 了。
    let log = std::process::Command::new("git")
        .args(["log", "-p", "--color=always", "-n", "400", "--"])
        .args(["../client/src", "../net/src", "../core/src"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap()
        .stdout;
    assert!(log.len() > 100_000, "需要真实的 git 输出");
    assert!(
        !log.windows(2).any(|w| w[0] == 0x1b && w[1] != b'['),
        "只该有 CSI（颜色）"
    );
    let file = dir.0.join("big.log");
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&file).unwrap();
        let mut written = 0usize;
        while written < 100 * 1024 * 1024 {
            f.write_all(&log).unwrap();
            written += log.len();
        }
    }
    let (link, host, _nodes) = rig().await;
    let connector = Connector::new(Arc::new(|| {})).unwrap();
    let ctx = egui::Context::default();
    let (defs, _) = peerdesk::gui::fonts::definitions();
    ctx.set_fonts(defs);
    let _ = ctx.run(RawInput::default(), |_| {});
    let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1200.0, 800.0));
    let mut view = TermView::new("loopback", Tab::open(), Scheme::DARK);
    let mut cache = RowCache::default();
    let s = peerdesk::gui::i18n::strings(peerdesk::gui::i18n::Lang::Zh);
    let frame = |view: &mut TermView, cache: &mut RowCache| {
        let input = RawInput {
            screen_rect: Some(screen),
            ..RawInput::default()
        };
        let out = ctx.run(input, |ctx| {
            CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                let area = ui.max_rect();
                let opts = render::Options {
                    mac_shortcuts: false,
                    take_focus: false,
                    now: Instant::now(),
                };
                let _ = render::show(ui, area, view, cache, s, opts);
            });
        });
        let _ = ctx.tessellate(out.shapes, out.pixels_per_point);
    };
    // 先排一帧定下大小，再新开
    frame(&mut view, &mut cache);
    let cell_px = view.request_size().1;
    let key = Arc::as_ptr(&link) as usize;
    let req = view.poll(Instant::now(), TabLink::Up(key)).unwrap();
    run_request(&mut view, &connector, &link, req).await;
    until(&mut view, "$").await;
    view.text(&format!("cat {}", file.display()));
    view.key(Key::Enter, Modifiers::NONE);
    view.end_of_events();
    let started = Instant::now();
    let mut ctrl_c_at = None;
    let mut took = None;
    let mut frame_max = Duration::ZERO;
    let mut gap_max = Duration::ZERO;
    let mut last_start = Instant::now();
    let tick = Duration::from_micros(16_667);
    let mut frames = 0u64;
    let mut flow_seen = 0usize;
    let mut last_report = Instant::now();
    while took.is_none() {
        let t = Instant::now();
        gap_max = gap_max.max(t - last_start);
        last_start = t;
        frame(&mut view, &mut cache);
        frame_max = frame_max.max(t.elapsed());
        if ctrl_c_at.is_none() && started.elapsed() > Duration::from_millis(1500) {
            let ctrl = Modifiers {
                ctrl: true,
                command: true,
                ..Modifiers::NONE
            };
            assert!(
                view.key(Key::C, ctrl),
                "Ctrl+C 没发出去：{:?}",
                view.tab().phase()
            );
            view.end_of_events();
            assert!(view.text("echo INTERRUPTED-$((6*7))"));
            assert!(view.key(Key::Enter, Modifiers::NONE));
            view.end_of_events();
            ctrl_c_at = Some(Instant::now());
        }
        if let Some(at) = ctrl_c_at {
            if std::env::var_os("TRACE").is_some() && took.is_none() {
                let log = host.flow_log();
                if log.len() != flow_seen {
                    for l in log.iter().skip(flow_seen) {
                        eprintln!("  +{:>4} ms 背压：{l}", at.elapsed().as_millis());
                    }
                    flow_seen = log.len();
                }
                eprintln!(
                    "  +{:>4} ms 收到到 {:?} 排队 {} KB 确认到 {:?} 帧 {:?} 被控端最后输出 {:?}",
                    at.elapsed().as_millis(),
                    view.have(),
                    view.backlog() / 1024,
                    view.acked(),
                    t.elapsed(),
                    host.list().first().map(|i| i.last_output_ms)
                );
            }
            // 打进去的命令是 `$((6*7))`，只有 shell 真的执行了屏幕上才会出现 42
            // （shell 不清行，回话后面可能还留着 cat 的旧字，所以只看包含）
            if screen_text(&view)
                .iter()
                .any(|l| l.contains("INTERRUPTED-42"))
            {
                took = Some(at.elapsed());
            }
        }
        frames += 1;
        if last_report.elapsed() > Duration::from_secs(2) {
            last_report = Instant::now();
            eprintln!(
                "  {:>5.1} s：{frames} 帧，收到到 {:?}，排队 {} KB，帧时间最长 {frame_max:?}，阶段 {:?}，最后一行 {:?}",
                started.elapsed().as_secs_f64(),
                view.have(),
                view.backlog() / 1024,
                view.tab().phase(),
                screen_text(&view).iter().rev().find(|l| !l.is_empty()).cloned().unwrap_or_default()
            );
        }
        if started.elapsed() > Duration::from_secs(30) {
            for line in host.flow_log() {
                eprintln!("  背压：{line}");
            }
            // 被控端屏幕上是什么：再接入一个看快照
            let mut probe = TermView::new("probe", Tab::attach(1), Scheme::DARK);
            probe.layout(view.size(), cell_px, Instant::now());
            let req = probe.poll(Instant::now(), TabLink::Up(key)).unwrap();
            run_request(&mut probe, &connector, &link, req).await;
            tokio::time::sleep(Duration::from_millis(500)).await;
            let mut clock = Instant::now;
            probe.pump(Instant::now(), Duration::from_secs(1), &mut clock);
            // shell 还活着吗：再打一条命令
            let sent = probe.text("echo PROBE-$((2+3))");
            probe.key(Key::Enter, Modifiers::NONE);
            for _ in 0..40 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                probe.pump(Instant::now(), Duration::from_secs(1), &mut clock);
            }
            eprintln!(
                "  探针发出 {sent}，阶段 {:?}，会话 {:?}",
                probe.tab().phase(),
                host.list()
            );
            for l in screen_text(&probe).iter().rev().take(8) {
                eprintln!(
                    "  被控端屏幕：{:?}",
                    l.chars().take(120).collect::<String>()
                );
            }
            eprintln!(
                "  控制端模式：{:?}，阶段 {:?}，会话 {:?}",
                view.mode(),
                view.tab().phase(),
                host.list()
            );
            panic!("超时：确认到 {:?}，收到到 {:?}", view.acked(), view.have());
        }
        if let Some(left) = tick.checked_sub(t.elapsed()) {
            tokio::time::sleep(left).await;
        }
    }
    let took = took.unwrap();
    eprintln!(
        "界面路径 cat 100 MB + Ctrl+C：按下到屏幕上出现回话 {took:?}；帧时间最长 {frame_max:?}，帧间隔最长 {gap_max:?}；分隔线 {:?}",
        view.skip()
    );
    assert!(
        took < Duration::from_secs(1),
        "Ctrl+C 之后 {took:?} 才在屏幕上生效"
    );
}
