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
    self, danger_button, font, icon, icon_button, link_button, muted, notice, pad, pill,
    primary_button, secondary_button, space, text, ControlSize, Palette, Signal, Weight,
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
    /// 排到队伍最前。
    ToTop(u64),
    /// 往前挪一位。
    MoveUp(u64),
    /// 展开或收起这一行的详情。
    Toggle(u64),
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
    /// 设备的名字（给人看）。
    pub name_of: &'a dyn Fn(&str) -> String,
    /// 展开了详情的任务。
    pub expanded: &'a std::collections::BTreeSet<u64>,
}

const ROW_HEIGHT: f32 = 40.0;
/// 右侧（状态标签、操作按钮）预留的宽度。
const RIGHT_WIDTH: f32 = 220.0;
/// 窄窗口（粘贴窗口 560 宽）里右侧预留的宽度：状态标签和按钮之外尽量留给文件名和去向。
const RIGHT_WIDTH_NARROW: f32 = 200.0;
/// 行宽小于这个值按窄窗口算。
const NARROW_ROW: f32 = 640.0;

/// 状态标签的颜色：正在传用主色，其余用连接状态的颜色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Accent,
    Signal(Signal),
}

/// 一行的状态标签：文字加颜色（不只靠颜色）。
fn badge_of(state: &RowState, s: &Strings) -> (&'static str, Tone) {
    match state {
        RowState::Running { .. } => (s.xfer_state_running, Tone::Accent),
        RowState::Queued => (s.xfer_queued, Tone::Signal(Signal::Idle)),
        RowState::WaitingLink => (s.xfer_state_waiting, Tone::Signal(Signal::Relay)),
        RowState::Done(_) => (s.xfer_done, Tone::Signal(Signal::Direct)),
        RowState::Failed(_) => (s.xfer_state_failed, Tone::Signal(Signal::Problem)),
        RowState::Cancelled => (s.xfer_cancelled, Tone::Signal(Signal::Idle)),
    }
}

/// 分成两段：没传完的、已经结束的（各自保持队列里的顺序）。
fn split_sections<'a>(tasks: &[&'a Task]) -> (Vec<&'a Task>, Vec<&'a Task>) {
    tasks.iter().copied().partition(|t| !t.state.finished())
}

/// 画状态标签。
fn badge(ui: &mut egui::Ui, p: &Palette, label: &str, tone: Tone) {
    match tone {
        Tone::Signal(signal) => {
            let _ = pill(ui, p, label, signal);
        }
        Tone::Accent => {
            // 和 `pill` 同样的形状：浅底、圆点、文字（主色）
            let galley = ui.painter().layout_no_wrap(
                label.to_owned(),
                theme::font_id(font::BODY, Weight::Medium),
                p.accent.text,
            );
            let size = vec2(
                space::S12 + theme::size::DOT + space::S8 + galley.size().x + space::S12,
                galley.size().y + 2.0 * space::S4,
            );
            let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
            response
                .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label));
            let painter = ui.painter();
            painter.rect_filled(rect, theme::radius::PILL, p.accent.soft);
            let dot = egui::pos2(
                rect.left() + space::S12 + theme::size::DOT / 2.0,
                rect.center().y,
            );
            painter.circle_filled(dot, theme::size::DOT / 2.0, p.accent.solid);
            let at = egui::pos2(
                rect.left() + space::S12 + theme::size::DOT + space::S8,
                rect.center().y - galley.size().y / 2.0,
            );
            painter.galley(at, galley, p.accent.text);
        }
    }
}

/// 任务的名字：一个条目就是它自己，多个是“第一个 等 N 项”。
fn title_of(t: &Task, s: &Strings) -> String {
    super::files::transfer_title(&t.names, s)
}

/// 一个任务的第二行：去哪里（上传）或从哪里来（下载）。
fn route_of(t: &Task, v: &View<'_>) -> String {
    let name = (v.name_of)(&t.device);
    match t.direction {
        Direction::Upload => v.s.xfer_to,
        Direction::Download => v.s.xfer_from,
    }
    .replace("{name}", &name)
    .replace("{dir}", &t.remote_dir)
}

