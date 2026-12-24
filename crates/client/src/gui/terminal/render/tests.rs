//! `render.rs` 的测试：在没有窗口的 egui 上下文里画、送输入事件。
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::sync::Mutex;

use eframe::egui::{CentralPanel, Context, Frame, RawInput, ViewportId, ViewportInfo};
use peerdesk_net::term::TermEvent;
use peerdesk_term::alacritty_terminal::index::Line;
use peerdesk_term::alacritty_terminal::term::color::Colors;
use peerdesk_term::emu::Emu;
use peerdesk_term::proto::Theme;
use tokio::sync::mpsc;

use super::*;
use crate::gui::i18n::ZH;
use crate::gui::terminal::cells::build_row;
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

const SCREEN: Vec2 = Vec2::new(900.0, 500.0);

fn context() -> Context {
    let ctx = Context::default();
    let (defs, _) = crate::gui::fonts::definitions();
    ctx.set_fonts(defs);
    // 字体在下一帧生效
    let _ = ctx.run(RawInput::default(), |_| {});
    ctx
}

struct Harness {
    ctx: Context,
    view: TermView,
    cache: RowCache,
    rec: Rec,
    tx: mpsc::Sender<TermEvent>,
    now: Instant,
    mac: bool,
    window_focused: bool,
}

impl Harness {
    fn new() -> Self {
        let now = Instant::now();
        let mut view = TermView::new("dev", Tab::open(), Scheme::DARK);
        view.set_alt_is_meta(true);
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
        let mut h = Self {
            ctx: context(),
            view,
            cache: RowCache::default(),
            rec,
            tx,
            now,
            mac: false,
            window_focused: true,
        };
        h.tx.try_send(TermEvent::Opened {
            id: 1,
            shell: "/bin/sh".into(),
        })
        .unwrap();
        h.frame(vec![], Modifiers::NONE, true);
        h.rec.take();
        h
    }

    fn output(&mut self, bytes: &[u8]) {
        let at = self.view.have().unwrap_or(0);
        self.tx
            .try_send(TermEvent::Output {
                at,
                bytes: bytes.to_vec(),
            })
            .unwrap();
        self.frame(vec![], Modifiers::NONE, false);
    }

