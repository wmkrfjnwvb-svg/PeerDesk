//! Remote assistant popovers. Actions stay on the viewer, including permission checks.
use super::*;
use crate::gui::theme::{font_id, radius, size};
use egui::{Response, Ui, WidgetInfo, WidgetType};

pub(super) fn frame(ctx: &egui::Context, p: &Palette) -> Frame {
    Frame::popup(&ctx.style())
        .fill(p.surface)
        .inner_margin(8)
        .corner_radius(radius::PANEL)
        .stroke(egui::Stroke::new(1.0_f32, p.line))
}

fn panel(anchor: &Response, p: &Palette, width: f32, body: impl FnOnce(&mut Ui)) {
    let screen = anchor.ctx.screen_rect();
    let width = width.min((screen.width() - 36.0).max(100.0));
    // Keep the menu inside the viewport with a gutter even when the
    // trigger sits on the very first or last button of a draggable strip.
    let x = anchor.rect.left().clamp(
        screen.left() + 8.,
        (screen.right() - width - 26.).max(screen.left() + 8.),
    );
    let bounds = Rect::from_min_size(
        pos2(x, anchor.rect.top()),
        vec2(width + 18., anchor.rect.height()),
    );
    let _ = egui::Popup::menu(anchor)
        .anchor(bounds)
        .gap(space::S6)
        .frame(frame(&anchor.ctx, p))
        .width(width)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            if !anchor.enabled() {
                ui.close();
                return;
            }
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = space::S2;
            body(ui);
        });
}

pub(super) fn heading(ui: &mut Ui, p: &Palette, glyph: &str, title: &str, context: &str) {
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), size::CONTROL_SMALL),
        egui::Sense::hover(),
    );
    let paint = ui.painter();
    paint.text(
        rect.left_center() + vec2(17., 0.),
        Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(font::ICON),
        p.accent.text,
    );
    paint.text(
        rect.left_center() + vec2(36., 0.),
        Align2::LEFT_CENTER,
        title,
        font_id(font::BODY, Weight::Semibold),
        p.ink,
    );
    if !context.is_empty() {
        paint.text(
            rect.right_center() - vec2(10., 0.),
            Align2::RIGHT_CENTER,
            context,
            font_id(font::SMALL, Weight::Medium),
            p.muted,
        );
    }
    ui.separator();
}

enum Action<'a> {
    Shortcut(&'a str),
    Command(&'a str),
    Display {
        glyph: &'a str,
        key: &'a str,
        checked: bool,
    },
    Power(PowerAction),
}

/// One hit target for the whole row, including its key cap or check mark.
fn row(ui: &mut Ui, p: &Palette, label: &str, action: Action<'_>) -> Response {
    let (glyph, key, checked, danger) = match action {
        Action::Command(icon) => (Some(icon), "", None, false),
        Action::Shortcut(key) => (None, key, None, false),
        Action::Display {
            glyph,
            key,
            checked,
        } => (Some(glyph), key, Some(checked), false),
        Action::Power(PowerAction::Restart) => (Some(icon::ARROWS_CLOCKWISE), "", None, false),
        Action::Power(PowerAction::Shutdown) => (Some(icon::PLUG), "", None, true),
    };
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), space::S36), egui::Sense::click());
    response.widget_info(|| match checked {
        Some(on) => WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), on, label),
        None => WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label),
    });
    let hot = response.hovered() || response.has_focus();
    let selected = checked == Some(true);
    let paint = ui.painter();
    let signal = if danger { p.problem } else { p.accent };
    let feedback =
        crate::gui::theme::transition(ui, response.id.with("command-highlight"), hot || selected);
    let fill = if response.is_pointer_button_down_on() {
        crate::gui::theme::lerp(signal.soft, signal.text, 0.1)
    } else {
        signal.soft.gamma_multiply(feedback)
    };
    paint.rect_filled(rect, radius::CONTROL, fill);
    if response.has_focus() {
        paint.rect_stroke(
            rect,
            radius::CONTROL,
            egui::Stroke::new(1.5_f32, signal.solid),
            egui::StrokeKind::Inside,
        );
    }
    let ink = if hot || selected || danger {
        signal.text
    } else {
        p.ink
    };
    let left = rect.left_center();
    if let Some(glyph) = glyph {
        paint.text(
            left + vec2(17., 0.),
            Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(font::ICON),
            ink,
        );
    }
    let start = left + vec2(if glyph.is_some() { 36. } else { 10. }, 0.);
    let end = rect.right_center();
    let mut right = end.x
        - if checked.is_some() || matches!(action, Action::Power(_) | Action::Command(_)) {
            space::S36
        } else {
            space::S10
        };
    if selected || matches!(action, Action::Power(_) | Action::Command(_)) {
        let mark = if selected {
            icon::CHECK
        } else {
            icon::CARET_RIGHT
        };
        paint.text(
            end - vec2(18., 0.),
            Align2::CENTER_CENTER,
            mark,
            FontId::proportional(font::ICON),
            ink,
        );
    }
    if !key.is_empty() && key != label {
        let cap = paint.layout_no_wrap(key.into(), font_id(font::CAPTION, Weight::Medium), p.muted);
        let pos = end
            - vec2(if checked.is_some() { 40. } else { 16. }, 0.)
            - vec2(cap.size().x, cap.size().y / 2.);
        let bounds = Rect::from_min_size(pos, cap.size()).expand2(vec2(5., 2.));
        right = bounds.left() - space::S8;
        paint.rect_filled(bounds, 6., p.row_hover);
        paint.rect_stroke(
            bounds,
            5.,
            egui::Stroke::new(1.0_f32, p.line),
            egui::StrokeKind::Inside,
        );
        paint.galley_with_override_text_color(pos, cap, if hot { p.link() } else { p.ink });
    }
    let font = font_id(font::BODY, Weight::Regular);
    let shown =
        crate::gui::theme::middle_ellipsis(ui, label, (right - start.x).max(0.), font.clone());
    paint.text(start, Align2::LEFT_CENTER, &shown, font, ink);
    let response = if shown == label {
        response
    } else {
        response.on_hover_text(label)
    };
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn shortcuts(
    anchor: &Response,
    p: &Palette,
    s: &Strings,
    os: PeerOs,
) -> Option<Shortcut> {
    let mut choice = None;
    panel(anchor, p, 286., |ui| {
        // The toolbar is draggable. Keep all shortcuts reachable above or below it.
        let screen = ui.ctx().screen_rect();
        let space = (screen.bottom() - anchor.rect.bottom()).max(anchor.rect.top() - screen.top());
        let height = (space - 26.).max(96.);
        ui.set_max_height(height);
        heading(ui, p, icon::KEYBOARD, s.shortcuts, os_label(os, s));
        let step = space::S36 + ui.spacing().item_spacing.y;
        let available = (height - space::S44).max(step);
        let gap = if available >= 8. * step {
            space::S8
        } else {
            0.
        };
        let height = ((available - gap) / step).floor() * step + gap;
        ui.spacing_mut().scroll = crate::gui::theme::menu_scroll();
        egui::ScrollArea::vertical()
            .min_scrolled_height(space::S36)
            .max_height(height)
            .show(ui, |ui| {
                for sc in Shortcut::available(os) {
                    if sc == Shortcut::Copy {
                        ui.separator();
                    }
                    // 部分系统的内置字体没有 Mac 的 Control 和 Option 符号。
                    let combo = sc
                        .combo(os)
                        .unwrap_or_default()
                        .replace('⌃', "Ctrl+")
                        .replace('⌥', "Opt+");
                    if row(ui, p, sc.label_on(os, s), Action::Shortcut(&combo)).clicked() {
                        choice = Some(sc);
                        ui.close();
                    }
                }
            });
    });
    choice
}

