//! 在 egui 里画终端、收输入。不依赖 egui_term，自己画（设计文档第 6 节）。
//!
//! **画法**：
//! - 格子大小：等宽字体（JetBrains Mono）“M”的宽度和字体的行高，都取整到物理像素，行和列都落在整像素上，
//!   画线字符上下左右才接得上。
//! - 只画看得见的行。每一行排好的版（背景色块、文字、画线字符、下划线）缓存起来：仿真器说这一行没变
//!   （脏行信息）就直接用；变了先算内容的散列，和上一帧哪一行一样（只是滚动了位置）也直接用。
//!   输出一直在刷屏时，每帧通常只排新进来的一两行。
//! - 文字每段单独排版，放在“列 × 格宽”的位置；段里每个字的字距调成“格数 × 格宽 − 字宽”，
//!   宽字符在两格里居中。所以不管字形来自哪个字体（中文、表情退到别的字体），网格都不会歪。
//! - 选择、光标、输入法的组字、分隔线、变暗每帧现画，不进缓存。
//!
//! **输入**（窗口有焦点时）：按键先交给 [`super::keys`]，文字、输入法、粘贴、复制按系统的习惯：
//! macOS 是 Cmd+C/V，Windows、Linux 是 Ctrl+Shift+C/V，单按 Ctrl+C 一定是发给 shell 的 `^C`。
//! egui 把 Ctrl+C/X/V（macOS 上 Cmd）变成复制、剪切、粘贴事件、不再给按键，这里按当时有没有按 Shift 还原。
//! 鼠标：程序打开鼠标上报时交给程序（按住 Shift 时仍然是选择）；否则拖动选择、双击选词、三击选行。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, Event, EventFilter, FontFamily, FontId, Galley, Id,
    ImeEvent, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2, Rect, Sense, Shape, Stroke,
    TextFormat, Ui, Vec2,
};
use num_traits::ToPrimitive;
use peerdesk_term::alacritty_terminal::grid::Dimensions;
use peerdesk_term::alacritty_terminal::index::{Line, Side};
use peerdesk_term::alacritty_terminal::term::cell::Flags;
use peerdesk_term::alacritty_terminal::vte::ansi::CursorShape;
use peerdesk_term::proto::CellSize;

use super::boxdraw::{self, Prim};
use super::cells::{build_row, row_hash, LineKind, RowSpec};
use super::colors::{mix, Resolver};
use super::mouse;
use super::view::{Damage, TermView};

/// 终端的字号（逻辑点）。
pub const FONT_SIZE: f32 = 15.0;
/// 终端四周的留白。
pub const PAD: f32 = 8.0;
/// 终端字体族（字体在 `gui/fonts.rs` 里装）。
pub const FAMILY: &str = "term";
/// 终端粗体的字体族。
pub const FAMILY_BOLD: &str = "term-bold";
/// 光标闪烁的半周期（和 xterm 一样）。
pub const BLINK: Duration = Duration::from_millis(530);

fn family(bold: bool) -> FontFamily {
    FontFamily::Name(if bold { FAMILY_BOLD } else { FAMILY }.into())
}

fn font(bold: bool, points: f32) -> FontId {
    FontId::new(points, family(bold))
}

fn floor_usize(v: f32) -> usize {
    v.floor().max(0.0).to_usize().unwrap_or(0)
}

/// 格子的大小（逻辑点，已经对齐物理像素）和字的基线。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    points: f32,
    /// 格宽。
    pub cell_w: f32,
    /// 格高。
    pub cell_h: f32,
    /// 基线离格子顶边多远。
    pub baseline: f32,
    /// 每个逻辑点几个物理像素。
    pub ppp: f32,
}

impl Metrics {
    /// 量字体。
    #[must_use]
    pub fn measure(ctx: &egui::Context) -> Self {
        Self::at_size(ctx, FONT_SIZE)
    }

    fn at_size(ctx: &egui::Context, points: f32) -> Self {
        let ppp = ctx.pixels_per_point();
        ctx.fonts(|f| {
            let id = font(false, points);
            let snap = |v: f32| (v * ppp).round().max(1.0) / ppp;
            let cell_w = snap(f.glyph_width(&id, 'M'));
            let cell_h = snap(f.row_height(&id));
            let galley = f.layout_no_wrap("M".into(), id, Color32::WHITE);
            let baseline = galley
                .rows
                .first()
                .and_then(|r| r.glyphs.first())
                .map_or(cell_h * 0.8, |g| g.pos.y);
            Self {
                points,
                cell_w,
                cell_h,
                baseline,
                ppp,
            }
        })
    }

