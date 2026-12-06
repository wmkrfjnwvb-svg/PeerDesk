//! 粘贴文件的传输窗口、主窗口“传输”页里的列表、关窗口时“还在传”的提示：只画界面，不做决定。
//! 状态、文字、合计都来自 [`super::paste`]（有测试）；点了什么作为 [`Action`] 交回，由调用方改队列。
//! 同一份任务数据，在窗口、列表、文件管理底部三处显示（见 `docs/design/peerdesk/pages/transfers.md`）。

use std::path::PathBuf;
use std::time::Instant;

use eframe::egui::{self, vec2, Align, Layout, RichText, ViewportBuilder, ViewportId};

use super::i18n::Strings;
use super::paste::{self, CloseChoice, Job, RowState, Stage, Summary};
use super::reasons::transfer_failed;
use super::theme::{
    self, danger_button, font, icon, icon_button, link_button, notice, pad, primary_button,
    secondary_button, space, text, ControlSize, Palette, Signal, Weight,
};
use super::transfers::{Direction, State, Task};

/// 用户在界面上点了什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// 取消一个任务。
    Cancel(u64),
    /// 取消这些任务（“全部取消”，已经确认过）。
    CancelAll(Vec<u64>),
    /// 失败或取消的任务重新排队（断点续传）。
    Retry(u64),
    /// 清除已结束的记录。
    ClearDone,
    /// 打开本机文件夹。
    OpenFolder(PathBuf),
    /// 关掉一次粘贴的窗口（任务照常传）。
    CloseJob(u64),
    /// 一次粘贴失败后重来。
    RetryJob(u64),
    /// 在对方电脑上按一次粘贴键（文件已经在对方剪贴板里）。
    PasteRemote(u64),
}

/// 画列表需要的上下文。
pub struct View<'a> {
    /// 颜色。
    pub p: &'a Palette,
    /// 文字。
    pub s: &'static Strings,
    /// 现在。
    pub now: Instant,
    /// 这台设备的文件连接现在连着。
    pub up: &'a dyn Fn(&str) -> bool,
    /// 每行写“→ 设备：目录”（传输页要写，粘贴窗口标题已经说过了就不写）。
    pub show_route: bool,
    /// 设备的名字（给人看）。
    pub name_of: &'a dyn Fn(&str) -> String,
}

const ROW_HEIGHT: f32 = 56.0;
const RIGHT_WIDTH: f32 = 196.0;

/// 任务的名字：一个条目就是它自己，多个是“第一个 等 N 项”。
fn title_of(t: &Task, s: &Strings) -> String {
    let first = t.names.first().cloned().unwrap_or_default();
    if t.names.len() > 1 {
        s.xfer_and_more
            .replace("{first}", &first)
            .replace("{n}", &t.names.len().to_string())
    } else {
        first
    }
}

/// 一个任务的第二行：去哪里（上传）或从哪里来（下载）。
fn route_of(t: &Task, v: &View<'_>) -> String {
    if !v.show_route {
        return String::new();
    }
    let name = (v.name_of)(&t.device);
    match t.direction {
        Direction::Upload => v.s.xfer_to,
        Direction::Download => v.s.xfer_from,
    }
    .replace("{name}", &name)
    .replace("{dir}", &t.remote_dir)
}