    fn frame(
        &mut self,
        events: Vec<Event>,
        modifiers: Modifiers,
        take_focus: bool,
    ) -> (Shown, egui::FullOutput) {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SCREEN)),
            events,
            modifiers,
            focused: self.window_focused,
            ..RawInput::default()
        };
        input.viewports.insert(
            ViewportId::ROOT,
            ViewportInfo {
                focused: Some(self.window_focused),
                ..ViewportInfo::default()
            },
        );
        let mut shown = Shown::default();
        let opts = Options {
            mac_shortcuts: self.mac,
            take_focus,
            now: self.now,
        };
        let out = self.ctx.run(input, |ctx| {
            CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                let area = ui.max_rect();
                shown = show(ui, area, &mut self.view, &mut self.cache, &ZH, opts);
            });
        });
        (shown, out)
    }

    fn metrics(&self) -> Metrics {
        Metrics::measure(&self.ctx)
    }

    /// 第 `col` 列、第 `row` 行格子中间的屏幕位置。
    fn at(&self, col: usize, row: usize) -> Pos2 {
        let m = self.metrics();
        pos2(
            PAD + (col as f32 + 0.3) * m.cell_w,
            PAD + (row as f32 + 0.5) * m.cell_h,
        )
    }

    fn texts(out: &egui::FullOutput) -> Vec<String> {
        out.shapes
            .iter()
            .filter_map(|c| {
                if let Shape::Text(t) = &c.shape {
                    Some(t.galley.job.text.clone())
                } else {
                    None
                }
            })
            .collect()
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn cells_are_whole_pixels() {
    let ctx = context();
    let m = Metrics::measure(&ctx);
    assert!((m.cell_w * m.ppp).fract().abs() < 1e-4);
    assert!((m.cell_h * m.ppp).fract().abs() < 1e-4);
    // JetBrains Mono 13 号：约 7.8 × 17
    assert!((7.0..=9.0).contains(&m.cell_w), "{m:?}");
    assert!((15.0..=19.0).contains(&m.cell_h), "{m:?}");
    assert!(m.baseline > 0.0 && m.baseline < m.cell_h);
    let px = m.cell_px();
    assert_eq!(f32::from(px.width), (m.cell_w * m.ppp).round());
    assert_eq!(f32::from(px.height), (m.cell_h * m.ppp).round());
}

/// 一行 → 排好的版（用真字体）。
fn laid_out(ctx: &Context, bytes: &[u8]) -> (RowRender, Metrics) {
    let mut e = Emu::new(40, 3, 10);
    e.feed(bytes);
    let colors = Colors::default();
    let r = Resolver::new(&Scheme::DARK, &colors);
    let spec = build_row(e.term().grid()[Line(0)].into_iter(), &r);
    let m = Metrics::measure(ctx);
    let row = ctx.fonts(|f| layout_row(&spec, &m, f));
    (row, m)
}

#[test]
fn every_glyph_sits_in_its_cell_so_the_grid_never_drifts() {
    let ctx = context();
    // 中文、表情、画线、ASCII 混排：每个字都在它自己的格子正中，后面的字不被挤歪
    let (row, m) = laid_out(&ctx, "ab中文c😀d═x".as_bytes());
    let mut centers = Vec::new();
    for (pos, galley) in &row.texts {
        for r in &galley.rows {
            for g in &r.glyphs {
                centers.push((g.chr, pos.x + g.pos.x + g.advance_width / 2.0));
            }
        }
    }
    let expect = [
        ('a', 0.5),
        ('b', 1.5),
        ('中', 3.0),
        ('文', 5.0),
        ('c', 6.5),
        ('😀', 8.0),
        ('d', 9.5),
        ('x', 11.5),
    ];
    assert_eq!(centers.len(), expect.len(), "{centers:?}");
    for ((c, x), (want_c, want_cell)) in centers.iter().zip(expect) {
        assert_eq!(*c, want_c);
        let want = want_cell * m.cell_w;
        assert!((x - want).abs() <= 1.0, "{c}: {x} vs {want}");
    }
    // 画线字符自己画（双线是 4 条）
    assert!(row.lines.len() >= 4);
    assert_eq!(row.missing, 0);
}

#[test]
fn decorations_backgrounds_and_missing_glyphs() {
    let ctx = context();
    let (row, _) = laid_out(
        &ctx,
        b"\x1b[41;4mu\x1b[0m\x1b[4:2md\x1b[4:3mc\x1b[4:4mo\x1b[4:5ma\x1b[0m\x1b[9ms\x1b[0m\x1b[1;3mbi\x1b[0m e\xcc\x81",
    );
    assert_eq!(row.backgrounds.len(), 1);
    // 下划线 1 + 双线 2 + 波浪 1 + 点线若干 + 虚线若干 + 删除线 1
    assert!(row.lines.len() >= 7, "{}", row.lines.len());
    // 所有字体里都没有的字：数出来，界面上说明
    let (row, _) = laid_out(&ctx, "a\u{F0000}b".as_bytes());
    assert_eq!(row.missing, 1);
    let (row, _) = laid_out(&ctx, "▒█╭╯".as_bytes());
    assert!(row.texts.is_empty() && row.lines.len() >= 4);
}

#[test]
fn rows_are_cached_and_reused_when_they_only_move() {
    let mut h = Harness::new();
    let lines: String = (0..10)
        .map(|i| format!("\x1b[3{}mline {i}\x1b[0m\r\n", i % 8))
        .collect();
    h.output(lines.as_bytes());
    assert!(h.cache.rebuilt > 0);
    // 什么都没变：一行都不重排
    h.frame(vec![], Modifiers::NONE, false);
    assert_eq!(h.cache.rebuilt, 0);
    // 输出满一屏后滚动：其他行只是换了位置，按内容找回来
    let (_, rows) = h.view.size();
    let fill: String = (0..usize::from(rows))
        .map(|i| format!("row {i}\r\n"))
        .collect();
    h.output(fill.as_bytes());
    h.output(b"new line\r\n");
    assert!(
        h.cache.rebuilt <= 3,
        "滚动一行只重排新的几行，实际 {}",
        h.cache.rebuilt
    );
    // 字体图集被重建过：全部重排
    h.cache.atlas_fill = 2.0;
    h.frame(vec![], Modifiers::NONE, false);
    assert!(h.cache.rebuilt > 0);
}

#[test]
fn shortcut_strip_ctrl_applies_to_one_keystroke_only() {
    let mut h = Harness::new();
    h.cache.next_key.ctrl = true;
    let none = Modifiers::NONE;
    h.frame(
        vec![
            key(Key::C, none),
            Event::Text("c".into()),
            key(Key::X, none),
            Event::Text("x".into()),
        ],
        none,
        false,
    );
    assert_eq!(h.rec.take(), [3, b'x']);
    assert_eq!(h.cache.next_key, none);
}

#[test]
fn keyboard_text_and_shortcuts() {
    let mut h = Harness::new();
    let none = Modifiers::NONE;
    // 和 egui-winit 一样：出字的键先有按键事件、再有文字事件
    let (shown, _) = h.frame(
        vec![
            key(Key::ArrowUp, none),
            key(Key::X, none),
            Event::Text("x".into()),
        ],
        none,
        false,
    );
    assert!(shown.focused);
    assert_eq!(h.rec.take(), b"\x1b[Ax");
    // Windows、Linux：Ctrl+C（egui 给的是复制事件）发 ^C；Ctrl+Shift+C 才是复制
    let ctrl = Modifiers {
        ctrl: true,
        command: true,
        ..none
    };
    h.frame(
        vec![Event::Copy, Event::Cut, Event::Paste("clip".into())],
        ctrl,
        false,
    );
    assert_eq!(h.rec.take(), [0x03, 0x18, 0x16]);
    h.output(b"hello");
    h.view.select_press(h.now, 0, 0, Side::Left, false);
    h.view.select_drag(4, 0, Side::Right);
    let ctrl_shift = Modifiers {
        shift: true,
        ..ctrl
    };
    let (shown, out) = h.frame(
        vec![Event::Copy, Event::Cut, Event::Paste("clip".into())],
        ctrl_shift,
        false,
    );
    // 复制和粘贴只记成请求，由窗口走同一个系统剪贴板；不再用 egui 的 copy_text（它写的是另一个句柄）
    assert_eq!(shown.copy.as_deref(), Some("hello"));
    assert_eq!(shown.paste.as_deref(), Some("clip"));
    assert!(out.platform_output.commands.is_empty());
    assert!(h.rec.take().is_empty());
    // macOS：Cmd+C/V 是复制粘贴
    h.mac = true;
    let (shown, _) = h.frame(
        vec![Event::Copy, Event::Paste("p".into()), Event::Cut],
        none,
        false,
    );
    assert_eq!(shown.copy.as_deref(), Some("hello"));
    assert_eq!(shown.paste.as_deref(), Some("p"));
    assert!(h.rec.take().is_empty());
}

#[test]
fn menu_paste_reads_the_clipboard_once_when_clicked_and_pastes_without_focus() {
    let mut h = Harness::new();
    // 没焦点（点菜单按钮把焦点抢走了）也要贴进去：不走粘贴事件，当场读、当场贴
    let mut reads = 0;
    let got = paste_from_menu(&mut h.view, || {
        reads += 1;
        Ok(Some("menu".into()))
    });
    assert_eq!(got, Ok(()));
    assert_eq!(reads, 1, "点一次只读一次剪贴板");
    assert_eq!(h.rec.take(), b"menu");
    // 程序打开了括号粘贴：和键盘粘贴一样加标记
    h.output(b"\x1b[?2004h");
    assert_eq!(
        paste_from_menu(&mut h.view, || Ok(Some("x".into()))),
        Ok(())
    );
    assert_eq!(h.rec.take(), b"\x1b[200~x\x1b[201~");
}

#[test]
fn menu_paste_says_why_when_nothing_is_pasted() {
    let mut h = Harness::new();
    assert_eq!(
        paste_from_menu(&mut h.view, || Ok(None)),
        Err(PasteFailure::Empty)
    );
    assert_eq!(
        paste_from_menu(&mut h.view, || Err("读不出剪贴板：忙".into())),
        Err(PasteFailure::Unreadable("读不出剪贴板：忙".into()))
    );
    assert!(h.rec.take().is_empty(), "没贴上就什么都不发");
}

#[test]
fn ime_preedit_is_drawn_and_commit_is_sent() {
    let mut h = Harness::new();
    let none = Modifiers::NONE;
    let (_, out) = h.frame(
        vec![
            Event::Ime(ImeEvent::Enabled),
            Event::Ime(ImeEvent::Preedit("zhong".into())),
        ],
        none,
        false,
    );
    assert!(out.platform_output.ime.is_some(), "输入法要知道光标在哪里");
    assert!(Harness::texts(&out).iter().any(|t| t == "zhong"));
    h.frame(vec![Event::Ime(ImeEvent::Commit("中".into()))], none, false);
    assert_eq!(h.rec.take(), "中".as_bytes());
    h.frame(vec![Event::Ime(ImeEvent::Disabled)], none, false);
    assert!(!h.view.ime().composing);
}

#[test]
fn mouse_selects_or_reports() {
    let mut h = Harness::new();
    h.output(b"hello world");
    let none = Modifiers::NONE;
    let (a, b) = (h.at(0, 0), h.at(4, 0) + vec2(h.metrics().cell_w * 0.5, 0.0));
    h.frame(
        vec![
            Event::PointerMoved(a),
            Event::PointerButton {
                pos: a,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: none,
            },
        ],
        none,
        false,
    );
    let (shown, _) = h.frame(
        vec![
            Event::PointerMoved(b),
            Event::PointerButton {
                pos: b,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: none,
            },
        ],
        none,
        false,
    );
    assert_eq!(h.view.selection_text().as_deref(), Some("hello"));
    // 选中即复制：松开时把选中的文字交给窗口写系统剪贴板
    assert_eq!(shown.copy.as_deref(), Some("hello"));
    // 单击没拖出东西：选择清掉，不复制
    let click = |pressed| Event::PointerButton {
        pos: a,
        button: PointerButton::Primary,
        pressed,
        modifiers: none,
    };
    h.now += Duration::from_secs(1);
    h.frame(vec![Event::PointerMoved(a), click(true)], none, false);
    let (shown, _) = h.frame(vec![click(false)], none, false);
    assert_eq!(shown.copy, None);
    assert_eq!(h.view.selection_text(), None);
    // 程序打开鼠标上报：交给程序
    h.output(b"\x1b[?1000h\x1b[?1006h");
    h.rec.take();
    let c = h.at(2, 0);
    h.frame(
        vec![
            Event::PointerMoved(c),
            Event::PointerButton {
                pos: c,
                button: PointerButton::Secondary,
                pressed: true,
                modifiers: none,
            },
            Event::PointerButton {
                pos: c,
                button: PointerButton::Extra1,
                pressed: true,
                modifiers: none,
            },
            // 区域外按下的不算
            Event::PointerButton {
                pos: pos2(-10.0, -10.0),
                button: PointerButton::Primary,
                pressed: true,
                modifiers: none,
            },
        ],
        none,
        false,
    );
    assert_eq!(String::from_utf8(h.rec.take()).unwrap(), "\x1b[<2;3;1M");
}

#[test]
fn wheel_scrolls_by_lines_points_and_pages() {
    let mut h = Harness::new();
    let lines: String = (0..200).map(|i| format!("l{i}\r\n")).collect();
    h.output(lines.as_bytes());
    let p = h.at(1, 1);
    let wheel = |unit, y| Event::MouseWheel {
        unit,
        delta: vec2(0.0, y),
        modifiers: Modifiers::NONE,
    };
    h.frame(
        vec![Event::PointerMoved(p), wheel(MouseWheelUnit::Line, 3.0)],
        Modifiers::NONE,
        false,
    );
    assert_eq!(h.view.scroll_position().0, 3);
    // 触控板的像素：攒够一行才滚
    let m = h.metrics();
    h.frame(
        vec![wheel(MouseWheelUnit::Point, m.cell_h * 0.6)],
        Modifiers::NONE,
        false,
    );
    assert_eq!(h.view.scroll_position().0, 3);
    h.frame(
        vec![wheel(MouseWheelUnit::Point, m.cell_h * 0.6)],
        Modifiers::NONE,
        false,
    );
    assert_eq!(h.view.scroll_position().0, 4);
    h.frame(
        vec![wheel(MouseWheelUnit::Page, -1.0)],
        Modifiers::NONE,
        false,
    );
    assert_eq!(h.view.scroll_position().0, 0);
    // Ctrl+滚轮是缩放，不滚
    let zoom = Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0.0, 3.0),
        modifiers: Modifiers {
            ctrl: true,
            command: true,
            ..Modifiers::NONE
        },
    };
    h.frame(vec![zoom], Modifiers::NONE, false);
    assert_eq!(h.view.scroll_position().0, 0);
}

