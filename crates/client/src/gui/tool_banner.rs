//! 终端、文件管理窗口顶上的连接状态条（egui 接线）：画 [`super::launch::Banner`]。
//!
//! 点“终端”“文件”不再弹远程画面窗口，连接进度、密码不对、对方不在线、被拒绝都在这里说。
//! 逻辑（什么时候说、说什么）在 `launch.rs` 的 `banner`，这里只画控件，不计入覆盖率（要有窗口系统才能跑）。

use eframe::egui::{self, RichText};

use super::i18n::Strings;
use super::launch::{banner, Banner};
use super::state::ViewPhase;
use super::theme::{
    font, icon, notice, quiet_icon, secondary_button, text, ControlSize, Palette, Signal, Weight,
};

/// 用户在状态条上点了什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    /// 取消正在连的（窗口随之关闭，连接断开）。
    Cancel,
    /// 关闭（没连上、或已经结束）。
    Close,
}

/// 画连接状态条；连上了没有东西可画，返回 `None`。
pub fn show(
    ui: &mut egui::Ui,
    p: &Palette,
    s: &'static Strings,
    phase: &ViewPhase,
    target: &str,
) -> Option<Click> {
    let line: Banner = banner(phase, target, s)?;
    let mut click = None;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            notice(ui, p, line.signal, |ui, colors| {
                ui.horizontal(|ui| {
                    if line.busy {
                        ui.add(egui::Spinner::new().size(font::ICON));
                    } else if line.signal == Signal::Problem {
                        ui.label(
                            RichText::new(icon::WARNING)
                                .size(font::ICON)
                                .color(colors.solid),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if line.busy { s.cancel } else { s.close };
                        if secondary_button(ui, p, label, ControlSize::Small, true).clicked() {
                            click = Some(if line.busy {
                                Click::Cancel
                            } else {
                                Click::Close
                            });
                        }
                        if !line.details.is_empty()
                            && quiet_icon(ui, p, icon::COPY, s.copy_details)
                                .on_hover_text(&line.details)
                                .clicked()
                        {
                            ui.ctx().copy_text(line.details.clone());
                        }
                        ui.vertical(|ui| {
                            if line.fix.is_empty() {
                                let height = ui.text_style_height(&egui::TextStyle::Body);
                                ui.add_space((ControlSize::Small.height() - height).max(0.) * 0.5);
                            }
                            ui.add(
                                egui::Label::new(
                                    text(&line.text, font::BODY, Weight::Semibold)
                                        .color(colors.text),
                                )
                                .wrap(),
                            );
                            if !line.fix.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&line.fix)
                                            .size(font::SMALL)
                                            .color(colors.text),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                    });
                });
            });
        });
    click
}
