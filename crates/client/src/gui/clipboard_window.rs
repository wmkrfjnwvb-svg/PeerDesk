//! 一次跨设备粘贴对应一个进度窗口。桌面文件提供器在后台等待，用户可以随时取消。
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Align2, Context, Layout, RichText};
use num_traits::ToPrimitive;
use peerdesk_net::clipsync::FileTransfer;

use super::files::{duration_text, size_text};
use super::i18n::Strings;
use super::theme::{font, icon, link_button, secondary_button, space, ControlSize, Palette};

#[derive(Debug)]
pub struct PasteWindow {
    pub task: FileTransfer,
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
            started: Instant::now(),
            expanded: false,
            finished: None,
        }
    }
    /// 返回是否保留窗口。完成后自动收起，失败时让用户读完原因再关。
    pub fn show(&mut self, ctx: &Context, s: &Strings, peer: &str) -> bool {
        let p = Palette::of(ctx);
        let result = self.task.result();
        let cancelled = self.task.cancelled();
        let active = result.is_none() && !cancelled;
        let (done, total) = self.task.bytes();
        let ratio = fraction(done, total);
        let names = self.task.names();
        let mut open = true;
        if cancelled || matches!(result, Some(Ok(()))) {
            if self.finished.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(900)
            {
                return false;
            }
        }
        ctx.request_repaint_after(Duration::from_millis(80));
        let summary = if cancelled {
            s.xfer_cancelled
        } else if let Some(end) = &result {
            if end.is_ok() {
                s.xfer_done
            } else {
                s.xfer_state_failed
            }
        } else {
            s.xfer_state_running
        };
        egui::Window::new(s.xfer_title)
            .id(egui::Id::new("clipboard-progress"))
            .title_bar(false)
            .resizable(false)
            .collapsible(false)
            .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(p.surface)
                    .corner_radius(14)
                    .inner_margin(20.),
            )
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 64.).clamp(220., 424.));
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(icon::ARROWS_LEFT_RIGHT)
                            .size(20.)
                            .color(p.accent.text),
                    );
                    ui.label(RichText::new(summary).size(17.).strong().color(p.ink));
                    if total > 0 && active {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{:.0}%", ratio * 100.))
                                    .size(17.)
                                    .strong()
                                    .color(p.accent.text),
                            );
                        });
                    }
                });
                ui.add_space(space::S8);
                let title = if self.task.needs_link() {
                    s.xfer_connecting.replace("{name}", peer)
                } else if names.len() > 1 {
                    s.xfer_and_more
                        .replace("{first}", names.first().map_or("", String::as_str))
                        .replace("{n}", &names.len().to_string())
                } else {
                    names.first().cloned().unwrap_or_default()
                };
                ui.add(
                    egui::Label::new(RichText::new(&title).size(font::BODY).color(p.ink))
                        .truncate(),
                )
                .on_hover_text(title);
                ui.add_space(space::S4);
                ui.add(
                    egui::ProgressBar::new(ratio)
                        .fill(p.accent.solid)
                        .desired_height(7.)
                        .corner_radius(4),
                );
                if total > 0 {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!("{} / {}", size_text(done), size_text(total)))
                                .size(font::SMALL)
                                .color(p.muted),
                        );
                        if active {
                            ui.label(
                                RichText::new(speed(done, total, self.started.elapsed(), s))
                                    .size(font::SMALL)
                                    .color(p.muted),
                            );
                        }
                    });
                }
                if let Some(Err(why)) = &result {
                    ui.colored_label(p.problem.text, why);
                }
                if self.expanded {
                    ui.add_space(space::S8);
                    egui::ScrollArea::vertical()
                        .max_height(144.)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for name in names {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(icon::FOLDER).color(p.muted));
                                    ui.add(egui::Label::new(name).truncate())
                                        .on_hover_text(name);
                                });
                            }
                        });
                }
                ui.add_space(space::S12);
                ui.horizontal(|ui| {
                    if names.len() > 1
                        && link_button(
                            ui,
                            &p,
                            if self.expanded {
                                s.xfer_collapse
                            } else {
                                s.xfer_expand
                            },
                        )
                        .clicked()
                    {
                        self.expanded = !self.expanded;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let action = if active { s.xfer_cancel } else { s.xfer_close };
                        if secondary_button(ui, &p, action, ControlSize::Small, true).clicked() {
                            if active {
                                self.task.cancel();
                            } else {
                                open = false;
                            }
                        }
                    });
                });
            });
        open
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
}