#[test]
fn the_skip_separator_dimming_and_cursor_shapes_are_drawn() {
    let mut h = Harness::new();
    // 一个带 scrollback 的快照，说跳过了很多行
    let mut host = Emu::new(h.view.size().0, h.view.size().1, 10_000);
    for i in 0..100 {
        host.feed(format!("old {i}\r\n").as_bytes());
    }
    let snap = peerdesk_term::snapshot::snapshot(
        &mut host,
        &peerdesk_term::snapshot::SnapshotOptions::default(),
    );
    h.tx.try_send(TermEvent::Snapshot {
        at: 1000,
        skipped_lines: 5000,
        bytes: snap.bytes,
    })
    .unwrap();
    h.frame(vec![], Modifiers::NONE, false);
    h.view.scroll(10_000, (0, 0), Modifiers::NONE);
    let (_, out) = h.frame(vec![], Modifiers::NONE, false);
    assert!(
        Harness::texts(&out).iter().any(|t| t.contains("跳过了约")),
        "翻到顶上时画分隔线"
    );
    // 光标的各种形状、隐藏、失焦时的空心光标
    for seq in [
        &b"\x1b[5 q"[..],
        b"\x1b[3 q",
        b"\x1b[2 qX\x08",
        b"\x1b[?25l",
        b"\x1b[?25h",
    ] {
        h.output(seq);
    }
    h.window_focused = false;
    h.frame(vec![], Modifiers::NONE, false);
    h.window_focused = true;
    // 光标闪烁：过了半个周期不画
    h.now += BLINK;
    h.frame(vec![], Modifiers::NONE, false);
    // 断开：内容变暗
    h.tx.try_send(TermEvent::Closed("断了".into())).unwrap();
    h.frame(vec![], Modifiers::NONE, false);
    assert!(h.view.tab().dimmed());
}

