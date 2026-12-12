//! 观看窗口的帧率选项。展示上次收到的调节上限，不能把刚选择的目标当成已生效。

use super::{Strings, Viewer};
use eframe::egui;
use peerdesk_core::stats::HostStats;
use peerdesk_core::view_fps::ViewFps;

fn available(choice: ViewFps, stats: Option<&HostStats>) -> bool {
    choice.cap().is_none_or(|cap| {
        stats
            .and_then(|s| s.view_fps)
            .is_some_and(|report| cap <= u32::from(report.host_cap))
    })
}

fn status_line(choice: ViewFps, stats: Option<&HostStats>, s: &Strings) -> String {
    let Some((cap, report)) = stats.and_then(|stats| stats.view_fps.map(|v| (stats.fps_cap, v)))
    else {
        return s.fps_pending.to_owned();
    };
    let mut line = s
        .fps_report
        .replace("{host}", &report.host_cap.to_string())
        .replace("{current}", &cap.to_string());
    if choice != report.request {
        line.push('\n');
        line.push_str(s.fps_pending);
    }
    line
}

pub(super) fn show(ui: &mut egui::Ui, viewer: &Viewer, s: &Strings) {
    let supported = viewer.handle.frames().supports_view_fps();
    let stats = viewer.quality.as_ref().and_then(|q| q.host.as_ref());
    let mut choice = if supported {
        viewer.handle.view_fps()
    } else {
        ViewFps::Adaptive
    };
    ui.strong(s.fps_limit);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for rate in ViewFps::ALL {
            let label = rate
                .cap()
                .map_or_else(|| s.fps_adaptive.to_owned(), |cap| cap.to_string());
            let button = egui::Button::selectable(choice == rate, label);
            if ui
                .add_enabled(supported && available(rate, stats), button)
                .clicked()
            {
                viewer.handle.set_view_fps(rate);
                choice = rate;
            }
        }
    });
    let status = if supported {
        status_line(choice, stats, s)
    } else {
        s.fps_unsupported.to_owned()
    };
    ui.add(egui::Label::new(egui::RichText::new(status).small()).wrap());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::i18n::{EN, ZH};
    use peerdesk_core::stats::ViewFpsStatus;

    #[test]
    fn viewer_fps_labels_use_the_last_report_and_distinguish_pending() {
        let stats = HostStats {
            fps_cap: 24,
            view_fps: Some(ViewFpsStatus {
                host_cap: 60,
                request: ViewFps::Fps30,
            }),
            ..HostStats::default()
        };
        for s in [&ZH, &EN] {
            let selected = ViewFps::Fps30;
            let summary = status_line(selected, Some(&stats), s);
            assert!(summary.contains("24") && summary.contains("60"));
            assert!(!summary.contains(s.fps_pending));
            assert!(status_line(ViewFps::Adaptive, Some(&stats), s).contains(s.fps_pending));
            assert_eq!(status_line(selected, None, s), s.fps_pending);
        }
        assert!(!available(ViewFps::Fps144, Some(&stats)));
        assert!(available(ViewFps::Fps30, Some(&stats)));
        assert!(available(ViewFps::Fps60, Some(&stats)));
        assert!(available(ViewFps::Adaptive, None));
        assert!(!available(ViewFps::Fps30, None));
    }
}
