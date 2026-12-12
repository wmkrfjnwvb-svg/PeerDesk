//! 一次跨设备粘贴对应一个进度窗口。桌面文件提供器在后台等待，用户可以随时取消。
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Align2, Context, Layout};
use num_traits::ToPrimitive;
use peerdesk_net::clipsync::FileTransfer;

use super::files::{duration_text, size_text, transfer_title};
use super::i18n::Strings;
use super::theme::{
    self, font, icon, link_button, secondary_button, space, text, ControlSize, Palette,
    SignalColors, Weight,
};

/// 大文件和内联粘贴可以重叠。只有当前页接收按钮事件，其他任务继续取连接、等待结果。
#[derive(Default, Debug)]
pub(super) struct Pastes {
    items: Vec<PasteWindow>,
    selected: usize,
    serial: u64,
}

impl Pastes {
    pub fn push(&mut self, task: FileTransfer) {
        if self.items.iter().any(|w| w.task == task) {
            return;
        }
        // 新一批到来时释放已经结束的历史。保留正在看的任务及其展开位置。
        let previous = self.items.get(self.selected).map(|w| w.page.id);
        self.items
            .retain(|w| !w.task.cancelled() && w.task.result().is_none());
        self.selected = self
            .items
            .iter()
            .position(|w| Some(w.page.id) == previous)
            .unwrap_or(self.items.len());
        self.serial = self.serial.wrapping_add(1);
        let mut window = PasteWindow::new(task);
        window.page.id = self.serial;
        self.items.push(window);
    }

    pub fn waiting(&self) -> impl Iterator<Item = &FileTransfer> {
        self.items
            .iter()
            .map(|w| &w.task)
            .filter(|t| t.needs_link())
    }

    pub fn cancel_all(&self) {
        for window in &self.items {
            window.task.cancel();
        }
    }

    pub fn show(&mut self, ctx: &Context, s: &Strings, peer: &str) {
        let count = self.items.len();
        let Some(window) = self.items.get_mut(self.selected) else {
            return;
        };
        window.page.index = self.selected;
        window.page.total = count;
        window.page.next = false;
        if !window.show(ctx, s, peer) {
            self.items.remove(self.selected);
            self.selected = self.selected.min(self.items.len().saturating_sub(1));
            ctx.request_repaint();
        } else if window.page.next {
            self.selected = (self.selected + 1) % count;
            ctx.request_repaint();
        }
    }
}

#[derive(Debug, Default)]
struct Page {
    id: u64,
    index: usize,
    total: usize,
    next: bool,
}

impl Page {
    fn selector(&mut self, ui: &mut egui::Ui, p: &Palette, s: &Strings) {
        if self.total < 2 {
            return;
        }
        ui.horizontal(|ui| {
            let position = format!("{}   {} / {}", s.xfer_title, self.index + 1, self.total);
            let _ = theme::muted(ui, p, &position);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.next = link_button(ui, p, s.xfer_next).clicked();
            });
        });
    }
}

#[derive(Debug)]
struct PasteWindow {
    task: FileTransfer,
    page: Page,
    started: Instant,
    expanded: bool,
    finished: Option<Instant>,
}