/// 帧时间：200×50 满屏彩色文字，一直有输出。`cargo test --release -- --ignored frame_time` 跑。
#[test]
#[ignore = "量帧时间，release 下手动跑"]
#[allow(clippy::print_stderr)]
fn frame_time_200x50_streaming_colour() {
    let ctx = context();
    let m = Metrics::measure(&ctx);
    let screen = vec2(200.0 * m.cell_w + 2.0 * PAD, 50.0 * m.cell_h + 2.0 * PAD);
    let now = Instant::now();
    let mut view = TermView::new("bench", Tab::open(), Scheme::DARK);
    view.poll(now, Link::Up(1));
    let rec = Rec::default();
    let (tx, rx) = mpsc::channel(64);
    view.attach_io(
        now,
        Io {
            wire: Box::new(rec),
            events: rx,
        },
    );
    let mut cache = RowCache::default();
    // 输出：每行 200 列，像语法高亮那样每几个字换一次颜色（16 色、256 色、真彩混着），偶尔有中文
    let mut stream = Vec::new();
    let words = [
        "fn",
        "let",
        "match",
        "Some(x)",
        "=>",
        "self.queue",
        "// 注释",
        "0x1f",
        "\"text\"",
        "{",
        "}",
    ];
    let mut k = 0usize;
    for line in 0..20_000usize {
        let mut col = 0;
        while col < 196 {
            let w = words[(line * 7 + k) % words.len()];
            let color = match k % 3 {
                0 => format!("\x1b[3{}m", k % 8),
                1 => format!("\x1b[38;5;{}m", 16 + k % 216),
                _ => format!("\x1b[38;2;{};{};{}m", k % 256, (k * 3) % 256, (k * 7) % 256),
            };
            stream.extend_from_slice(color.as_bytes());
            stream.extend_from_slice(w.as_bytes());
            stream.push(b' ');
            col += w
                .chars()
                .map(|c| if c.is_ascii() { 1 } else { 2 })
                .sum::<usize>()
                + 1;
            k += 1;
        }
        stream.extend_from_slice(b"\x1b[0m\r\n");
    }
    let mut at = 0u64;
    // 一直循环发：每一帧都有字节等着解析（最坏情况，像 cat 一个大日志）
    let mut chunks = stream.chunks(64 * 1024).cycle();
    let mut times = Vec::new();
    let mut parse = Vec::new();
    let mut tess = Vec::new();
    let mut rebuilt = Vec::new();
    let mut parsed_bytes = 0u64;
    let started = Instant::now();
    let consumed = |v: &TermView| v.have().unwrap_or(0) - u64::try_from(v.backlog()).unwrap();
    for frame in 0..600 {
        // 网络这边一直有数据（通道不空）
        while tx.capacity() > 0 {
            let Some(c) = chunks.next() else { break };
            tx.try_send(TermEvent::Output {
                at,
                bytes: c.to_vec(),
            })
            .unwrap();
            at += u64::try_from(c.len()).unwrap();
        }
        let before = consumed(&view);
        let t = Instant::now();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen)),
            ..RawInput::default()
        };
        let mut shown = Shown::default();
        let out = ctx.run(input, |ctx| {
            CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                let area = ui.max_rect();
                let opts = Options {
                    mac_shortcuts: false,
                    take_focus: frame == 0,
                    now: Instant::now(),
                };
                shown = show(ui, area, &mut view, &mut cache, &ZH, opts);
            });
        });
        let t2 = Instant::now();
        let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
        std::hint::black_box(prims);
        tess.push(t2.elapsed());
        times.push(t.elapsed());
        parse.push(shown.parse);
        rebuilt.push(cache.rebuilt);
        parsed_bytes += consumed(&view) - before;
    }
    let elapsed = started.elapsed();
    assert_eq!(view.size(), (200, 50));
    times.sort();
    parse.sort();
    tess.sort();
    rebuilt.sort_unstable();
    let pct = |v: &[Duration], p: f64| {
        let i = ((v.len() as f64 - 1.0) * p).round().to_usize().unwrap_or(0);
        v.get(i).copied().unwrap_or_default()
    };
    eprintln!(
        "200x50 彩色输出：{} 帧，帧时间 p50 {:?} p99 {:?} 最大 {:?}；其中解析 p50 {:?} p99 {:?}，tessellate p50 {:?} p99 {:?}；每帧重排 p50 {} 行；共 {:.1} s，解析 {:.1} MB（{:.1} MB/s）",
        times.len(),
        pct(&times, 0.5),
        pct(&times, 0.99),
        pct(&times, 1.0),
        pct(&parse, 0.5),
        pct(&parse, 0.99),
        pct(&tess, 0.5),
        pct(&tess, 0.99),
        rebuilt.get(rebuilt.len() / 2).copied().unwrap_or(0),
        elapsed.as_secs_f64(),
        parsed_bytes as f64 / 1e6,
        parsed_bytes as f64 / 1e6 / elapsed.as_secs_f64()
    );
    let p99 = pct(&times, 0.99);
    assert!(p99 <= Duration::from_millis(33), "p99 {p99:?}");
}

