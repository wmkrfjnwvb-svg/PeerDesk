//! Floating controls use logical viewport coordinates. Docking changes only
//! the handle, never the remote picture's transform or input coordinates.
use super::*;
use crate::gui::{i18n::Lang, theme};
use egui::{CursorIcon, Response, Sense, Stroke, StrokeKind, Ui, WidgetInfo, WidgetType};

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(super) enum Edge {
    #[default]
    Top,
    Right,
    Bottom,
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Dock {
    pub edge: Edge,
    along: f32,
}

impl Default for Dock {
    fn default() -> Self {
        Self {
            edge: Edge::Top,
            along: 0.5,
        }
    }
}

impl Dock {
    pub fn nearest(screen: Rect, point: Pos2) -> Self {
        let (x, y) = (
            (point.x - screen.left()).clamp(0., screen.width()),
            (point.y - screen.top()).clamp(0., screen.height()),
        );
        let across = x / screen.width().max(1.);
        let down = y / screen.height().max(1.);
        let (_, edge, along) = [
            (y, Edge::Top, across),
            (screen.width() - x, Edge::Right, down),
            (screen.height() - y, Edge::Bottom, across),
            (x, Edge::Left, down),
        ]
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap_or((0., Edge::Top, 0.5));
        Self { edge, along }
    }
    pub fn rect(self, screen: Rect) -> Rect {
        let horizontal = matches!(self.edge, Edge::Top | Edge::Bottom);
        let size = if horizontal {
            vec2(86., 17.)
        } else {
            vec2(17., 86.)
        }
        .min(screen.size());
        let x = screen.left() + self.along * screen.width();
        let y = screen.top() + self.along * screen.height();
        let origin = match self.edge {
            Edge::Top => pos2(x - size.x / 2., screen.top()),
            Edge::Right => pos2(screen.right() - size.x, y - size.y / 2.),
            Edge::Bottom => pos2(x - size.x / 2., screen.bottom() - size.y),
            Edge::Left => pos2(screen.left(), y - size.y / 2.),
        };
        Rect::from_min_size(origin.clamp(screen.min, screen.max - size), size)
    }
    fn unfold(self, screen: Rect) -> Pos2 {
        let r = self.rect(screen);
        match self.edge {
            Edge::Top => r.center_top() + vec2(0., 12.),
            Edge::Bottom => r.center_bottom() - vec2(0., 64.),
            Edge::Right | Edge::Left => r.center() - vec2(0., 25.),
        }
    }
    fn glyph(self) -> &'static str {
        match self.edge {
            Edge::Top => icon::CARET_DOWN,
            Edge::Bottom => icon::CARET_UP,
            Edge::Right => icon::CARET_LEFT,
            Edge::Left => icon::CARET_RIGHT,
        }
    }
}

#[derive(Clone, Copy)]
struct Strip {
    width: f32,
    named: bool,
    separated: bool,
    gap: f32,
}

