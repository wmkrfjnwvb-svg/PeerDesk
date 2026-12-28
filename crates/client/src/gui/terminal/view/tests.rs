//! `view.rs` 的测试：用记录器代替网络，事件从通道里来。
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::sync::{Arc, Mutex};

use eframe::egui::{Key, Modifiers};
use peerdesk_term::snapshot::{snapshot, SnapshotOptions};

use super::*;
use crate::gui::terminal::colors::Scheme;
use crate::gui::terminal::feed::BACKLOG_LIMIT;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Sent {
    Input(Vec<u8>),
    Resize(u16, u16, CellSize),
    Theme(Theme),
    Close,
    Ack(u64),
}

#[derive(Debug, Clone, Default)]
struct Rec(Arc<Mutex<Vec<Sent>>>);

impl Wire for Rec {
    fn input(&self, bytes: &[u8]) {
        self.0.lock().unwrap().push(Sent::Input(bytes.to_vec()));
    }
    fn resize(&self, cols: u16, rows: u16, cell: CellSize) {
        self.0.lock().unwrap().push(Sent::Resize(cols, rows, cell));
    }
    fn set_theme(&self, theme: Theme) {
        self.0.lock().unwrap().push(Sent::Theme(theme));
    }
    fn close(&self) {
        self.0.lock().unwrap().push(Sent::Close);
    }
    fn ack(&self, at: u64) {
        self.0.lock().unwrap().push(Sent::Ack(at));
    }
}

impl Rec {
    fn take(&self) -> Vec<Sent> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
    fn input(&self) -> Vec<u8> {
        self.take()
            .into_iter()
            .flat_map(|s| match s {
                Sent::Input(b) => b,
                Sent::Resize(..) | Sent::Theme(_) | Sent::Close | Sent::Ack(_) => Vec::new(),
            })
            .collect()
    }
}

struct Rig {
    view: TermView,
    rec: Rec,
    tx: mpsc::Sender<TermEvent>,
    now: Instant,
}

impl Rig {
    /// 一个新开、已经在线的标签（80×24）。
    fn live() -> Self {
        let now = Instant::now();
        let mut view = TermView::new("dev", Tab::open(), Scheme::DARK);
        view.set_alt_is_meta(true);
        view.layout((80, 24), CellSize::default(), now);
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
        let mut rig = Self { view, rec, tx, now };
        rig.event(TermEvent::Opened {
            id: 1,
            shell: "/bin/zsh".into(),
        });
        rig
    }

    fn event(&mut self, ev: TermEvent) {
        self.tx.try_send(ev).unwrap();
        self.pump();
    }

    fn pump(&mut self) -> bool {
        let mut clock = Instant::now;
        self.view
            .pump(self.now, Duration::from_secs(10), &mut clock)
    }

    fn output(&mut self, bytes: &[u8]) {
        let at = self.view.have().unwrap_or(0);
        self.event(TermEvent::Output {
            at,
            bytes: bytes.to_vec(),
        });
    }

    fn screen(&self) -> Vec<String> {
        self.view.emu().text(false)
    }
}

#[test]
fn opens_goes_live_and_names_the_tab() {
    let mut r = Rig::live();
    assert!(r.view.tab().can_type());
    assert_eq!(r.view.shell(), "/bin/zsh");
    assert_eq!(r.view.title(), "zsh");
    assert_eq!(r.view.have(), Some(0));
    r.output(b"\x1b]2;vim notes.md\x07hello");
    assert_eq!(r.view.title(), "vim notes.md");
    assert_eq!(r.screen()[0], "hello");
    assert_eq!(r.view.have(), Some(22));
    assert!(!r.view.busy());
    assert!(format!(
        "{:?} {:?}",
        r.view,
        Io {
            wire: Box::new(Rec::default()),
            events: mpsc::channel(1).1
        }
    )
    .contains("TermView"));
}

