//! Cloud White file workspace. Navigation is committed only when the directory
//! really changes, so a denied or disconnected request leaves history intact.
use super::super::theme::{self, quiet_icon, text, Weight};
use super::*;

#[derive(Debug, Default)]
pub(super) struct Location {
    pub(super) path: String,
    pub(super) filter: Option<String>,
    pub(super) offset: f32,
}

impl PaneUi {
    pub(super) fn visited(&mut self, path: &str) {
        if self.location.path == path {
            return;
        }
        let intent = self.traversing.take().filter(|(_, dest)| dest == path);
        let back = matches!(intent, Some((true, _)));
        let forward = matches!(intent, Some((false, _)));
        let location = if back {
            self.previous.pop()
        } else if forward {
            self.next.pop()
        } else {
            None
        }
        .filter(|loc| loc.path == path)
        .unwrap_or_else(|| Location {
            path: path.into(),
            ..Default::default()
        });
        let mut old = std::mem::replace(&mut self.location, location);
        old.offset = self.scroll_y;
        if !old.path.is_empty() {
            if back {
                self.next.push(old);
            } else {
                if !forward {
                    self.next.clear();
                }
                if self.previous.len() >= 100 {
                    self.previous.remove(0);
                }
                self.previous.push(old);
            }
        }
        self.restore_offset = Some(self.location.offset);
        self.scroll_y = self.location.offset;
        self.focus_filter = false;
    }
}

impl FilesWindow {
    fn peer_label(&self) -> &str {
        let Some(title) = self.session.as_deref() else {
            return self.s.fm_remote;
        };
        self.roster
            .iter()
            .find(|item| item.title == title && !item.name.is_empty())
            .map_or_else(|| device_code(title), |item| item.name.as_str())
    }

    pub(super) fn visible_rows(&self, side: Side) -> Vec<Row> {
        let mut rows = self.pane_ref(side).rows();
        let state = if side == Side::Local {
            &self.local_ui
        } else {
            &self.remote_ui
        };
        if let Some(q) = state
            .location
            .filter
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
        {
            let token = q.to_lowercase();
            rows.retain(|row| {
                row.item()
                    .is_some_and(|file| file.entry.name.to_lowercase().contains(&token))
            });
        }
        rows
    }