    /// 格子的物理像素大小（发给被控端，回答 `CSI 14 t`、`CSI 16 t`）。
    #[must_use]
    pub fn cell_px(&self) -> CellSize {
        let px = |v: f32| (v * self.ppp).round().to_u16().unwrap_or(0);
        CellSize {
            width: px(self.cell_w),
            height: px(self.cell_h),
        }
    }

    /// 一个物理像素是多少逻辑点。
    fn px(&self) -> f32 {
        1.0 / self.ppp
    }
}

/// 排好版的一行（坐标相对行的左上角）。
#[derive(Debug, Clone, Default)]
pub struct RowRender {
    /// 背景色块。
    pub backgrounds: Vec<Shape>,
    /// 画线字符、下划线、删除线。
    pub lines: Vec<Shape>,
    /// 文字。
    pub texts: Vec<(Vec2, Arc<Galley>)>,
    /// 这一行有几个字所有字体里都没有（会显示成方框）。
    pub missing: usize,
}

/// 把一行的规格排成版。
#[must_use]
pub fn layout_row(spec: &RowSpec, m: &Metrics, fonts: &egui::text::Fonts) -> RowRender {
    let (cw, ch) = (m.cell_w, m.cell_h);
    let col_x = |c: usize| c as f32 * cw;
    let mut out = RowRender::default();
    for s in &spec.bgs {
        let rect = Rect::from_min_max(pos2(col_x(s.start), 0.0), pos2(col_x(s.end), ch));
        out.backgrounds.push(Shape::rect_filled(rect, 0.0, s.color));
    }
    for t in &spec.texts {
        let id = font(t.style.bold, m.points);
        let slot = t.width as f32 * cw;
        // 按字宽分组：同一组里的字一样宽，字距一样
        let mut col = t.col;
        let mut group = String::new();
        let mut group_adv = None::<f32>;
        let mut group_col = col;
        // 只在组里有字时调用（换组时组不空，最后一组至少有一个字）
        let flush = |out: &mut RowRender, text: &str, adv: f32, start: usize| {
            let slack = slot - adv;
            let mut job = LayoutJob {
                wrap: TextWrapping::no_max_width(),
                break_on_newline: false,
                ..LayoutJob::default()
            };
            job.append(
                text,
                0.0,
                TextFormat {
                    font_id: id.clone(),
                    color: t.style.fg,
                    italics: t.style.italic,
                    extra_letter_spacing: slack,
                    ..TextFormat::default()
                },
            );
            let galley = fonts.layout_job(job);
            out.texts
                .push((vec2(col_x(start) + slack / 2.0, 0.0), galley));
        };
        if t.combining {
            // 基字加组合字符：只按基字算宽度，整段放进它的格子
            let adv = t
                .text
                .chars()
                .next()
                .map_or(slot, |c| fonts.glyph_width(&id, c));
            flush(&mut out, &t.text, adv, col);
            out.missing += count_missing(fonts, &id, &t.text);
            continue;
        }
        // ASCII 都在等宽字体里、一样宽：只量一次
        let ascii = fonts.glyph_width(&id, 'M');
        for c in t.text.chars() {
            let adv = if c.is_ascii() {
                ascii
            } else {
                fonts.glyph_width(&id, c)
            };
            if group_adv.is_some_and(|a| (a - adv).abs() > 0.01) {
                flush(&mut out, &group, group_adv.unwrap_or(adv), group_col);
                group.clear();
                group_col = col;
            }
            group_adv = Some(adv);
            group.push(c);
            col += t.width;
        }
        flush(&mut out, &group, group_adv.unwrap_or(slot), group_col);
        out.missing += count_missing(fonts, &id, &t.text);
    }
    let px = m.px();
    let (wpx, hpx) = (cw * m.ppp, ch * m.ppp);
    for b in &spec.boxes {
        for prim in boxdraw::prims(b.c, wpx, hpx).unwrap_or_default() {
            let origin = vec2(col_x(b.col), 0.0);
            out.lines.push(match prim {
                Prim::Rect { min, max, alpha } => Shape::rect_filled(
                    Rect::from_min_max(pos2(min.0, min.1) * px, pos2(max.0, max.1) * px)
                        .translate(origin),
                    0.0,
                    b.color.gamma_multiply(f32::from(alpha) / 255.0),
                ),
                Prim::Path { points, width } => Shape::line(
                    points
                        .into_iter()
                        .map(|(x, y)| pos2(x * px, y * px) + origin)
                        .collect(),
                    Stroke::new(width * px, b.color),
                ),
            });
        }
    }
    let thick = (ch * m.ppp / 16.0).round().max(1.0) * px;
    let under = (m.baseline + thick * 2.0).min(ch - thick);
    for d in &spec.decos {
        let (x0, x1) = (col_x(d.start), col_x(d.end));
        let bar = |y: f32| {
            Shape::rect_filled(
                Rect::from_min_max(pos2(x0, y), pos2(x1, y + thick)),
                0.0,
                d.color,
            )
        };
        match d.kind {
            LineKind::Underline => out.lines.push(bar(under)),
            LineKind::Double => {
                out.lines.push(bar(under - thick));
                out.lines.push(bar((under + thick).min(ch - thick)));
            }
            LineKind::Strike => out
                .lines
                .push(bar((m.baseline - m.points * 0.3).round_to(px))),
            LineKind::Curly => {
                // 一个格子一个波：振幅约两个线宽
                let amp = thick * 1.5;
                let steps = ((x1 - x0) / (cw / 8.0))
                    .ceil()
                    .max(1.0)
                    .to_usize()
                    .unwrap_or(1);
                let points = (0..=steps)
                    .map(|k| {
                        let x = x0 + (x1 - x0) * k as f32 / steps as f32;
                        let phase = (x - x0) / cw * std::f32::consts::TAU;
                        pos2(x, under + amp * phase.sin())
                    })
                    .collect();
                out.lines
                    .push(Shape::line(points, Stroke::new(thick, d.color)));
            }
            LineKind::Dotted | LineKind::Dashed => {
                let (on, gap) = if d.kind == LineKind::Dotted {
                    (thick, thick)
                } else {
                    (cw * 0.5, cw * 0.25)
                };
                let mut x = x0;
                while x < x1 {
                    let end = (x + on).min(x1);
                    out.lines.push(Shape::rect_filled(
                        Rect::from_min_max(pos2(x, under), pos2(end, under + thick)),
                        0.0,
                        d.color,
                    ));
                    x += on + gap;
                }
            }
        }
    }
    out
}

