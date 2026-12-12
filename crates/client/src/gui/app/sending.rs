//! 被控端画面设置。把当前模式与真正生效的帧率放在一处，保留日常模式的选择。
use super::{egui, muted, section_title, segmented, HostFrameRate, HostPicture, Palette, Strings};
use peerdesk_core::policy::UsageMode;

pub(super) fn controls(
    ui: &mut egui::Ui,
    p: &Palette,
    s: &Strings,
    picture: &mut HostPicture,
    rate: &mut HostFrameRate,
) {
    let modes = HostPicture::MODES.map(|(m, _)| (m, HostPicture::mode_label(m, s)));
    section_title(ui, s.host_mode, |ui| {
        segmented(ui, p, &mut picture.mode, &modes);
    });
    let _ = muted(ui, p, s.host_mode_hint);
    ui.separator();
    let qualities = HostPicture::QUALITIES.map(|(q, _)| (q, HostPicture::label(q, s)));
    section_title(ui, s.host_quality, |ui| {
        segmented(ui, p, &mut picture.quality, &qualities);
    });
    let _ = muted(ui, p, s.host_quality_hint);
    ui.separator();
    rate_choice(ui, p, s, picture.mode, rate);
}

fn rate_choice(
    ui: &mut egui::Ui,
    p: &Palette,
    s: &Strings,
    mode: UsageMode,
    rate: &mut HostFrameRate,
) {
    if mode == UsageMode::Design {
        section_title(ui, s.host_frame_rate, |ui| {
            let (target, policy) = rate.resolve(60);
            ui.label(format!(
                "{} fps",
                policy.with_mode(mode).sending_fps(target)
            ));
        });
        let _ = muted(ui, p, s.host_design_rate_hint);
    } else {
        section_title(ui, s.host_frame_rate, |ui| {
            egui::ComboBox::from_id_salt("host-frame-rate")
                .selected_text(rate.label(s))
                .show_ui(ui, |ui| {
                    for choice in HostFrameRate::ALL {
                        ui.selectable_value(rate, choice, choice.label(s));
                    }
                });
        });
        let _ = muted(ui, p, s.host_frame_rate_hint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::{
        i18n::{EN, ZH},
        theme,
    };
    use peerdesk_core::policy::Quality;

    struct Settings {
        ctx: egui::Context,
        picture: HostPicture,
        rate: HostFrameRate,
    }

    impl Settings {
        fn draw(&mut self, s: &Strings, events: Vec<egui::Event>) -> egui::FullOutput {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640., 350.),
                )),
                events,
                ..Default::default()
            };
            self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    controls(ui, &Palette::of(ctx), s, &mut self.picture, &mut self.rate);
                });
            })
        }

        fn position(&mut self, s: &Strings, label: &str) -> egui::Pos2 {
            self.draw(s, vec![])
                .shapes
                .iter()
                .find_map(|shape| {
                    let egui::Shape::Text(t) = &shape.shape else {
                        return None;
                    };
                    (t.galley.text() == label).then(|| t.visual_bounding_rect().center())
                })
                .unwrap_or_else(|| panic!("missing {label}"))
        }

        fn click(&mut self, s: &Strings, label: &str) {
            let pos = self.position(s, label);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.draw(s, vec![egui::Event::PointerMoved(pos), button(true)]);
            self.draw(s, vec![button(false)]);
        }
    }

    #[test]
    fn design_shows_its_limit_and_restores_the_saved_daily_rate() {
        for s in [&ZH, &EN] {
            let ctx = egui::Context::default();
            let _ = theme::install(&ctx);
            let mut view = Settings {
                ctx,
                picture: HostPicture::default(),
                rate: HostFrameRate::ALL[4],
            };
            view.click(s, s.mode_design);
            assert_eq!(view.picture.mode, UsageMode::Design);
            view.position(s, "30 fps");
            view.click(s, s.quality_original);
            assert_eq!(view.picture.quality, Quality::Original);
            view.click(s, s.mode_everyday);
            assert_eq!(view.picture.mode, UsageMode::Everyday);
            view.position(s, "240 fps");
            assert_eq!(view.picture.quality, Quality::Original);
        }
    }

    #[test]
    fn choosing_a_fixed_frame_rate_only_applies_in_everyday_mode() {
        for s in [&ZH, &EN] {
            let ctx = egui::Context::default();
            let _ = theme::install(&ctx);
            let mut view = Settings {
                ctx,
                picture: HostPicture::default(),
                rate: HostFrameRate::default(),
            };
            let automatic = view.rate.label(s);
            view.click(s, &automatic);
            view.draw(s, vec![]);
            assert!(egui::Popup::is_any_open(&view.ctx));
            assert_eq!(view.rate, HostFrameRate::default());
            view.click(s, "60 fps");
            assert!(!egui::Popup::is_any_open(&view.ctx));
            assert_eq!(view.rate.label(s), "60 fps");
            view.click(s, s.mode_design);
            view.position(s, "30 fps");
            view.click(s, s.mode_everyday);
            view.position(s, "60 fps");
            assert_eq!(view.rate.resolve(30).0, 60);
        }
    }
}