/// 一行任务。
fn row(ui: &mut egui::Ui, v: &View<'_>, t: &Task) -> Vec<Action> {
    let (p, s) = (v.p, v.s);
    let mut acts = Vec::new();
    let state = RowState::of(t, v.now, (v.up)(&t.device), |t| match &t.state {
        State::Failed(f) => transfer_failed(f, s),
        State::Queued | State::Running | State::Done(_) | State::Cancelled => String::new(),
    });
    let with_route = |route: String, tail: String| {
        if route.is_empty() {
            tail
        } else {
            format!("{route} · {tail}")
        }
    };
    ui.horizontal(|ui| {
        ui.set_min_height(ROW_HEIGHT - 10.0);
        let arrow = match t.direction {
            Direction::Upload => icon::UPLOAD_SIMPLE,
            Direction::Download => icon::DOWNLOAD_SIMPLE,
        };
        ui.label(text(arrow, font::ICON, Weight::Regular).color(p.muted));
        let left = (ui.available_width() - RIGHT_WIDTH).max(120.0);
        ui.vertical(|ui| {
            ui.set_width(left);
            let title = title_of(t, s);
            ui.add(egui::Label::new(text(&title, font::BODY, Weight::Medium)).truncate())
                .on_hover_text(&title);
            let (line, color) = match &state {
                RowState::Running {
                    bytes: (done, total),
                    ..
                } => (
                    with_route(
                        route_of(t, v),
                        format!(
                            "{} / {}",
                            super::files::size_text(*done),
                            super::files::size_text(*total)
                        ),
                    ),
                    p.muted,
                ),
                RowState::Queued => (
                    with_route(route_of(t, v), s.xfer_queued.to_owned()),
                    p.muted,
                ),
                RowState::WaitingLink => (s.xfer_waiting_link.to_owned(), p.relay.text),
                RowState::Done(_) => (
                    format!("{} · {}", s.xfer_done, super::files::size_text(t.bytes().1)),
                    p.direct.text,
                ),
                RowState::Failed(why) => (s.xfer_failed_why.replace("{why}", why), p.problem.text),
                RowState::Cancelled => (s.xfer_cancelled.to_owned(), p.muted),
            };
            ui.add(
                egui::Label::new(text(&line, font::SMALL, Weight::Regular).color(color)).truncate(),
            )
            .on_hover_text(&line);
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if state.active() {
                if icon_button(ui, p, icon::X, s.xfer_cancel, ControlSize::Small).clicked() {
                    acts.push(Action::Cancel(t.id));
                }
                if let RowState::Running { speed, eta, .. } = &state {
                    let line = paste::speed_eta_text(*speed, *eta, s);
                    ui.label(
                        text(&line, font::SMALL, Weight::Regular)
                            .color(p.muted)
                            .monospace(),
                    );
                }
            } else if let RowState::Done(_) = state {
                if link_button(ui, p, s.xfer_open_folder).clicked() {
                    acts.push(Action::OpenFolder(t.folder().to_path_buf()));
                }
            } else if link_button(
                ui,
                p,
                if matches!(state, RowState::Cancelled) {
                    s.undo
                } else {
                    s.xfer_retry
                },
            )
            .clicked()
            {
                acts.push(Action::Retry(t.id));
            }
        });
    });
    // 进度条占满整行
    if let Some(fraction) = state.fraction() {
        ui.add(
            egui::ProgressBar::new(fraction)
                .desired_height(6.0)
                .desired_width(ui.available_width())
                .fill(p.accent.solid),
        );
    }
    ui.add_space(space::S6);
    let rect = ui.min_rect();
    ui.painter().hline(
        rect.x_range(),
        ui.cursor().top(),
        egui::Stroke::new(1.0_f32, p.line_soft),
    );
    acts
}

