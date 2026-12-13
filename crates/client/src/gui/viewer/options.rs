//! 观看窗口中的显示调节。每次打开只读取当前会话的能力和最近回报。
//! 与用户点击分开，防止菜单刷新把旧端回退或主机限制写回本地偏好。

use super::{font, frame_rate, quality, space, text, Palette, Strings, Viewer, Weight};
use crate::gui::display_preferences::{Selection, Storage};
use crate::gui::theme::{self, radius, size};
use crate::gui::viewsize::Resolution;
use eframe::egui::{self, vec2, Stroke, Ui, WidgetInfo, WidgetType};
use peerdesk_core::{
    scale::ViewLimit, stats::HostStats, view_fps::ViewFps, view_picture::ViewPicture,
};

#[derive(Clone, Copy, PartialEq)]
struct Choices {
    fps: ViewFps,
    picture: ViewPicture,
    resolution: Resolution,
    original: bool,
}

impl Choices {
    fn selection(self) -> Selection {
        Selection {
            fps: self.fps,
            picture: self.picture,
            resolution: self.resolution,
        }
    }
}

struct Panel<'a> {
    storage: Storage,
    fps: bool,
    limits: bool,
    stats: Option<&'a HostStats>,
    size: [u16; 2],
    rates: Option<(usize, usize)>,
}

#[derive(Default)]
pub(super) struct MenuInput {
    // 关闭弹层的那次点击也只能留在本地。
    pub(super) local: bool,
    layer: Option<egui::LayerId>,
}

impl MenuInput {
    // 显示菜单里允许连续 Tab。其余按钮不留焦点，防止远程的空格和回车同时触发本地动作。
    pub(super) fn clear_unrelated_focus(&self, ctx: &egui::Context) {
        let Some(id) = ctx.memory(|m| m.focused()) else {
            return;
        };
        if !self
            .layer
            .is_some_and(|layer| ctx.read_response(id).is_some_and(|r| r.layer_id == layer))
        {
            ctx.memory_mut(|m| m.surrender_focus(id));
        }
    }

    // 显示设置与切屏共用一个菜单输入边界，包含打开、菜单外关闭和按键选择的那一帧。
    pub(super) fn popup(
        &mut self,
        ui: &Ui,
        button: &egui::Response,
        viewer: &mut Viewer,
        id: egui::Id,
        show: impl FnOnce(&mut Ui, &mut Viewer, egui::Vec2),
    ) {
        let ctx = ui.ctx();
        let menu = egui::Popup::menu(button)
            .id(id)
            .sense(egui::Sense::CLICK)
            .frame(egui::Frame::popup(ui.style()).inner_margin(theme::pad(space::S14, space::S14)))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        if !button.clicked() && !button.is_pointer_button_down_on() && !menu.is_open() {
            return;
        }
        self.local = true;
        if button.clicked() {
            viewer.display_anchor = menu.get_anchor_rect();
        }
        let menu = menu.anchor(viewer.display_anchor.unwrap_or(button.rect));
        if let Some(shown) = menu.show(|ui| show(ui, viewer, ctx.screen_rect().size())) {
            if egui::Popup::is_id_open(ctx, id) {
                let layer = shown.response.layer_id;
                ctx.memory_mut(|m| m.set_modal_layer(layer));
                self.layer = Some(layer);
            }
        }
    }
}