/// 一行任务：左边文件名（强）和去向、大小（弱），右边状态标签和操作。
fn row(ui: &mut egui::Ui, v: &View<'_>, t: &Task) -> Vec<Action> {
    let (p, s) = (v.p, v.s);
    let mut acts = Vec::new();
    let state = RowState::of(t, v.now, (v.up)(&t.device), |t| match &t.state {
        State::Failed(f) => transfer_failed(f, s),
        State::Queued | State::Running | State::Done(_) | State::Cancelled => String::new(),
    });
    let (label, tone) = badge_of(&state, s);
    egui::Frame::new()
        .inner_margin(pad(space::S12, space::S10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.set_min_height(ROW_HEIGHT);
                let arrow = match t.direction {
                    Direction::Upload => icon::UPLOAD_SIMPLE,
                    Direction::Download => icon::DOWNLOAD_SIMPLE,
                };
                let open = v.expanded.contains(&t.id);
                let (caret, tip) = if open {
                    (icon::CARET_UP, s.xfer_collapse)
                } else {
                    (icon::CARET_DOWN, s.xfer_expand)
                };
                if icon_button(ui, p, caret, tip, ControlSize::Small).clicked() {
                    acts.push(Action::Toggle(t.id));
                }
                ui.label(text(arrow, font::ICON, Weight::Regular).color(p.muted));
                let right = if ui.available_width() < NARROW_ROW {
                    RIGHT_WIDTH_NARROW
                } else {
                    RIGHT_WIDTH
                };
                let left = (ui.available_width() - right).max(120.0);
                ui.vertical(|ui| {
                    ui.set_width(left);
                    ui.spacing_mut().item_spacing.y = space::S2;
                    // 文件名最强：正文字号、半粗、墨色
                    let title = title_of(t, s);
                    ui.add(
                        egui::Label::new(text(&title, font::BODY, Weight::Semibold).color(p.ink))
                            .truncate(),
                    )
                    .on_hover_text(&title);
                    // 去向、大小是次要信息：小一号、灰色
                    let (done, total) = t.bytes();
                    let line = match &state {
                        RowState::Running { .. } => format!(
                            "{} · {} / {}",
                            route_of(t, v),
                            super::files::size_text(done),
                            super::files::size_text(total)
                        ),
                        RowState::Done(_) => {
                            format!("{} · {}", route_of(t, v), super::files::size_text(total))
                        }
                        RowState::Queued
                        | RowState::WaitingLink
                        | RowState::Failed(_)
                        | RowState::Cancelled => route_of(t, v),
                    };
                    ui.add(
                        egui::Label::new(text(&line, font::SMALL, Weight::Regular).color(p.muted))
                            .truncate(),
                    )
                    .on_hover_text(&line);
                    // 失败的原因、等待的说明：单独一行，用状态色
                    let note = match &state {
                        RowState::Failed(why) => Some((why.clone(), p.problem.text)),
                        RowState::WaitingLink => {
                            Some((s.xfer_waiting_link.to_owned(), p.relay.text))
                        }
                        RowState::Queued
                        | RowState::Running { .. }
                        | RowState::Done(_)
                        | RowState::Cancelled => None,
                    };
                    if let Some((note, color)) = note {
                        ui.add(
                            egui::Label::new(
                                text(&note, font::SMALL, Weight::Regular).color(color),
                            )
                            .wrap(),
                        );
                    }
                    if let Some(fraction) = state.fraction() {
                        ui.add_space(space::S4);
                        // 进度条和速度、剩余时间同一行：速度靠右，条用剩下的宽度
                        let speed = match &state {
                            RowState::Running { speed, eta, .. } => {
                                paste::speed_eta_text(*speed, *eta, s)
                            }
                            RowState::Queued
                            | RowState::WaitingLink
                            | RowState::Done(_)
                            | RowState::Failed(_)
                            | RowState::Cancelled => String::new(),
                        };
                        let speed = text(&speed, font::SMALL, Weight::Regular)
                            .color(p.muted)
                            .monospace();
                        let speed_w = ui
                            .painter()
                            .layout_no_wrap(
                                speed.text().to_owned(),
                                theme::font_id(font::SMALL, Weight::Regular),
                                p.muted,
                            )
                            .size()
                            .x;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = space::S10;
                            ui.add(
                                egui::ProgressBar::new(fraction)
                                    .desired_height(6.0)
                                    .desired_width((left - speed_w - space::S10).max(60.0))
                                    .fill(p.accent.solid),
                            );
                            ui.label(speed);
                        });
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if state.active() {
                        if icon_button(ui, p, icon::X, s.xfer_cancel, ControlSize::Small).clicked()
                        {
                            acts.push(Action::Cancel(t.id));
                        }
                        if matches!(t.state, State::Queued) {
                            if icon_button(
                                ui,
                                p,
                                icon::CARET_UP,
                                s.xfer_move_up,
                                ControlSize::Small,
                            )
                            .clicked()
                            {
                                acts.push(Action::MoveUp(t.id));
                            }
                            if icon_button(
                                ui,
                                p,
                                icon::ARROW_LINE_UP,
                                s.xfer_to_top,
                                ControlSize::Small,
                            )
                            .clicked()
                            {
                                acts.push(Action::ToTop(t.id));
                            }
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
                    badge(ui, p, label, tone);
                });
            });
            if v.expanded.contains(&t.id) {
                ui.indent(("xfer-names", t.id), |ui| {
                    let dim = |t: String| text(t, font::SMALL, Weight::Regular).color(p.muted);
                    ui.label(dim(s
                        .xfer_local_dir
                        .replace("{dir}", &t.local_dir.display().to_string())));
                    ui.label(dim(s.xfer_remote_dir.replace("{dir}", &t.remote_dir)));
                    for n in &t.names {
                        ui.label(text(n, font::SMALL, Weight::Regular));
                    }
                    ui.add_space(space::S6);
                });
            }
        });
    acts
}