    pub(super) fn tools(&mut self, ui: &mut egui::Ui, p: &Palette, link: Option<&Arc<Link>>) {
        let s = self.s;
        let connected = self.session.is_some() && link.is_some();
        let wide = session_nav::has_rail(ui.ctx());
        let count = self.pane_ref(self.focus).selection.len();
        let selected = count > 0;
        let (arrow, caption, tip) = match self.focus {
            Side::Local => (icon::UPLOAD_SIMPLE, s.fm_send_file, s.fm_upload_tip),
            Side::Remote => (icon::DOWNLOAD_SIMPLE, s.fm_receive_file, s.fm_download_tip),
        };
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            if !wide {
                if let Some(target) = session_nav::shortcuts(ui, p, s, Tool::Files, connected) {
                    self.switch = self.session.clone().map(|device| (device, target));
                }
            }
            ui.label(
                text(
                    s.fm_title_peer,
                    if wide { font::TITLE } else { font::BODY },
                    Weight::Semibold,
                )
                .color(p.ink),
            );
            let room = ui.available_width() - if selected { 368. } else { 182. };
            if self.session.is_some() && room > 105. {
                let (line, _) = ui.allocate_exact_size(egui::vec2(12., 19.), egui::Sense::hover());
                ui.painter().vline(
                    line.center().x,
                    line.y_range(),
                    egui::Stroke::new(1.0_f32, p.line_strong),
                );
                let (dot, _) = ui.allocate_exact_size(egui::vec2(8., 8.), egui::Sense::hover());
                ui.painter().circle_filled(
                    dot.center(),
                    3.5,
                    if connected {
                        p.direct.solid
                    } else {
                        p.idle.solid
                    },
                );
                let peer = self.peer_label();
                let label = theme::middle_ellipsis(
                    ui,
                    peer,
                    (room - 36.).min(330.),
                    theme::font_id(font::BODY, Weight::Regular),
                );
                ui.label(text(label, font::BODY, Weight::Regular).color(p.ink))
                    .on_hover_text(self.session.as_deref().unwrap_or(peer));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if selected {
                    let online = connected && !self.remote.path.is_empty();
                    if theme::primary_button(
                        ui,
                        p,
                        &format!("{arrow}  {caption}"),
                        ControlSize::Medium,
                        online,
                    )
                    .on_disabled_hover_text(s.fm_offline)
                    .on_hover_text(tip)
                    .clicked()
                    {
                        self.send_selection(self.focus);
                    }
                }
                let active = self.queue.active_count();
                let history = if wide {
                    s.transfer_history
                } else {
                    s.nav_transfers
                };
                if active > 0 {
                    let (rect, r) =
                        ui.allocate_exact_size(egui::Vec2::splat(20.), egui::Sense::click());
                    ui.painter()
                        .circle_filled(rect.center(), 10., p.accent.solid);
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        active.min(99).to_string(),
                        egui::FontId::proportional(font::CAPTION),
                        p.on_accent,
                    );
                    if r.on_hover_text(s.transfer_history).clicked() {
                        self.history_open = true;
                    }
                }
                if ui
                    .add(
                        egui::Button::new(
                            text(
                                format!("{}  {history}", icon::CLOCK_COUNTER_CLOCKWISE),
                                font::BODY,
                                Weight::Regular,
                            )
                            .color(p.ink),
                        )
                        .frame_when_inactive(false),
                    )
                    .clicked()
                {
                    self.history_open = true;
                }
                if selected {
                    let summary = format!("{} {count}  {}", s.fm_p_selected, icon::X);
                    if ui
                        .add(egui::Button::new(summary).frame_when_inactive(false))
                        .clicked()
                    {
                        self.pane(self.focus).selection.clear();
                    }
                }
            });
        });
    }

    pub(super) fn show_transfer_bar(&mut self, ctx: &egui::Context, p: &Palette) {
        let s = self.s;
        let tasks = self.queue.tasks();
        let active = tasks
            .iter()
            .find(|t| t.state == State::Running)
            .or_else(|| tasks.iter().find(|t| t.state == State::Queued))
            .or_else(|| tasks.last().filter(|t| matches!(t.state, State::Failed(_))));
        let mut cancel = None;
        if let Some(task) = active {
            let id = task.id;
            let (done, total) = task.bytes();
            let progress = if total > 0 {
                (done as f32 / total as f32).clamp(0., 1.)
            } else {
                0.
            };
            let (glyph, caption, path) = match task.direction {
                Direction::Upload => (icon::UPLOAD_SIMPLE, s.fm_send_file, task.remote_dir.clone()),
                Direction::Download => (
                    icon::DOWNLOAD_SIMPLE,
                    s.fm_receive_file,
                    task.local_dir.display().to_string(),
                ),
            };
            let destination = path
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(&path);
            let failed = matches!(task.state, State::Failed(_));
            let status = match task.state {
                State::Running if total > 0 => format!(
                    "{} / {}     {:.0}%",
                    size_text(done),
                    size_text(total),
                    progress * 100.
                ),
                State::Running => s.xfer_state_running.into(),
                State::Queued => s.xfer_queued.into(),
                State::Failed(_) => s.xfer_state_failed.into(),
                State::Done(_) => s.xfer_done.into(),
                State::Cancelled => s.xfer_cancelled.into(),
            };
            egui::TopBottomPanel::bottom("files-active")
                .exact_height(58.)
                .show_separator_line(true)
                .frame(
                    egui::Frame::new()
                        .fill(p.surface)
                        .inner_margin(egui::Margin::symmetric(20, 8)),
                )
                .show(ctx, |ui| {
                    ui.horizontal_centered(|ui| {
                        let accent = if failed {
                            p.problem.text
                        } else {
                            p.accent.solid
                        };
                        ui.label(RichText::new(glyph).size(font::ICON).color(accent));
                        let (bounds, r) = ui.allocate_exact_size(
                            egui::vec2((ui.available_width() - 48.).max(80.), 40.),
                            egui::Sense::click(),
                        );
                        let name = task.label();
                        let line_y = bounds.top() + 13.;
                        let stamp = ui.painter().text(
                            egui::pos2(bounds.right(), line_y),
                            Align2::RIGHT_CENTER,
                            status,
                            egui::FontId::proportional(font::SMALL),
                            if failed { p.problem.text } else { p.muted },
                        );
                        let room = (stamp.left() - bounds.left() - 12.).max(20.);
                        let font = theme::font_id(font::BODY, Weight::Medium);
                        let shown = theme::middle_ellipsis(ui, &name, room * 0.6, font.clone());
                        let title = ui.painter().text(
                            egui::pos2(bounds.left(), line_y),
                            Align2::LEFT_CENTER,
                            shown,
                            font,
                            p.ink,
                        );
                        let desc = format!("{caption}  {destination}");
                        let font = egui::FontId::proportional(font::SMALL);
                        let shown = theme::middle_ellipsis(
                            ui,
                            &desc,
                            (room - title.width() - 16.).max(0.),
                            font.clone(),
                        );
                        ui.painter().text(
                            title.right_center() + egui::vec2(12., 0.),
                            Align2::LEFT_CENTER,
                            shown,
                            font,
                            p.muted,
                        );
                        let line = egui::Rect::from_min_size(
                            bounds.left_bottom() - egui::vec2(0., 8.),
                            egui::vec2(bounds.width(), 4.),
                        );
                        ui.painter().rect_filled(line, 2., p.line);
                        if progress > 0. {
                            ui.painter().rect_filled(
                                line.with_max_x(line.left() + line.width() * progress),
                                2.,
                                accent,
                            );
                        }
                        if r.on_hover_text(format!("{name}\n{path}\n{}", s.transfer_history))
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked()
                        {
                            self.history_open = true;
                        }
                        if failed {
                            if quiet_icon(ui, p, icon::CARET_UP, s.transfer_history).clicked() {
                                self.history_open = true;
                            }
                        } else if quiet_icon(ui, p, icon::X, s.xfer_cancel).clicked() {
                            cancel = Some(id);
                        }
                    });
                });
        }
        if let Some(id) = cancel {
            self.apply(vec![paste_window::Action::Cancel(id)]);
        }
    }

    pub(super) fn show_history(&mut self, ctx: &egui::Context, p: &Palette) {
        if !self.history_open || self.closing {
            return;
        }
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("files-history"))
            .backdrop_color(egui::Color32::from_rgba_unmultiplied(22, 31, 50, 69))
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(p.surface)
                    .inner_margin(pad(22., 18.))
                    .corner_radius(16.),
            )
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 90.).clamp(300., 496.));
                let rows = self.queue.tasks().len().min(5).to_f32().unwrap_or(5.);
                let expansion = self.expanded.len().min(2).to_f32().unwrap_or(2.);
                let desired_height = 124. + rows.max(1.) * 73. + expansion * 88.;
                ui.set_height(
                    (ctx.screen_rect().height() - 100.).clamp(160., desired_height.min(488.)),
                );
                ui.horizontal(|ui| {
                    ui.label(
                        text(self.s.transfer_history, font::HEADING, Weight::Semibold).color(p.ink),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close = quiet_icon(ui, p, icon::X, self.s.close).clicked();
                    });
                });
                self.transfers_ui(ui, p);
            });
        if close || modal.should_close() {
            self.history_open = false;
        }
    }

    pub(super) fn show_totals(&self, ctx: &egui::Context, p: &Palette) {
        if ctx.available_rect().height() < 300. {
            return;
        }
        egui::TopBottomPanel::bottom("files-totals")
            .exact_height(42.)
            .show_separator_line(true)
            .frame(egui::Frame::new().fill(p.surface))
            .show(ctx, |ui| {
                let bounds = ui.available_rect_before_wrap();
                ui.painter().vline(
                    bounds.center().x,
                    bounds.y_range(),
                    egui::Stroke::new(1.0_f32, p.line),
                );
                ui.columns(2, |cols| {
                    for (col, side) in cols.iter_mut().zip([Side::Local, Side::Remote]) {
                        let pane = self.pane_ref(side);
                        if !pane.tree.has_root() {
                            continue;
                        }
                        let st = if side == Side::Local {
                            &self.local_ui
                        } else {
                            &self.remote_ui
                        };
                        let n = if st.location.filter.is_some() {
                            st.visible_count
                        } else {
                            pane.tree.root_entries().len()
                        };
                        let label = if self.s.lang == super::super::i18n::Lang::Zh {
                            format!("{n} 项")
                        } else if n == 1 {
                            "1 item".to_owned()
                        } else {
                            format!("{n} items")
                        };
                        col.horizontal_centered(|ui| {
                            ui.add_space(24.);
                            ui.label(text(label, font::SMALL, Weight::Regular).color(p.muted));
                            if !pane.selection.is_empty() {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.add_space(24.);
                                        ui.label(
                                            text(
                                                format!(
                                                    "{} {}",
                                                    self.s.fm_p_selected,
                                                    pane.selection.len()
                                                ),
                                                font::SMALL,
                                                Weight::Regular,
                                            )
                                            .color(p.muted),
                                        );
                                    },
                                );
                            }
                        });
                    }
                });
            });
    }
}

