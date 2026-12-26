//! 一次跨设备粘贴对应一个进度窗口。桌面文件提供器在后台等待，用户可以随时取消。
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Align2, Context, Layout};
use num_traits::ToPrimitive;
use peerdesk_net::clipsync::FileTransfer;

use super::files::{duration_text, size_text, transfer_title};
use super::i18n::Strings;
use super::theme::{self, font, icon, link_button, space, text, Palette, SignalColors, Weight};

#[derive(Debug)]
pub struct PasteWindow {
    pub task: FileTransfer,
    started: Instant,
    expanded: bool,
    drawn: bool,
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
            started: Instant::now(),
            expanded: false,
            drawn: false,
            finished: None,
        }
    }
    /// 返回是否保留窗口。完成后自动收起，失败时让用户读完原因再关。
    pub fn show(&mut self, ctx: &Context, s: &Strings, peer: &str) -> bool {
        let result = self.task.result();
        let state = Phase::resolve(self.task.cancelled(), result.as_ref());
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
        let pressed = transfer.show(ctx, s, &mut self.expanded);
        if !self.drawn {
            self.drawn = true;
            self.task.note_progress_window(true);
        }
        if pressed {
            if !state.active() {
                return false;
            }
            self.task.cancel();
        }
        true
    }
}

// 也覆盖任务被替换、会话关闭。没有进入绘制的任务不记关闭。
impl Drop for PasteWindow {
    fn drop(&mut self) {
        if self.drawn {
            self.task.note_progress_window(false);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase<'a> {
    Running,
    Failed(&'a str),
    Done,
    Cancelled,
}

impl<'a> Phase<'a> {
    fn resolve(cancelled: bool, result: Option<&'a Result<(), String>>) -> Self {
        if cancelled {
            return Self::Cancelled;
        }
        match result {
            Some(Err(message)) => Self::Failed(message),
            Some(Ok(())) => Self::Done,
            None => Self::Running,
        }
    }

    fn active(self) -> bool {
        matches!(self, Self::Running)
    }
    fn auto_closes(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }

    fn appearance(self, p: &Palette, s: &Strings) -> (SignalColors, &'static str, &'static str) {
        match self {
            Self::Done => (p.direct, icon::CHECK_CIRCLE, s.xfer_done),
            Self::Failed(_) => (p.problem, icon::WARNING, s.xfer_state_failed),
            Self::Cancelled => (p.idle, icon::X_CIRCLE, s.xfer_cancelled),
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
    fn show(&self, ctx: &Context, s: &Strings, expanded: &mut bool) -> bool {
        let p = Palette::of(ctx);
        if self.state.active() || self.state.auto_closes() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let screen = ctx.screen_rect().size();
        let m = theme::DialogMetrics::for_size(screen);
        let mut pressed = false;
        egui::Window::new(s.xfer_title)
            .id(egui::Id::new(("clipboard-progress", ctx.viewport_id())))
            .title_bar(false)
            .resizable(false)
            .collapsible(false)
            .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .frame(m.frame(ctx, &p))
            .show(ctx, |ui| {
                ui.set_width(m.content_width(screen, 408.));
                ui.spacing_mut().item_spacing.y = m.gap * 0.5;
                self.header(ui, &p, s, m);
                // 文件列表单独虚拟滚动。长错误仅在详情区滚动，不挤走取消或关闭。
                let h = (screen.y - 304.).clamp(28., 140.);
                let list = if *expanded {
                    h + ui.spacing().item_spacing.y
                } else {
                    0.
                };
                let divider = if screen.y <= 260. { 0. } else { space::S12 };
                let fixed = 2. * (f32::from(m.padding) + m.button_height + m.gap)
                    + space::S16
                    + divider
                    + list;
                egui::ScrollArea::vertical()
                    .id_salt("clipboard-details")
                    .auto_shrink([false, true])
                    .min_scrolled_height(space::S28)
                    .max_height((screen.y - fixed).max(space::S28))
                    .show(ui, |ui| self.details(ui, &p, s, m));
                if *expanded {
                    ui.spacing_mut().interact_size.y = space::S24;
                    ui.spacing_mut().item_spacing.y = space::S4;
                    egui::ScrollArea::vertical()
                        .max_height(h)
                        .min_scrolled_height(space::S28)
                        .auto_shrink([false, true])
                        .show_rows(ui, space::S24, self.names.len(), |ui, range| {
                            for name in self.names.iter().skip(range.start).take(range.len()) {
                                ui.horizontal(|ui| {
                                    ui.set_height(space::S24);
                                    ui.label(
                                        text(icon::FILE, font::ICON, Weight::Regular)
                                            .color(p.muted),
                                    );
                                    ui.add(
                                        egui::Label::new(text(name, font::SMALL, Weight::Regular))
                                            .truncate(),
                                    )
                                    .on_hover_text(name);
                                });
                            }
                        });
                }
                if divider > 0. {
                    ui.separator();
                }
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
                        pressed = theme::secondary_button_width(
                            ui,
                            &p,
                            action,
                            m.control_size(),
                            true,
                            m.button_width,
                        )
                        .clicked();
                    });
                });
            });
        pressed
    }

    fn header(&self, ui: &mut egui::Ui, p: &Palette, s: &Strings, m: theme::DialogMetrics) {
        let (color, mark, summary) = self.state.appearance(p, s);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S12;
            let (tile, _) =
                ui.allocate_exact_size(egui::Vec2::splat(m.button_height), egui::Sense::hover());
            ui.painter().rect_filled(tile, 10., color.soft);
            ui.painter().text(
                tile.center(),
                Align2::CENTER_CENTER,
                mark,
                theme::font_id(font::ICON_LARGE, Weight::Regular),
                color.text,
            );
            ui.label(text(summary, m.title, Weight::Semibold).color(p.ink));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (done, total) = self.bytes;
                if self.state == Phase::Running && total > 0 {
                    let percent = (u128::from(done) * 100 / u128::from(total)).min(100);
                    ui.label(
                        text(format!("{percent}%"), m.title, Weight::Semibold).color(color.text),
                    );
                } else if self.state.active() {
                    ui.add(egui::Spinner::new().size(font::ICON).color(color.solid));
                }
            });
        });
    }

    fn details(&self, ui: &mut egui::Ui, p: &Palette, s: &Strings, m: theme::DialogMetrics) {
        let title = transfer_title(self.names, s);
        ui.add(egui::Label::new(text(&title, m.body, Weight::Medium)).truncate())
            .on_hover_text(format!("{} · {title}", self.peer));
        if let Phase::Failed(message) = self.state {
            let _ = ui.add(
                egui::Label::new(text(message, font::SMALL, Weight::Regular).color(p.problem.text))
                    .wrap(),
            );
            return;
        }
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
        let mut summary = format!("{} / {}", size_text(done), size_text(total));
        if self.state.active() && done < total {
            let rate = speed(done, total, self.age, s);
            if !rate.is_empty() {
                summary.push_str(if ui.available_width() < 320. {
                    "\n"
                } else {
                    "    "
                });
                summary.push_str(&rate);
            }
        }
        ui.add(egui::Label::new(text(summary, font::SMALL, Weight::Regular).color(p.muted)).wrap());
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
        assert_eq!(Phase::resolve(false, None), Phase::Running);
        assert_eq!(
            Phase::resolve(false, Some(&failure)),
            Phase::Failed("write failed")
        );
        assert_eq!(Phase::resolve(true, Some(&failure)), Phase::Cancelled);
        assert_eq!(Phase::resolve(false, Some(&Ok(()))), Phase::Done);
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
            Phase::Running,
            Phase::Failed("disk"),
            Phase::Cancelled,
            Phase::Done,
        ] {
            for strings in [&ZH, &crate::gui::i18n::EN] {
                for bytes in [(0, 0), (128, 256)] {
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
                        assert!(!view.show(ctx, strings, &mut expanded));
                    });
                }
            }
        }
    }

    #[test]
    fn compact_expanded_transfers_keep_cancel_and_close_visible() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320., 240.));
        let error = "Transfer failed. ".repeat(80);
        let names = vec!["Presentation.pdf".to_owned(); 15];
        for s in [&ZH, &crate::gui::i18n::EN] {
            for (state, action) in [
                (Phase::Failed(&error), s.xfer_close),
                (Phase::Running, s.xfer_cancel),
            ] {
                let ctx = Context::default();
                let _ = theme::install(&ctx);
                let view = TransferView {
                    names: &names,
                    peer: "Studio",
                    bytes: (100, 400),
                    age: Duration::from_secs(2),
                    state,
                };
                let mut expanded = true;
                let mut draw = || {
                    ctx.run(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ctx| {
                            assert!(!view.show(ctx, s, &mut expanded));
                        },
                    )
                };
                draw();
                draw();
                let output = draw();
                for label in [
                    action,
                    s.xfer_collapse,
                    state.appearance(&Palette::LIGHT, s).2,
                ] {
                    let visible = output.shapes.iter().any(|sh| {
                        let egui::Shape::Text(t) = &sh.shape else {
                            return false;
                        };
                        t.galley.text().ends_with(label)
                            && sh
                                .clip_rect
                                .intersect(screen)
                                .contains_rect(t.visual_bounding_rect())
                    });
                    assert!(visible, "missing {label}");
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

    fn click(window: &mut PasteWindow, ctx: &Context, s: &Strings, label: &str) -> bool {
        // 锚定窗口要先得到实际高度，展开/收起后的下一帧才位于最终位置。
        assert!(draw(window, ctx, s, vec![]).1);
        let (output, keep) = draw(window, ctx, s, vec![]);
        assert!(keep);
        let pos = output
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
            .expect(label);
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
            let task = FileTransfer::new(vec!["a".into(), "b".into()]);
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
        let task = FileTransfer::new(vec!["only".into()]);
        let mut window = PasteWindow::new(task.clone());
        assert!(!window.drawn);
        assert!(draw(&mut window, &ctx, &ZH, vec![]).1);
        assert!(window.drawn);
        assert!(window.finished.is_none());
        task.cancel();
        assert!(draw(&mut window, &ctx, &ZH, vec![]).1);
        window.finished = Some(Instant::now() - Duration::from_secs(1));
        assert!(!draw(&mut window, &ctx, &ZH, vec![]).1);
    }
}
