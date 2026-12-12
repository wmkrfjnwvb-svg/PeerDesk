//! 远程画面在窗口里的位置，以及本地指针位置到被控端坐标的换算。

use eframe::egui::{pos2, vec2, Pos2, Rect};
use num_traits::ToPrimitive;

/// 铺满窗口要放大、但最多放大这么多倍时，改按 1:1 显示（四周留一点边）。
///
/// 为什么（2026-12-05 实测：Windows 2240×1400 的画面在 Mac 上 2592×1524 像素的窗口里放大 1.09 倍）：
/// 放大一点点，字几乎没变大，可每个像素都被插值重新算了一遍，笔画变软。拿真实的代码页、中文网页、终端
/// 画面量（`docs/research/V1-display.md`），双线性放大 1.09 倍后边缘陡度只剩原来的 81%，
/// 再缩回原尺寸和原图只有 26–34 dB；1:1 一个像素都不变。放大 1.1 倍以内画面最多小 10%，换来字和被控端
/// 上一模一样。放得更大时字变大了有用，用锐一些的插值（见 `peerdesk_media::gl`）。
pub const ONE_TO_ONE_UP_TO: f32 = 1.1;

/// 画面在 `avail` 里显示的位置（单位是 egui 的点）。
///
/// 保持宽高比缩放到正好放进窗口（放大或缩小），居中；宽高比不同时只在一个方向留边。
/// 原来放得下时按 1:1 显示，结果在 Retina 屏上全屏时 1080p 的远程画面只占屏幕中间四分之一
/// （1920×1080 像素 = 960×540 点）。同类产品默认都是“适应窗口”。只放大一点点（不超过
/// [`ONE_TO_ONE_UP_TO`]）时例外，按 1:1。
/// `pixels_per_point` 是本地屏幕的缩放比例（物理像素每点）。
///
/// `original` 为真时按原始大小显示（一个远程像素对应一个屏幕物理像素，最清楚），
/// 放不下时才缩小。
///
/// 左上角对齐到物理像素：差半个像素，1:1 显示的每个像素也会被线性插值抹成相邻两个的平均。
#[must_use]
pub fn fit(avail: Rect, image: [u16; 2], pixels_per_point: f32, original: bool) -> Rect {
    let ppp = if pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    let native = vec2(f32::from(image[0]), f32::from(image[1])) / ppp;
    if native.x <= 0.0 || native.y <= 0.0 {
        return Rect::from_center_size(avail.center(), vec2(0.0, 0.0));
    }
    let fill = (avail.width() / native.x)
        .min(avail.height() / native.y)
        .max(0.0);
    let scale = if original || fill <= ONE_TO_ONE_UP_TO {
        fill.min(1.0)
    } else {
        fill
    };
    let size = native * scale;
    let min = ((avail.center() - size / 2.0) * ppp).round() / ppp;
    Rect::from_min_size(min, size)
}

/// 指针位置换算成被控端的归一化坐标（0..=65535）。在画面外时返回 `None`。
#[must_use]
pub fn normalize(pos: Pos2, picture: Rect) -> Option<(u16, u16)> {
    if !picture.contains(pos) || picture.width() <= 0.0 || picture.height() <= 0.0 {
        return None;
    }
    let axis = |offset: f32, size: f32| {
        (offset / size * 65535.0)
            .round()
            .clamp(0.0, 65535.0)
            .to_u16()
    };
    let x = axis(pos.x - picture.min.x, picture.width())?;
    let y = axis(pos.y - picture.min.y, picture.height())?;
    Some((x, y))
}

