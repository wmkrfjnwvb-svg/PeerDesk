//! 首帧前的观看窗口。事件决定文案，时钟只用于画连接线上的呼吸点。

use super::{route_name, space, text, ControlSize, Palette, Strings, ViewPhase, Weight};
use crate::gui::theme::{font, secondary_button_width};
use eframe::egui::{self, vec2, Rect, Stroke, StrokeKind, Ui};
use std::time::Duration;

fn headline(phase: &ViewPhase, selecting: bool, established: bool, s: &Strings) -> String {
    match phase {
        ViewPhase::Connecting if selecting => s.selecting_route.to_owned(),
        ViewPhase::Connected { .. } if established => s.waiting_frame.to_owned(),
        ViewPhase::Connected { .. } => s.session_handshake.to_owned(),
        ViewPhase::Connecting | ViewPhase::Reconnecting { .. } | ViewPhase::Ended { .. } => {
            phase.headline(s)
        }
    }
}

/// 两个屏幕和一条连接线。没有百分比，也不把动画计时当成探测结果。
fn devices(ui: &mut Ui, p: &Palette, elapsed: Duration) {
    let (rect, _) = ui.allocate_exact_size(vec2(196.0, 68.0), egui::Sense::hover());
    let center = rect.center() - vec2(0.0, 4.0);
    let draw = ui.painter();
    for x in [-64.0, 64.0] {
        let at = center + vec2(x, 0.0);
        let screen = Rect::from_center_size(at, vec2(54.0, 36.0));
        let outline = Stroke::new(2.0_f32, p.accent.text);
        draw.circle_filled(at, 30.0, p.accent.soft);
        draw.rect_filled(screen, 6, p.surface);
        draw.rect_stroke(screen, 6, outline, StrokeKind::Inside);
        let base = screen.center_bottom() + vec2(0.0, 7.0);
        draw.line_segment([screen.center_bottom(), base], outline);
        draw.line_segment([base - vec2(10.0, 0.0), base + vec2(10.0, 0.0)], outline);
    }
    let animate = ui.style().animation_time > 0.0;
    for step in [-2.0, -1.0, 0.0, 1.0, 2.0] {
        let intensity = if animate {
            0.5 + 0.5 * (elapsed.as_secs_f32() * 4.0 - step * 0.9).cos()
        } else {
            0.6
        };
        draw.circle_filled(
            center + vec2(step * 11.0, 0.0),
            2.0 + 1.5 * intensity,
            p.accent.solid.gamma_multiply(0.3 + 0.7 * intensity),
        );
    }
    if animate {
        ui.ctx().request_repaint_after(Duration::from_millis(66));
    }
}

/// 只返回取消意图，走观看窗口已有的关窗和文件传输确认流程。
pub(super) fn show(ui: &mut Ui, viewer: &super::Viewer, s: &Strings, p: &Palette) -> bool {
    let phase = &viewer.phase;
    let title = headline(phase, viewer.handle.selecting_route, viewer.established, s);
    let device = viewer.device_name();
    let caption = if phase.route().is_some() {
        format!("{}  ·  {device}", route_name(phase.route(), s))
    } else {
        device
    };
    let avail = ui.max_rect();
    let compact = avail.height() < 320.0;
    let height = if compact { 154.0 } else { 224.0 };
    let area = Rect::from_center_size(
        avail.center(),
        vec2((avail.width() - 32.0).clamp(1.0, 520.0), height),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(area)
            .layout(egui::Layout::top_down(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if !compact {
                devices(ui, p, viewer.started.elapsed());
                ui.add_space(space::S24);
            }
            let size = if compact { font::SUBTITLE } else { font::TITLE };
            ui.add(
                egui::Label::new(text(&title, size, Weight::Semibold).color(p.ink))
                    .wrap()
                    .selectable(false),
            );
            ui.add_space(space::S8);
            ui.add(
                egui::Label::new(text(&caption, font::BODY, Weight::Regular).color(p.muted))
                    .truncate()
                    .selectable(false),
            )
            .on_hover_text(&caption);
            ui.add_space(space::S24);
            secondary_button_width(ui, p, s.cancel, ControlSize::Large, true, 112.0).clicked()
        },
    )
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::i18n::{EN, ZH};
    use peerdesk_net::reason::Reason;
    use peerdesk_net::rendezvous::Path as Route;

    #[test]
    fn only_auto_dial_shows_route_selection() {
        for s in [&ZH, &EN] {
            let phase = ViewPhase::Connecting;
            assert_eq!(headline(&phase, true, false, s), s.selecting_route);
            assert_eq!(headline(&phase, false, false, s), s.connecting);
        }
    }

    #[test]
    fn waiting_for_frame_starts_after_handshake() {
        let phase = ViewPhase::Connected {
            peer: "ab".into(),
            remote: "127.0.0.1:1234".parse().unwrap(),
            route: Route::Relay,
            detail: String::new(),
        };
        for s in [&ZH, &EN] {
            assert_eq!(headline(&phase, true, false, s), s.session_handshake);
            assert_eq!(headline(&phase, true, true, s), s.waiting_frame);
            let retry = ViewPhase::Reconnecting {
                attempt: 2,
                why: "timed out".into(),
                reason: Reason::NetworkLost,
            };
            let message = headline(&retry, true, true, s);
            assert!(message.contains(s.reconnecting));
            assert!(message.contains("2/3"));
        }
    }
}
