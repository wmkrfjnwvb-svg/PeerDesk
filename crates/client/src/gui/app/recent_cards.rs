//! 首页以快速重连为主。设备管理页保留完整表格与分组操作。
use super::{
    device_menu, egui, history, icon, radius, size, space, status_dot, text, theme, Act, Align,
    Layout, OpenState, Palette, PeerOs, Strings, Weight,
};
use egui::{pos2, vec2, Rect, Stroke, StrokeKind, Ui};
use theme::{font, ControlSize};

const HEIGHT: f32 = 154.;
const GAP: f32 = 2.;
const MIN_WIDTH: f32 = 156.;

fn columns(width: f32) -> u16 {
    (2_u16..=5)
        .rev()
        .find(|&count| f32::from(count) * (MIN_WIDTH + GAP) <= width + GAP)
        .unwrap_or(1)
}

pub(super) fn grid(
    ui: &mut Ui,
    p: &Palette,
    s: &Strings,
    rows: &[history::Row],
    available: f32,
    open: impl Fn(super::Id) -> OpenState,
    acts: &mut Vec<Act>,
) {
    cards(ui, p, s, rows, available, open, acts, |ui, row, _, acts| {
        device_menu::recent(ui, p, s, row.id, acts)
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn cards(
    ui: &mut Ui,
    p: &Palette,
    s: &Strings,
    rows: &[history::Row],
    available: f32,
    open: impl Fn(super::Id) -> OpenState,
    acts: &mut Vec<Act>,
    menu: impl Fn(&mut Ui, &history::Row, OpenState, &mut Vec<Act>),
) {
    let count = columns(ui.available_width());
    let cols = usize::from(count);
    let limit = ((available + GAP) / (HEIGHT + GAP)).floor().max(1.) * (HEIGHT + GAP) - GAP;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        egui::ScrollArea::vertical()
            .id_salt("home-recents")
            .max_height(limit)
            .auto_shrink([false, true])
            .show_rows(ui, HEIGHT, rows.len().div_ceil(cols), |ui, range| {
                let width = (ui.available_width() + GAP) / f32::from(count) - GAP;

                let mut names = std::collections::HashMap::new();
                for row in rows {
                    *names.entry(row.title.as_str()).or_insert(0_usize) += 1;
                }
                for r in range {
                    ui.horizontal(|ui| {
                        for (col, row) in rows.iter().skip(r * cols).take(cols).enumerate() {
                            ui.push_id(row.id, |ui| {
                                let (rect, hit) = ui
                                    .allocate_exact_size(vec2(width, HEIGHT), egui::Sense::click());
                                let hot = ui.rect_contains_pointer(rect)
                                    || hit.has_focus()
                                    || hit.context_menu_opened();
                                let hover = theme::transition(ui, hit.id.with("recent"), hot);
                                let paint = ui.painter();
                                paint.rect_filled(rect, 10., p.row_hover.gamma_multiply(hover));
                                if hit.has_focus() {
                                    paint.rect_stroke(
                                        rect,
                                        10.,
                                        Stroke::new(size::LINE_STRONG, p.ring),
                                        StrokeKind::Inside,
                                    );
                                }
                                if col > 0 {
                                    paint.vline(
                                        rect.left(),
                                        (rect.top() + 12.)..=(rect.bottom() - 39.),
                                        Stroke::new(1.0_f32, p.line),
                                    );
                                }
                                device(ui, row, rect.center_top() + vec2(0., 34.), 76.);
                                let name = theme::middle_ellipsis(
                                    ui,
                                    &row.title,
                                    width - 14.,
                                    theme::font_id(font::BODY, Weight::Semibold),
                                );
                                paint.text(
                                    rect.center_top() + vec2(0., 79.),
                                    egui::Align2::CENTER_CENTER,
                                    name.as_str(),
                                    theme::font_id(font::BODY, Weight::Semibold),
                                    p.ink,
                                );
                                let label: &str = if name != row.title
                                    || names.get(row.title.as_str()).is_some_and(|n| *n > 1)
                                {
                                    &row.address
                                } else if row.dot == history::Dot::Offline {
                                    row.status
                                } else {
                                    &row.last
                                };
                                let label = theme::middle_ellipsis(
                                    ui,
                                    label,
                                    width - 26.,
                                    theme::font_id(font::CAPTION, Weight::Regular),
                                );
                                let sub = paint.layout_no_wrap(
                                    label,
                                    theme::font_id(font::CAPTION, Weight::Regular),
                                    p.muted,
                                );
                                let at = rect.center_top() + vec2(-sub.size().x / 2. + 5., 100.);
                                status_dot(paint, at - vec2(9., 0.), p, row.dot);
                                paint.galley(at - vec2(0., sub.size().y / 2.), sub, p.muted);
                                let state = open(row.id);
                                hit.context_menu(|ui| menu(ui, row, state, acts));
                                let actions_visible = hot
                                    || state.remote
                                    || state.files
                                    || state.terminal
                                    || ui.memory(|m| m.focused()).is_some_and(|id| {
                                        ui.ctx()
                                            .read_response(id)
                                            .is_some_and(|r| rect.contains(r.rect.center()))
                                    });
                                {
                                    // Keep hit regions stable even when a touch and a press arrive together.
                                    let mut controls =
                                        ui.new_child(egui::UiBuilder::new().max_rect(rect));
                                    controls.set_opacity(theme::transition(
                                        ui,
                                        hit.id.with("actions"),
                                        actions_visible,
                                    ));
                                    let ui = &mut controls;
                                    actions(ui, p, s, rect, row, state, acts);
                                    let more_at = rect.right_top() + vec2(-17., 17.);
                                    let mut top =
                                        ui.new_child(egui::UiBuilder::new().max_rect(
                                            Rect::from_center_size(more_at, vec2(32., 32.)),
                                        ));
                                    let more = theme::quiet_icon(
                                        &mut top,
                                        p,
                                        icon::DOTS_THREE,
                                        &s.more_actions.replace("{name}", &row.title),
                                    );
                                    let _ = egui::Popup::menu(&more)
                                        .show(|ui| menu(ui, row, state, acts));
                                }
                                let _ = hit.clone().on_hover_text(format!(
                                    "{}\n{}\n{}  ·  {}",
                                    row.title, row.second, row.status, row.last_tip
                                ));
                                hit.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::Button,
                                        true,
                                        &row.title,
                                    )
                                });
                                super::activate_device(&hit, row, state, acts);
                            });
                        }
                    });
                }
            });
    });
}