/// 被控端的归一化坐标换回本地位置（测试和光标提示用）。
#[must_use]
pub fn denormalize(x: u16, y: u16, picture: Rect) -> Pos2 {
    pos2(
        picture.min.x + f32::from(x) / 65535.0 * picture.width(),
        picture.min.y + f32::from(y) / 65535.0 * picture.height(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), vec2(w, h))
    }

    #[test]
    fn scales_up_to_fill_the_window() {
        // 窗口比画面大：放大到碰到一边（这里是高度），左右留边
        let r = fit(rect(0.0, 0.0, 2000.0, 1000.0), [1280, 720], 1.0, false);
        // 居中；左上角对齐到整像素，中心最多偏半个像素
        assert!(
            (r.height() - 1000.0).abs() < 0.01
                && (r.center() - pos2(1000.0, 500.0)).length() <= 0.5,
            "{r:?}"
        );
        // Retina（2 倍）全屏：1920×1080 的画面铺满 1512×850 点的屏幕宽度，不是只占中间一块
        // （屏幕比 16:9 略宽，所以高度铺满、左右各留不到 1 个点）
        let r = fit(rect(0.0, 0.0, 1512.0, 850.0), [1920, 1080], 2.0, false);
        assert!(
            (r.height() - 850.0).abs() < 0.01 && r.width() > 1510.0,
            "{r:?}"
        );
        // 缩放比例不合法时按 1 处理，结果一样
        let r = fit(rect(0.0, 0.0, 1512.0, 850.0), [1920, 1080], 0.0, false);
        assert!((r.height() - 850.0).abs() < 0.01);
    }

    #[test]
    fn original_size_is_one_to_one_until_it_does_not_fit() {
        // Retina（2 倍）：1920×1080 原始大小是 960×540 个点
        let r = fit(rect(0.0, 0.0, 1512.0, 850.0), [1920, 1080], 2.0, true);
        assert_eq!(r.size(), vec2(960.0, 540.0));
        // 放不下时照样缩小
        let r = fit(rect(0.0, 0.0, 640.0, 1000.0), [1280, 720], 1.0, true);
        assert_eq!(r.size(), vec2(640.0, 360.0));
    }

    #[test]
    fn a_slight_upscale_is_shown_one_to_one_on_whole_pixels() {
        // 2026-12-05 实测：2240×1400 的画面，Mac 窗口 2592×1524 像素（Retina 2 倍 = 1296×762 点），铺满要放大 1.09 倍
        let r = fit(rect(0.0, 30.0, 1296.0, 762.0), [2240, 1400], 2.0, false);
        assert_eq!(r.size(), vec2(1120.0, 700.0), "{r:?}");
        // 左上角落在整的物理像素上，画面正好 2240×1400 个物理像素
        let px = r.min * 2.0;
        assert_eq!(px, px.round(), "{r:?}");
        assert_eq!(r.size() * 2.0, vec2(2240.0, 1400.0));
        // 正好放大 1.1 倍还是 1:1；再大就铺满
        let r = fit(rect(0.0, 0.0, 1408.0, 792.0), [1280, 720], 1.0, false);
        assert_eq!(r, rect(64.0, 36.0, 1280.0, 720.0));
        let r = fit(rect(0.0, 0.0, 1420.0, 800.0), [1280, 720], 1.0, false);
        assert!(r.width() > 1410.0, "{r:?}");
        // 居中位置落在半个像素上时取整：1 倍屏上 101 宽的窗口放 100 宽的画面
        let r = fit(rect(0.0, 0.0, 101.0, 100.0), [100, 100], 1.0, false);
        assert_eq!(r.min, r.min.round(), "{r:?}");
        assert_eq!(r.size(), vec2(100.0, 100.0));
    }

    #[test]
    fn scales_down_keeping_the_aspect_ratio() {
        // 太宽：按宽度缩小，上下留黑边
        let r = fit(rect(0.0, 0.0, 640.0, 1000.0), [1280, 720], 1.0, false);
        assert_eq!(r, rect(0.0, 320.0, 640.0, 360.0));
        // 太高：按高度缩小，左右留黑边
        let r = fit(rect(10.0, 10.0, 2000.0, 360.0), [1280, 720], 1.0, false);
        assert_eq!(r, rect(690.0, 10.0, 640.0, 360.0));
        // 空画面
        assert_eq!(
            fit(rect(0.0, 0.0, 10.0, 10.0), [0, 720], 1.0, false).size(),
            vec2(0.0, 0.0)
        );
    }

    #[test]
    fn pointer_tracks_the_received_picture_across_stream_limits() {
        let window = rect(0.0, 0.0, 1200.0, 900.0);
        for limit in peerdesk_core::scale::ViewLimit::ALL {
            let size = peerdesk_core::scale::encode_size((2880, 1800), 1000, Some(limit.request()));
            for original in [true, false] {
                let picture = fit(window, [size.0, size.1], 2.0, original);
                assert_eq!(normalize(window.center(), picture), Some((32768, 32768)));
                assert_eq!(normalize(picture.max, picture), Some((65535, 65535)));
                assert_eq!(
                    normalize(window.center_top(), picture),
                    None,
                    "黑边不发点击"
                );
            }
        }
    }

    #[test]
    fn pointer_mapping() {
        let pic = rect(100.0, 50.0, 400.0, 200.0);
        assert_eq!(normalize(pos2(100.0, 50.0), pic), Some((0, 0)));
        assert_eq!(normalize(pos2(500.0, 250.0), pic), Some((65535, 65535)));
        assert_eq!(normalize(pos2(300.0, 150.0), pic), Some((32768, 32768)));
        assert_eq!(normalize(pos2(99.0, 60.0), pic), None);
        assert_eq!(normalize(pos2(200.0, 251.0), pic), None);
        assert_eq!(normalize(pos2(0.0, 0.0), rect(0.0, 0.0, 0.0, 0.0)), None);
        let (x, y) = normalize(pos2(123.0, 77.0), pic).unwrap();
        let back = denormalize(x, y, pic);
        assert!((back.x - 123.0).abs() < 0.01 && (back.y - 77.0).abs() < 0.01);
    }
}
