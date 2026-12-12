//! 画质与模式调节，和帧率、尺寸共用观看窗口的显示菜单。

use super::{options, Palette, Strings};
use crate::gui::picture::HostPicture;
use eframe::egui;
use peerdesk_core::policy::UsageMode;
use peerdesk_core::stats::{HostStats, ViewPictureStatus};
use peerdesk_core::view_picture::ViewPicture;

fn allows_mode(report: Option<ViewPictureStatus>, mode: UsageMode) -> bool {
    report.is_some_and(|r| mode == UsageMode::Design || r.host.mode == UsageMode::Everyday)
}

fn summary(
    report: ViewPictureStatus,
    choice: ViewPicture,
    s: &Strings,
) -> Vec<(&'static str, String)> {
    let name = |picture: ViewPicture| {
        format!(
            "{} · {}",
            HostPicture::label(picture.quality, s),
            HostPicture::mode_label(picture.mode, s)
        )
    };
    let mut rows = vec![
        (s.picture_host, name(report.host)),
        (s.picture_applied, name(report.effective)),
        (
            s.picture_budget,
            format!("{:.1} Mbps", f64::from(report.max_bps) / 1_000_000.0),
        ),
    ];
    if report.request != choice {
        rows.push((s.picture_pending, String::new()));
    }
    rows
}

fn report_row(ui: &mut egui::Ui, p: &Palette, field: &str, value: &str) {
    ui.horizontal_wrapped(|ui| {
        options::note(ui, p, field);
        if value.is_empty() {
            return;
        }
        let value = super::text(value, super::font::SMALL, super::Weight::Medium).color(p.ink);
        if ui.available_width() > 175.0 {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(value);
            });
        } else {
            ui.label(value);
        }
    });
}

pub(super) fn show(
    ui: &mut egui::Ui,
    p: &Palette,
    s: &Strings,
    stats: Option<&HostStats>,
    pending: bool,
    choice: &mut ViewPicture,
) {
    let report = stats.and_then(|host| host.view_picture);
    options::heading(ui, p, s.host_quality);
    let qualities = HostPicture::QUALITIES.map(|(value, _)| {
        (
            value,
            HostPicture::label(value, s).to_owned(),
            report.is_some_and(|r| r.host.allows(value)),
        )
    });
    if let Some(next) = options::grid(ui, p, &qualities, report.map(|_| choice.quality), 5) {
        choice.quality = next;
    }
    options::heading(ui, p, s.host_mode);
    let modes = HostPicture::MODES.map(|(value, _)| {
        (
            value,
            HostPicture::mode_label(value, s).to_owned(),
            allows_mode(report, value),
        )
    });
    let active = report.map(|r| {
        if r.host.mode == UsageMode::Design {
            UsageMode::Design
        } else {
            choice.mode
        }
    });
    if let Some(next) = options::grid(ui, p, &modes, active, 2) {
        choice.mode = next;
    }
    ui.separator();
    if let Some(applied) = report {
        for (field, value) in summary(applied, *choice, s) {
            report_row(ui, p, field, &value);
        }
        ui.add_space(super::space::S2);
        options::note(ui, p, s.picture_session_hint);
    } else if stats.is_none() && pending {
        options::note(ui, p, s.picture_pending);
    } else {
        options::note(ui, p, s.picture_unsupported);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::i18n::{EN, ZH};
    use peerdesk_core::policy::Quality;

    #[test]
    fn viewer_picture_menu_distinguishes_applied_pending_and_unsupported() {
        let applied = ViewPicture {
            quality: Quality::Hd,
            mode: UsageMode::Design,
        };
        let report = ViewPictureStatus {
            host: applied,
            request: ViewPicture::default(),
            effective: applied,
            max_bps: 10_000_000,
        };
        for s in [&ZH, &EN] {
            let describe = |selection| {
                summary(report, selection, s)
                    .into_iter()
                    .map(|(label, v)| format!("{label} {v}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let line = describe(ViewPicture::default());
            assert!(line.contains(s.quality_hd) && line.contains(s.mode_design));
            assert!(line.contains("10.0 Mbps") && !line.contains(s.picture_pending));
            assert!(describe(applied).contains(s.picture_pending));
            assert!(!allows_mode(Some(report), UsageMode::Everyday));
            assert!(allows_mode(Some(report), UsageMode::Design));
            assert!(!allows_mode(None, UsageMode::Design));
        }
    }
}