#[test]
fn the_controller_never_answers_queries() {
    let mut r = Rig::live();
    // 设备属性、光标位置、颜色查询：只有被控端回答，这边的回复丢掉
    r.output(b"\x1b[c\x1b[6n\x1b]11;?\x07");
    assert_eq!(r.rec.input(), b"");
    assert!(r.view.diagnostics().1 > 0, "确实产生过回复，被丢掉了");
}

#[test]
fn output_positions_overlap_and_jumps() {
    let mut r = Rig::live();
    r.event(TermEvent::Output {
        at: 0,
        bytes: b"abc".to_vec(),
    });
    // 被控端跳过了一个超长的 OSC：照收
    r.event(TermEvent::Output {
        at: 10,
        bytes: b"def".to_vec(),
    });
    assert_eq!(r.view.have(), Some(13));
    assert_eq!(r.view.diagnostics().0, 1);
    assert_eq!(r.screen()[0], "abcdef");
    // 重发的已经有了
    r.event(TermEvent::Output {
        at: 11,
        bytes: b"efg".to_vec(),
    });
    assert_eq!(r.screen()[0], "abcdefg");
}

/// 主机侧仿真器有 `lines` 行 scrollback 时的快照。
fn host_snapshot(lines: usize, alt: bool) -> Vec<u8> {
    let mut host = Emu::new(80, 24, 10_000);
    for i in 0..lines + 24 {
        host.feed(format!("line {i}\r\n").as_bytes());
    }
    if alt {
        host.feed(b"\x1b[?1049hfull screen app");
    }
    snapshot(&mut host, &SnapshotOptions::default()).bytes
}

#[test]
fn a_snapshot_after_skipping_draws_a_separator_only_for_what_is_really_missing() {
    let mut r = Rig::live();
    r.output(b"old");
    let bytes = host_snapshot(100, false);
    r.event(TermEvent::Snapshot {
        at: 5000,
        skipped_lines: 1000,
        bytes: bytes.clone(),
    });
    assert_eq!(r.view.have(), Some(5000));
    let (_, history) = r.view.scroll_position();
    assert!(history >= 100);
    let skip = r.view.skip().unwrap();
    assert_eq!(skip.lines, 1000 - u64::try_from(history).unwrap());
    // 只在翻到 scrollback 最上面时画
    assert_eq!(r.view.skip_visible(), None);
    r.view.scroll(i32::MAX / 2, (0, 0), Modifiers::NONE);
    assert_eq!(r.view.skip_visible(), Some(skip));
    // 快照里的历史比跳过的多：没有缺，不画
    r.event(TermEvent::Snapshot {
        at: 6000,
        skipped_lines: 5,
        bytes: bytes.clone(),
    });
    assert_eq!(r.view.skip(), None);
    // 全屏程序：跳过的是重画，不画
    r.event(TermEvent::Snapshot {
        at: 7000,
        skipped_lines: 100_000,
        bytes: host_snapshot(10, true),
    });
    assert_eq!(r.view.skip(), None);
    assert!(r.screen().iter().any(|l| l.starts_with("full screen app")));
    // 清掉 scrollback 之后分隔线也没了
    r.event(TermEvent::Snapshot {
        at: 8000,
        skipped_lines: 100_000,
        bytes,
    });
    assert!(r.view.skip().is_some());
    r.event(TermEvent::Output {
        at: 8000,
        bytes: b"\x1b[3J".to_vec(),
    });
    assert_eq!(r.view.skip(), None);
    assert_eq!(missing_lines(10, 3, false), Some(Skip { lines: 7 }));
    assert_eq!(missing_lines(10, 30, false), None);
    assert_eq!(missing_lines(10, 0, true), None);
}