pub(super) fn show(ui: &mut Ui, viewer: &mut Viewer, s: &Strings, p: &Palette, screen: egui::Vec2) {
    let panel = Panel {
        storage: viewer.preferences.storage,
        fps: viewer.established && viewer.handle.frames().supports_view_fps(),
        limits: viewer.established && viewer.handle.frames().supports_view_limit(),
        stats: viewer
            .quality
            .as_ref()
            .and_then(|q| q.host.as_ref())
            .filter(|_| viewer.established),
        size: viewer.size,
        rates: (viewer.established && !viewer.size.contains(&0)).then(|| {
            (
                viewer.received,
                viewer.submissions.sample(std::time::Instant::now()),
            )
        }),
    };
    let before = Choices {
        fps: viewer.handle.view_fps(),
        picture: viewer.handle.view_picture(),
        resolution: viewer.resolution,
        original: viewer.original,
    };
    let mut picked = before;
    let retry = panel.render(ui, p, s, &mut picked, &mut viewer.quality_tab, screen);
    if viewer.established
        && (retry || before.selection() != picked.selection())
        && viewer.apply_display(picked.selection())
    {
        viewer.preferences.choose(picked.selection());
    }
    viewer.original = picked.original;
}

// 小窗口给工具条、边框和内边距留出余量，大窗口也只占一张设置卡的高度。
pub(super) fn panel_size(screen: egui::Vec2) -> egui::Vec2 {
    vec2(
        (screen.x - space::S16 * 2.0).clamp(1.0, 344.0),
        (screen.y - 80.).clamp(120., 460.),
    )
}

pub(super) fn scroll_gutter(ui: &mut Ui) -> f32 {
    // 为展开的浮动滚动条一次留足空间。若按出现动画逐帧扣减列宽，
    // 正文取整后会反过来撑宽弹层，贴右边时连页签都跟着晃动。
    let bar = &mut ui.spacing_mut().scroll;
    let gutter = bar.bar_width + bar.bar_outer_margin;
    bar.floating_allocated_width = 0.;
    gutter
}

impl Panel<'_> {
    fn render(
        &self,
        ui: &mut Ui,
        p: &Palette,
        s: &Strings,
        picked: &mut Choices,
        quality_tab: &mut bool,
        screen: egui::Vec2,
    ) -> bool {
        let panel = panel_size(screen);
        ui.set_width(panel.x);
        // 页签、待确认说明和回报都会改变正文高度。固定外框，只滚动分隔线以下的内容。
        ui.set_height(panel.y);
        ui.spacing_mut().item_spacing.y = space::S8;
        ui.horizontal_wrapped(|ui| {
            let _ = theme::segmented(
                ui,
                p,
                quality_tab,
                &[(false, s.display_tab), (true, s.quality_tab)],
            );
            let [w, h] = self.size;
            if w > 0 && h > 0 {
                let label = format!("{w} × {h}");
                // 这是上一幅实际解码尺寸，不能显示请求的上限。
                let value = text(&label, font::SMALL, Weight::Medium).color(p.muted);
                if ui.available_width() > 116.0 {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(value).on_hover_text(s.received_size);
                    });
                } else {
                    ui.label(value).on_hover_text(s.received_size);
                }
            }
        });
        ui.separator();
        let gutter = scroll_gutter(ui);
        let mut retry = false;
        egui::ScrollArea::vertical()
            .id_salt(("display-options", *quality_tab))
            .auto_shrink([false, false])
            .min_scrolled_height(size::CONTROL_SMALL)
            .animated(false)
            .show(ui, |ui| {
                ui.set_width((ui.available_width() - gutter).max(1.));
                if panel.y >= 260. {
                    retry = self.scope(ui, p, s, picked);
                }
                if *quality_tab {
                    quality::show(ui, p, s, self.stats, self.fps, &mut picked.picture);
                } else {
                    frame_rate::show(ui, p, s, self.stats, self.fps, self.rates, &mut picked.fps);
                    ui.separator();
                    self.resolution(ui, p, s, picked);
                }
                if panel.y < 260. {
                    retry = self.scope(ui, p, s, picked);
                }
            });
        retry
    }

    fn scope(&self, ui: &mut Ui, p: &Palette, s: &Strings, picked: &mut Choices) -> bool {
        let mut retry = false;
        ui.horizontal_wrapped(|ui| {
            let (label, color) = match self.storage {
                Storage::Device => (s.stream_per_device, p.muted),
                Storage::Session => (s.stream_session_only, p.muted),
                Storage::Unsaved => (s.stream_not_saved, p.problem.text),
            };
            ui.label(text(label, font::SMALL, Weight::Regular).color(color));
            if self.storage == Storage::Unsaved {
                retry = theme::link_button(ui, p, s.retry).clicked();
            }
            if picked.selection() != Selection::default()
                && theme::link_button(ui, p, s.stream_reset).clicked()
            {
                picked.fps = ViewFps::Adaptive;
                picked.picture = ViewPicture::default();
                picked.resolution = Resolution::Auto;
            }
        });
        retry
    }

    fn resolution(&self, ui: &mut Ui, p: &Palette, s: &Strings, picked: &mut Choices) {
        heading(ui, p, s.stream_resolution);
        let mut choices = vec![
            (Resolution::Auto, s.resolution_auto.to_owned(), true),
            (Resolution::Native, s.resolution_native.to_owned(), true),
        ];
        choices.extend(ViewLimit::ALL.map(|limit| {
            let (w, h) = limit.size();
            (Resolution::Limit(limit), format!("{w} × {h}"), self.limits)
        }));
        let active = picked.resolution.active(self.limits);
        if let Some(next) = grid(ui, p, &choices, Some(active), 2) {
            picked.resolution = next;
        }
        ui.horizontal(|ui| {
            let label = text(s.original_size, font::SMALL, Weight::Medium).color(p.ink);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let toggle = theme::toggle(ui, p, &mut picked.original, s.original_size, true);
                reveal_focus(&toggle);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Label::new(label).wrap().sense(egui::Sense::CLICK))
                        .clicked()
                    {
                        picked.original = !picked.original;
                    }
                });
            });
        });
        note(
            ui,
            p,
            if self.limits {
                s.resolution_hint
            } else {
                s.resolution_unsupported
            },
        );
    }
}

