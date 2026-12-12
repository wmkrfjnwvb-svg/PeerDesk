//! 观看窗口的帧率选项。展示上次收到的调节上限，不能把刚选择的目标当成已生效。

use super::{options, Palette, Strings};
use eframe::egui;
use peerdesk_core::policy::UsageMode;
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
    let Some(HostStats {
        view_fps: Some(report),
        view_picture,
        fps_cap,
        ..
    }) = stats
    else {
        return s.fps_pending.to_owned();
    };
    // 高亮只代表本地选择。即使回报的请求与选择一致，调节上限仍可低于目标。
    let target = |rate: ViewFps| {
        rate.cap()
            .map_or_else(|| s.fps_adaptive.to_owned(), |n| format!("{n} fps"))
    };
    let confirmation = if choice == report.request {
        s.fps_confirmed.replace("{target}", &target(report.request))
    } else {
        s.fps_changing
            .replace("{selected}", &target(choice))
            .replace("{target}", &target(report.request))
    };
    let limits = if view_picture.is_some_and(|p| p.effective.mode == UsageMode::Design) {
        s.fps_design_report
    } else {
        s.fps_report
    };
    let limits = limits
        .replace("{host}", &report.host_cap.to_string())
        .replace("{current}", &fps_cap.to_string());
    format!("{confirmation}\n{limits}")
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
    use peerdesk_core::stats::{ViewFpsStatus, ViewPictureStatus};
    use peerdesk_core::view_picture::ViewPicture;

    #[test]
    fn high_rate_requests_show_both_the_selected_and_last_reported_targets() {
        let stats = HostStats {
            fps_cap: 72,
            view_fps: Some(ViewFpsStatus {
                host_cap: 360,
                request: ViewFps::Fps144,
            }),
            ..HostStats::default()
        };
        for (s, waiting, confirmed, reset) in [
            (
                &ZH,
                "待确认 240 fps · 上次确认目标 144 fps",
                "上次确认目标 360 fps",
                "待确认 自适应",
            ),
            (
                &EN,
                "Pending 240 fps · Last confirmed target 144 fps",
                "Last confirmed target 360 fps",
                "Pending Adaptive",
            ),
        ] {
            let first = status_line(ViewFps::Fps240, Some(&stats), s);
            assert!(first.contains(waiting) && first.contains("72 fps"));
            let next = status_line(ViewFps::Fps360, Some(&stats), s);
            assert!(!next.contains("240") && next.contains("144 fps"));
            assert!(!next.contains(confirmed));
            let latest = HostStats {
                view_fps: Some(ViewFpsStatus {
                    host_cap: 360,
                    request: ViewFps::Fps360,
                }),
                ..stats.clone()
            };
            assert!(status_line(ViewFps::Fps360, Some(&latest), s).contains(confirmed));
            let reverting = status_line(ViewFps::Adaptive, Some(&latest), s);
            assert!(reverting.contains(reset) && reverting.contains(confirmed));
        }
    }

    #[test]
    fn only_the_effective_picture_mode_can_label_the_host_limit_as_design() {
        let design = ViewPicture {
            mode: UsageMode::Design,
            ..ViewPicture::default()
        };
        let mut picture = ViewPictureStatus {
            host: ViewPicture::default(),
            request: design,
            effective: ViewPicture::default(),
            max_bps: 10_000_000,
        };
        let mut stats = HostStats {
            fps_cap: 30,
            view_fps: Some(ViewFpsStatus {
                host_cap: 30,
                request: ViewFps::Fps144,
            }),
            view_picture: Some(picture),
            ..HostStats::default()
        };
        for s in [&ZH, &EN] {
            assert!(!status_line(ViewFps::Fps144, Some(&stats), s).contains(s.mode_design));
        }
        picture.effective = design;
        stats.view_picture = Some(picture);
        stats.fps_cap = 24;
        for s in [&ZH, &EN] {
            let line = status_line(ViewFps::Fps144, Some(&stats), s);
            assert!(line.contains(s.mode_design) && line.contains("144 fps"));
            assert!(line.contains("30 fps") && line.contains("24 fps"));
            assert!(!available(ViewFps::Fps144, Some(&stats)));
        }
    }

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
            let pending = s
                .fps_changing
                .replace("{selected}", s.fps_adaptive)
                .replace("{target}", "30 fps");
            assert!(status_line(ViewFps::Adaptive, Some(&stats), s).contains(&pending));
            assert_eq!(status_line(selected, None, s), s.fps_pending);
        }
        assert!(!available(ViewFps::Fps144, Some(&stats)));
        assert!(available(ViewFps::Fps30, Some(&stats)));
        assert!(available(ViewFps::Fps60, Some(&stats)));
        assert!(available(ViewFps::Adaptive, None));
        assert!(!available(ViewFps::Fps30, None));
    }
}