#[test]
fn exit_then_enter_starts_a_new_session() {
    let mut r = Rig::live();
    r.output(b"bye");
    r.event(TermEvent::Exit { code: 3 });
    assert_eq!(r.view.tab().phase(), &Phase::Exited(3));
    assert!(!r.view.send(b"x"), "退出后不能输入");
    // 按回车：新开一个，屏幕清空
    assert!(r.view.key(Key::Enter, Modifiers::NONE));
    assert_eq!(r.view.tab().phase(), &Phase::Connecting);
    assert_eq!(r.screen()[0], "");
    assert_eq!(r.view.poll(r.now, Link::Up(1)), Some(Request::Open));
    assert_eq!(r.view.have(), None);
}

#[test]
fn a_closed_stream_reconnects_with_have_and_blocks_input() {
    let mut r = Rig::live();
    r.output(b"abc");
    r.event(TermEvent::Closed("连接断开".into()));
    assert!(matches!(r.view.tab().phase(), Phase::Reconnecting { .. }));
    assert!(!r.view.send(b"x"));
    assert!(!r.view.end_session(), "不在线时结束不了");
    // 新连接：接回，带上已经收到的位置
    let later = r.now + Duration::from_secs(1);
    assert_eq!(r.view.poll(later, Link::Up(2)), Some(Request::Attach(1)));
    assert_eq!(r.view.have(), Some(3));
    r.view.request_failed(later, "打不开".into());
    assert!(matches!(r.view.tab().phase(), Phase::Reconnecting { .. }));
    // 通道的另一头没了，也算断开
    let mut r = Rig::live();
    drop(r.tx);
    let (tx, _) = mpsc::channel(1);
    r.tx = tx;
    r.pump();
    assert!(matches!(r.view.tab().phase(), Phase::Reconnecting { .. }));
    // 被控端拒绝
    let mut r = Rig::live();
    r.event(TermEvent::Refused {
        code: peerdesk_term::proto::RefuseCode::Revoked,
        reason: "被控端关闭了终端权限，会话已结束".into(),
    });
    assert!(matches!(r.view.tab().phase(), Phase::Refused(_)));
    // 用户点重试：清掉旧的流，重新请求
    r.view.restart(false);
    assert_eq!(r.view.poll(r.now, Link::Up(1)), Some(Request::Attach(1)));
}

#[test]
fn resize_is_debounced_while_a_session_is_open() {
    let mut r = Rig::live();
    let cell = CellSize {
        width: 9,
        height: 18,
    };
    r.rec.take();
    r.view.layout((100, 30), cell, r.now);
    assert!(r.view.resize_pending());
    r.view
        .layout((100, 30), cell, r.now + Duration::from_millis(50));
    assert_eq!(r.view.size(), (80, 24));
    assert!(r.rec.take().is_empty());
    r.view.layout((100, 30), cell, r.now + RESIZE_DEBOUNCE);
    assert_eq!(r.view.size(), (100, 30));
    assert_eq!(r.view.emu().cols(), 100);
    assert_eq!(r.rec.take(), vec![Sent::Resize(100, 30, cell)]);
    assert!(!r.view.resize_pending());
    // 拖动中一直在变：从最后一次变化算
    r.view
        .layout((90, 30), cell, r.now + Duration::from_millis(200));
    r.view
        .layout((91, 30), cell, r.now + Duration::from_millis(290));
    r.view
        .layout((91, 30), cell, r.now + Duration::from_millis(350));
    assert_eq!(r.view.size(), (100, 30));
    r.view
        .layout((91, 30), cell, r.now + Duration::from_millis(390));
    assert_eq!(r.view.size(), (91, 30));
    // 只换了格子像素（缩放）也要告诉被控端
    r.rec.take();
    let bigger = CellSize {
        width: 18,
        height: 36,
    };
    r.view
        .layout((91, 30), bigger, r.now + Duration::from_millis(400));
    r.view
        .layout((91, 30), bigger, r.now + Duration::from_millis(500));
    assert_eq!(r.rec.take(), vec![Sent::Resize(91, 30, bigger)]);
    assert_eq!(r.view.request_size(), ((91, 30), bigger));
    // 还没连上时马上生效
    let mut v = TermView::new("dev", Tab::open(), Scheme::LIGHT);
    v.layout((120, 40), cell, Instant::now());
    assert_eq!(v.size(), (120, 40));
}