#[derive(Default)]
pub(super) struct SessionAction {
    pub power: Option<PowerAction>,
    pub paste: bool,
}

#[derive(Clone, Copy, Default)]
enum Page {
    #[default]
    Main,
    Display,
    Power,
}

/// The signal meter is the only navigation entry for connection details.
pub(super) fn controls(
    anchor: &Response,
    p: &Palette,
    s: &Strings,
    original: &mut bool,
    control: bool,
    power_ok: bool,
) -> SessionAction {
    let mut result = SessionAction::default();
    let id = anchor.id.with("session-page");
    if anchor.clicked() {
        anchor.ctx.data_mut(|d| d.insert_temp(id, Page::Main));
    }
    panel(anchor, p, 278., |ui| {
        let mut page = ui.data(|d| d.get_temp::<Page>(id).unwrap_or_default());
        let title = match page {
            Page::Main => {
                if s.lang == crate::gui::i18n::Lang::Zh {
                    "会话控制"
                } else {
                    "Session controls"
                }
            }
            Page::Display => s.d_picture,
            Page::Power => s.power_menu,
        };
        ui.horizontal(|ui| {
            if icon_button(ui, p, icon::CARET_LEFT, s.close, ControlSize::Small).clicked() {
                if matches!(page, Page::Main) {
                    ui.close();
                } else {
                    page = Page::Main;
                }
            }
            ui.label(text(title, font::BODY, Weight::Semibold));
        });
        match page {
            Page::Main => {
                if row(ui, p, s.d_picture, Action::Command(icon::MONITOR)).clicked() {
                    page = Page::Display;
                }
                if ui
                    .add_enabled_ui(control, |ui| {
                        row(ui, p, s.sc_paste, Action::Command(icon::COPY))
                    })
                    .inner
                    .clicked()
                {
                    result.paste = true;
                    ui.close();
                }
                if ui
                    .add_enabled_ui(power_ok, |ui| {
                        row(ui, p, s.power_menu, Action::Command(icon::POWER))
                    })
                    .inner
                    .on_disabled_hover_text(s.power_unsupported)
                    .clicked()
                {
                    page = Page::Power;
                }
            }
            Page::Display => {
                if row(
                    ui,
                    p,
                    s.original_size,
                    Action::Display {
                        glyph: icon::NUMBER_SQUARE_ONE,
                        key: "1:1",
                        checked: *original,
                    },
                )
                .clicked()
                {
                    *original = !*original;
                }
                let fit = if s.lang == crate::gui::i18n::Lang::Zh {
                    "适应窗口"
                } else {
                    "Fit to window"
                };
                if row(
                    ui,
                    p,
                    fit,
                    Action::Display {
                        glyph: icon::CORNERS_IN,
                        key: "",
                        checked: !*original,
                    },
                )
                .clicked()
                {
                    *original = false;
                }
            }
            Page::Power => {
                if !power_ok {
                    ui.close();
                    return;
                }
                for (action, label) in [
                    (PowerAction::Restart, s.power_restart),
                    (PowerAction::Shutdown, s.power_shutdown),
                ] {
                    if row(ui, p, label, Action::Power(action)).clicked() {
                        result.power = Some(action);
                        ui.close();
                    }
                }
            }
        }
        ui.data_mut(|d| d.insert_temp(id, page));
    });
    result
}
