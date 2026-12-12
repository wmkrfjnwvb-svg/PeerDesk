//! 首页本机凭据底图与传输页插图。仅绘制，不接收输入。
use super::theme::{lerp, radius, Palette};
use eframe::egui::{self, vec2, Color32, Painter, Pos2, Rect, Shape, Stroke};

/// 只用于本机卡片。状态标签沿用全局信号色，开关用白色轨道和深色滑块。
pub(super) fn host_palette(base: &Palette) -> Palette {
    let mut p = *base;
    p.ink = Color32::WHITE;
    p.muted = Color32::from_rgb(219, 235, 255);
    p.line = Color32::from_white_alpha(54);
    p.hover = Color32::from_rgb(32, 83, 166);
    p.track = Color32::from_rgb(12, 48, 115);
    p.ring = Color32::WHITE;
    p.surface = Color32::WHITE;
    p.line_strong = Color32::from_rgb(98, 132, 189);
    p.accent.text = Color32::WHITE;
    p.accent.solid = Color32::WHITE;
    p.on_accent = Color32::from_rgb(20, 84, 193);
    p
}

// 右侧三道弧形的光带。整张底图只在首次显示或切换配色时生成，不开动画定时器。
fn wallpaper(dark: bool) -> egui::ColorImage {
    const W: u16 = 384;
    const H: u16 = 256;
    let (deep, blue, light) = if dark {
        (
            Color32::from_rgb(11, 29, 62),
            Color32::from_rgb(22, 57, 115),
            Color32::from_rgb(24, 78, 162),
        )
    } else {
        (
            Color32::from_rgb(15, 44, 104),
            Color32::from_rgb(18, 74, 181),
            Color32::from_rgb(13, 91, 206),
        )
    };
    let mut pixels = Vec::with_capacity(usize::from(W) * usize::from(H));
    for row in 0..H {
        let y = f32::from(row) / f32::from(H - 1);
        for col in 0..W {
            let x = f32::from(col) / f32::from(W - 1);
            let base = lerp(deep, blue, (1. - y) * 0.48 + x * 0.52);
            let mut glow = x * x * 0.3;
            for (center, slope, strength) in
                [(0.92, 0.72, 0.70), (1.07, 0.77, 0.60), (1.22, 0.8, 0.78)]
            {
                let d = y - center + slope * x.powi(3);
                let edge = (0.5 + d * 150.).clamp(0., 1.);
                glow += strength * x * edge * (1. - d * 5.).max(0.);
            }
            pixels.push(lerp(base, light, glow));
        }
    }
    egui::ColorImage::new([W.into(), H.into()], pixels)
}

fn host_texture(ctx: &egui::Context, dark: bool) -> egui::TextureId {
    let key = egui::Id::new(("host-wallpaper", dark));
    if let Some(texture) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        return texture.id();
    }
    let texture = ctx.load_texture(
        "host-wallpaper",
        wallpaper(dark),
        egui::TextureOptions::LINEAR,
    );
    let id = texture.id();
    ctx.data_mut(|d| d.insert_temp(key, texture));
    id
}

pub(super) fn backdrop(ctx: &egui::Context, rect: Rect, dark: bool) -> Shape {
    let uv = Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.));
    Shape::Rect(
        egui::epaint::RectShape::filled(rect, radius::PANEL, Color32::WHITE)
            .with_texture(host_texture(ctx, dark), uv),
    )
}

/// 传输页的小插图。两张纸放进同一只文件夹，箭头与标题栏图标同向。
pub(super) fn folder(painter: &Painter, origin: Pos2, p: &Palette) {
    let at = |x, y| origin + vec2(x, y);
    let rect = |x, y, w, h| Rect::from_min_size(at(x, y), vec2(w, h));
    let blue = p.accent.solid;
    let tint = |weight| lerp(p.surface, blue, weight);
    painter.circle_filled(at(76., 65.), 63., tint(0.055));
    painter.rect_filled(rect(26., 36., 44., 28.), 7., tint(0.82));
    painter.rect_filled(rect(26., 43., 100., 64.), 8., tint(0.82));
    painter.rect_filled(rect(38., 32., 76., 57.), 5., tint(0.28));
    painter.rect_filled(rect(34., 39., 84., 46.), 4., tint(0.10));
    painter.rect_filled(rect(34., 47., 84., 46.), 4., p.surface);
    painter.rect_filled(rect(22., 57., 108., 51.), 8., blue);
    painter.rect_filled(rect(22., 57., 108., 25.), 8., tint(0.93));
    for sign in [-1.0_f32, 1.] {
        let white = Stroke::new(3.2_f32, p.on_accent);
        let point = |x, y| at(76. + sign * x, 82. + sign * y);
        painter.line_segment([point(-17., 7.), point(17., 7.)], white);
        painter.add(Shape::line(
            vec![point(10., 0.), point(17., 7.), point(10., 14.)],
            white,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::theme::contrast;

    #[test]
    fn local_credentials_remain_legible_over_the_entire_panel() {
        for base in [Palette::LIGHT, Palette::DARK] {
            let colors = host_palette(&base);
            for bg in wallpaper(base.dark).pixels {
                for fg in [colors.ink, colors.muted, colors.link()] {
                    assert!(contrast(fg, bg) >= 4.5, "{fg:?} on {bg:?}");
                }
            }
            for bg in [colors.hover, colors.track] {
                assert!(contrast(colors.muted, bg) >= 4.5);
            }
            assert!(contrast(colors.surface, colors.line_strong) >= 3.);
            assert!(contrast(colors.on_accent, colors.accent.solid) >= 3.);
        }
    }

    #[test]
    fn the_same_window_reuses_its_background_between_repaints() {
        let ctx = egui::Context::default();
        let day = host_texture(&ctx, false);
        assert_eq!(day, host_texture(&ctx, false));
        assert_ne!(day, host_texture(&ctx, true));
        assert_eq!(day, host_texture(&ctx, false));
    }

    #[test]
    fn background_fills_only_the_credential_panel_with_the_selected_texture() {
        let ctx = egui::Context::default();
        let bounds = Rect::from_min_size(egui::pos2(34., 15.), vec2(324., 208.));
        for dark in [false, true] {
            let shape = backdrop(&ctx, bounds, dark);
            assert!(matches!(shape, Shape::Rect(ref panel)
                if panel.rect == bounds
                && panel.brush.as_ref().is_some_and(|b|
                    b.fill_texture_id == host_texture(&ctx, dark)
                    && b.uv == Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)))));
        }
    }

    #[test]
    fn transfer_art_stays_in_its_slot_and_shows_both_directions() {
        for palette in [Palette::LIGHT, Palette::DARK] {
            let ctx = egui::Context::default();
            let slot = Rect::from_min_size(egui::pos2(30., 41.), vec2(152., 130.));
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                folder(&ctx.debug_painter(), slot.min, &palette);
            });
            let mut arrows = Vec::new();
            let mut heads = 0;
            for clipped in output.shapes {
                assert!(slot.contains_rect(clipped.shape.visual_bounding_rect()));
                match clipped.shape {
                    Shape::LineSegment {
                        points: [from, to],
                        stroke,
                    } => {
                        assert_eq!(stroke.color, palette.on_accent);
                        arrows.push(to.x > from.x);
                    }
                    Shape::Path(_) => heads += 1,
                    _ => {}
                }
            }
            assert_eq!(heads, 2);
            arrows.sort_unstable();
            assert_eq!(arrows, [false, true]);
        }
    }
}