/// 头部：合计、全部取消、清除已完成。“全部取消”要确认（点一下变成确认条）。
fn toolbar(ui: &mut egui::Ui, v: &View<'_>, summary: &Summary, tasks: &[&Task]) -> Vec<Action> {
    let (p, s) = (v.p, v.s);
    let mut acts = Vec::new();
    let ask = egui::Id::new("xfer-confirm-all");
    let asking = ui.data(|d| d.get_temp::<bool>(ask)).unwrap_or(false) && summary.active > 0;
    if asking {
        notice(ui, p, Signal::Relay, |ui, colors| {
            ui.label(
                text(
                    s.xfer_cancel_all_ask
                        .replace("{n}", &summary.active.to_string()),
                    font::BODY,
                    Weight::Regular,
                )
                .color(colors.text),
            );
            ui.add_space(space::S6);
            ui.horizontal(|ui| {
                if danger_button(ui, p, s.xfer_cancel_all, ControlSize::Small).clicked() {
                    let ids = tasks
                        .iter()
                        .filter(|t| !t.state.finished())
                        .map(|t| t.id)
                        .collect();
                    acts.push(Action::CancelAll(ids));
                    ui.data_mut(|d| d.insert_temp(ask, false));
                }
                if secondary_button(ui, p, s.xfer_confirm_keep, ControlSize::Small, true).clicked()
                {
                    ui.data_mut(|d| d.insert_temp(ask, false));
                }
            });
        });
        ui.add_space(space::S8);
        return acts;
    }
    ui.horizontal(|ui| {
        if summary.active > 0 {
            ui.label(text(summary.line(s), font::BODY, Weight::Medium));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let finished = tasks.iter().any(|t| t.state.finished());
            if secondary_button(ui, p, s.xfer_clear_done, ControlSize::Small, finished).clicked() {
                acts.push(Action::ClearDone);
            }
            if secondary_button(
                ui,
                p,
                s.xfer_cancel_all,
                ControlSize::Small,
                summary.active > 0,
            )
            .clicked()
            {
                ui.data_mut(|d| d.insert_temp(ask, true));
            }
        });
    });
    acts
}

/// 一组任务的列表（主窗口“传输”页、粘贴窗口里用）。空时说怎么开始。
pub fn list(ui: &mut egui::Ui, v: &View<'_>, tasks: &[&Task]) -> Vec<Action> {
    let summary = Summary::of(tasks.iter().copied(), v.now);
    let mut acts = toolbar(ui, v, &summary, tasks);
    ui.add_space(space::S6);
    if tasks.is_empty() {
        theme::empty_state(ui, v.p, icon::ARROWS_LEFT_RIGHT, v.s.xfer_empty);
        return acts;
    }
    egui::ScrollArea::vertical()
        .id_salt("xfer-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for t in tasks {
                acts.extend(row(ui, v, t));
            }
        });
    acts
}

/// 一次粘贴的窗口（560×440，不抢画面的焦点）。
pub fn job_window(ctx: &egui::Context, v: &View<'_>, job: &Job, tasks: &[&Task]) -> Vec<Action> {
    let (p, s) = (v.p, v.s);
    let mut acts = Vec::new();
    let builder = ViewportBuilder::default()
        .with_title(s.xfer_title)
        .with_inner_size([560.0, 440.0])
        .with_min_inner_size([420.0, 300.0])
        .with_active(false);
    ctx.show_viewport_immediate(
        ViewportId::from_hash_of(("peerdesk-paste", job.id)),
        builder,
        |ctx, _| {
            if ctx.input(|i| i.viewport().close_requested()) {
                acts.push(Action::CloseJob(job.id));
            }
            let summary = Summary::of(tasks.iter().copied(), v.now);
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(p.bg)
                        .inner_margin(pad(space::S20, space::S16)),
                )
                .show(ctx, |ui| {
                    ui.label(text(
                        paste::head(job, &summary, s),
                        font::SUBTITLE,
                        Weight::Semibold,
                    ));
                    ui.add_space(space::S12);
                    match &job.stage {
                        Stage::Connecting { .. } | Stage::Staging { .. } => {
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new().color(p.accent.solid));
                                ui.add(
                                    egui::Label::new(
                                        text(s.xfer_big_note, font::SMALL, Weight::Regular)
                                            .color(p.muted),
                                    )
                                    .wrap(),
                                );
                            });
                        }
                        Stage::Placing { .. } => {
                            ui.add(egui::Spinner::new().color(p.accent.solid));
                        }
                        Stage::Placed => {
                            let key = super::input::paste_key_name(job.peer_os);
                            notice(ui, p, Signal::Direct, |ui, colors| {
                                ui.label(
                                    text(
                                        s.xfer_placed_note
                                            .replace("{name}", &job.name)
                                            .replace("{key}", key),
                                        font::BODY,
                                        Weight::Regular,
                                    )
                                    .color(colors.text),
                                );
                            });
                            ui.add_space(space::S12);
                            ui.horizontal(|ui| {
                                if primary_button(
                                    ui,
                                    p,
                                    s.xfer_paste_remote,
                                    ControlSize::Medium,
                                    true,
                                )
                                .clicked()
                                {
                                    acts.push(Action::PasteRemote(job.id));
                                }
                                if secondary_button(ui, p, s.xfer_close, ControlSize::Medium, true)
                                    .clicked()
                                {
                                    acts.push(Action::CloseJob(job.id));
                                }
                            });
                        }
                        Stage::Failed(why) => {
                            notice(ui, p, Signal::Problem, |ui, colors| {
                                ui.label(
                                    text(why.text(&job.name, s), font::BODY, Weight::Regular)
                                        .color(colors.text),
                                );
                            });
                            ui.add_space(space::S12);
                            ui.horizontal(|ui| {
                                if primary_button(ui, p, s.xfer_retry, ControlSize::Medium, true)
                                    .clicked()
                                {
                                    acts.push(Action::RetryJob(job.id));
                                }
                                if secondary_button(ui, p, s.xfer_close, ControlSize::Medium, true)
                                    .clicked()
                                {
                                    acts.push(Action::CloseJob(job.id));
                                }
                            });
                        }
                        Stage::Queued => {
                            acts.extend(list(ui, v, tasks));
                            if summary.finished() {
                                ui.add_space(space::S8);
                                if secondary_button(ui, p, s.xfer_close, ControlSize::Medium, true)
                                    .clicked()
                                {
                                    acts.push(Action::CloseJob(job.id));
                                }
                            }
                        }
                    }
                });
            if job.preparing() {
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        },
    );
    acts
}