impl Strip {
    fn new(w: f32, lang: Lang) -> Self {
        let named = w >= if lang == Lang::Zh { 640. } else { 764. };
        let separated = w >= 500.;
        let gap = if w < 440. { 1. } else { 3. };
        Self {
            width: ((w - 34. - 10. * gap) / 11.).clamp(23., 38.),
            named,
            separated,
            gap,
        }
    }
    fn rule(self, ui: &mut Ui, p: &Palette) {
        if self.separated {
            let (rect, _) = ui.allocate_exact_size(vec2(9., 19.), Sense::hover());
            ui.painter().vline(
                rect.center().x,
                rect.y_range(),
                Stroke::new(1.0_f32, p.line),
            );
        }
    }
    fn button(
        self,
        ui: &mut Ui,
        p: &Palette,
        glyph: &str,
        tip: &str,
        selected: bool,
        enabled: bool,
    ) -> Response {
        let label = self.named
            && matches!(
                glyph,
                icon::FOLDER_OPEN | icon::TERMINAL_WINDOW | icon::KEYBOARD | icon::PHONE_DISCONNECT
            );
        let title = label.then(|| {
            ui.painter().layout_no_wrap(
                tip.into(),
                theme::font_id(font::BODY, Weight::Medium),
                p.ink,
            )
        });
        let width = title.as_ref().map_or(
            if glyph == icon::CARET_UP {
                self.width.min(30.)
            } else {
                self.width
            },
            |g| 43. + g.size().x,
        );
        let (rect, response) = ui
            .add_enabled_ui(enabled, |ui| {
                let (_, rect) = ui.allocate_space(vec2(width, 38.));
                let id = ui.ctx().viewport_id().0.with(("remote-action", glyph));
                (rect, ui.interact(rect, id, Sense::click()))
            })
            .inner;
        let selected = selected
            || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
        let hot = enabled && (response.hovered() || response.has_focus());
        let anim = theme::transition(ui, response.id.with("tool"), selected || hot);
        let danger = glyph == icon::PHONE_DISCONNECT;
        let fill = if danger {
            p.problem.soft
        } else if selected {
            p.accent.soft
        } else {
            p.hover
        };
        let ink = if !enabled {
            p.disabled
        } else if danger {
            p.problem.solid
        } else if selected || hot {
            p.link()
        } else if glyph == icon::CARET_UP {
            p.muted
        } else {
            p.ink
        };
        ui.painter()
            .rect_filled(rect, 8., fill.gamma_multiply(anim));
        if response.has_focus() {
            ui.painter()
                .rect_stroke(rect, 8., Stroke::new(1.5_f32, p.ring), StrokeKind::Inside);
        }
        let center = if let Some(title) = title {
            ui.painter().galley_with_override_text_color(
                rect.left_center() + vec2(34., -title.size().y / 2.),
                title,
                ink,
            );
            rect.left_center() + vec2(17., 0.)
        } else {
            rect.center()
        };
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(if self.width >= 32. { 20. } else { 17. }),
            ink,
        );
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, tip));
        if enabled {
            response
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(tip)
        } else {
            response.on_disabled_hover_text(tip)
        }
    }
}