trait RoundTo {
    fn round_to(self, step: f32) -> f32;
}

impl RoundTo for f32 {
    fn round_to(self, step: f32) -> f32 {
        (self / step).round() * step
    }
}

fn count_missing(fonts: &egui::text::Fonts, id: &FontId, text: &str) -> usize {
    text.chars()
        .filter(|c| !c.is_ascii() && !fonts.has_glyph(id, *c))
        .count()
}

/// 缓存失效的条件：这些变了就全部重排。
#[derive(Debug, Clone, Copy, PartialEq)]
struct CacheKey {
    metrics: Metrics,
    bg: Color32,
    cols: u16,
    /// 字体图集被 egui 重建过（满了或者缩放变了）：排好的版里的贴图坐标作废。
    atlas: u64,
}

/// 右键菜单“粘贴”为什么没贴上。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteFailure {
    /// 剪贴板里没有文字（空的，或者只有图片、文件）。
    Empty,
    /// 打不开或读不出剪贴板（系统给的原因）。
    Unreadable(String),
}

/// 右键菜单点了“粘贴”：这时才读剪贴板（`read` 只调用这一次，平时不读），读到文字就贴进终端
/// （程序要求时加括号粘贴的标记，和键盘粘贴同一条路）。
///
/// 以前是请系统下一帧送“粘贴”事件，可点菜单按钮会把焦点抢走，事件到了终端没焦点就丢了；
/// 当场读、当场贴，不看焦点，也不用等。
///
/// # Errors
/// 剪贴板里没有文字，或者读不出来：窗口要告诉用户。
pub fn paste_from_menu(
    view: &mut TermView,
    read: impl FnOnce() -> Result<Option<String>, String>,
) -> Result<(), PasteFailure> {
    match read() {
        Ok(Some(text)) => {
            view.paste(&text);
            Ok(())
        }
        Ok(None) => Err(PasteFailure::Empty),
        Err(why) => Err(PasteFailure::Unreadable(why)),
    }
}