// 用键盘走到滚动区外的选项时让它立即可见。鼠标滚动时不抢回位置。
fn reveal_focus(response: &egui::Response) {
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
}

pub(super) fn heading(ui: &mut Ui, p: &Palette, label: &str) {
    ui.label(text(label, font::BODY, Weight::Semibold).color(p.ink));
}

pub(super) fn note(ui: &mut Ui, p: &Palette, label: &str) {
    ui.add(egui::Label::new(text(label, font::SMALL, Weight::Regular).color(p.muted)).wrap());
}

fn column_count(width: f32, required: f32, count: usize, limit: usize) -> usize {
    let fits = |n: usize| (width + space::S6) >= (required + space::S6) * n as f32;
    let n = (1..=count.min(limit)).rev().find(|&n| fits(n)).unwrap_or(1);
    // 六个档位分两行或三行，五个在窄窗口中排成三加二。
    if count == 5 && n == 4 {
        3
    } else {
        n
    }
}

pub(super) fn option_outline(ui: &Ui, p: &Palette, response: &egui::Response, preview: bool) {
    reveal_focus(response);
    if preview || response.hovered() || response.has_focus() {
        let edge = if response.has_focus() {
            size::LINE_STRONG
        } else {
            size::LINE
        };
        ui.painter().rect_stroke(
            response.rect,
            radius::CONTROL,
            Stroke::new(edge, p.ring),
            egui::StrokeKind::Inside,
        );
    }
}