impl Viewer {
    /// 仅供当前会话使用，返回 None 表示等待用户选择。
    pub(super) fn disconnect_dialog(
        &self,
        ctx: &egui::Context,
        p: &Palette,
        s: &Strings,
    ) -> Option<bool> {
        let screen = ctx.screen_rect().size();
        let m = theme::DialogMetrics::for_size(screen);
        let modal = egui::Modal::new(egui::Id::new(("disconnect", self.id)))
            .frame(m.frame(ctx, p))
            .backdrop_color(Color32::from_black_alpha(115))
            .show(ctx, |ui| {
                let width = m.content_width(screen, 368.);
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = space::S8;
                ui.label(text(s.disconnect_prompt, m.title, Weight::Semibold).color(p.ink));
                let clean = self
                    .device_name()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                let device = if clean.is_empty() {
                    s.remote_device
                } else {
                    &clean
                };
                let name = theme::middle_ellipsis(
                    ui,
                    device,
                    (width - space::S24).max(space::S48),
                    theme::font_id(m.body, Weight::Regular),
                );
                ui.add(
                    egui::Label::new(
                        text(
                            s.disconnect_body.replace("{name}", &name),
                            m.body,
                            Weight::Regular,
                        )
                        .color(p.muted),
                    )
                    .wrap(),
                );
                ui.add_space(m.gap);
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), m.button_height),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = m.gap;
                        let size = m.control_size();
                        let go =
                            theme::danger_button_width(ui, p, s.disconnect, size, m.button_width);
                        let cancel = theme::secondary_button_width(
                            ui,
                            p,
                            s.cancel,
                            size,
                            true,
                            m.button_width,
                        );
                        if ui.memory(|m| m.focused().is_none()) {
                            cancel.request_focus();
                        }
                        if cancel.clicked() {
                            ui.close();
                        }
                        go.clicked()
                    },
                )
                .inner
            });
        if modal.should_close() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            Some(false)
        } else {
            modal.inner.then_some(true)
        }
    }

    /// 收成边上的把手。首次连接、重连和重试都从这里开始。
    pub(super) fn hide_tools(&mut self) {
        self.assistant = false;
        self.confirm_stop = false;
    }

    fn handle_ui(&mut self, ui: &mut Ui, p: &Palette, s: &Strings, screen: Rect) {
        let r = self.dock.rect(screen);
        let (rect, response) = ui.allocate_exact_size(r.size(), Sense::click_and_drag());
        // 收起后仍要看得出只能观看。点击只展开，不会意外恢复控制。
        let mode = if self.handle.host_view_only() {
            Some((icon::LOCK_SIMPLE, s.host_view_only_badge))
        } else if self.handle.view_only() {
            Some((icon::EYE, s.view_only))
        } else {
            None
        };
        let hint = mode.map_or_else(
            || s.expand.to_owned(),
            |(_, mode)| format!("{mode} · {}", s.expand),
        );
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &hint));
        let response = response
            .on_hover_cursor(CursorIcon::Grab)
            .on_hover_text(hint);
        let hot = response.hovered() || response.has_focus() || response.dragged();
        let rect = if r.width() > r.height() {
            rect.shrink2(vec2(6., 1.))
        } else {
            rect.shrink2(vec2(1., 6.))
        };
        let bg = if p.dark {
            p.surface
        } else {
            Color32::from_rgba_unmultiplied(246, 249, 255, 228)
        };
        let ink = if hot {
            p.link()
        } else if p.dark {
            p.ink
        } else {
            Color32::from_rgb(56, 77, 105)
        };
        ui.painter().rect(
            rect,
            7.,
            if hot { p.surface } else { bg },
            Stroke::new(1.0_f32, p.line),
            StrokeKind::Inside,
        );
        let axis = if r.width() > r.height() {
            vec2(1., 0.)
        } else {
            vec2(0., 1.)
        };
        for side in [-1., 1.] {
            if let Some((glyph, _)) = mode.filter(|_| side < 0.) {
                ui.painter().text(
                    rect.center() - axis * 20.,
                    Align2::CENTER_CENTER,
                    glyph,
                    FontId::proportional(13.),
                    ink,
                );
                continue;
            }
            ui.painter().line_segment(
                [
                    rect.center() + axis * (side * 5.),
                    rect.center() + axis * (side * 21.),
                ],
                Stroke::new(1.5_f32, ink),
            );
        }
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            self.dock.glyph(),
            FontId::proportional(13.),
            ink,
        );
        if response.dragged() || response.drag_stopped() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            if let Some(pos) = response.interact_pointer_pos() {
                self.dock = Dock::nearest(screen, pos);
                self.assistant_at = Some(self.dock.unfold(screen));
                ui.ctx().request_repaint();
            }
        } else if response.clicked() {
            self.assistant = true;
        }
    }

    fn signal(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        s: &Strings,
        strip: Strip,
        live: bool,
        counts: &Counts,
    ) {
        let (rect, button) = ui.allocate_exact_size(vec2(strip.width, 38.), Sense::click());
        let (level, cause) = self.net.shown();
        let strength = if !live || self.quality.is_none() && counts.rtt.is_none() {
            0
        } else {
            match level {
                NetLevel::Poor => 1,
                NetLevel::Fair => 2,
                NetLevel::Good => {
                    if counts.rtt.is_some_and(|t| t > Duration::from_millis(80)) {
                        3
                    } else {
                        4
                    }
                }
            }
        };
        let color = match strength {
            1 => p.problem.solid,
            2 => p.relay.solid,
            _ => p.direct.solid,
        };
        let hot = theme::transition(
            ui,
            button.id.with("meter"),
            button.hovered() || self.overlay,
        );
        ui.painter()
            .rect_filled(rect, 8., p.accent.soft.gamma_multiply(hot));
        let origin = rect.center() + vec2(-9., 8.);
        for (i, height) in [5., 9., 13., 17.].into_iter().enumerate() {
            let at = origin
                + vec2(
                    f32::from(u16::try_from(i).unwrap_or_default()) * 5.,
                    -height,
                );
            ui.painter().rect_filled(
                Rect::from_min_size(at, vec2(3.3, height)),
                1.3,
                if i < strength { color } else { p.line_strong },
            );
        }
        let mut tip = format!("{} · {}  F12", self.device_name(), s.d_title);
        if let Some(route) = counts.route.or(self.phase.route()) {
            tip.push_str(&format!(
                "\n{}",
                relay::badge(route, self.server_kind(), counts.rtt, s)
            ));
        }
        if let Some(cause) = cause {
            tip.push_str(&format!("\n{}", net_texts(cause, s).1));
        }
        button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &tip));
        if button
            .on_hover_text(tip)
            .on_hover_cursor(CursorIcon::PointingHand)
            .clicked()
        {
            self.overlay = !self.overlay;

            self.confirm_stop = false;
        }
    }

    fn grip(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        s: &Strings,
        at: Pos2,
        screen: Rect,
        strip: Strip,
    ) {
        let (rect, grip) =
            ui.allocate_exact_size(vec2(strip.width.min(26.), 38.), Sense::click_and_drag());
        let tip = if s.lang == Lang::Zh {
            "拖动工具栏，双击回到顶部"
        } else {
            "Drag to move, double-click to reset"
        };
        let grip = grip.on_hover_cursor(CursorIcon::Grab).on_hover_text(tip);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            icon::DOTS_SIX_VERTICAL,
            FontId::proportional(20.),
            if grip.hovered() { p.link() } else { p.muted },
        );
        if grip.double_clicked() {
            self.assistant_at = None;
            self.dock = Dock::default();
        } else if grip.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            let moved = at + grip.drag_delta();
            self.assistant_at = Some(pos2(
                moved.x.clamp(screen.left(), screen.right()),
                moved.y.clamp(screen.top(), screen.bottom() - 50.),
            ));
            self.overlay = false;
            ui.ctx().request_repaint();
        }
    }

    fn switch_input(&mut self, ctx: &egui::Context, outcome: &mut Outcome) {
        self.handle.toggle_view_only();
        self.power.cancel();
        self.clip_toast = None;
        if self.handle.view_only() {
            outcome.need_files = false;
            if let Some(request) = self.clipboard_channel.take() {
                request.cancel();
            }
            if let Some(window) = &self.paste_window {
                window.task.cancel();
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn toolbar(
        &mut self,
        ctx: &egui::Context,
        s: &Strings,
        counts: &Counts,
        caps: Option<Caps>,
        control: &mut bool,
        outcome: &mut Outcome,
    ) -> (Rect, bool) {
        let p = &Palette::of(ctx);
        let screen = ctx.screen_rect();
        let mut request_disconnect = false;
        let live = matches!(self.phase, ViewPhase::Connected { .. });
        let folded = !self.assistant;
        let strip = Strip::new(screen.width(), s.lang);
        let at = if folded {
            self.dock.rect(screen).min
        } else {
            self.assistant_at
                .unwrap_or_else(|| screen.center_top() + vec2(0., 12.))
        };
        let layer = egui::Area::new(egui::Id::new(("assistant", self.id, folded)))
            .movable(false)
            .pivot(if folded {
                Align2::LEFT_TOP
            } else {
                Align2::CENTER_TOP
            })
            .current_pos(at)
            .constrain(!folded)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.style_mut().interaction.selectable_labels = false;
                if folded {
                    self.handle_ui(ui, p, s, screen);
                    return;
                }
                ui.set_max_width((screen.width() - 12.).max(240.));
                Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0_f32, p.line))
                    .corner_radius(13.)
                    .inner_margin(5)
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 6],
                        blur: 20,
                        spread: 0,
                        color: p.shadow,
                    })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.set_height(38.);
                            ui.spacing_mut().item_spacing = vec2(strip.gap, 0.);
                            self.grip(ui, p, s, at, screen, strip);
                            self.signal(ui, p, s, strip, live, counts);
                            strip.rule(ui, p);
                            let watching = self.handle.view_only();
                            let restricted = self.handle.host_view_only();
                            let mode = if restricted {
                                s.host_view_only_remote
                            } else if watching {
                                s.view_only_resume
                            } else {
                                s.view_only_hint
                            };
                            if strip
                                .button(
                                    ui,
                                    p,
                                    if watching {
                                        icon::EYE
                                    } else {
                                        icon::CURSOR_CLICK
                                    },
                                    mode,
                                    !watching,
                                    !restricted,
                                )
                                .clicked()
                            {
                                self.switch_input(ctx, outcome);
                                *control = false;
                            }
                            let keys =
                                strip.button(ui, p, icon::KEYBOARD, s.shortcuts, false, *control);
                            if keys.clicked() {
                                self.overlay = false;
                            }
                            if let Some(sc) = menus::shortcuts(&keys, p, s, self.peer_os) {
                                for event in sc.events(self.peer_os) {
                                    let _ = self.handle.send(event);
                                }
                            }
                            let files_ok = *control && caps.is_some();
                            if strip
                                .button(ui, p, icon::FOLDER_OPEN, s.row_files, false, files_ok)
                                .clicked()
                            {
                                self.keep_files = true;
                                outcome.open_files = true;
                            }
                            if strip
                                .button(
                                    ui,
                                    p,
                                    icon::TERMINAL_WINDOW,
                                    s.row_terminal,
                                    false,
                                    files_ok,
                                )
                                .clicked()
                            {
                                outcome.open_terminal = true;
                            }
                            strip.rule(ui, p);
                            let sound = self.handle.sound() && !restricted;
                            let (glyph, tip) = if sound {
                                (icon::SPEAKER_HIGH, s.mute_sound)
                            } else {
                                (icon::SPEAKER_SLASH, s.sound)
                            };
                            if strip
                                .button(ui, p, glyph, tip, false, live && !restricted)
                                .clicked()
                            {
                                self.handle.set_sound(!sound);
                            }
                            let name = if s.lang == Lang::Zh {
                                "会话控制"
                            } else {
                                "Session controls"
                            };
                            let options =
                                strip.button(ui, p, icon::SLIDERS_HORIZONTAL, name, false, true);
                            if options.clicked() {
                                self.overlay = false;
                            }
                            let power_ok = *control
                                && caps.is_some_and(|c| c.has(Caps::POWER))
                                && self.power.can_ask();
                            let session = menus::controls(
                                &options,
                                p,
                                s,
                                &mut self.original,
                                *control,
                                power_ok,
                            );
                            if let Some(action) = session.power {
                                self.power.ask(action);
                            }
                            if session.paste {
                                for event in Shortcut::Paste.events(self.peer_os) {
                                    let _ = self.handle.send(event);
                                }
                            }
                            let (glyph, tip) = if self.fullscreen {
                                (icon::CORNERS_IN, s.exit_fullscreen)
                            } else {
                                (icon::CORNERS_OUT, s.fullscreen)
                            };
                            if strip
                                .button(ui, p, glyph, tip, self.fullscreen, true)
                                .clicked()
                            {
                                self.fullscreen = !self.fullscreen;
                                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(
                                    self.fullscreen,
                                ));
                            }
                            strip.rule(ui, p);
                            let ended = self.phase.is_ended();
                            if strip
                                .button(
                                    ui,
                                    p,
                                    icon::PHONE_DISCONNECT,
                                    if ended { s.close } else { s.disconnect },
                                    false,
                                    true,
                                )
                                .clicked()
                            {
                                self.overlay = false;
                                if ended {
                                    request_disconnect = true;
                                } else {
                                    self.confirm_stop = true;
                                }
                            }
                            if strip
                                .button(ui, p, icon::CARET_UP, s.collapse, false, true)
                                .clicked()
                            {
                                egui::Popup::close_all(ctx);
                                self.hide_tools();
                                self.overlay = false;
                                self.dock = Dock::nearest(screen, at + vec2(0., 25.));
                            }
                        });
                    });
            });
        let rect = layer.response.rect;
        if !folded
            && self.assistant_at.is_some()
            && self.assistant
            && !ctx.input(|i| i.pointer.any_down())
        {
            self.assistant_at = Some(rect.center_top());
        }
        if self.clip_toast.is_some() || self.mover.failure(Instant::now(), s).is_some() {
            egui::Area::new(egui::Id::new(("session-notice", self.id)))
                .anchor(Align2::CENTER_BOTTOM, vec2(0., -36.))
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    ui.set_max_width((screen.width() - 48.).min(440.));
                    if let Some((msg, since)) = &self.clip_toast {
                        if since.elapsed() < Duration::from_secs(6) {
                            menus::frame(ctx, p)
                                .show(ui, |ui| ui.label(RichText::new(msg).color(p.relay.text)));
                            ctx.request_repaint_after(Duration::from_millis(500));
                        } else {
                            self.clip_toast = None;
                        }
                    }
                    if let Some((line, why)) = self.mover.failure(Instant::now(), s) {
                        menus::frame(ctx, p).show(ui, |ui| {
                            ui.label(RichText::new(line).color(p.problem.text))
                                .on_hover_text(why)
                        });
                        ctx.request_repaint_after(Duration::from_secs(1));
                    }
                });
        }
        (rect, request_disconnect)
    }
}
