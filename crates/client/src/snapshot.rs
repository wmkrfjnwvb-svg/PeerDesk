//! 本机和远端截图共用同一坐标系：以实际拿到的那一帧左上角为原点，单位为像素。

use std::borrow::Cow;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::Path;

use peerdesk_net::demo::to_bmp;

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

/// 工具只接受显式列出的参数。解析失败也不能把参数或底层错误回显给调用方。
pub(crate) fn tool_args(
    args: &[String],
    marker: &str,
    allowed: &[&str],
) -> Result<Vec<String>, Failure> {
    let mut seen = std::collections::BTreeSet::new();
    let mut filtered = Vec::new();
    for arg in args {
        if arg.starts_with("--") {
            if !seen.insert(arg.as_str()) {
                return Err(Failure::Usage);
            }
            if arg == marker {
                continue;
            }
            if !allowed.contains(&arg.as_str()) {
                return Err(Failure::Usage);
            }
        }
        filtered.push(arg.clone());
    }
    if !seen.contains(marker) {
        return Err(Failure::Usage);
    }
    Ok(filtered)
}

pub(crate) fn output(path: Option<&Path>) -> Result<&Path, Failure> {
    path.filter(|p| {
        p.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("bmp"))
    })
    .ok_or(Failure::Usage)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    Usage,
    Capture,
    PinRequired,
    AuthRequired,
    PinMismatch,
    Session,
    NoFrame,
    Bounds,
    Exists,
    Write,
}

#[derive(Debug)]
pub(crate) enum Source {
    Display(usize),
    Remote,
}

#[derive(Debug)]
pub(crate) struct Saved {
    source: Source,
    frame: (u16, u16),
    area: Rect,
    bytes: usize,
    all_black: bool,
}

/// 工具模式只新建用户指定的文件，不截断旧截图或跟随同名符号链接。
pub(crate) fn save_new(
    frame: Option<&Screen>,
    region: Option<Rect>,
    path: &Path,
    source: Source,
) -> Result<Saved, Failure> {
    let screen = frame.ok_or(Failure::NoFrame)?;
    let image = select(frame, region).map_err(|_| Failure::Bounds)?;
    let size = (screen.width(), screen.height());
    let bmp = to_bmp(&image);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| {
        if e.kind() == ErrorKind::AlreadyExists {
            Failure::Exists
        } else {
            Failure::Write
        }
    })?;
    file.write_all(&bmp).map_err(|_| Failure::Write)?;
    Ok(Saved {
        source,
        frame: size,
        area: region.unwrap_or_else(|| Rect::whole(size)),
        bytes: bmp.len(),
        all_black: image.pixels().iter().all(|p| *p == 0),
    })
}