#[test]
fn theme_changes_are_sent_to_the_host() {
    let mut r = Rig::live();
    r.rec.take();
    r.view.set_scheme(Scheme::DARK);
    assert!(r.rec.take().is_empty());
    r.view.set_scheme(Scheme::LIGHT);
    assert_eq!(r.rec.take(), vec![Sent::Theme(Scheme::LIGHT.to_theme())]);
    assert_eq!(r.view.scheme(), &Scheme::LIGHT);
    assert_eq!(r.view.take_damage(), Damage::Full);
}

#[test]
fn keys_text_and_the_swallowed_text_of_the_same_keystroke() {
    let mut r = Rig::live();
    r.rec.take();
    assert!(r.view.key(Key::ArrowUp, Modifiers::NONE));
    assert_eq!(r.rec.input(), b"\x1b[A");
    // 程序打开光标键模式
    r.output(b"\x1b[?1h");
    r.view.key(Key::ArrowUp, Modifiers::NONE);
    assert_eq!(r.rec.input(), b"\x1bOA");
    // Alt+F 发 ESC f，紧跟着的文字事件 "f" 是同一次按键，丢掉
    let alt = Modifiers {
        alt: true,
        ..Modifiers::NONE
    };
    r.view.key(Key::F, alt);
    assert!(!r.view.text("f"));
    assert_eq!(r.rec.input(), b"\x1bf");
    // 普通文字照发；不出字的键不吞后面的字
    assert!(!r.view.key(Key::A, Modifiers::NONE));
    assert!(r.view.text("a中"));
    assert_eq!(r.rec.input(), "a中".as_bytes());
    // kitty 协议：Shift+Enter
    r.output(b"\x1b[>1u");
    r.view.key(
        Key::Enter,
        Modifiers {
            shift: true,
            ..Modifiers::NONE
        },
    );
    assert_eq!(r.rec.input(), b"\x1b[13;2u");
    // 空的不发
    assert!(!r.view.send(b""));
}

#[test]
fn ime_composition_then_commit() {
    let mut r = Rig::live();
    r.rec.take();
    r.view.ime_enabled();
    r.view.ime_preedit("zhong");
    assert!(r.view.ime().composing);
    assert_eq!(r.view.ime().preedit, "zhong");
    // 组字时退格、方向键、回车交给输入法；文字事件不发
    assert!(!r.view.key(Key::Backspace, Modifiers::NONE));
    assert!(!r.view.key(Key::Enter, Modifiers::NONE));
    assert!(!r.view.text("z"));
    assert!(r.view.ime_commit("中"));
    assert_eq!(r.rec.input(), "中".as_bytes());
    assert_eq!(r.view.ime(), &Ime::default());
    // 组字时别的键（Tab）照常发
    r.view.ime_preedit("x");
    assert!(r.view.key(Key::Tab, Modifiers::NONE));
    assert_eq!(r.rec.input(), b"\t");
    r.view.ime_disabled();
    assert!(!r.view.ime().composing);
    // 组字不影响别的键
    r.view.key(Key::Tab, Modifiers::NONE);
    assert_eq!(r.rec.input(), b"\t");
}

#[test]
fn paste_and_focus_reporting_follow_the_modes() {
    let mut r = Rig::live();
    r.rec.take();
    r.view.paste("a\nb");
    assert_eq!(r.rec.input(), b"a\rb");
    r.output(b"\x1b[?2004h");
    r.view.paste("ls\n");
    assert_eq!(r.rec.input(), b"\x1b[200~ls\n\x1b[201~");
    assert!(!r.view.focus_changed(true));
    r.output(b"\x1b[?1004h");
    assert!(r.view.focus_changed(false));
    assert_eq!(r.rec.input(), b"\x1b[O");
}