fn fraction(done: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    (done.min(total).to_f64().unwrap_or_default() / total.to_f64().unwrap_or(1.))
        .to_f32()
        .unwrap_or_default()
}
fn speed(done: u64, total: u64, age: Duration, s: &Strings) -> String {
    let bps = done
        .saturating_mul(1000)
        .checked_div(u64::try_from(age.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    if bps == 0 || total == 0 {
        return String::new();
    }
    s.xfer_speed_eta
        .replace("{speed}", &format!("{}/s", size_text(bps)))
        .replace(
            "{eta}",
            &duration_text(total.saturating_sub(done).div_ceil(bps)),
        )
}

impl PasteWindow {
    pub fn new(task: FileTransfer) -> Self {
        Self {
            task,
            page: Page::default(),
            started: Instant::now(),
            expanded: false,
            finished: None,
        }
    }
    /// 返回是否保留窗口。完成后自动收起，失败时让用户读完原因再关。
    pub fn show(&mut self, ctx: &Context, s: &Strings, peer: &str) -> bool {
        let result = self.task.result();
        let state = Phase::resolve(
            self.task.cancelled(),
            result.as_ref(),
            self.task.needs_link(),
        );
        if state.auto_closes()
            && self.finished.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(900)
        {
            return false;
        }
        let transfer = TransferView {
            peer,
            names: self.task.names(),
            bytes: self.task.bytes(),
            age: self.started.elapsed(),
            state,
        };
        if transfer.show(ctx, s, &mut self.expanded, &mut self.page) {
            if !state.active() {
                return false;
            }
            self.task.cancel();
        }
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase<'a> {
    Connecting,
    Running,
    Failed(&'a str),
    Done,
    Cancelled,
}

impl<'a> Phase<'a> {
    fn resolve(cancelled: bool, result: Option<&'a Result<(), String>>, waiting: bool) -> Self {
        if cancelled {
            return Self::Cancelled;
        }
        match result {
            Some(Err(message)) => Self::Failed(message),
            Some(Ok(())) => Self::Done,
            None if waiting => Self::Connecting,
            None => Self::Running,
        }
    }

    fn active(self) -> bool {
        matches!(self, Self::Connecting | Self::Running)
    }
    fn auto_closes(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }

    fn appearance(self, p: &Palette, s: &Strings) -> (SignalColors, &'static str, &'static str) {
        match self {
            Self::Done => (p.direct, icon::CHECK_CIRCLE, s.xfer_done),
            Self::Failed(_) => (p.problem, icon::WARNING, s.xfer_state_failed),
            Self::Cancelled => (p.idle, icon::X_CIRCLE, s.xfer_cancelled),
            Self::Connecting => (p.accent, icon::PLUG, s.xfer_state_waiting),
            Self::Running => (p.accent, icon::ARROWS_LEFT_RIGHT, s.xfer_state_running),
        }
    }
}

/// 只展示这一次粘贴。结果由文件接收方确认，字节传完不代表已经写入成功。
struct TransferView<'a> {
    peer: &'a str,
    names: &'a [String],
    bytes: (u64, u64),
    age: Duration,
    state: Phase<'a>,
}

impl TransferView<'_> {
    fn show(&self, ctx: &Context, s: &Strings, expanded: &mut bool, page: &mut Page) -> bool {
        let p = Palette::of(ctx);
        if self.state.active() || self.state.auto_closes() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let compact = ctx.screen_rect().height() < 400.;
        let inset = if compact { 10. } else { 20. };
        let mut pressed = false;
        egui::Window::new(s.xfer_title)
            .id(egui::Id::new((
                "clipboard-progress",
                ctx.viewport_id(),
                page.id,
            )))
            .title_bar(false)
            .resizable(false)
            .collapsible(false)
            .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(p.surface)
                    .corner_radius(14)
                    .inner_margin(inset),
            )
            .show(ctx, |ui| {
                let width = (ctx.screen_rect().width() - 2. * inset - 24.).clamp(220., 408.);
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = if compact { space::S4 } else { space::S10 };
                page.selector(ui, &p, s);
                self.header(ui, &p, s);
                if compact {
                    ui.spacing_mut().interact_size.y = 18.;
                }
                self.details(ui, &p, s, compact);
                if *expanded {
                    let reserve = if page.total > 1 { 346. } else { 304. };
                    let reserve = if compact { 224. } else { reserve };
                    let h = (ctx.screen_rect().height() - reserve).clamp(space::S24, 140.);
                    self.files(ui, &p, h);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if self.names.len() > 1 {
                        let (arrow, label) = if *expanded {
                            (icon::CARET_UP, s.xfer_collapse)
                        } else {
                            (icon::CARET_DOWN, s.xfer_expand)
                        };
                        if link_button(ui, &p, &format!("{arrow}  {label}")).clicked() {
                            *expanded = !*expanded;
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let action = if self.state.active() {
                            s.xfer_cancel
                        } else {
                            s.xfer_close
                        };
                        pressed =
                            secondary_button(ui, &p, action, ControlSize::Small, true).clicked();
                    });
                });
            });
        pressed
    }

    fn files(&self, ui: &mut egui::Ui, p: &Palette, h: f32) {
        ui.spacing_mut().interact_size.y = space::S24;
        ui.spacing_mut().item_spacing.y = space::S4;
        egui::ScrollArea::vertical()
            .min_scrolled_height(space::S24)
            .max_height(h)
            .auto_shrink([false, true])
            .show_rows(ui, space::S24, self.names.len(), |ui, range| {
                for name in self.names.iter().skip(range.start).take(range.len()) {
                    ui.horizontal(|ui| {
                        ui.set_height(space::S24);
                        ui.label(text(icon::FILE, font::ICON, Weight::Regular).color(p.muted));
                        ui.add(
                            egui::Label::new(text(name, font::SMALL, Weight::Regular)).truncate(),
                        )
                        .on_hover_text(name);
                    });
                }
            });
    }

    fn header(&self, ui: &mut egui::Ui, p: &Palette, s: &Strings) {
        let (color, mark, summary) = self.state.appearance(p, s);
        let confirming =
            self.state == Phase::Running && self.bytes.1 > 0 && self.bytes.0 >= self.bytes.1;
        let summary = if confirming {
            s.xfer_confirming
        } else {
            summary
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S12;
            let (tile, _) =
                ui.allocate_exact_size(egui::Vec2::splat(space::S36), egui::Sense::hover());
            ui.painter().rect_filled(tile, 10., color.soft);
            ui.painter().text(
                tile.center(),
                Align2::CENTER_CENTER,
                mark,
                theme::font_id(font::ICON_LARGE, Weight::Regular),
                color.text,
            );
            ui.label(text(summary, font::SUBTITLE, Weight::Semibold).color(p.ink));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (done, total) = self.bytes;
                if self.state == Phase::Running && total > 0 && done < total {
                    let percent = (u128::from(done) * 100 / u128::from(total)).min(100);
                    ui.label(
                        text(format!("{percent}%"), font::HEADING, Weight::Semibold)
                            .color(color.text),
                    );
                } else if self.state.active() {
                    ui.add(egui::Spinner::new().size(font::ICON).color(color.solid));
                }
            });
        });
    }

    fn title(&self, ui: &mut egui::Ui, p: &Palette, s: &Strings) {
        let Some(first) = self.names.first() else {
            return;
        };
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), space::S24),
            Layout::right_to_left(Align::Center),
            |ui| {
                // 给文件数先留出空间，长文件名只截断名称。
                if self.names.len() > 1 {
                    let count = s
                        .xfer_batch_count
                        .replace("{n}", &self.names.len().to_string());
                    let _ = theme::muted(ui, p, &count);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(text(first, font::BODY, Weight::Medium)).truncate())
                        .on_hover_text(transfer_title(self.names, s));
                });
            },
        );
    }

    fn details(&self, ui: &mut egui::Ui, p: &Palette, s: &Strings, compact: bool) {
        self.title(ui, p, s);
        if let Phase::Failed(message) = self.state {
            egui::ScrollArea::vertical()
                .id_salt("paste-error")
                .min_scrolled_height(space::S24)
                .max_height(if compact { 36. } else { 80. })
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let _ = ui.add(
                        egui::Label::new(
                            text(message, font::SMALL, Weight::Regular).color(p.problem.text),
                        )
                        .wrap(),
                    );
                });
            return;
        }
        if self.state == Phase::Connecting {
            let message = s.xfer_connecting.replace("{name}", self.peer);
            ui.add(
                egui::Label::new(text(&message, font::SMALL, Weight::Regular).color(p.muted))
                    .truncate(),
            )
            .on_hover_text(message);
            return;
        }
        self.progress(ui, p, s, compact);
    }

    fn progress(&self, ui: &mut egui::Ui, p: &Palette, s: &Strings, compact: bool) {
        let (done, total) = self.bytes;
        if total == 0 || self.state == Phase::Cancelled {
            return;
        }
        let ratio = fraction(done, total);
        let color = self.state.appearance(p, s).0;
        ui.scope(|ui| {
            ui.visuals_mut().extreme_bg_color = p.track;
            ui.add(
                egui::ProgressBar::new(ratio)
                    .fill(color.solid)
                    .desired_height(7.)
                    .corner_radius(4),
            );
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = space::S12;
            let progress = theme::muted(
                ui,
                p,
                &format!("{} / {}", size_text(done), size_text(total)),
            );
            if self.state.active() && done < total {
                let rate = speed(done, total, self.age, s);
                if rate.is_empty() {
                    return;
                }
                if compact {
                    let _ = progress.on_hover_text(rate);
                } else {
                    let _ = ui.add(
                        egui::Label::new(text(&rate, font::SMALL, Weight::Regular).color(p.muted))
                            .extend(),
                    );
                }
            }
        });
    }
}
#[cfg(test)]
mod tests {
    use super::super::i18n::ZH;
    use super::*;
    #[test]
    fn progress_is_bounded_and_missing_rates_have_no_fake_eta() {
        assert_eq!(fraction(1, 0), 0.0);
        assert_eq!(fraction(11, 10), 1.0);
        assert_eq!(fraction(5, 10), 0.5);
        assert!(speed(1, 10, Duration::ZERO, &ZH).is_empty());
        assert!(!speed(2048, 4096, Duration::from_secs(1), &ZH).contains('{'));
    }

