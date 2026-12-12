//! 首页以快速重连为主。设备管理页保留完整表格与分组操作。
use super::{
    egui, history, icon, os_icon, radius, size, space, status_dot, text, theme, Act, Align, Layout,
    OpenState, Palette, PeerOs, Strings, Weight,
};
use egui::{pos2, vec2, Rect, Stroke, StrokeKind, Ui};
use theme::{font, ControlSize};

const HEIGHT: f32 = 154.;
const GAP: f32 = space::S12;
const MIN_WIDTH: f32 = 200.;

fn columns(width: f32) -> u16 {
    (2_u16..=4)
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
                for r in range {
                    ui.horizontal(|ui| {
                        for row in rows.iter().skip(r * cols).take(cols) {
                            ui.push_id(row.id, |ui| {
                                let (rect, hit) = ui
                                    .allocate_exact_size(vec2(width, HEIGHT), egui::Sense::click());
                                let hot = ui.rect_contains_pointer(rect) || hit.has_focus();
                                card_background(ui, p, rect, row.os, hot);
                                header(ui, p, s, rect, row, acts);
                                let state = open(row.id);
                                actions(ui, p, s, rect, row, state, acts);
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

fn card_background(ui: &Ui, p: &Palette, rect: Rect, os: PeerOs, hot: bool) {
    let painter = ui.painter();
    let border = if hot { p.ring } else { p.line };
    let fill = if hot {
        theme::lerp(p.surface, p.accent.soft, 0.26)
    } else {
        p.surface
    };
    painter.rect_filled(rect, radius::PANEL, fill);
    painter.rect_stroke(
        rect,
        radius::PANEL,
        Stroke::new(size::LINE, border),
        StrokeKind::Inside,
    );
    painter.hline(
        rect.shrink(space::S14).x_range(),
        rect.bottom() - space::S48,
        Stroke::new(size::LINE, p.line_soft),
    );
    device_icon(ui, p, rect.min + vec2(space::S14, space::S12), os);
}

/// 不采集桌面缩略图。用系统图标和不同的底色区分常用电脑。
fn device_icon(ui: &Ui, p: &Palette, origin: egui::Pos2, os: PeerOs) {
    let painter = ui.painter();
    let (base, ink) = match os {
        PeerOs::Windows => (p.accent.soft, p.accent.text),
        PeerOs::Mac => (p.hover, p.ink),
        PeerOs::Linux => (p.relay.soft, p.relay.text),
        PeerOs::Unknown => (p.track, p.muted),
    };
    let tile = Rect::from_min_size(origin, egui::Vec2::splat(size::CONTROL_SMALL));
    painter.rect_filled(tile, space::S8, base);
    painter.text(
        tile.center(),
        egui::Align2::CENTER_CENTER,
        os_icon(os),
        theme::font_id(font::ICON_LARGE, Weight::Regular),
        ink,
    );
}

fn header(
    ui: &mut Ui,
    p: &Palette,
    s: &Strings,
    rect: Rect,
    row: &history::Row,
    acts: &mut Vec<Act>,
) {
    let at = |x, y| rect.min + vec2(x, y);
    let right = rect.right() - space::S14;
    let top = Rect::from_min_max(
        at(56., 12.),
        pos2(rect.right() - space::S6, rect.top() + 44.),
    );
    let mut head = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(top)
            .layout(Layout::right_to_left(Align::Center)),
    );
    let more = theme::quiet_icon(
        &mut head,
        p,
        icon::DOTS_THREE,
        &s.more_actions.replace("{name}", &row.title),
    );
    let _ = egui::Popup::menu(&more).show(|ui| {
        theme::menu_spacing(ui);
        ui.set_min_width(150.);
        if ui
            .button(format!("{}  {}", icon::COPY, s.copy_address))
            .clicked()
        {
            acts.push(Act::Copy(row.id));
        }
        ui.separator();
        if ui
            .button(format!("{}  {}", icon::X, s.recent_remove_tip))
            .clicked()
        {
            acts.push(Act::RemoveHistory(row.id));
        }
    });
    let mut info = head.new_child(
        egui::UiBuilder::new()
            .max_rect(head.available_rect_before_wrap())
            .layout(Layout::left_to_right(Align::Center)),
    );
    info.spacing_mut().item_spacing.x = space::S6;
    let (dot, _) = info.allocate_exact_size(egui::Vec2::splat(size::DOT), egui::Sense::hover());
    status_dot(ui.painter(), dot.center(), p, row.dot);
    let color = if row.dot == history::Dot::Online {
        p.direct.text
    } else {
        p.muted
    };
    info.add(
        egui::Label::new(text(row.status, font::SMALL, Weight::Medium).color(color)).truncate(),
    )
    .on_hover_text(&row.status_detail);
    let names = Rect::from_min_max(at(space::S14, 52.), pos2(right, rect.top() + 102.));
    let mut details = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(names)
            .layout(Layout::top_down(Align::LEFT)),
    );
    details.spacing_mut().item_spacing.y = space::S4;
    details
        .add(egui::Label::new(text(&row.title, font::SUBTITLE, Weight::Semibold)).truncate())
        .on_hover_text(&row.title);
    let line = if row.address.is_empty() {
        row.last.clone()
    } else {
        format!("{}  ·  {}", row.address, row.last)
    };
    details
        .add(egui::Label::new(text(line, font::SMALL, Weight::Regular).color(p.muted)).truncate())
        .on_hover_text(format!("{}\n{}", row.second, row.last_tip));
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
    fn responsive_grid_keeps_at_least_two_hundred_points_per_card() {
        for (width, expected) in [
            (320., 1),
            (412., 2),
            (623., 2),
            (624., 3),
            (835., 3),
            (836., 4),
            (1200., 4),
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
                    vec2(MIN_WIDTH, HEIGHT + 20.),
                )),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        ui.set_width(MIN_WIDTH);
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

    fn label_position(frame: &egui::FullOutput, label: &str) -> egui::Pos2 {
        frame
            .shapes
            .iter()
            .find_map(|entry| {
                let egui::Shape::Text(t) = &entry.shape else {
                    return None;
                };
                (t.galley.text() == label).then(|| t.visual_bounding_rect().center())
            })
            .unwrap_or_else(|| panic!("未画出 {label}"))
    }

    #[test]
    fn unnamed_device_menu_acts_on_the_card_without_connecting_or_copying_twice() {
        use super::super::device_tests::click as pointer_click;
        use crate::gui::{book::Device, presence::Presence};
        let p = Palette::LIGHT;
        for (s, os, glyph, tile, copy) in [
            (&ZH, PeerOs::Mac, icon::APPLE_LOGO, p.hover, true),
            (&EN, PeerOs::Linux, icon::LINUX_LOGO, p.relay.soft, false),
            (&ZH, PeerOs::Unknown, icon::DESKTOP_TOWER, p.track, false),
            (
                &EN,
                PeerOs::Windows,
                icon::WINDOWS_LOGO,
                p.accent.soft,
                true,
            ),
        ] {
            let device = Device {
                id: Id::parse("c").unwrap(),
                addr: "123456789".into(),
                os,
                name: String::new(),
                alias: String::new(),
                pin: String::new(),
                favorite: false,
                group: None,
                last_used: 100,
                modified: 100,
                fingerprint: String::new(),
                last_seen: 0,
            };
            let row = history::row(&device, &Presence::Online, 700, s);
            assert!(row.address.is_empty());
            let ctx = egui::Context::default();
            let _ = theme::install(&ctx);
            let mut acts = Vec::new();
            let mut draw = |events| {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(360., 360.))),
                    events,
                    ..Default::default()
                };
                ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        grid(
                            ui,
                            &p,
                            s,
                            std::slice::from_ref(&row),
                            HEIGHT,
                            |_| OpenState::default(),
                            &mut acts,
                        );
                    });
                })
            };
            let card = draw(vec![]);
            // 标题已是设备码，次行应只有上次连接时间，不应留下分隔符。
            let title = label_position(&card, &row.title);
            assert!(label_position(&card, &row.last).y > title.y);
            let logo = label_position(&card, glyph);
            assert!(card.shapes.iter().any(|item| matches!(&item.shape,
                egui::Shape::Rect(r) if r.fill == tile && r.rect.contains(logo)
                    && r.rect.size() == egui::Vec2::splat(size::CONTROL_SMALL)
            )));
            let click_label = |out, text: &str| {
                pointer_click(label_position(out, text), egui::PointerButton::Primary)
            };
            draw(click_label(&card, icon::DOTS_THREE));
            // 弹出层先测量，在定位后的帧点击实际菜单文字。
            draw(vec![]);
            let menu = draw(vec![]);
            assert!(egui::Popup::is_any_open(&ctx));
            let action = if copy {
                format!("{}  {}", icon::COPY, s.copy_address)
            } else {
                format!("{}  {}", icon::X, s.recent_remove_tip)
            };
            draw(click_label(&menu, &action));
            draw(vec![]);
            assert!(!egui::Popup::is_any_open(&ctx));
            if copy {
                assert!(matches!(acts.as_slice(), [Act::Copy(id)] if *id == row.id));
            } else {
                assert!(matches!(acts.as_slice(), [Act::RemoveHistory(id)] if *id == row.id));
            }
        }
    }
}