#[test]
fn mouse_reports_when_the_program_asks_and_shift_selects() {
    let mut r = Rig::live();
    r.rec.take();
    let none = Modifiers::NONE;
    assert!(!r
        .view
        .mouse_report(mouse::Button::Left, mouse::Action::Press, (2, 1), none));
    r.output(b"\x1b[?1002h\x1b[?1006h");
    assert!(r.view.mouse_modes().drag && r.view.mouse_modes().sgr);
    assert!(r
        .view
        .mouse_report(mouse::Button::Left, mouse::Action::Press, (2, 1), none));
    // 按着键移动：报移动；同一格不重复报
    r.view
        .mouse_report(mouse::Button::None, mouse::Action::Motion, (3, 1), none);
    r.view
        .mouse_report(mouse::Button::None, mouse::Action::Motion, (3, 1), none);
    r.view
        .mouse_report(mouse::Button::Left, mouse::Action::Release, (3, 1), none);
    // 松开后的移动在 1002 下不报
    r.view
        .mouse_report(mouse::Button::None, mouse::Action::Motion, (4, 1), none);
    assert_eq!(
        String::from_utf8(r.rec.input()).unwrap(),
        "\x1b[<0;3;2M\x1b[<32;4;2M\x1b[<0;4;2m"
    );
    // 按住 Shift：不报，留给选择
    let shift = Modifiers {
        shift: true,
        ..none
    };
    assert!(!r
        .view
        .mouse_report(mouse::Button::Left, mouse::Action::Press, (2, 1), shift));
    // 滚轮在鼠标模式下报给程序
    r.view.scroll(2, (0, 0), none);
    assert_eq!(
        String::from_utf8(r.rec.input()).unwrap(),
        "\x1b[<64;1;1M\x1b[<64;1;1M"
    );
}

#[test]
fn selection_by_drag_word_and_line() {
    let mut r = Rig::live();
    r.output(b"hello world\r\nsecond line");
    let t = r.now;
    r.view.select_press(t, 0, 0, Side::Left, false);
    r.view.select_drag(4, 0, Side::Right);
    r.view.select_release();
    assert_eq!(r.view.selection_text().as_deref(), Some("hello"));
    assert_eq!(r.view.selection_kind(), Some(SelectKind::Simple));
    // 双击选词、三击选行
    let t = t + Duration::from_secs(1);
    r.view.select_press(t, 7, 0, Side::Left, false);
    r.view.select_release();
    r.view
        .select_press(t + Duration::from_millis(100), 7, 0, Side::Left, false);
    assert_eq!(r.view.selection_kind(), Some(SelectKind::Word));
    assert_eq!(r.view.selection_text().as_deref(), Some("world"));
    r.view
        .select_press(t + Duration::from_millis(200), 7, 0, Side::Left, false);
    assert_eq!(r.view.selection_kind(), Some(SelectKind::Line));
    assert!(r.view.selection_text().unwrap().starts_with("hello world"));
    r.view.select_release();
    // Shift 点击延长已有的选择
    let t = t + Duration::from_secs(2);
    r.view.select_press(t, 0, 1, Side::Left, false);
    r.view.select_drag(2, 1, Side::Right);
    r.view.select_release();
    assert_eq!(r.view.selection_text().as_deref(), Some("sec"));
    r.view
        .select_press(t + Duration::from_secs(1), 5, 1, Side::Right, true);
    r.view.select_release();
    assert_eq!(r.view.selection_text().as_deref(), Some("second"));
    // 单击不拖：没有选择
    r.view.clear_selection();
    r.view
        .select_press(t + Duration::from_secs(3), 3, 1, Side::Left, false);
    r.view.select_release();
    assert_eq!(r.view.selection_text(), None);
    // 没在选择时拖动不算
    r.view.select_drag(5, 1, Side::Right);
    assert_eq!(r.view.selection_text(), None);
    r.view
        .select_press(t + Duration::from_secs(5), 3, 1, Side::Left, true);
    r.view.select_release();
}

