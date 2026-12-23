//! 首页的双栏工作区、列表反馈和传输方向示意。只绘制，不接收输入。
use super::theme::{self, lerp, radius, size, space, Palette};
use eframe::egui::{self, vec2, Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind};

/// 只给本机信息铺一层底色。连接目标的表单保留普通输入框的背景和焦点颜色。
pub(super) fn host_fill(p: &Palette) -> Color32 {
    lerp(p.surface, p.accent.soft, 0.65)
}

/// 两栏只画一个边框。按当帧测量出的总高度绘制，错误提示出现或消失时没有一帧高差。
pub(super) fn workspace(rect: Rect, split: f32, p: &Palette) -> Shape {
    let mut left = rect;
    left.set_width(split);
    let corners = egui::CornerRadius {
        ne: 0,
        se: 0,
        ..radius::PANEL.into()
    };
    Shape::Vec(vec![
        Shape::rect_filled(rect, radius::PANEL, p.surface),
        Shape::rect_filled(left, corners, host_fill(p)),
        Shape::line_segment(
            [left.right_top(), left.right_bottom()],
            Stroke::new(size::LINE, p.line),
        ),
        Shape::rect_stroke(
            rect,
            radius::PANEL,
            Stroke::new(size::LINE, p.line),
            StrokeKind::Inside,
        ),
    ])
}

/// 悬停只调整背景，不改动设备行高度、图标位置和右键菜单热区。
pub(super) fn row_feedback(ui: &egui::Ui, p: &Palette, response: &egui::Response, hot: bool) {
    let active = theme::transition(ui, response.id.with("row-hover"), hot);
    let rect = response.rect.shrink2(vec2(space::S2, size::LINE));
    if active > 0. {
        let fill = if response.is_pointer_button_down_on() {
            p.accent.soft
        } else {
            p.row_hover
        };
        ui.painter()
            .rect_filled(rect, radius::CONTROL, lerp(p.surface, fill, active));
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius::CONTROL,
            Stroke::new(size::LINE_STRONG, p.ring),
            StrokeKind::Inside,
        );
    }
}

/// 两台设备之间的双向传输。与文件窗口共用系统图标，不加载插画纹理。
pub(super) fn transfer_path(painter: &Painter, origin: Pos2, p: &Palette) {
    let at = |x, y| origin + vec2(x, y);
    for (x, glyph) in [(32., theme::icon::MONITOR), (152., theme::icon::FOLDER)] {
        let center = at(x, 32.);
        painter.rect_filled(
            Rect::from_center_size(center, vec2(56., 56.)),
            radius::PANEL,
            p.accent.soft,
        );
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            glyph,
            theme::font_id(30., theme::Weight::Regular),
            p.link(),
        );
    }
    for sign in [-1.0_f32, 1.] {
        let stroke = Stroke::new(size::LINE_STRONG, p.link());
        let point = |x, y| at(92. + sign * x, 32. + sign * y);
        painter.line_segment([point(-19., -6.), point(19., -6.)], stroke);
        painter.add(Shape::line(
            vec![point(13., -12.), point(19., -6.), point(13., 0.)],
            stroke,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_credentials_keep_readable_contrast() {
        for palette in [Palette::LIGHT, Palette::DARK] {
            for fg in [palette.ink, palette.muted, palette.link()] {
                assert!(theme::contrast(fg, host_fill(&palette)) >= 4.5);
            }
        }
    }

    #[test]
    fn taller_form_immediately_extends_the_whole_workspace() {
        for h in [320., 378., 320.] {
            let rect = Rect::from_min_size(egui::pos2(14., 25.), vec2(764., h));
            let shape = workspace(rect, 374., &Palette::LIGHT);
            assert!(matches!(shape, Shape::Vec(shapes) if matches!(
                shapes.as_slice(), [Shape::Rect(main), Shape::Rect(left), Shape::LineSegment { points, .. }, Shape::Rect(outline)]
                if main.rect == rect && outline.rect == rect && left.rect.height() == h
                    && left.rect.width() == 374. && *points == [left.rect.right_top(),left.rect.right_bottom()]
            )));
        }
    }

    #[test]
    fn transfer_art_stays_in_its_slot_and_shows_both_directions() {
        for palette in [Palette::LIGHT, Palette::DARK] {
            let ctx = egui::Context::default();
            let _ = theme::install(&ctx);
            let slot = Rect::from_min_size(egui::pos2(30., 41.), vec2(184., 64.));
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                transfer_path(&ctx.debug_painter(), slot.min, &palette);
            });
            let mut arrows = Vec::new();
            let mut heads = 0;
            for clipped in output.shapes {
                assert!(slot.contains_rect(clipped.shape.visual_bounding_rect()));
                if let Shape::LineSegment {
                    points: [from, to],
                    stroke,
                } = clipped.shape
                {
                    assert_eq!(stroke.color, palette.link());
                    arrows.push(to.x > from.x);
                } else if matches!(clipped.shape, Shape::Path(_)) {
                    heads += 1;
                }
            }
            assert_eq!(heads, 2);
            arrows.sort_unstable();
            assert_eq!(arrows, [false, true]);
        }
    }

    /// 对比鼠标在设备列表扫过某一行和开启减少动画后的绘制指令。
    #[test]
    fn row_hover_only_changes_fill_and_respects_motion_preference() {
        for reduced in [false, true] {
            let ctx = egui::Context::default();
            let _ = theme::install(&ctx);
            if reduced {
                ctx.all_styles_mut(|style| style.animation_time = 0.);
            }
            let p = Palette::LIGHT;
            let expected = Rect::from_min_size(Pos2::ZERO, vec2(600., size::DEVICE_ROW));
            let draw = |hot| {
                let out = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            let (_, response) =
                                ui.allocate_exact_size(expected.size(), egui::Sense::click());
                            assert_eq!(response.rect, expected);
                            row_feedback(ui, &p, &response, hot);
                        });
                });
                out.shapes
                    .into_iter()
                    .find_map(|item| {
                        let Shape::Rect(r) = item.shape else {
                            return None;
                        };
                        (r.rect == expected.shrink2(vec2(space::S2, size::LINE))).then_some(r.fill)
                    })
                    .unwrap_or(p.surface)
            };
            assert_eq!(draw(false), p.surface);
            let path = |hot| (0..12).map(|_| draw(hot)).collect::<Vec<_>>();
            let incoming = path(true);
            let outgoing = path(false);
            if reduced {
                assert!(incoming.iter().all(|color| *color == p.row_hover));
                assert!(outgoing.iter().all(|color| *color == p.surface));
            } else {
                for colors in [incoming, outgoing] {
                    assert!(colors
                        .iter()
                        .any(|color| *color != p.row_hover && *color != p.surface));
                }
            }
            assert_eq!(draw(false), p.surface);
        }
    }
}