/// 行缓存和跨帧的小状态（滚轮的零头、焦点、闪烁）。每个标签一份。
#[derive(Debug, Default)]
pub struct RowCache {
    /// One-shot modifier toggles from the on-screen key strip, scoped to this tab.
    pub next_key: Modifiers,
    /// Per-session font size. A change also invalidates glyph metrics and row caches.
    pub points: Option<f32>,
    key: Option<CacheKey>,
    rows: Vec<Option<(u64, Arc<RowRender>)>>,
    atlas_fill: f32,
    atlas_generation: u64,
    wheel: f32,
    focused: bool,
    last_activity: Option<Instant>,
    /// 可见行里有字所有字体里都没有（显示成方框）。
    pub missing_glyphs: usize,
    /// 这一帧重排了几行（测试和量帧时间用）。
    pub rebuilt: usize,
}

/// 画一帧的选项。
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// 用 macOS 的快捷键（Cmd+C/V）；否则 Ctrl+Shift+C/V。
    pub mac_shortcuts: bool,
    /// 窗口第一次打开、换到这个标签时把焦点给终端。
    pub take_focus: bool,
    /// 现在的时刻（闪烁、点击计数用）。
    pub now: Instant,
}

/// 画完一帧之后窗口要知道的。
#[derive(Debug, Clone, Default)]
pub struct Shown {
    /// 终端区域有键盘焦点。
    pub focused: bool,
    /// 用户要复制的选中文字（Cmd+C / Ctrl+Shift+C）。这里只记下，由窗口通过 [`super::clip`] 写系统剪贴板：
    /// 以前走 egui 的 `copy_text`（帧末由 egui-winit 另开一个剪贴板句柄写），粘贴却读另一条路，两条路各管各的。
    pub copy: Option<String>,
    /// 键盘粘贴（Cmd+V / Ctrl+Shift+V）：egui 在按键那一刻读到的剪贴板文字。只当兜底，
    /// 窗口先按 [`super::clip::paste`] 现读系统剪贴板。
    pub paste: Option<String>,
    /// 还要接着重画（有没解析完的字节、在防抖、在闪烁……）。
    pub busy: bool,
    /// 终端区域的响应（窗口用它挂右键菜单）。
    pub response: Option<egui::Response>,
    /// 这一帧解析收到的字节花了多久（每帧预算约 4 毫秒）。
    pub parse: Duration,
}

/// 终端区域（不含四周的留白）。
fn grid_rect(area: Rect) -> Rect {
    area.shrink(PAD)
}

/// 鼠标位置 → 格子（列、行、在格子的哪半边）。
#[must_use]
pub fn cell_at(pos: Pos2, origin: Pos2, m: &Metrics, size: (u16, u16)) -> (usize, usize, Side) {
    let x = ((pos.x - origin.x) / m.cell_w).max(0.0);
    let y = ((pos.y - origin.y) / m.cell_h).max(0.0);
    let col = floor_usize(x).min(usize::from(size.0).saturating_sub(1));
    let row = floor_usize(y).min(usize::from(size.1).saturating_sub(1));
    let side = if x.fract() < 0.5 {
        Side::Left
    } else {
        Side::Right
    };
    (col, row, side)
}

const fn button_of(b: PointerButton) -> Option<mouse::Button> {
    match b {
        PointerButton::Primary => Some(mouse::Button::Left),
        PointerButton::Secondary => Some(mouse::Button::Right),
        PointerButton::Middle => Some(mouse::Button::Middle),
        PointerButton::Extra1 | PointerButton::Extra2 => None,
    }
}