#[test]
fn wheel_scrolls_history_on_the_main_screen_and_sends_arrows_on_the_alternate() {
    let mut r = Rig::live();
    let lines: String = (0..60).map(|i| format!("l{i}\r\n")).collect();
    r.output(lines.as_bytes());
    r.view.scroll(3, (0, 0), Modifiers::NONE);
    assert_eq!(r.view.scroll_position().0, 3);
    r.view.scroll(0, (0, 0), Modifiers::NONE);
    assert_eq!(r.view.scroll_position().0, 3);
    // 打字回到底部
    r.rec.take();
    r.view.text("x");
    assert_eq!(r.view.scroll_position().0, 0);
    // 备用屏：转成方向键（程序没开鼠标时）
    r.output(b"\x1b[?1049h");
    r.rec.take();
    r.view.scroll(2, (0, 0), Modifiers::NONE);
    assert_eq!(r.rec.input(), b"\x1b[A\x1b[A");
    r.view.scroll(-1, (0, 0), Modifiers::NONE);
    assert_eq!(r.rec.input(), b"\x1b[B");
    // 关掉 1007 之后备用屏上滚轮不发
    r.output(b"\x1b[?1007l");
    r.view.scroll(-1, (0, 0), Modifiers::NONE);
    assert_eq!(r.rec.input(), b"");
}

#[test]
fn ending_the_session_sends_close() {
    let mut r = Rig::live();
    r.rec.take();
    assert!(r.view.end_session());
    assert_eq!(r.rec.take(), vec![Sent::Close]);
}

#[test]
fn damage_is_full_first_then_only_changed_lines() {
    let mut r = Rig::live();
    assert_eq!(r.view.take_damage(), Damage::Full);
    r.output(b"\x1b[5;1Hx");
    match r.view.take_damage() {
        Damage::Lines(lines) => assert!(lines.contains(&4), "{lines:?}"),
        Damage::Full => panic!("只改了一行"),
    }
}

#[test]
fn grid_size_from_pixels() {
    assert_eq!(grid_size(800.0, 480.0, 8.0, 16.0), (100, 30));
    assert_eq!(grid_size(5.0, 5.0, 8.0, 16.0), (2, 1));
    assert_eq!(grid_size(1e9, 1e9, 1.0, 1.0), (MAX_DIM, MAX_DIM));
    assert_eq!(grid_size(f32::NAN, 100.0, 8.0, 0.0), (2, 1));
}

#[test]
fn previews_show_recorded_bytes_in_a_given_state() {
    let v = TermView::preview(
        "dev",
        40,
        5,
        b"\x1b[31mhi\x1b[6n",
        Tab::open(),
        Scheme::DARK,
    );
    assert_eq!(v.size(), (40, 5));
    assert_eq!(v.emu().text(false)[0], "hi");
    assert_eq!(v.title(), "");
    assert!(v.is_preview());
    let mut v = v;
    v.preview_phase(Phase::Exited(2));
    assert_eq!(v.tab().phase(), &Phase::Exited(2));
    assert_eq!(v.poll(Instant::now(), Link::Up(1)), None);
}

#[test]
fn the_backlog_limit_stops_taking_events_from_the_network() {
    let mut r = Rig::live();
    for i in 0..4u64 {
        r.tx.try_send(TermEvent::Output {
            at: i * 512 * 1024,
            bytes: vec![b'x'; 512 * 1024],
        })
        .unwrap();
    }
    let mut clock = Instant::now;
    // 预算为 0：每帧只解析一小块，排队的超过上限后不再取
    r.view.pump(r.now, Duration::ZERO, &mut clock);
    assert!(r.view.busy());
    assert!(r.view.feed.backlog() >= BACKLOG_LIMIT - 64 * 1024);
    assert!(
        r.view.have().unwrap() < 4 * 512 * 1024,
        "还有事件留在通道里"
    );
    while r.view.busy() || r.view.have() != Some(4 * 512 * 1024) {
        r.view.pump(r.now, Duration::from_secs(1), &mut clock);
    }
}