#[test]
fn backgrounds_box_lines_selection_and_focused_cursor_shapes() {
    let mut h = Harness::new();
    h.output("\x1b[41m red \x1b[0m ──╮ box\r\nline two\r\nline three".as_bytes());
    // 选了三行：第一行从第 2 列起，中间一行整行，最后一行到第 3 列
    h.view.select_press(h.now, 2, 0, Side::Left, false);
    h.view.select_drag(3, 2, Side::Right);
    let (shown, out) = h.frame(vec![], Modifiers::NONE, false);
    assert!(shown.focused);
    assert!(out.shapes.len() > 10);
    // 有焦点时：竖线、下划线、方块（方块里的字反色重画）
    for seq in [&b"\x1b[5 q"[..], b"\x1b[3 q", b"\x1b[2 q\x1b[3;1H"] {
        h.output(seq);
        let (shown, _) = h.frame(vec![], Modifiers::NONE, false);
        assert!(shown.focused);
    }
    // 闪烁：过了半个周期，这一帧不画光标
    h.now += BLINK;
    h.frame(vec![], Modifiers::NONE, false);
    // 光标翻到看不见的地方（往上翻 scrollback）：不画光标，也不画组字
    let lines: String = (0..100).map(|i| format!("{i}\r\n")).collect();
    h.output(lines.as_bytes());
    h.view.scroll(20, (0, 0), Modifiers::NONE);
    h.view.ime_preedit("zh");
    h.frame(vec![], Modifiers::NONE, false);
    h.view.ime_disabled();
}

