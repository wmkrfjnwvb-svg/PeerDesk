//! 画质与模式调节，和帧率、尺寸共用观看窗口的显示菜单。

use super::{Strings, Viewer};
use crate::gui::picture::HostPicture;
use eframe::egui;
use peerdesk_core::policy::UsageMode;
use peerdesk_core::stats::ViewPictureStatus;
use peerdesk_core::view_picture::ViewPicture;

fn allows_mode(report: Option<ViewPictureStatus>, mode: UsageMode) -> bool {
    report.is_some_and(|r| mode == UsageMode::Design || r.host.mode == UsageMode::Everyday)
}

fn summary(report: ViewPictureStatus, choice: ViewPicture, s: &Strings) -> String {
    let name = |picture: ViewPicture| {
        format!(
            "{} · {}",
            HostPicture::label(picture.quality, s),
            HostPicture::mode_label(picture.mode, s)
        )
    };
    let mut line = s
        .picture_report
        .replace("{host}", &name(report.host))
        .replace("{active}", &name(report.effective))
        .replace(
            "{max}",
            &format!("{:.1}", f64::from(report.max_bps) / 1_000_000.0),
        );
    if report.request != choice {
        line.push('\n');
        line.push_str(s.picture_pending);
    }
    line
}

pub(super) fn show(ui: &mut egui::Ui, viewer: &Viewer, s: &Strings) {
    let stats = viewer.quality.as_ref().and_then(|q| q.host.as_ref());
    let report = stats
        .and_then(|host| host.view_picture)
        .filter(|_| viewer.established);
    let mut choice = viewer.handle.view_picture();
    let before = choice;
    ui.strong(s.host_quality);
    ui.horizontal_wrapped(|ui| {
        for (quality, _) in HostPicture::QUALITIES {
            let button = egui::Button::selectable(
                report.is_some() && choice.quality == quality,
                HostPicture::label(quality, s),
            );
            if ui
                .add_enabled(report.is_some_and(|r| r.host.allows(quality)), button)
                .clicked()
            {
                choice.quality = quality;
            }
        }
    });
    ui.separator();
    ui.strong(s.host_mode);
    ui.horizontal_wrapped(|ui| {
        for (mode, _) in HostPicture::MODES {
            let button = egui::Button::selectable(
                report.is_some_and(|r| {
                    if r.host.mode == UsageMode::Design {
                        mode == UsageMode::Design
                    } else {
                        mode == choice.mode
                    }
                }),
                HostPicture::mode_label(mode, s),
            );
            if ui.add_enabled(allows_mode(report, mode), button).clicked() {
                choice.mode = mode;
            }
        }
    });
    if choice != before {
        viewer.handle.set_view_picture(choice);
    }
    ui.separator();
    let line = match report {
        Some(r) => summary(r, choice, s),
        None if stats.is_none() && viewer.handle.frames().supports_view_fps() => {
            s.picture_pending.to_owned()
        }
        None => s.picture_unsupported.to_owned(),
    };
    ui.add(egui::Label::new(line).wrap());
    if report.is_some() {
        ui.add(egui::Label::new(egui::RichText::new(s.picture_session_hint).small()).wrap());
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
            let line = summary(report, ViewPicture::default(), s);
            assert!(line.contains(s.quality_hd) && line.contains(s.mode_design));
            assert!(line.contains("10.0 Mbps") && !line.contains(s.picture_pending));
            assert!(summary(report, applied, s).contains(s.picture_pending));
            assert!(!allows_mode(Some(report), UsageMode::Everyday));
            assert!(allows_mode(Some(report), UsageMode::Design));
            assert!(!allows_mode(None, UsageMode::Design));
        }
    }
}