/// 分段标题：标题（小标题字号）加数量（灰色小字）。
fn section_head(ui: &mut egui::Ui, p: &Palette, title: &str, n: usize, first: bool) {
    if !first {
        ui.add_space(space::S12);
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        ui.label(text(title, font::SUBTITLE, Weight::Semibold));
        ui.label(text(n.to_string(), font::SMALL, Weight::Regular).color(p.muted));
    });
    ui.add_space(space::S4);
}

/// 一段任务：一块白底（面）的卡片，行之间一条细线。
fn section(ui: &mut egui::Ui, v: &View<'_>, tasks: &[&Task]) -> Vec<Action> {
    let p = v.p;
    let mut acts = Vec::new();
    egui::Frame::new()
        .fill(p.surface)
        .stroke(egui::Stroke::new(theme::size::LINE, p.line))
        .corner_radius(theme::radius::PANEL)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, t) in tasks.iter().enumerate() {
                if i > 0 {
                    let r = ui.available_rect_before_wrap();
                    ui.painter().hline(
                        r.x_range(),
                        r.top(),
                        egui::Stroke::new(theme::size::LINE, p.line_soft),
                    );
                }
                acts.extend(row(ui, v, t));
            }
        });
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
        } else if !tasks.is_empty() {
            ui.label(text(
                s.xfer_section_finished,
                font::SUBTITLE,
                Weight::Semibold,
            ));
            ui.label(text(tasks.len().to_string(), font::SMALL, Weight::Regular).color(p.muted));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let finished = tasks.iter().any(|t| t.state.finished());
            if secondary_button(ui, p, s.xfer_clear_done, ControlSize::Small, finished).clicked() {
                acts.push(Action::ClearDone);
            }
            if summary.active > 0
                && secondary_button(ui, p, s.xfer_cancel_all, ControlSize::Small, true).clicked()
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
    let (active, finished) = split_sections(tasks);
    egui::ScrollArea::vertical()
        .id_salt("xfer-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut first = true;
            for (title, group) in [
                (v.s.xfer_section_active, active),
                (v.s.xfer_section_finished, finished),
            ] {
                if group.is_empty() {
                    continue;
                }
                if !first || summary.active > 0 {
                    section_head(ui, v.p, title, group.len(), first);
                }
                first = false;
                acts.extend(section(ui, v, &group));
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
                    if let (Some(dest), true) = (&job.dest, matches!(job.stage, Stage::Queued)) {
                        let line = s
                            .xfer_to
                            .replace("{name}", &job.name)
                            .replace("{dir}", dest);
                        muted(ui, p, &line);
                    }
                    ui.add_space(space::S12);
                    match &job.stage {
                        Stage::Connecting { .. } | Stage::Asking { .. } => {
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new().color(p.accent.solid));
                                muted(ui, p, s.xfer_big_note);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::i18n::{EN, ZH};
    use crate::gui::transfers::Queue;

    #[test]
    fn sections_split_unfinished_from_finished_in_queue_order() {
        let mut q = Queue::default();
        let mut ids = Vec::new();
        for name in ["a", "b", "c", "d"] {
            ids.push(q.add(
                Direction::Upload,
                PathBuf::from("/x"),
                "/y".into(),
                vec![name.into()],
            ));
        }
        q.finish(ids[1], State::Done(1));
        q.finish(ids[3], State::Cancelled);
        let tasks: Vec<&Task> = q.tasks().iter().collect();
        let (active, finished) = split_sections(&tasks);
        // 每段里保持队列里原来的先后
        let order = |tasks: &[&Task]| tasks.iter().map(|t| t.id).collect::<Vec<_>>();
        let keep = |want: [u64; 2]| -> Vec<u64> {
            tasks
                .iter()
                .map(|t| t.id)
                .filter(|id| want.contains(id))
                .collect()
        };
        assert_eq!(order(&active), keep([ids[0], ids[2]]));
        assert_eq!(order(&finished), keep([ids[1], ids[3]]));
    }

    #[test]
    fn every_state_has_a_text_label_and_a_distinct_tone() {
        for s in [&ZH, &EN] {
            let running = RowState::Running {
                bytes: (1, 2),
                speed: None,
                eta: None,
            };
            let states = [
                running,
                RowState::Queued,
                RowState::WaitingLink,
                RowState::Done(1),
                RowState::Failed("x".into()),
                RowState::Cancelled,
            ];
            let badges: Vec<_> = states.iter().map(|st| badge_of(st, s)).collect();
            // 状态一定有文字（不只靠颜色）
            assert!(badges.iter().all(|(label, _)| !label.is_empty()));
            // 正在传、完成、失败、等待连接各有自己的颜色；排队和取消同为灰色
            let tones: Vec<_> = badges.iter().map(|(_, tone)| *tone).collect();
            assert_eq!(tones[0], Tone::Accent);
            assert_eq!(tones[3], Tone::Signal(Signal::Direct));
            assert_eq!(tones[4], Tone::Signal(Signal::Problem));
            assert_eq!(tones[2], Tone::Signal(Signal::Relay));
            assert_eq!(tones[1], tones[5]);
        }
    }
}
