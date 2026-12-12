//! 仅在临时 Xvfb 上运行。外层 timeout 也用于发现剪贴板轮询死锁。
//! timeout 30 xvfb-run -a -s '-noreset -screen 0 1440x900x24' env PEERDESK_TEST_XVFB=1 cargo test -p peerdesk-platform --test x11_regression -- --ignored --test-threads 1
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::time::{Duration, Instant};

use peerdesk_core::clipboard::{Clip, ClipKind};
use peerdesk_core::input::InputEvent;
use peerdesk_net::clipsync::Copied;
use peerdesk_platform::{open_clipboard, open_input};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, CreateWindowAux, EventMask, WindowClass};
use x11rb::protocol::Event;

#[path = "x11_regression/quic.rs"]
mod quic;

fn isolated() {
    assert_eq!(std::env::var("PEERDESK_TEST_XVFB").as_deref(), Ok("1"));
}

#[test]
#[ignore = "需要隔离的 Xvfb，写入测试剪贴板"]
fn empty_files_then_text() {
    isolated();
    let board = open_clipboard(Box::new(|_| {})).unwrap().0;
    let mut writer = arboard::Clipboard::new().unwrap();
    writer.clear().unwrap();
    let empty = board.change_count();
    assert_eq!(board.read(), None);
    let path = std::env::current_dir().unwrap().join("Cargo.toml");
    writer.set().file_list(&[path]).unwrap();
    let files = board.change_count();
    assert_ne!(empty, files);
    assert!(
        matches!(board.read(), Some(Copied::Clip(Clip {kind: ClipKind::Files, data})) if !data.is_empty())
    );
    writer.set_text("Linux → Windows").unwrap();
    assert_ne!(files, board.change_count());
    assert_eq!(
        board.read(),
        Some(Copied::Clip(Clip::text("Linux → Windows")))
    );
    board.write(&Clip::text("已收到")).unwrap();
    assert_eq!(writer.get_text().unwrap(), "已收到");
}

#[test]
#[ignore = "需要隔离的 Xvfb，向测试窗口注入按键"]
fn application_receives_secondary_button_after_release_all() {
    isolated();
    let conn = button_window();
    let mut sink = open_input().unwrap();
    sink.inject(&InputEvent::MouseMove { x: 32768, y: 32768 });
    for button in [0, 1, 1] {
        sink.inject(&InputEvent::MouseButton { button, down: true });
        if button == 0 {
            sink.inject(&InputEvent::ReleaseAll);
        } else {
            sink.inject(&InputEvent::MouseButton {
                button,
                down: false,
            });
        }
    }
    assert_eq!(
        buttons(&conn, 6),
        [
            (1, true),
            (1, false),
            (3, true),
            (3, false),
            (3, true),
            (3, false)
        ]
    );
}

fn button_window() -> x11rb::rust_connection::RustConnection {
    let (conn, screen) = x11rb::connect(None).unwrap();
    let root = conn.setup().roots.get(screen).unwrap();
    let win = conn.generate_id().unwrap();
    let mask = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE;
    conn.create_window(
        0,
        win,
        root.root,
        0,
        0,
        root.width_in_pixels,
        root.height_in_pixels,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new().event_mask(mask),
    )
    .unwrap()
    .check()
    .unwrap();
    conn.map_window(win).unwrap().check().unwrap();
    conn
}

fn buttons(conn: &x11rb::rust_connection::RustConnection, count: usize) -> Vec<(u8, bool)> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut received = Vec::new();
    while Instant::now() < deadline && received.len() < count {
        match conn.poll_for_event().unwrap() {
            Some(Event::ButtonPress(e)) => received.push((e.detail, true)),
            Some(Event::ButtonRelease(e)) => received.push((e.detail, false)),
            None => std::thread::sleep(Duration::from_millis(5)),
            _ => {}
        }
    }
    received
}