impl FilesWindow {
    pub(super) fn jump(&mut self, side: Side, back: bool, link: Option<&Arc<Link>>) {
        if self.pane_ref(side).loading {
            return;
        }
        let state = self.pane_ui_state(side);
        let target = if back {
            state.previous.last()
        } else {
            state.next.last()
        }
        .map(|l| l.path.clone());
        if let Some(path) = target {
            state.traversing = Some((back, path.clone()));
            self.list_dir(side, path, true, link);
        }
    }

    pub(super) fn search_files(&mut self, side: Side) {
        let state = self.pane_ui_state(side);
        state.location.filter.get_or_insert_with(String::new);
        state.focus_filter = true;
        self.focus = side;
    }

    pub(super) fn pane_title(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        side: Side,
        link: Option<&Arc<Link>>,
    ) {
        let s = self.s;
        let connected = side == Side::Local || link.is_some();
        let name = match side {
            Side::Local => s.fm_local,
            Side::Remote => self.peer_label(),
        };
        let width = ui.available_width();
        let compact = width < 390.;
        let folder = self
            .pane_ref(side)
            .path
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default();
        let extra = if compact && connected && !folder.is_empty() {
            (width * 0.29).min(128.)
        } else {
            0.
        };
        let caption = theme::middle_ellipsis(
            ui,
            name,
            (width - extra - 128.).max(60.),
            theme::font_id(15., Weight::Semibold),
        );
        let heading = text(caption, 15., Weight::Semibold).color(p.ink);
        let name = name.to_owned();
        let folder = folder.to_owned();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.;
            ui.label(
                RichText::new(if side == Side::Local {
                    icon::DESKTOP
                } else {
                    icon::MONITOR
                })
                .size(font::ICON)
                .color(p.ink),
            );
            if side == Side::Remote && self.roster.len() > 1 {
                self.peer_picker(ui, text(s.fm_remote, font::BODY, Weight::Semibold));
            } else {
                ui.add(egui::Label::new(heading).truncate())
                    .on_hover_text(name);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let more = quiet_icon(ui, p, icon::DOTS_THREE, s.more_menu);
                egui::Popup::menu(&more).show(|ui| {
                    ui.set_min_width(188.);
                    let enabled = connected && !self.pane_ref(side).path.is_empty();
                    let selected = self.pane_ref(side).picked();
                    let ctx = MenuCtx {
                        side,
                        on_item: !selected.is_empty(),
                        count: selected.len(),
                        single_dir: matches!(selected.as_slice(),[one] if one.is_dir),
                        single_file: matches!(selected.as_slice(),[one] if !one.is_dir),
                        connected: link.is_some() && !self.remote.path.is_empty(),
                        ops: Self::ops(side, link),
                        clip: self.clip_state(side),
                    };
                    for action in [
                        Act::NewFile,
                        Act::Paste,
                        Act::CopyPath,
                        Act::Rename,
                        Act::Properties,
                        Act::Delete,
                    ] {
                        let (ok, why) = ctx.check(action, s);
                        let label = label(action, side, Self::os(side, link), s);
                        if ui
                            .add_enabled(enabled && ok, egui::Button::new(label))
                            .on_disabled_hover_text(why.unwrap_or(s.fm_offline))
                            .clicked()
                        {
                            ui.close();
                            self.act(ui.ctx(), side, action, None, link);
                        }
                    }
                    ui.separator();
                    if ui.button(s.close).clicked() {
                        ui.close();
                        if paste::ask_on_close(self.queue.active_count()) {
                            self.closing = true;
                        } else {
                            self.open = false;
                        }
                    }
                });
                if ui
                    .add_enabled_ui(connected && !self.pane_ref(side).path.is_empty(), |ui| {
                        quiet_icon(ui, p, icon::FOLDER_PLUS, s.fm_new_folder)
                    })
                    .inner
                    .clicked()
                {
                    self.new_item(side, true, None, link);
                }
                if self.pane_ref(side).loading {
                    ui.add(egui::Spinner::new().size(16.));
                } else if extra > 0. {
                    let short = theme::middle_ellipsis(
                        ui,
                        &folder,
                        ui.available_width().min(extra),
                        egui::FontId::proportional(font::SMALL),
                    );
                    ui.add(
                        egui::Label::new(text(short, font::SMALL, Weight::Regular).color(p.muted))
                            .truncate(),
                    )
                    .on_hover_text(&self.pane_ref(side).path);
                }
            });
        });
        if side == Side::Remote
            && link.is_none()
            && (self.remote.tree.has_root() || self.remote.error.is_some())
        {
            self.remote_notice(ui, p, link);
        }
    }

    pub(super) fn folder_bar(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        side: Side,
        link: Option<&Arc<Link>>,
    ) {
        let s = self.s;
        let zh = s.lang == super::super::i18n::Lang::Zh;
        let enabled = side == Side::Local || link.is_some();
        let find = if zh {
            "搜索当前目录"
        } else {
            "Search this folder"
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 1.;
            let state = self.pane_ui_state(side);
            if let Some(query) = state.location.filter.as_mut() {
                let focus = std::mem::take(&mut state.focus_filter);
                let response = ui.add(
                    egui::TextEdit::singleline(query)
                        .hint_text(find)
                        .margin(pad(10., 9.))
                        .desired_width((ui.available_width() - 58.).max(60.)),
                );
                if focus {
                    response.request_focus();
                }
                let close = quiet_icon(ui, p, icon::X, s.clear_search).clicked()
                    || ((response.lost_focus() || response.has_focus())
                        && ui.input(|i| i.key_pressed(Key::Escape)));
                let changed = response.changed() || close;
                if close {
                    if query.is_empty() {
                        state.location.filter = None;
                        response.surrender_focus();
                    } else {
                        query.clear();
                        response.request_focus();
                    }
                }
                if changed {
                    state.restore_offset = Some(0.);
                    let rows = self.visible_rows(side);
                    self.pane(side).selection.prune(&rows);
                }
                return;
            }
            let compact = ui.available_width() < 390.;
            if !compact {
                for (back, glyph, hint) in [
                    (true, icon::CARET_LEFT, if zh { "后退" } else { "Back" }),
                    (
                        false,
                        icon::CARET_RIGHT,
                        if zh { "前进" } else { "Forward" },
                    ),
                ] {
                    let st = self.pane_ui_state(side);
                    let available = if back {
                        !st.previous.is_empty()
                    } else {
                        !st.next.is_empty()
                    };
                    if ui
                        .add_enabled_ui(
                            enabled && available && !self.pane_ref(side).loading,
                            |ui| quiet_icon(ui, p, glyph, hint),
                        )
                        .inner
                        .clicked()
                    {
                        self.jump(side, back, link);
                    }
                }
            }
            if ui
                .add_enabled_ui(
                    enabled && parent(&self.pane_ref(side).path).is_some(),
                    |ui| quiet_icon(ui, p, icon::ARROW_UP, s.fm_up_tip),
                )
                .inner
                .clicked()
            {
                self.go_parent(side, link);
            }
            let width = ui.available_width() - 42.;
            let frame = egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(4, 3))
                .corner_radius(9.)
                .fill(p.nav)
                .show(ui, |ui| {
                    ui.set_width((width - 8.).max(100.));
                    ui.horizontal(|ui| {
                        let places = ui
                            .add_enabled_ui(enabled, |ui| {
                                quiet_icon(ui, p, icon::FOLDER_OPEN, s.fm_places)
                            })
                            .inner;
                        egui::Popup::menu(&places).show(|ui| {
                            if compact {
                                for (back, hint) in [
                                    (true, if zh { "后退" } else { "Back" }),
                                    (false, if zh { "前进" } else { "Forward" }),
                                ] {
                                    let st = self.pane_ui_state(side);
                                    let available = if back {
                                        !st.previous.is_empty()
                                    } else {
                                        !st.next.is_empty()
                                    };
                                    if ui.add_enabled(available, egui::Button::new(hint)).clicked()
                                    {
                                        self.jump(side, back, link);
                                        ui.close();
                                    }
                                }
                                ui.separator();
                            }
                            for place in self.pane_ref(side).places.clone() {
                                if ui
                                    .selectable_label(
                                        false,
                                        format!("{}  {}", place.label, place.path),
                                    )
                                    .clicked()
                                {
                                    self.go(side, place.path, link);
                                    ui.close();
                                }
                            }
                            if ui.button(s.fm_p_where).clicked() {
                                self.pane_ui_state(side).focus_address = true;
                                ui.close();
                            }
                        });
                        self.address(ui, p, side, link, compact);
                        if ui
                            .add_enabled_ui(enabled, |ui| {
                                quiet_icon(ui, p, icon::MAGNIFYING_GLASS, find)
                            })
                            .inner
                            .clicked()
                        {
                            self.search_files(side);
                        }
                    });
                });
            if frame.response.contains_pointer() {
                ui.painter().rect_stroke(
                    frame.response.rect,
                    9.,
                    egui::Stroke::new(1.0_f32, p.line_strong),
                    egui::StrokeKind::Inside,
                );
            }
            ui.add_space(4.);
            if ui
                .add_enabled_ui(enabled, |ui| {
                    quiet_icon(ui, p, icon::ARROWS_CLOCKWISE, s.fm_refresh_tip)
                })
                .inner
                .clicked()
            {
                self.refresh(side, link);
            }
        });
    }

    fn address(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        side: Side,
        link: Option<&Arc<Link>>,
        compact: bool,
    ) {
        let enabled = side == Side::Local || link.is_some();
        let path = self.pane_ref(side).addr_text().to_owned();
        let id = ui.make_persistent_id(("address", side == Side::Local));
        let focus = std::mem::take(&mut self.pane_ui_state(side).focus_address);
        let editing = ui.memory(|m| m.has_focus(id));
        let width = (ui.available_width() - 37.).max(32.);
        let font = egui::FontId::proportional(font::SMALL);
        let shortcut = ui
            .ctx()
            .format_shortcut(&egui::KeyboardShortcut::new(Modifiers::COMMAND, Key::L));
        let hint = format!("{}  ·  {shortcut}\n{path}", self.s.fm_p_where);
        if !editing && !focus && self.pane_ref(side).addr.is_none() {
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(width, 32.), egui::Sense::click());
            let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect));
            let mut target = None;
            let mut parts = Vec::new();
            let mut x = rect.left() + 4.;
            if !compact {
                let mut current = path.clone();
                while parts.len() < 3 && !current.is_empty() {
                    let name = current
                        .trim_end_matches(['/', '\\'])
                        .rsplit(['/', '\\'])
                        .next()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&current)
                        .to_owned();
                    let w = painter
                        .layout_no_wrap(name.clone(), font.clone(), p.ink)
                        .size()
                        .x;
                    let needed: f32 = parts
                        .iter()
                        .map(|(_, _, w): &(String, String, f32)| w + 23.)
                        .sum();
                    if w + needed + 8. > width {
                        break;
                    }
                    parts.push((current.clone(), name, w));
                    let Some(up) = parent(&current) else { break };
                    if up == current || up == "/" {
                        break;
                    }
                    current = up;
                }
            }
            if parts.len() < 2 {
                let shown = theme::middle_ellipsis(ui, &path, (width - 8.).max(0.), font.clone());
                painter.text(
                    egui::pos2(x, rect.center().y),
                    Align2::LEFT_CENTER,
                    shown,
                    font,
                    p.ink,
                );
            } else {
                for (dir, title, w) in parts.into_iter().rev() {
                    let last = dir == path;
                    let crumb = egui::Rect::from_min_size(
                        egui::pos2(x, rect.top()),
                        egui::vec2(w, rect.height()),
                    );
                    let hover = ui.rect_contains_pointer(crumb);
                    if hover && !last {
                        painter.rect_filled(crumb.expand2(egui::vec2(3., -3.)), 6., p.line);
                        target = Some(dir);
                    }
                    painter.text(
                        crumb.left_center(),
                        Align2::LEFT_CENTER,
                        title,
                        font.clone(),
                        if last { p.ink } else { p.muted },
                    );
                    if !last {
                        painter.text(
                            crumb.right_center() + egui::vec2(11., 0.),
                            Align2::CENTER_CENTER,
                            icon::CARET_RIGHT,
                            egui::FontId::proportional(11.),
                            p.muted,
                        );
                        x += w + 23.;
                    }
                }
            }
            if enabled
                && response
                    .on_hover_text(hint)
                    .on_hover_cursor(if target.is_some() {
                        CursorIcon::PointingHand
                    } else {
                        CursorIcon::Text
                    })
                    .clicked()
            {
                if let Some(dir) = target {
                    self.go(side, dir, link);
                } else {
                    self.pane_ui_state(side).focus_address = true;
                }
            }
            return;
        }
        let mut typed = path;
        let edit = ui.add_enabled(
            enabled,
            egui::TextEdit::singleline(&mut typed)
                .font(font)
                .frame(false)
                .margin(pad(4., 6.))
                .id(id)
                .desired_width((width - 8.).max(20.)),
        );
        if focus && enabled {
            edit.request_focus();
            let mut state = egui::TextEdit::load_state(ui.ctx(), edit.id).unwrap_or_default();
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(typed.chars().count()),
                )));
            state.store(ui.ctx(), edit.id);
        }
        if edit.has_focus() {
            self.focus = side;
        }
        if edit.changed() {
            self.pane(side).edit_addr(typed.clone());
        }
        let (enter, esc) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        if esc && (edit.has_focus() || edit.lost_focus()) {
            self.pane(side).cancel_addr();
            edit.surrender_focus();
        } else if edit.lost_focus() && enter {
            let target = typed.trim().to_owned();
            if !target.is_empty() {
                self.go(side, target, link);
            }
            if self.pane_ref(side).addr.is_some() && self.pane_ref(side).error.is_some() {
                edit.request_focus();
            }
        } else if !edit.has_focus() {
            self.pane(side).addr_blurred();
        }
    }
}