/// 关窗口时“还有文件在传”的提示（窗口里居中的对话框，420 宽）。没选返回 `None`。
pub fn close_dialog(
    ctx: &egui::Context,
    p: &Palette,
    s: &Strings,
    active: usize,
) -> Option<CloseChoice> {
    let (title, body) = paste::close_text(active, s);
    let mut choice = None;
    // 压暗背后，挡住点击
    egui::Area::new(egui::Id::new("close-xfer-shade"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::Pos2::ZERO)
        .show(ctx, |ui| {
            let rect = ctx.screen_rect();
            ui.painter()
                .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(110));
            let _ = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        });
    egui::Area::new(egui::Id::new("close-xfer"))
        .order(egui::Order::Tooltip)
        .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0_f32, p.line))
                .corner_radius(theme::radius::PANEL)
                .inner_margin(pad(space::S24, space::S20))
                .show(ui, |ui| {
                    ui.set_width(420.0 - 2.0 * space::S24);
                    ui.label(text(&title, font::SUBTITLE, Weight::Semibold));
                    ui.add_space(space::S8);
                    ui.add(egui::Label::new(RichText::new(body).color(p.muted)).wrap());
                    ui.add_space(space::S20);
                    ui.horizontal(|ui| {
                        let keep =
                            primary_button(ui, p, s.close_xfer_keep, ControlSize::Medium, true);
                        keep.request_focus();
                        if keep.clicked() {
                            choice = Some(CloseChoice::Keep);
                        }
                        if secondary_button(ui, p, s.close_xfer_back, ControlSize::Medium, true)
                            .clicked()
                        {
                            choice = Some(CloseChoice::Back);
                        }
                    });
                    ui.add_space(space::S8);
                    let stop = egui::Button::new(
                        text(s.close_xfer_stop, font::BODY, Weight::Medium).color(p.problem.text),
                    )
                    .frame(false);
                    if ui.add(stop).clicked() {
                        choice = Some(CloseChoice::Stop);
                    }
                });
        });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        choice = Some(CloseChoice::Back);
    }
    choice
}
