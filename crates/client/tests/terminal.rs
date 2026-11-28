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
        Result<Vec<peerdesk_term::proto::SessionInfo>, String>,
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
    assert_eq!(why, term::NOT_ALLOWED);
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
        &Phase::Refused(term::NOT_ALLOWED.into())
    );
}