/// Local illustrations only. No remote screenshot is read or retained.
pub(super) fn device(ui: &Ui, row: &history::Row, center: egui::Pos2, width: f32) {
    let (key, bytes): (&str, &[u8]) = match row.os {
        PeerOs::Linux => (
            "server",
            include_bytes!("../../../assets/devices/server.png"),
        ),
        PeerOs::Mac if row.title.to_ascii_lowercase().contains("book") => (
            "laptop",
            include_bytes!("../../../assets/devices/laptop.png"),
        ),
        PeerOs::Mac => (
            "studio",
            include_bytes!("../../../assets/devices/studio.png"),
        ),
        PeerOs::Windows if row.address.as_bytes().last().is_some_and(|v| v % 2 == 0) => (
            "office",
            include_bytes!("../../../assets/devices/office.png"),
        ),
        PeerOs::Windows | PeerOs::Unknown => (
            "monitor",
            include_bytes!("../../../assets/devices/monitor.png"),
        ),
    };
    let id = egui::Id::new(("device-illustration", key));
    let ctx = ui.ctx();
    let texture = ctx
        .data(|d| d.get_temp::<egui::TextureHandle>(id))
        .or_else(|| {
            let image = eframe::icon_data::from_png_bytes(bytes).ok()?;
            let size = [
                usize::try_from(image.width).ok()?,
                usize::try_from(image.height).ok()?,
            ];
            let handle = ctx.load_texture(
                key,
                egui::ColorImage::from_rgba_unmultiplied(size, &image.rgba),
                egui::TextureOptions::LINEAR,
            );
            ctx.data_mut(|d| d.insert_temp(id, handle.clone()));
            Some(handle)
        });
    if let Some(texture) = texture {
        let bounds = Rect::from_center_size(center, vec2(width, width * 0.8));
        ui.painter().image(
            texture.id(),
            bounds,
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            egui::Color32::WHITE,
        );
    }
}