pub(super) fn checkbox(
    ui: &egui::Ui,
    p: &Palette,
    hit: egui::Rect,
    on: bool,
    mixed: bool,
    focus: bool,
) {
    let mark = egui::Rect::from_center_size(hit.center(), egui::Vec2::splat(16.));
    if on || mixed {
        ui.painter().rect_filled(mark, 4., p.accent.solid);
        if mixed {
            ui.painter().hline(
                mark.shrink(4.).x_range(),
                mark.center().y,
                egui::Stroke::new(2.0_f32, p.on_accent),
            );
        } else {
            ui.painter().text(
                mark.center(),
                Align2::CENTER_CENTER,
                icon::CHECK,
                egui::FontId::proportional(font::SMALL),
                p.on_accent,
            );
        }
    } else {
        let line = if ui.rect_contains_pointer(hit) {
            p.link()
        } else {
            p.line_strong
        };
        ui.painter().rect_stroke(
            mark,
            4.,
            egui::Stroke::new(1.0_f32, line),
            egui::StrokeKind::Inside,
        );
    }
    if focus {
        ui.painter().rect_stroke(
            mark.expand(3.),
            5.,
            egui::Stroke::new(1.5_f32, p.ring),
            egui::StrokeKind::Outside,
        );
    }
}

fn file_color(p: &Palette, name: &str, folder: bool) -> egui::Color32 {
    if folder {
        return p.accent.solid;
    }
    if p.dark {
        return egui::Color32::from_rgb(0xa7, 0xb8, 0xdb);
    }
    match name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("pdf" | "doc" | "docx" | "rtf") => egui::Color32::from_rgb(0xd4, 0x5b, 0x4b),
        Some(
            "png" | "jpg" | "jpeg" | "svg" | "gif" | "webp" | "heic" | "mov" | "mkv" | "mp4"
            | "avi" | "webm",
        ) => egui::Color32::from_rgb(0x83, 0x58, 0xcb),
        _ => p.muted,
    }
}