/// 画一个标签的终端、处理它的输入。`area` 是给终端的整块区域（含留白）。
pub fn show(
    ui: &mut Ui,
    area: Rect,
    view: &mut TermView,
    cache: &mut RowCache,
    s: &crate::gui::i18n::Strings,
    opts: Options,
) -> Shown {
    let m = cache.points.map_or_else(
        || Metrics::measure(ui.ctx()),
        |pt| Metrics::at_size(ui.ctx(), pt),
    );
    let inner = grid_rect(area);
    let size = super::view::grid_size(inner.width(), inner.height(), m.cell_w, m.cell_h);
    view.layout(size, m.cell_px(), opts.now);
    let id = Id::new(("terminal", view.uid));
    let response = ui.interact(area, id, Sense::click_and_drag());
    if opts.take_focus || response.clicked() || response.drag_started() {
        response.request_focus();
    }
    let focused = ui.is_enabled() && response.has_focus();
    if focused {
        ui.memory_mut(|mem| {
            mem.set_focus_lock_filter(
                id,
                EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
    }
    let window_focused = ui.ctx().input(|i| i.viewport().focused.unwrap_or(true));
    let has_focus = focused && window_focused;
    if has_focus != cache.focused {
        cache.focused = has_focus;
        view.focus_changed(has_focus);
    }
    let mut shown = Shown {
        focused,
        ..Shown::default()
    };
    // 内容的原点：翻到 scrollback 顶上、要画分隔线时，整体往下让一行
    let strip = view.skip_visible().is_some();
    let origin = inner.min + vec2(0.0, if strip { m.cell_h } else { 0.0 });
    // Keep parsing output while a local confirmation owns the input.
    if ui.is_enabled() {
        handle_input(
            ui, &response, view, cache, &m, origin, focused, opts, &mut shown,
        );
    }
    let mut clock = Instant::now;
    let parse_start = Instant::now();
    let parsed = view.pump(opts.now, super::feed::FRAME_BUDGET, &mut clock);
    shown.parse = parse_start.elapsed();
    if parsed {
        cache.last_activity = Some(opts.now);
    }
    paint(ui, area, view, cache, &m, origin, has_focus, opts.now, s);
    if focused && view.tab().can_type() {
        let cursor = cursor_rect(view, &m, origin)
            .unwrap_or(Rect::from_min_size(origin, vec2(m.cell_w, m.cell_h)));
        ui.ctx().output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                rect: inner,
                cursor_rect: cursor,
            });
        });
    }
    shown.busy = view.busy() || view.resize_pending();
    shown.response = Some(response);
    if has_focus {
        // 闪烁：到下一次翻转时再画
        let since = cache
            .last_activity
            .map_or(Duration::ZERO, |t| opts.now.saturating_duration_since(t));
        let left = BLINK.saturating_sub(Duration::from_nanos(
            u64::try_from(since.as_nanos() % BLINK.as_nanos()).unwrap_or(0),
        ));
        ui.ctx()
            .request_repaint_after(left.max(Duration::from_millis(10)));
    }
    shown
}

