//! `clip.rs` 的测试：用内存里的剪贴板，不碰开发者电脑的系统剪贴板。
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use peerdesk_net::term::TermEvent;
use peerdesk_term::alacritty_terminal::index::Side;
use peerdesk_term::proto::{CellSize, Theme};
use tokio::sync::mpsc;

use super::*;
use crate::gui::i18n::{EN, ZH};
use crate::gui::terminal::colors::Scheme;
use crate::gui::terminal::tab::{Link, Request, Tab};
use crate::gui::terminal::view::{Io, Wire};

#[derive(Debug, Clone, Default)]
struct Rec(Arc<Mutex<Vec<u8>>>);

impl Wire for Rec {
    fn input(&self, bytes: &[u8]) {
        self.0.lock().unwrap().extend_from_slice(bytes);
    }
    fn resize(&self, _: u16, _: u16, _: CellSize) {}
    fn set_theme(&self, _: Theme) {}
    fn close(&self) {}
    fn ack(&self, _: u64) {}
}

impl Rec {
    fn take(&self) -> Vec<u8> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// 内存剪贴板：读写同一份内容；可以让写失败、让读失败、让写进去的马上被别人改掉。
#[derive(Debug, Default)]
struct Mem {
    text: Option<String>,
    write_error: Option<String>,
    read_error: Option<String>,
    hijack: Option<String>,
    writes: usize,
    reads: usize,
}

impl TermClipboard for Mem {
    fn read_text(&mut self) -> Result<Option<String>, String> {
        self.reads += 1;
        match &self.read_error {
            Some(e) => Err(e.clone()),
            None => Ok(self.text.clone()),
        }
    }
    fn write_text(&mut self, text: &str) -> Result<(), String> {
        self.writes += 1;
        if let Some(e) = &self.write_error {
            return Err(e.clone());
        }
        self.text = Some(self.hijack.clone().unwrap_or_else(|| text.to_owned()));
        Ok(())
    }
}

const STEP: Duration = Duration::from_millis(50);

fn view() -> (TermView, Rec, mpsc::Sender<TermEvent>, Instant) {
    let now = Instant::now();
    let mut view = TermView::new("dev", Tab::open(), Scheme::DARK);
    assert_eq!(view.poll(now, Link::Up(1)), Some(Request::Open));
    let rec = Rec::default();
    let (tx, rx) = mpsc::channel(64);
    view.attach_io(
        now,
        Io {
            wire: Box::new(rec.clone()),
            events: rx,
        },
    );
    tx.try_send(TermEvent::Opened {
        id: 1,
        shell: "/bin/sh".into(),
    })
    .unwrap();
    view.pump(now, STEP, &mut Instant::now);
    rec.take();
    (view, rec, tx, now)
}

/// 屏幕上写了 hello 并选中。
fn selected() -> (TermView, Rec) {
    let (mut v, rec, tx, now) = view();
    tx.try_send(TermEvent::Output {
        at: 0,
        bytes: b"hello".to_vec(),
    })
    .unwrap();
    v.pump(now, STEP, &mut Instant::now);
    v.select_press(now, 0, 0, Side::Left, false);
    v.select_drag(4, 0, Side::Right);
    rec.take();
    (v, rec)
}

#[test]
fn copy_then_paste_uses_the_same_clipboard_and_gets_the_new_text() {
    // 剪贴板里原来是更早复制的东西；终端里刚复制 hello，粘贴必须是 hello
    let mut clip = Mem {
        text: Some("older".into()),
        ..Mem::default()
    };
    let (mut v, rec) = selected();
    assert_eq!(copy_selection(&v, &mut clip), Some(Ok(())));
    assert_eq!(clip.text.as_deref(), Some("hello"));
    assert_eq!(paste(&mut v, &mut clip, None), Ok(()));
    assert_eq!(rec.take(), b"hello");
}

#[test]
fn copy_without_selection_leaves_the_clipboard_alone() {
    let mut clip = Mem {
        text: Some("older".into()),
        ..Mem::default()
    };
    let (v, _, _, _) = view();
    assert_eq!(copy_selection(&v, &mut clip), None);
    assert_eq!((clip.writes, clip.reads), (0, 0));
    assert_eq!(clip.text.as_deref(), Some("older"));
}

#[test]
fn copy_says_why_it_failed_instead_of_pretending() {
    let mut clip = Mem {
        write_error: Some("打不开剪贴板：忙".into()),
        text: Some("older".into()),
        ..Mem::default()
    };
    assert_eq!(
        copy(&mut clip, "x"),
        Err(CopyFailure::Write("打不开剪贴板：忙".into()))
    );
    // 写成功但马上被别的程序改了：读回来对不上
    let mut clip = Mem {
        hijack: Some("别人写的".into()),
        ..Mem::default()
    };
    assert_eq!(copy(&mut clip, "x"), Err(CopyFailure::ReadBack));
    // 写成功但读回来读不出、或者是空的，同样不算成功
    let mut clip = Mem {
        read_error: Some("忙".into()),
        ..Mem::default()
    };
    assert_eq!(copy(&mut clip, "x"), Err(CopyFailure::ReadBack));
    let mut clip = Mem {
        hijack: Some(String::new()),
        ..Mem::default()
    };
    assert_eq!(copy(&mut clip, "x"), Err(CopyFailure::ReadBack));
}

#[test]
fn copy_check_ignores_crlf_conversion() {
    // Windows 的剪贴板把 \n 存成 \r\n，读回来可能是 \r\n
    let mut clip = Mem {
        hijack: Some("a\r\nb".into()),
        ..Mem::default()
    };
    assert_eq!(copy(&mut clip, "a\nb"), Ok(()));
}

#[test]
fn paste_falls_back_to_the_key_event_text_only_when_the_clipboard_gives_nothing() {
    let (mut v, rec, _, _) = view();
    // 剪贴板有内容：用它，不用事件里的
    let mut clip = Mem {
        text: Some("now".into()),
        ..Mem::default()
    };
    assert_eq!(paste(&mut v, &mut clip, Some("event")), Ok(()));
    assert_eq!(rec.take(), b"now");
    // 读不出来：用事件里的
    let mut bad = Mem {
        read_error: Some("忙".into()),
        ..Mem::default()
    };
    assert_eq!(paste(&mut v, &mut bad, Some("event")), Ok(()));
    assert_eq!(rec.take(), b"event");
    // 空：也用事件里的
    let mut empty = Mem::default();
    assert_eq!(paste(&mut v, &mut empty, Some("event")), Ok(()));
    assert_eq!(rec.take(), b"event");
    // 兜底也是空：失败，原因照实说
    assert_eq!(
        paste(&mut v, &mut empty, Some("")),
        Err(PasteFailure::Empty)
    );
    assert_eq!(paste(&mut v, &mut empty, None), Err(PasteFailure::Empty));
    assert_eq!(
        paste(&mut v, &mut bad, None),
        Err(PasteFailure::Unreadable("忙".into()))
    );
    assert!(rec.take().is_empty());
}

#[test]
fn a_frame_copies_first_then_pastes_and_reports_failures() {
    let (mut v, rec) = selected();
    let mut clip = Mem::default();
    // 同一帧又复制又粘贴：先复制，粘贴读到的是刚复制的
    let got = handle_requests(&mut v, &mut clip, Some("hello"), Some("evt"));
    assert_eq!(got, vec![Outcome::Copied]);
    assert_eq!(rec.take(), b"hello");
    // 什么请求都没有：什么都不做
    assert!(handle_requests(&mut v, &mut clip, None, None).is_empty());
    // 复制失败、粘贴失败都带出来
    let mut bad = Mem {
        write_error: Some("忙".into()),
        ..Mem::default()
    };
    let got = handle_requests(&mut v, &mut bad, Some("x"), Some(""));
    assert_eq!(
        got,
        vec![
            Outcome::CopyFailed(CopyFailure::Write("忙".into())),
            Outcome::PasteFailed(PasteFailure::Empty),
        ]
    );
}

#[test]
fn notes_are_in_the_users_language() {
    assert_eq!(Outcome::Copied.note(&ZH), "已复制");
    assert_eq!(Outcome::Copied.note(&EN), "Copied");
    assert_eq!(
        Outcome::CopyFailed(CopyFailure::Write("忙".into())).note(&ZH),
        "复制失败：忙"
    );
    assert_eq!(
        Outcome::CopyFailed(CopyFailure::ReadBack).note(&ZH),
        ZH.term_copy_readback
    );
    assert_eq!(
        Outcome::PasteFailed(PasteFailure::Empty).note(&EN),
        EN.term_paste_empty
    );
    assert_eq!(
        Outcome::PasteFailed(PasteFailure::Unreadable("busy".into())).note(&EN),
        "Paste failed: busy"
    );
}

#[test]
fn copy_says_why_it_is_greyed_out() {
    for s in [&ZH, &EN] {
        assert_eq!(copy_hint(s, true, false), None);
        assert_eq!(copy_hint(s, true, true), None);
        assert_eq!(copy_hint(s, false, false), Some(s.term_copy_select_first));
        assert_eq!(copy_hint(s, false, true), Some(s.term_copy_shift_drag));
        assert!(s.term_copy_shift_drag.contains("Shift"));
    }
}