fn actions(
    ui: &mut Ui,
    p: &Palette,
    s: &Strings,
    rect: Rect,
    row: &history::Row,
    open: OpenState,
    acts: &mut Vec<Act>,
) {
    let bottom = rect.bottom() - space::S8;
    let area = Rect::from_min_max(
        pos2(rect.left() + space::S6, bottom - size::CONTROL_SMALL),
        pos2(rect.right() - space::S10, bottom),
    );
    let mut line = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(area)
            .layout(Layout::right_to_left(Align::Center)),
    );
    line.spacing_mut().item_spacing.x = space::S6;
    for (glyph, label, running, action) in [
        (icon::FOLDER, s.row_files, open.files, Act::Files(row.id)),
        (
            icon::TERMINAL_WINDOW,
            s.row_terminal,
            open.terminal,
            Act::Terminal(row.id),
        ),
    ] {
        let button = if running {
            theme::open_icon_button(
                &mut line,
                p,
                glyph,
                &s.open_tip.replace("{name}", label),
                ControlSize::Small,
            )
        } else {
            line.add_enabled_ui(row.side_enabled, |ui| {
                theme::quiet_icon(ui, p, glyph, label)
            })
            .inner
            .on_disabled_hover_text(&row.status_detail)
        };
        if button.clicked() {
            acts.push(action);
        }
    }
    let mut main = line.new_child(
        egui::UiBuilder::new()
            .max_rect(line.available_rect_before_wrap())
            .layout(Layout::left_to_right(Align::Center)),
    );
    let small = ControlSize::Small;
    let caption_width = main
        .painter()
        .layout_no_wrap(
            s.remote_control.to_owned(),
            theme::font_id(small.font(), Weight::Semibold),
            p.ink,
        )
        .size()
        .x;
    let label = if caption_width + 2. * small.padding() <= main.available_width() {
        s.remote_control
    } else {
        s.connect
    };
    if open.remote {
        if theme::open_button(&mut main, p, s.connect, small)
            .on_hover_text(s.open_tip.replace("{name}", s.remote_control))
            .clicked()
        {
            acts.push(Act::Connect(row.id));
        }
        return;
    }
    let (caption, color, action) = match row.primary {
        history::Primary::ViewReason => (s.view_reason, p.muted, Act::Reason(row.id)),
        history::Primary::Connect => (label, p.link(), Act::Connect(row.id)),
    };
    let caption = if main.available_width() < 78. && s.lang == crate::gui::i18n::Lang::En {
        if row.primary == history::Primary::ViewReason {
            icon::INFO
        } else {
            icon::DESKTOP
        }
    } else {
        caption
    };
    let button = egui::Button::new(text(caption, small.font(), Weight::Semibold).color(color))
        .frame_when_inactive(false)
        .corner_radius(radius::CONTROL)
        .min_size(vec2(0., small.height()));
    main.spacing_mut().button_padding.x = space::S8;
    let response = main.add(button);
    let tip = if row.primary == history::Primary::Connect {
        s.remote_control
    } else {
        &row.status_detail
    };
    if response.on_hover_text(tip).clicked() {
        acts.push(action);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::{
        book::Id,
        i18n::{EN, ZH},
    };

    #[test]
    fn responsive_grid_uses_up_to_five_slots_without_clipping_shortcuts() {
        for (width, expected) in [
            (310., 1),
            (314., 2),
            (470., 2),
            (472., 3),
            (630., 4),
            (786., 4),
            (788., 5),
            (1200., 5),
        ] {
            assert_eq!(columns(width), expected);
        }
    }

    fn click(x: f32, s: &Strings, online: bool, open: OpenState) -> Vec<Act> {
        let pos = pos2(x, HEIGHT - 28.);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        interact(
            s,
            online,
            open,
            vec![
                vec![egui::Event::PointerMoved(pos), button(true)],
                vec![button(false)],
            ],
        )
    }

    fn interact(
        s: &Strings,
        online: bool,
        open: OpenState,
        frames: Vec<Vec<egui::Event>>,
    ) -> Vec<Act> {
        let ctx = egui::Context::default();
        let _ = theme::install(&ctx);
        let row = history::Row {
            id: Id::parse("b").unwrap(),
            os: PeerOs::Windows,
            title: "Studio".repeat(40),
            address: "123 456 789".into(),
            identity: String::new(),
            second: String::new(),
            status: if online {
                s.presence_online
            } else {
                s.presence_offline
            },
            status_detail: String::new(),
            dot: if online {
                history::Dot::Online
            } else {
                history::Dot::Offline
            },
            last: "10m".into(),
            last_tip: String::new(),
            primary: if online {
                history::Primary::Connect
            } else {
                history::Primary::ViewReason
            },
            side_enabled: online,
        };
        let mut acts = Vec::new();
        for events in std::iter::once(vec![]).chain(frames) {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(200., HEIGHT + 20.),
                )),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        ui.set_width(200.);
                        grid(
                            ui,
                            &Palette::LIGHT,
                            s,
                            std::slice::from_ref(&row),
                            HEIGHT,
                            |_| open,
                            &mut acts,
                        );
                    });
            });
        }
        acts
    }

    #[test]
    fn focused_cards_accept_keyboard_activation_but_a_single_pointer_click_is_safe() {
        let press = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let activate = |key, online, open| {
            interact(
                &ZH,
                online,
                open,
                vec![vec![press(egui::Key::Tab)], vec![], vec![press(key)]],
            )
        };
        for key in [egui::Key::Enter, egui::Key::Space] {
            let closed = OpenState::default();
            assert!(matches!(
                &activate(key, true, closed)[..],
                [Act::Connect(_)]
            ));
            assert!(matches!(
                &activate(key, false, closed)[..],
                [Act::Reason(_)]
            ));
            let running = OpenState {
                remote: true,
                ..closed
            };
            assert!(matches!(
                &activate(key, false, running)[..],
                [Act::Connect(_)]
            ));
        }
        assert!(click(3., &ZH, true, OpenState::default()).is_empty());
    }

    #[test]
    fn each_shortcut_issues_only_its_own_command() {
        for strings in [&ZH, &EN] {
            let none = OpenState::default();
            assert!(matches!(
                &click(35., strings, true, none)[..],
                [Act::Connect(_)]
            ));
            assert!(matches!(
                &click(136., strings, true, none)[..],
                [Act::Terminal(_)]
            ));
            assert!(matches!(
                &click(174., strings, true, none)[..],
                [Act::Files(_)]
            ));
            assert!(matches!(
                &click(35., strings, false, none)[..],
                [Act::Reason(_)]
            ));
            assert!(click(174., strings, false, none).is_empty());
            let active = OpenState {
                files: true,
                terminal: true,
                remote: true,
            };
            assert!(matches!(
                &click(174., strings, false, active)[..],
                [Act::Files(_)]
            ));
            assert!(matches!(
                &click(35., strings, false, active)[..],
                [Act::Connect(_)]
            ));
        }
    }
}