#[allow(clippy::too_many_arguments)]
fn handle_input(
    ui: &Ui,
    response: &egui::Response,
    view: &mut TermView,
    cache: &mut RowCache,
    m: &Metrics,
    origin: Pos2,
    focused: bool,
    opts: Options,
    shown: &mut Shown,
) {
    let events = ui.input(|i| i.events.clone());
    let frame_mods = ui.input(|i| i.modifiers);
    let size = view.size();
    let hovered = response.hovered() || response.dragged();
    for event in events {
        match event {
            Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            } => {
                let inside = response.rect.contains(pos);
                if pressed && !inside {
                    continue;
                }
                let (col, row, side) = cell_at(pos, origin, m, size);
                let Some(b) = button_of(button) else { continue };
                let action = if pressed {
                    mouse::Action::Press
                } else {
                    mouse::Action::Release
                };
                if view.mouse_report(b, action, (col, row), modifiers) {
                    continue;
                }
                if b == mouse::Button::Left {
                    if pressed {
                        view.select_press(opts.now, col, row, side, modifiers.shift);
                    } else {
                        view.select_release();
                        // 选中即复制（PuTTY、Xshell、iTerm2 的习惯，运维常用：选中一段输出，到别处直接粘贴）。
                        // 只记下请求，由窗口走同一个系统剪贴板写入；单击没拖出东西时选择已清掉，不复制。
                        if let Some(text) = view.selection_text() {
                            shown.copy = Some(text);
                        }
                    }
                }
            }
            Event::PointerMoved(pos) => {
                if !hovered {
                    continue;
                }
                let (col, row, side) = cell_at(pos, origin, m, size);
                if !view.mouse_report(
                    mouse::Button::None,
                    mouse::Action::Motion,
                    (col, row),
                    frame_mods,
                ) {
                    view.select_drag(col, row, side);
                }
            }
            Event::MouseWheel {
                unit,
                delta,
                modifiers,
            } => {
                if !hovered || modifiers.ctrl || modifiers.command {
                    continue;
                }
                let lines = match unit {
                    MouseWheelUnit::Line => delta.y,
                    MouseWheelUnit::Point => delta.y / m.cell_h,
                    MouseWheelUnit::Page => delta.y * f32::from(size.1),
                };
                cache.wheel += lines;
                let whole = cache.wheel.trunc();
                cache.wheel -= whole;
                let n = whole.to_i32().unwrap_or(0);
                let pointer = ui.input(|i| i.pointer.hover_pos()).unwrap_or(origin);
                let (col, row, _) = cell_at(pointer, origin, m, size);
                view.scroll(n, (col, row), modifiers);
            }
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } if focused => {
                let latch = std::mem::take(&mut cache.next_key);
                let mut modifiers = modifiers;
                modifiers.ctrl |= latch.ctrl;
                modifiers.alt |= latch.alt;
                if view.key(key, modifiers) {
                    cache.last_activity = Some(opts.now);
                }
            }
            Event::Text(text) if focused => {
                view.text(&text);
            }
            Event::Ime(ime) if focused => match ime {
                ImeEvent::Enabled => view.ime_enabled(),
                ImeEvent::Preedit(text) => view.ime_preedit(&text),
                ImeEvent::Commit(text) => {
                    view.ime_commit(&text);
                }
                ImeEvent::Disabled => view.ime_disabled(),
            },
            Event::Copy if focused => {
                if opts.mac_shortcuts || frame_mods.shift {
                    if let Some(text) = view.selection_text() {
                        shown.copy = Some(text);
                    }
                } else {
                    view.key(Key::C, ctrl());
                }
            }
            Event::Cut if focused => {
                if !opts.mac_shortcuts && !frame_mods.shift {
                    view.key(Key::X, ctrl());
                }
            }
            Event::Paste(text) if focused => {
                if opts.mac_shortcuts || frame_mods.shift {
                    shown.paste = Some(text);
                } else {
                    view.key(Key::V, ctrl());
                }
            }
            Event::Copy
            | Event::Cut
            | Event::Paste(_)
            | Event::Text(_)
            | Event::Key { .. }
            | Event::Ime(_)
            | Event::MouseMoved(_)
            | Event::PointerGone
            | Event::Zoom(_)
            | Event::Touch { .. }
            | Event::WindowFocused(_)
            | Event::AccessKitActionRequest(_)
            | Event::Screenshot { .. } => {}
        }
    }
    view.end_of_events();
}

const fn ctrl() -> Modifiers {
    Modifiers {
        alt: false,
        ctrl: true,
        shift: false,
        mac_cmd: false,
        command: true,
    }
}