/// Preserve the protocol's UTC convention. The full date also remains available
/// on hover for every abbreviated value, including dates in the previous year.
pub(super) fn stamp(modified: u64, today: u64, full: &str, s: &Strings, compact: bool) -> String {
    let day = modified / 86_400;
    let zh = s.lang == super::super::i18n::Lang::Zh;
    let label = match today.checked_sub(day) {
        Some(0) => Some(if zh { "今天" } else { "Today" }),
        Some(1) if zh => Some("昨天"),
        Some(1) if !compact => Some("Yesterday"),
        _ => None,
    };
    if let (Some(label), Some(clock)) = (label, full.get(11..)) {
        format!("{label} {clock}")
    } else if compact {
        full.get(5..).unwrap_or(full).to_owned()
    } else {
        full.to_owned()
    }
}

pub(super) fn file_icon(
    ui: &egui::Ui,
    p: &Palette,
    pos: egui::Pos2,
    name: &str,
    dir: bool,
    open: bool,
) {
    let color = file_color(p, name, dir);
    let glyph = if !dir {
        icon::FILE
    } else if open {
        icon::FOLDER_OPEN
    } else {
        icon::FOLDER
    };
    let bounds = ui.painter().text(
        pos,
        Align2::LEFT_CENTER,
        glyph,
        egui::FontId::proportional(20.),
        color,
    );
    if dir {
        return;
    }
    let center = bounds.center() + egui::vec2(0., 2.);
    let stroke = egui::Stroke::new(1.0_f32, color);
    let painter = ui.painter();
    let point = |x, y| center + egui::vec2(x, y);
    match name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("pdf" | "doc" | "docx" | "rtf") => {
            for y in [-1.5, 1.5] {
                painter.line_segment([point(-3., y), point(3., y)], stroke);
            }
        }
        Some("png" | "jpg" | "jpeg" | "svg" | "gif" | "webp" | "heic") => {
            painter.line_segment([point(-4., 2.), point(0., -1.)], stroke);
            painter.line_segment([point(0., -1.), point(4., 2.)], stroke);
            painter.circle_filled(point(-3., -2.), 0.8, color);
        }
        Some("mov" | "mkv" | "mp4" | "avi" | "webm") => {
            painter.add(egui::Shape::convex_polygon(
                vec![point(-1.8, -2.8), point(2.8, 0.), point(-1.8, 2.8)],
                color,
                egui::Stroke::NONE,
            ));
        }
        Some("zip" | "rar" | "7z" | "tar" | "gz") => {
            for y in [-3., 0., 3.] {
                painter.circle_filled(point(0., y), 0.85, color);
            }
        }
        _ => {}
    }
}
