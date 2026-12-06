//! 终端、文件管理窗口顶上的连接状态条（egui 接线）：画 [`super::launch::Banner`]。
//!
//! 点“终端”“文件”不再弹远程画面窗口，连接进度、密码不对、对方不在线、被拒绝都在这里说。
//! 逻辑（什么时候说、说什么）在 `launch.rs` 的 `banner`，这里只画控件，不计入覆盖率（要有窗口系统才能跑）。

use eframe::egui::{self, RichText};

use super::i18n::Strings;
use super::launch::{banner, Banner};
use super::state::ViewPhase;
use super::theme::{icon, notice, Palette, Signal};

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
                ui.horizontal_wrapped(|ui| {
                    if line.busy {
                        ui.add(egui::Spinner::new().size(14.0));
                    } else if line.signal == Signal::Problem {
                        ui.label(RichText::new(icon::WARNING).color(colors.solid));
                    }
                    ui.label(RichText::new(&line.text).color(colors.text));
                    if !line.fix.is_empty() {
                        ui.label(RichText::new(&line.fix).color(colors.text));
                    }
                    let label = if line.busy { s.cancel } else { s.close };
                    if ui.button(label).clicked() {
                        click = Some(if line.busy {
                            Click::Cancel
                        } else {
                            Click::Close
                        });
                    }
                    if !line.details.is_empty()
                        && ui
                            .small_button(icon::COPY)
                            .on_hover_text(&line.details)
                            .clicked()
                    {
                        ui.ctx().copy_text(line.details.clone());
                    }
                });
            });
        });
    click
}