/// 光标所在格子的矩形（在屏幕上时）。
fn cursor_rect(view: &TermView, m: &Metrics, origin: Pos2) -> Option<Rect> {
    let term = view.emu().term();
    let content = term.renderable_content();
    let offset = i32::try_from(content.display_offset).ok()?;
    let row = usize::try_from(content.cursor.point.line.0 + offset).ok()?;
    if row >= usize::from(view.size().1) {
        return None;
    }
    let col = content.cursor.point.column.0;
    let wide = term.grid()[content.cursor.point]
        .flags
        .contains(Flags::WIDE_CHAR);
    let w = if wide { 2.0 } else { 1.0 } * m.cell_w;
    Some(Rect::from_min_size(
        origin + vec2(col as f32 * m.cell_w, row as f32 * m.cell_h),
        vec2(w, m.cell_h),
    ))
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn paint(
    ui: &Ui,
    area: Rect,
    view: &mut TermView,
    cache: &mut RowCache,
    m: &Metrics,
    origin: Pos2,
    focused: bool,
    now: Instant,
    s: &crate::gui::i18n::Strings,
) {
    let scheme = *view.scheme();
    let painter = ui.painter_at(area);
    painter.rect_filled(area, 0.0, scheme.bg);
    let (cols, rows) = view.size();
    // 字体图集被重建过：填充率变小了
    let fill = ui.ctx().fonts(egui::text::Fonts::font_atlas_fill_ratio);
    if fill < cache.atlas_fill {
        cache.atlas_generation += 1;
    }
    cache.atlas_fill = fill;
    let key = CacheKey {
        metrics: *m,
        bg: scheme.bg,
        cols,
        atlas: cache.atlas_generation,
    };
    let mut damage = view.take_damage();
    if cache.key != Some(key) {
        cache.key = Some(key);
        cache.rows.clear();
        damage = Damage::Full;
    }
    cache.rows.resize(usize::from(rows), None);
    let dirty: Vec<bool> = match &damage {
        Damage::Full => vec![true; usize::from(rows)],
        Damage::Lines(lines) => {
            let mut d = vec![false; usize::from(rows)];
            for l in lines {
                if let Some(slot) = d.get_mut(*l) {
                    *slot = true;
                }
            }
            d
        }
    };
    let term = view.emu().term();
    let grid = term.grid();
    let offset = grid.display_offset();
    let history = grid.history_size();
    let resolver = Resolver::new(&scheme, term.colors());
    // 上一帧的行按内容散列找：滚动时同样的内容换了位置，直接用；这一帧排好的也放进来（空行只排一次）
    let mut known: HashMap<u64, Arc<RowRender>> = cache
        .rows
        .iter()
        .flatten()
        .map(|(h, r)| (*h, Arc::clone(r)))
        .collect();
    cache.rebuilt = 0;
    let mut missing = 0;
    let content = term.renderable_content();
    let selection = content.selection;
    let mut shapes = Vec::new();
    let mut texts = Vec::new();
    for row in 0..usize::from(rows) {
        // 翻看的偏移不超过 scrollback 的行数，所以这一行一定在网格里（再夹一下，索引不会越界）
        let line = (i32::try_from(row).unwrap_or(i32::MAX) - i32::try_from(offset).unwrap_or(0))
            .max(-i32::try_from(history).unwrap_or(0));
        let cells = grid[Line(line)].into_iter().take(usize::from(cols));
        let render = match cache.rows.get(row).cloned().flatten() {
            Some((h, r)) if !dirty.get(row).copied().unwrap_or(true) => (h, r),
            _ => {
                let h = row_hash(cells.clone());
                let r = known.get(&h).cloned().unwrap_or_else(|| {
                    cache.rebuilt += 1;
                    let spec = build_row(cells, &resolver);
                    let r = Arc::new(ui.ctx().fonts(|f| layout_row(&spec, m, f)));
                    known.insert(h, Arc::clone(&r));
                    r
                });
                (h, r)
            }
        };
        let top = origin + vec2(0.0, row as f32 * m.cell_h);
        let shift = top.to_vec2();
        for sh in &render.1.backgrounds {
            let mut sh = sh.clone();
            sh.translate(shift);
            shapes.push(sh);
        }
        if let Some(sel) = selection {
            let l = Line(line);
            if sel.start.line <= l && l <= sel.end.line {
                let first = if sel.is_block || l == sel.start.line {
                    sel.start.column.0
                } else {
                    0
                };
                let last = if sel.is_block || l == sel.end.line {
                    sel.end.column.0
                } else {
                    usize::from(cols).saturating_sub(1)
                };
                let rect = Rect::from_min_max(
                    top + vec2(first as f32 * m.cell_w, 0.0),
                    top + vec2((last + 1) as f32 * m.cell_w, m.cell_h),
                );
                shapes.push(Shape::rect_filled(rect, 0.0, scheme.selection));
            }
        }
        for sh in &render.1.lines {
            let mut sh = sh.clone();
            sh.translate(shift);
            shapes.push(sh);
        }
        for (pos, galley) in &render.1.texts {
            texts.push(Shape::galley(top + *pos, Arc::clone(galley), scheme.fg));
        }
        missing += render.1.missing;
        if let Some(slot) = cache.rows.get_mut(row) {
            *slot = Some(render);
        }
    }
    cache.missing_glyphs = missing;
    painter.extend(shapes);
    painter.extend(texts);
    paint_cursor(&painter, view, cache, m, origin, focused, now);
    paint_preedit(&painter, view, m, origin);
    if let Some(skip) = view.skip_visible() {
        let strip = Rect::from_min_size(
            pos2(area.left(), origin.y - m.cell_h),
            vec2(area.width(), m.cell_h),
        );
        painter.rect_filled(strip, 0.0, mix(scheme.bg, scheme.fg, 0.08));
        painter.hline(
            strip.x_range(),
            strip.bottom(),
            Stroke::new(m.px(), mix(scheme.bg, scheme.fg, 0.35)),
        );
        painter.text(
            strip.center(),
            Align2::CENTER_CENTER,
            s.term_skipped.replace("{n}", &skip.lines.to_string()),
            FontId::proportional(crate::gui::theme::font::SMALL),
            mix(scheme.fg, scheme.bg, 0.25),
        );
    }
    if view.tab().dimmed() {
        painter.rect_filled(area, 0.0, scheme.bg.gamma_multiply(0.16));
    }
}

fn paint_cursor(
    painter: &egui::Painter,
    view: &TermView,
    cache: &RowCache,
    m: &Metrics,
    origin: Pos2,
    focused: bool,
    now: Instant,
) {
    let term = view.emu().term();
    let style = term.cursor_style();
    let shape = term.renderable_content().cursor.shape;
    let Some(rect) = cursor_rect(view, m, origin) else {
        return;
    };
    if shape == CursorShape::Hidden {
        return;
    }
    let scheme = view.scheme();
    let px = m.px();
    // 闪烁：默认的方块光标闪（程序没设过形状时也是这个），程序设成不闪的其他形状不闪
    let blinking = style.blinking || shape == CursorShape::Block;
    let since = cache
        .last_activity
        .map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
    let on = !focused || !blinking || (since.as_millis() / BLINK.as_millis()).is_multiple_of(2);
    if !on {
        return;
    }
    if !focused || shape == CursorShape::HollowBlock {
        painter.rect_stroke(
            rect.shrink(px / 2.0),
            0.0,
            Stroke::new(px, scheme.cursor),
            egui::StrokeKind::Inside,
        );
        return;
    }
    match shape {
        CursorShape::Beam => {
            let w = (1.5 * m.ppp).round().max(1.0) * px;
            painter.rect_filled(
                Rect::from_min_size(rect.min, vec2(w, rect.height())),
                0.0,
                scheme.cursor,
            );
        }
        CursorShape::Underline => {
            let h = (1.5 * m.ppp).round().max(1.0) * px;
            painter.rect_filled(
                Rect::from_min_max(pos2(rect.left(), rect.bottom() - h), rect.max),
                0.0,
                scheme.cursor,
            );
        }
        CursorShape::Block | CursorShape::HollowBlock | CursorShape::Hidden => {
            painter.rect_filled(rect, 0.0, scheme.cursor);
            // 光标下面的字换成反色重画
            let point = term.renderable_content().cursor.point;
            let cell = &term.grid()[point];
            if cell.c != ' ' && !boxdraw::handles(cell.c) {
                let bold = cell.flags.contains(Flags::BOLD);
                painter.text(
                    pos2(rect.center().x, rect.top()),
                    Align2::CENTER_TOP,
                    cell.c,
                    font(bold, m.points),
                    scheme.cursor_text,
                );
            }
        }
    }
}

fn paint_preedit(painter: &egui::Painter, view: &TermView, m: &Metrics, origin: Pos2) {
    let preedit = &view.ime().preedit;
    if preedit.is_empty() {
        return;
    }
    let Some(cursor) = cursor_rect(view, m, origin) else {
        return;
    };
    let scheme = view.scheme();
    let galley = painter.layout_no_wrap(preedit.clone(), font(false, m.points), scheme.fg);
    let rect = Rect::from_min_size(cursor.min, vec2(galley.size().x.max(m.cell_w), m.cell_h));
    painter.rect_filled(rect, 0.0, scheme.bg);
    painter.galley(cursor.min, galley, scheme.fg);
    painter.hline(
        rect.x_range(),
        rect.bottom() - m.px(),
        Stroke::new(m.px(), scheme.fg),
    );
}

#[cfg(test)]
mod tests;