/// 只序列化固定枚举和数字，不包含路径、设备标识、凭据或原始错误。
pub(crate) fn emit(out: &mut dyn Write, result: Result<Saved, Failure>) -> u8 {
    let (reply, code) = match result {
        Ok(saved) => {
            let (source, display) = match saved.source {
                Source::Display(index) => ("local", index.to_string()),
                Source::Remote => ("remote", "null".into()),
            };
            let (fw, fh) = saved.frame;
            let Rect { x, y, w, h } = saved.area;
            let reply = format!(
                r#"{{"version":1,"ok":true,"source":"{source}","display":{display},"frame_width":{fw},"frame_height":{fh},"x":{x},"y":{y},"width":{w},"height":{h},"format":"bmp","bytes":{},"all_black":{}}}"#,
                saved.bytes, saved.all_black
            );
            (reply, crate::EXIT_OK)
        }
        Err(failure) => {
            let error = match failure {
                Failure::Usage => "invalid_arguments",
                Failure::Capture => "capture_failed",
                Failure::PinRequired => "pin_required",
                Failure::AuthRequired => "password_required",
                Failure::PinMismatch => "pin_mismatch",
                Failure::Session => "session_failed",
                Failure::NoFrame => "no_frame",
                Failure::Bounds => "region_out_of_bounds",
                Failure::Exists => "output_exists",
                Failure::Write => "write_failed",
            };
            let code = if failure == Failure::Usage {
                crate::EXIT_USAGE
            } else {
                crate::EXIT_FAILED
            };
            (
                format!(r#"{{"version":1,"ok":false,"error":"{error}"}}"#),
                code,
            )
        }
    };
    if writeln!(out, "{reply}").is_err() {
        crate::EXIT_FAILED
    } else {
        code
    }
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

#[cfg(test)]
mod tool_tests {
    use super::*;

    #[test]
    fn snapshot_json_options_require_explicit_outputs_and_no_hidden_switches() {
        let args = |s: &str| {
            tool_args(
                &s.split_whitespace().map(str::to_owned).collect::<Vec<_>>(),
                "--json",
                &["--out"],
            )
        };
        assert_eq!(
            args("--json --out image.bmp").unwrap(),
            ["--out", "image.bmp"]
        );
        for bad in [
            "--out example.bmp",
            "--json --json",
            "--json --out x.bmp --out y.bmp",
            "--json --send file",
            "--json --password secret",
            "--json --type-line private",
        ] {
            assert_eq!(args(bad), Err(Failure::Usage));
        }
        assert!(output(None).is_err());
        assert!(output(Some(Path::new("wrong.txt"))).is_err());
    }

    #[test]
    fn snapshot_json_missing_remote_frame_has_no_output_file() {
        let path =
            std::env::temp_dir().join(format!("peerdesk-no-frame-{}.bmp", std::process::id()));
        let mut out = Vec::new();
        let result = save_new(None, None, &path, Source::Remote);
        assert_eq!(emit(&mut out, result), crate::EXIT_FAILED);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&out).unwrap(),
            serde_json::json!({"version":1,"ok":false,"error":"no_frame"})
        );
        assert!(!path.exists());
    }

    #[test]
    fn snapshot_json_remote_identifies_unknown_display_and_black_pixels() {
        let mut out = Vec::new();
        let data = Saved {
            source: Source::Remote,
            frame: (1, 1),
            area: Rect::whole((1, 1)),
            bytes: 58,
            all_black: true,
        };
        assert_eq!(emit(&mut out, Ok(data)), crate::EXIT_OK);
        let reply = String::from_utf8(out).unwrap();
        assert!(reply.contains(r#""source":"remote","display":null"#));
        assert!(reply.contains(r#""all_black":true"#));
        let mut out = Vec::new();
        assert_eq!(
            emit(&mut out, Err(Failure::PinMismatch)),
            crate::EXIT_FAILED
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\"version\":1,\"ok\":false,\"error\":\"pin_mismatch\"}\n"
        );
    }

    #[test]
    fn snapshot_json_emits_only_saved_area_and_never_replaces_output() {
        let frame = Screen::from_pixels(3, 2, (1..=6).collect()).unwrap();
        let path = std::env::temp_dir().join(format!("private-{}.bmp", std::process::id()));
        let area = Rect::new(1, 1, 2, 1);
        let result = save_new(Some(&frame), Some(area), &path, Source::Display(2));
        let mut out = Vec::new();
        assert_eq!(emit(&mut out, result), crate::EXIT_OK);
        assert_eq!(String::from_utf8(out).unwrap(),
            "{\"version\":1,\"ok\":true,\"source\":\"local\",\"display\":2,\"frame_width\":3,\"frame_height\":2,\"x\":1,\"y\":1,\"width\":2,\"height\":1,\"format\":\"bmp\",\"bytes\":62,\"all_black\":false}\n");
        assert_eq!(
            save_new(Some(&frame), None, &path, Source::Remote).unwrap_err(),
            Failure::Exists
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            to_bmp(&Screen::from_pixels(2, 1, vec![5, 6]).unwrap())
        );
        std::fs::remove_file(&path).unwrap();
        for (image, rect, failure) in [
            (None, None, Failure::NoFrame),
            (Some(&frame), Some(Rect::new(1, 0, 3, 1)), Failure::Bounds),
        ] {
            assert_eq!(
                save_new(image, rect, &path, Source::Remote).unwrap_err(),
                failure
            );
            assert!(!path.exists());
        }
    }
}
