//! 观看窗口的帧率选项。展示上次收到的调节上限，不能把刚选择的目标当成已生效。

use super::{options, Palette, Strings};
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

pub(super) fn show(
    ui: &mut egui::Ui,
    p: &Palette,
    s: &Strings,
    stats: Option<&HostStats>,
    supported: bool,
    rates: Option<(usize, usize)>,
    choice: &mut ViewFps,
) {
    ui.horizontal(|ui| {
        options::heading(ui, p, s.fps_limit);
        if let Some((received, submitted)) = rates {
            let label = |ui: &mut egui::Ui, template: &str, fps: usize| {
                let label = template.replace("{fps}", &fps.to_string());
                let value = super::text(label, super::font::SMALL, super::Weight::Medium);
                ui.label(value.color(p.muted))
                    .on_hover_text(s.fps_received_hint);
            };
            if ui.available_width() >= 220. {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    label(ui, s.fps_submitted, submitted);
                    label(ui, s.fps_received, received);
                });
            } else {
                ui.with_layout(egui::Layout::top_down(egui::Align::RIGHT), |ui| {
                    label(ui, s.fps_received, received);
                    label(ui, s.fps_submitted, submitted);
                });
            }
            // 静止后也要让最后一批帧滑出统计窗口。归零后不再额外唤醒界面。
            if received > 0 || submitted > 0 {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs(1));
            }
        }
    });
    let rates = ViewFps::ALL.map(|rate| {
        let label = rate
            .cap()
            .map_or_else(|| s.fps_adaptive.to_owned(), |cap| cap.to_string());
        (rate, label, supported && available(rate, stats))
    });
    let active = if supported {
        *choice
    } else {
        ViewFps::Adaptive
    };
    if let Some(rate) = options::grid(ui, p, &rates, Some(active), 3) {
        *choice = rate;
    }
    if supported {
        options::note(ui, p, &status_line(*choice, stats, s));
    } else {
        options::note(ui, p, s.fps_unsupported);
    }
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