#[test]
fn middle_button_moves_outside_and_events_for_others() {
    let mut h = Harness::new();
    h.output(b"\x1b[?1000h\x1b[?1006h");
    let c = h.at(1, 0);
    let none = Modifiers::NONE;
    h.frame(
        vec![
            Event::PointerMoved(c),
            Event::PointerButton {
                pos: c,
                button: PointerButton::Middle,
                pressed: true,
                modifiers: none,
            },
            // 窗口焦点之类和终端无关的事件
            Event::WindowFocused(true),
            Event::PointerMoved(pos2(-50.0, -50.0)),
        ],
        none,
        false,
    );
    assert_eq!(String::from_utf8(h.rec.take()).unwrap(), "\x1b[<1;2;1M");
    // 指针在区域外移动：不选也不报
    h.frame(vec![Event::PointerMoved(pos2(-50.0, -50.0))], none, false);
    assert!(h.rec.take().is_empty());
}

#[test]
fn point_size_change_remeasures_the_grid_and_invalidates_rows_once() {
    let mut h = Harness::new();
    h.output(b"PeerDesk");
    let before = h.cache.key.unwrap().metrics;
    h.cache.points = Some(19.);
    h.frame(vec![], Modifiers::NONE, false);
    let after = h.cache.key.unwrap().metrics;
    assert!(after.cell_w > before.cell_w);
    assert!(after.cell_h > before.cell_h);
    assert!(h.cache.rebuilt > 0);
    h.frame(vec![], Modifiers::NONE, false);
    assert_eq!(h.cache.rebuilt, 0);
}