pub(super) fn grid<T: Copy + Eq>(
    ui: &mut Ui,
    p: &Palette,
    options: &[(T, String, bool)],
    selected: Option<T>,
    limit: usize,
) -> Option<T> {
    let required = options
        .iter()
        .map(|(_, label, _)| {
            ui.painter()
                .layout_no_wrap(
                    label.clone(),
                    theme::font_id(font::SMALL, Weight::Semibold),
                    p.ink,
                )
                .size()
                .x
        })
        .fold(0.0, f32::max)
        + space::S16;
    let available = ui.available_width();
    let columns = column_count(available, required, options.len(), limit);
    let mut changed = None;
    for row in options.chunks(columns) {
        let width = ((available + space::S6) / row.len() as f32 - space::S6)
            .floor()
            .max(1.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S6;
            for (v, label, enabled) in row {
                let active = selected == Some(*v);
                let response = ui
                    .scope(|ui| {
                        if !enabled {
                            ui.disable();
                        }
                        let (ink, bg, edge) = if active {
                            (p.accent.text, p.accent.soft, p.accent.solid)
                        } else {
                            (p.ink, p.surface, p.line)
                        };
                        let button =
                            egui::Button::new(text(label, font::SMALL, Weight::Medium).color(ink))
                                .corner_radius(radius::CONTROL)
                                .fill(bg)
                                .stroke(Stroke::new(size::LINE, edge))
                                .truncate();
                        ui.add_sized(vec2(width, size::CONTROL_SMALL), button)
                    })
                    .inner;
                option_outline(ui, p, &response, false);
                response.widget_info(|| {
                    WidgetInfo::selected(WidgetType::RadioButton, *enabled, active, label)
                });
                if response.on_hover_text(label).clicked() && *enabled && !active {
                    changed = Some(*v);
                }
            }
        });
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::i18n::{EN, ZH};
    use egui::{pos2, Context, Event, Modifiers, PointerButton, RawInput, Rect};

    #[test]
    fn viewer_options_grid_retains_even_rows_and_fits_narrow_windows() {
        assert_eq!(column_count(344.0, 60.0, 5, 5), 5);
        assert_eq!(column_count(344.0, 68.0, 5, 5), 3);
        assert_eq!(column_count(282.0, 80.0, 6, 3), 3);
        assert_eq!(column_count(230.0, 84.0, 6, 3), 2);
        assert_eq!(column_count(100.0, 140.0, 6, 2), 1);
    }

    #[test]
    fn viewer_options_menu_never_overwrites_a_choice_on_an_old_peer() {
        let ctx = Context::default();
        let _ = theme::install(&ctx);
        let panel = Panel {
            storage: Storage::Session,
            fps: false,
            limits: false,
            stats: None,
            size: [3840, 2160],
            rates: None,
        };
        let before = Choices {
            fps: ViewFps::Fps144,
            picture: ViewPicture::default(),
            resolution: Resolution::Limit(ViewLimit::ALL[0]),
            original: true,
        };
        for (s, p) in [(&EN, Palette::DARK), (&ZH, Palette::LIGHT)] {
            for screen in [vec2(280.0, 260.0), vec2(960.0, 680.0)] {
                for mut quality in [true, false] {
                    let mut picked = before;
                    let input = RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), screen)),
                        ..Default::default()
                    };
                    let _ = ctx.run(input, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            panel.render(ui, &p, s, &mut picked, &mut quality, screen);
                            assert!(ui.min_rect().right() <= screen.x);
                            assert!(ui.min_rect().bottom() <= screen.y);
                        });
                    });
                    assert!(picked == before);
                }
            }
        }
    }

    #[test]
    fn viewer_options_grid_only_emits_enabled_changes() {
        let ctx = Context::default();
        let _ = theme::install(&ctx);
        let mut picked = None;
        let run = |events| {
            let mut result = None;
            let input = RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(340., 140.))),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    result = grid(
                        ui,
                        &Palette::LIGHT,
                        &[
                            (1, "30".into(), true),
                            (2, "60".into(), true),
                            (3, "144".into(), false),
                        ],
                        Some(1),
                        3,
                    );
                });
            });
            result
        };
        assert!(run(Vec::new()).is_none());
        for (x, expected) in [(52., None), (165., Some(2)), (280., None)] {
            let pos = pos2(x, 23.);
            for pressed in [true, false] {
                picked = run(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ]);
            }
            assert_eq!(picked, expected);
        }
    }
}