#[test]
fn synchronized_updates_are_flushed_at_their_deadline() {
    let mut r = Rig::live();
    r.output(b"\x1b[?2026hlate");
    assert_eq!(r.screen()[0], "");
    let mut clock = Instant::now;
    let later = Instant::now() + Duration::from_secs(5);
    assert!(r.view.pump(later, Duration::ZERO, &mut clock));
    assert_eq!(r.screen()[0], "late");
}

#[test]
fn acks_follow_what_was_parsed_not_what_was_received() {
    let mut r = Rig::live();
    r.rec.take();
    r.output(b"hello");
    assert_eq!(r.view.acked(), Some(5));
    assert!(r.rec.take().contains(&Sent::Ack(5)));
    // 没有新解析的：不重复确认
    r.pump();
    assert!(!r.rec.take().iter().any(|s| matches!(s, Sent::Ack(_))));
    // 收得多、解析得慢：确认只到解析过的地方
    r.tx.try_send(TermEvent::Output {
        at: 5,
        bytes: vec![b'x'; 200 * 1024],
    })
    .unwrap();
    let mut clock = Instant::now;
    r.view.pump(r.now, Duration::ZERO, &mut clock);
    let acked = r.view.acked().unwrap();
    assert!(acked > 5 && acked < 5 + 200 * 1024, "{acked}");
    assert!(r.view.backlog() > 0);
    assert_eq!(r.view.have(), Some(5 + 200 * 1024));
    // 快照解析完才确认到它的位置
    r.event(TermEvent::Snapshot {
        at: 900_000,
        skipped_lines: 0,
        bytes: host_snapshot(5, false),
    });
    assert_eq!(r.view.acked(), Some(900_000));
    // 快照解析到一半时改了大小：解析中的新仿真器也跟着改，换上时大小对
    r.tx.try_send(TermEvent::Snapshot {
        at: 950_000,
        skipped_lines: 0,
        bytes: host_snapshot(3000, false),
    })
    .unwrap();
    r.view.pump(r.now, Duration::ZERO, &mut clock);
    assert!(r.view.busy());
    let cell = CellSize::default();
    r.view.layout((60, 20), cell, r.now);
    r.view.layout((60, 20), cell, r.now + RESIZE_DEBOUNCE);
    while r.view.busy() {
        r.view.pump(r.now, Duration::from_secs(1), &mut clock);
    }
    assert_eq!(r.view.emu().cols(), 60);
    assert_eq!(r.view.acked(), Some(950_000));
}

#[test]
fn output_search_handles_literal_text_in_scrollback_without_remote_input() {
    let mut rig = Rig::live();
    rig.output("早期 [log].1\r\n".as_bytes());
    rig.output("test\r\n".repeat(30).as_bytes());
    rig.output("本次 [log].1\r\n".as_bytes());
    assert!(rig.view.find_output("[log].1", true, false));
    assert_eq!(rig.view.selection_text().as_deref(), Some("[log].1"));
    assert_eq!(rig.view.scroll_position().0, 0);
    assert!(rig.view.find_output("[log].1", true, true));
    assert!(rig.view.scroll_position().0 > 0);
    assert!(rig.view.find_output("早期", false, false));
    assert_eq!(rig.view.selection_text().as_deref(), Some("早期"));
    assert!(!rig.view.find_output("nothing", true, false));
    assert!(rig.view.selection_text().is_none());
    assert!(rig.rec.input().is_empty());
}