    #[test]
    fn paste_stays_visible_until_acknowledged_and_failures_stay_open() {
        let failure = Err("write failed".to_owned());
        assert_eq!(Phase::resolve(false, None, true), Phase::Connecting);
        assert_eq!(Phase::resolve(false, None, false), Phase::Running);
        assert_eq!(
            Phase::resolve(false, Some(&failure), false),
            Phase::Failed("write failed")
        );
        assert_eq!(
            Phase::resolve(true, Some(&failure), false),
            Phase::Cancelled
        );
        assert_eq!(Phase::resolve(false, Some(&Ok(())), false), Phase::Done);
        assert!(!Phase::Failed("disk").auto_closes());
        assert!(!Phase::Running.auto_closes());
        assert!(Phase::Done.auto_closes());
        assert!(Phase::Cancelled.auto_closes());
    }

    #[test]
    fn long_batches_and_unknown_totals_render_in_both_languages() {
        let ctx = Context::default();
        let _ = theme::install(&ctx);
        let names = vec!["file".repeat(80); 1500];
        for state in [
            Phase::Connecting,
            Phase::Running,
            Phase::Failed("disk"),
            Phase::Cancelled,
            Phase::Done,
        ] {
            for strings in [&ZH, &crate::gui::i18n::EN] {
                for bytes in [(0, 0), (128, 256), (256, 256)] {
                    let view = TransferView {
                        names: &names,
                        peer: "Studio",
                        bytes,
                        age: Duration::from_secs(1),
                        state,
                    };
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(320., 460.),
                        )),
                        ..Default::default()
                    };
                    let _ = ctx.run(input, |ctx| {
                        let mut expanded = true;
                        assert!(!view.show(ctx, strings, &mut expanded, &mut Page::default()));
                    });
                }
            }
        }
    }

    fn draw(
        window: &mut PasteWindow,
        ctx: &Context,
        s: &Strings,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, bool) {
        let mut keep = true;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(700., 520.),
            )),
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| keep &= window.show(ctx, s, "Studio"));
        (output, keep)
    }

    fn label_position(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
        output
            .shapes
            .iter()
            .find_map(|shape| {
                let egui::Shape::Text(t) = &shape.shape else {
                    return None;
                };
                t.galley
                    .text()
                    .ends_with(label)
                    .then(|| t.visual_bounding_rect().center())
            })
            .expect(label)
    }

    #[test]
    fn compact_progress_keeps_the_file_count_and_footer_in_the_window() {
        let ctx = Context::default();
        let _ = theme::install(&ctx);
        let names = vec!["archive".repeat(200); 18];
        for s in [&ZH, &crate::gui::i18n::EN] {
            for state in [
                Phase::Running,
                Phase::Failed(&"error ".repeat(250)),
                Phase::Connecting,
            ] {
                let details = TransferView {
                    names: &names,
                    peer: &names[0],
                    bytes: (26_000_000, 97_000_000),
                    age: Duration::from_secs(4),
                    state,
                };
                let frame = || {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(320., 240.),
                        )),
                        ..Default::default()
                    };
                    ctx.run(input, |ctx| {
                        let mut expanded = true;
                        let mut page = Page {
                            total: 2,
                            ..Default::default()
                        };
                        assert!(!details.show(ctx, s, &mut expanded, &mut page));
                    })
                };
                let _ = frame();
                let out = frame();
                let footer = if state.active() {
                    s.xfer_cancel
                } else {
                    s.xfer_close
                };
                for label in [
                    s.xfer_next,
                    footer,
                    &s.xfer_batch_count.replace("{n}", "18"),
                ] {
                    let pos = label_position(&out, label);
                    assert!(
                        (5.0..315.0).contains(&pos.x) && (5.0..235.0).contains(&pos.y),
                        "{label} {pos:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn simultaneous_offers_keep_stable_handles_and_permissions() {
        let mut list = Pastes::default();
        let first = FileTransfer::inline(vec!["same".into()], 3_000_000);
        let second = FileTransfer::inline(vec!["same".into()], 3_000_000);
        list.push(first.clone());
        list.items[0].expanded = true;
        let first_id = list.items[0].page.id;
        list.push(first.clone());
        list.push(second.clone());
        assert_eq!(list.items.len(), 2);
        assert!(list.items[0].expanded);
        assert_eq!(list.items[0].page.id, first_id);
        assert_ne!(list.items[1].page.id, first_id);
        assert_eq!(list.selected, 0);
        assert_eq!(list.waiting().count(), 0);
        list.cancel_all();
        assert!(first.cancelled() && second.cancelled());

        let retry = FileTransfer::inline(vec!["same".into()], 3_000_000);
        list.push(retry.clone());
        assert_eq!(list.items.len(), 1);
        assert_ne!(list.items[0].page.id, first_id);
        assert_eq!(list.items[0].task, retry);
        assert!(!retry.cancelled());
    }

    #[test]
    fn page_switch_and_close_only_affect_the_selected_paste() {
        for s in [&ZH, &crate::gui::i18n::EN] {
            let ctx = Context::default();
            let _ = theme::install(&ctx);
            let a = FileTransfer::inline(vec!["report".into(), "note".into()], 3_000_000);
            let b = FileTransfer::inline(vec!["photo".into()], 5_000_000);
            let mut list = Pastes::default();
            list.push(a.clone());
            list.push(b.clone());
            click_page(&ctx, &mut list, s, s.xfer_expand);
            click_page(&ctx, &mut list, s, s.xfer_next);
            assert_eq!(list.selected, 1);
            assert!(!list.items[1].expanded);
            click_page(&ctx, &mut list, s, s.xfer_cancel);
            assert!(!a.cancelled() && b.cancelled());
            click_page(&ctx, &mut list, s, s.xfer_close);
            assert_eq!(list.items.len(), 1);
            assert_eq!(list.selected, 0);
            assert!(list.items[0].expanded && !a.cancelled());
            list.cancel_all();
            click_page(&ctx, &mut list, s, s.xfer_close);
            assert!(list.items.is_empty());
            list.show(&ctx, s, "Studio");
        }
    }

    fn click_page(ctx: &Context, list: &mut Pastes, s: &Strings, label: &str) {
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(320., 240.),
                )),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| list.show(ctx, s, "Studio"))
        };
        let _ = frame(vec![]);
        let pos = label_position(&frame(vec![]), label);
        assert!(
            (5.0..315.0).contains(&pos.x) && (5.0..235.0).contains(&pos.y),
            "{label} {pos:?}"
        );
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = frame(vec![egui::Event::PointerMoved(pos), button(true)]);
        let _ = frame(vec![button(false)]);
    }

    fn click(window: &mut PasteWindow, ctx: &Context, s: &Strings, label: &str) -> bool {
        // 锚定窗口要先得到实际高度，展开/收起后的下一帧才位于最终位置。
        assert!(draw(window, ctx, s, vec![]).1);
        let (output, keep) = draw(window, ctx, s, vec![]);
        assert!(keep);
        let pos = label_position(&output, label);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        assert!(
            draw(
                window,
                ctx,
                s,
                vec![egui::Event::PointerMoved(pos), button(true)]
            )
            .1
        );
        draw(window, ctx, s, vec![button(false)]).1
    }

    #[test]
    fn batch_details_and_cancel_and_close_act_on_the_live_transfer() {
        for s in [&ZH, &crate::gui::i18n::EN] {
            let ctx = Context::default();
            let _ = theme::install(&ctx);
            let task = FileTransfer::inline(vec!["a".into(), "b".into()], 1024);
            let mut window = PasteWindow::new(task.clone());
            assert!(!window.expanded);
            assert!(click(&mut window, &ctx, s, s.xfer_expand));
            assert!(window.expanded);
            assert!(click(&mut window, &ctx, s, s.xfer_collapse));
            assert!(!window.expanded && !task.cancelled());
            assert!(click(&mut window, &ctx, s, s.xfer_cancel));
            assert!(task.cancelled());
            assert!(draw(&mut window, &ctx, s, vec![]).1);
            assert!(window.finished.is_some());
            assert!(!click(&mut window, &ctx, s, s.xfer_close));
        }
    }

    #[test]
    fn cancelled_single_file_closes_after_the_confirmation_interval() {
        let ctx = Context::default();
        let _ = theme::install(&ctx);
        let task = FileTransfer::inline(vec!["only".into()], 22);
        let mut window = PasteWindow::new(task.clone());
        assert!(draw(&mut window, &ctx, &ZH, vec![]).1);
        assert!(window.finished.is_none());
        task.cancel();
        assert!(draw(&mut window, &ctx, &ZH, vec![]).1);
        window.finished = Some(Instant::now() - Duration::from_secs(1));
        assert!(!draw(&mut window, &ctx, &ZH, vec![]).1);
    }
}
