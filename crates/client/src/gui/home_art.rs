//! 首页本机卡片上的设备图，矢量绘制，跟随深浅模式和系统缩放。
use super::theme::{lerp, Palette};
use eframe::egui::{vec2, Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind};

/// 在设备码右侧留出的空白处画一台显示器和手机。图形不占输入事件。
pub(super) fn devices(painter: &Painter, top_right: Pos2, p: &Palette) {
    let at = |x: f32, y: f32| top_right + vec2(x - 126., y);
    let rect = |x, y, w, h| Rect::from_min_size(at(x, y), vec2(w, h));
    let blue = p.accent.solid;
    let tint = |weight| lerp(p.surface, blue, weight);
    let edge = tint(0.67);
    let glass = tint(0.08);
    let outline = Stroke::new(1.4_f32, edge);
    let panel = |r, radius: f32, color| {
        painter.rect_filled(r, radius, color);
        painter.rect_stroke(r, radius, outline, StrokeKind::Inside);
    };
    let shadow = |r| {
        painter.rect_filled(r, 7., blue.gamma_multiply(0.10));
    };
    painter.circle_filled(at(68., 54.), 46., blue.gamma_multiply(0.065));
    shadow(rect(13., 24., 91., 60.));
    painter.rect_filled(rect(46., 75., 14., 14.), 2., tint(0.2));
    painter.rect_filled(rect(34., 87., 38., 3.), 2., edge);
    panel(rect(7., 18., 92., 60.), 7., p.surface);
    painter.rect_filled(rect(12., 23., 82., 49.), 4., tint(0.17));
    let wallpaper = painter.with_clip_rect(rect(12., 23., 82., 49.).intersect(painter.clip_rect()));
    wallpaper.circle_filled(at(88., 74.), 50., tint(0.37));
    wallpaper.circle_filled(at(49., 92.), 41., tint(0.57));
    wallpaper.circle_filled(at(17., 99.), 42., tint(0.83));
    // 与桌面同一套配色的小屏，右下角压住大屏边框。
    shadow(rect(86., 48., 34., 57.));
    panel(rect(82., 43., 34., 58.), 6., glass);
    painter.rect_filled(rect(86., 51., 26., 41.), 3., tint(0.25));
    painter.rect_filled(rect(94., 46., 10., 1.6), 1., edge);
    painter.rect_filled(rect(94., 95., 10., 1.6), 1., edge);
    let arrow = |x: f32, y: f32, sign: f32, color: Color32| {
        let point = |dx: f32, dy: f32| at(x + sign * dx, y + sign * dy);
        painter.line_segment([point(-7., 0.), point(3., 0.)], Stroke::new(2.6_f32, color));
        painter.add(Shape::convex_polygon(
            vec![point(2., -4.), point(8., 0.), point(2., 4.)],
            color,
            Stroke::NONE,
        ));
    };
    arrow(58., 44., 1., Color32::WHITE);
    arrow(55., 54., -1., Color32::WHITE);
    painter.circle_filled(at(99., 73.), 6., blue);
    painter.circle_filled(at(99., 73.), 2.5, glass);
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
