//! 本机和远端截图共用同一坐标系：以实际拿到的那一帧左上角为原点，单位为像素。

use std::borrow::Cow;

pub(crate) use peerdesk_core::changes::Rect;
use peerdesk_core::screen::Screen;

const BAD_REGION: &str = "--region 需要 x,y,宽,高，坐标必须非负，宽高必须为正整数";

pub(crate) fn parse_region(text: &str) -> Result<Rect, &'static str> {
    let mut parts = text.split(',');
    let mut next = || {
        parts
            .next()
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or(BAD_REGION)
    };
    let rect = Rect::new(next()?, next()?, next()?, next()?);
    if parts.next().is_some()
        || rect.is_empty()
        || !Rect::whole((u16::MAX, u16::MAX)).contains(rect)
    {
        return Err(BAD_REGION);
    }
    Ok(rect)
}

/// 必须精确匹配。越界或缺帧时不保存任何图片，避免误交付整个桌面。
pub(crate) fn select(
    screen: Option<&Screen>,
    region: Option<Rect>,
) -> Result<Cow<'_, Screen>, &'static str> {
    let screen = screen.ok_or("未收到可用画面，无法截图")?;
    let full = Rect::whole((screen.width(), screen.height()));
    let rect = region.unwrap_or(full);
    if rect.is_empty() || !full.contains(rect) {
        return Err("截图区域超出实际画面，请检查坐标和尺寸");
    }
    if rect == full {
        return Ok(Cow::Borrowed(screen));
    }
    let mut cropped = Screen::new(rect.w, rect.h, 0);
    for row in 0..rect.h {
        cropped
            .row_mut(0, row, rect.w)
            .copy_from_slice(screen.row(rect.x, rect.y + row, rect.w));
    }
    Ok(Cow::Owned(cropped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_checks_dimensions_before_capture() {
        assert_eq!(parse_region("10,4,2,3"), Ok(Rect::new(10, 4, 2, 3)));
        for bad in [
            "",
            "1,2,3",
            "0,0,1,2,3",
            "1,1,0,1",
            "1,1,1,0",
            "1,,1,1",
            "-1,0,2,3",
            "65536,0,1,1",
            "65535,0,1,1",
            "0,65534,1,2",
        ] {
            assert!(parse_region(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn snapshot_exact_pixels_or_fail_never_fall_back_to_full_frame() {
        let image = Screen::from_pixels(4, 3, (1..=12).collect()).unwrap();
        let part = select(Some(&image), Some(Rect::new(2, 1, 2, 2))).unwrap();
        assert_eq!((part.width(), part.height()), (2, 2));
        assert_eq!(part.pixels(), &[7, 8, 11, 12]);
        assert_eq!(select(Some(&image), None).unwrap().as_ref(), &image);
        assert!(select(None, None).is_err());
        for bad in [
            Rect::new(1, 0, 4, 2),
            Rect::new(0, 2, 1, 2),
            Rect::new(1, 1, 1, 0),
        ] {
            assert!(select(Some(&image), Some(bad)).is_err());
        }
    }
}
