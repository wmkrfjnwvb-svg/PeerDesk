//! `peerdesk screen-check`：采集一帧屏幕，报告尺寸和耗时，可以存成 BMP 图片。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use peerdesk_core::screen::Screen;
use peerdesk_net::demo::to_bmp;
use peerdesk_platform::{
    check_permissions, displays, pixel, CaptureOptions, CaptureStats, DisplayInfo,
    PermissionStatus, PlatformError, ScreenCapture,
};

use crate::snapshot::{self, Failure};
use crate::{parse_number, usage_error, EXIT_FAILED, EXIT_OK};

struct Args {
    out: Option<PathBuf>,
    display: usize,
    region: Option<snapshot::Rect>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args {
        out: None,
        display: 0,
        region: None,
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--out" => parsed.out = Some(it.next().ok_or("--out 需要一个值")?.into()),
            "--display" => parsed.display = parse_number(flag, it.next())?,
            "--region" if parsed.region.is_none() => {
                parsed.region = Some(snapshot::parse_region(
                    it.next().ok_or("--region 需要一个值")?,
                )?);
            }
            other => return Err(format!("未知选项：{other}")),
        }
    }
    if parsed.region.is_some() && parsed.out.is_none() {
        return Err("--region 需要 --out 指定截图文件".into());
    }
    Ok(parsed)
}

/// 一次采集的结果。
struct Captured {
    screen: Screen,
    /// 从开始采集到拿到第一帧。
    first_frame: Duration,
    stats: CaptureStats,
}

/// 把结果写出来；给了 `out` 时存成 BMP。
fn report(
    displays: &[DisplayInfo],
    captured: &Captured,
    save: Option<&Path>,
    out: &mut dyn Write,
) -> u8 {
    for d in displays {
        let _ = writeln!(
            out,
            "显示器 {}{}：{}x{}，位置 ({}, {})，缩放 {}",
            d.index,
            if d.primary { "（主）" } else { "" },
            d.width,
            d.height,
            d.x,
            d.y,
            d.scale
        );
    }
    let s = &captured.screen;
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let _ = writeln!(out, "画面          {}x{}", s.width(), s.height());
    let _ = writeln!(
        out,
        "第一帧        {:.1} ms（含打开采集）",
        ms(captured.first_frame)
    );
    let _ = writeln!(
        out,
        "读取一帧      {:.1} ms（读出画面并转换格式）",
        ms(captured.stats.last_grab)
    );
    let luma = pixel::mean_luma(s);
    let _ = writeln!(out, "平均亮度      {luma}");
    if s.pixels().iter().all(|&p| p == 0) {
        let _ = writeln!(out, "警告：画面全黑，可能没有拿到真实的桌面内容。");
    }
    if let Some(path) = save {
        if let Err(e) = std::fs::write(path, to_bmp(s)) {
            let _ = writeln!(out, "错误：保存 {} 失败：{e}", path.display());
            return EXIT_FAILED;
        }
        let _ = writeln!(out, "已保存到 {}", path.display());
    }
    EXIT_OK
}

/// 缺少系统权限时告诉用户去哪里授权。
fn print_hints(status: PermissionStatus, out: &mut dyn Write) {
    for hint in status.hints() {
        let _ = writeln!(out, "{hint}");
    }
}

/// 打开采集，拿到第一帧就结束。
fn capture_once(opts: CaptureOptions) -> Result<Captured, PlatformError> {
    let started = Instant::now();
    let mut capture = ScreenCapture::open(opts)?;
    let first_frame = started.elapsed();
    Captured::from_frame(capture.snapshot(), first_frame, || capture.stats())
}

impl Captured {
    fn from_frame(
        screen: Option<Screen>,
        first_frame: Duration,
        stats: impl FnOnce() -> CaptureStats,
    ) -> Result<Self, PlatformError> {
        let screen = screen.ok_or_else(|| PlatformError::Os("没有采集到画面".into()))?;
        Ok(Self {
            screen,
            first_frame,
            stats: stats(),
        })
    }
}

/// `peerdesk screen-check`。
pub fn screen_check(args: &[String], out: &mut dyn Write) -> u8 {
    check_with(args, out, capture_once, displays)
}

fn check_with(
    args: &[String],
    out: &mut dyn Write,
    capture: fn(CaptureOptions) -> Result<Captured, PlatformError>,
    list_displays: fn() -> Vec<DisplayInfo>,
) -> u8 {
    if args.iter().any(|arg| arg == "--json") {
        let result = (|| {
            let values = snapshot::tool_args(args, "--json", &["--out", "--display", "--region"])?;
            let parsed = parse(&values).map_err(|_| Failure::Usage)?;
            let path = snapshot::output(parsed.out.as_deref())?;
            let display = parsed.display;
            let captured = capture(CaptureOptions {
                display,
                max_fps: 60,
            })
            .map_err(|_| Failure::Capture)?;
            snapshot::save_new(
                Some(&captured.screen),
                parsed.region,
                path,
                snapshot::Source::Display(display),
            )
        })();
        return snapshot::emit(out, result);
    }
    let parsed = match parse(args) {
        Ok(parsed) => parsed,
        Err(why) => return usage_error(out, &why),
    };
    let opts = CaptureOptions {
        display: parsed.display,
        max_fps: 60,
    };
    match capture(opts) {
        Ok(mut captured) => {
            if let Some(rect) = parsed.region {
                match snapshot::select(Some(&captured.screen), Some(rect)) {
                    Ok(image) => captured.screen = image.into_owned(),
                    Err(why) => {
                        let _ = writeln!(out, "错误：{why}");
                        return EXIT_FAILED;
                    }
                }
            }
            report(&list_displays(), &captured, parsed.out.as_deref(), out)
        }
        Err(e) => {
            let _ = writeln!(out, "错误：无法采集屏幕：{e}");
            print_hints(check_permissions(), out);
            EXIT_FAILED
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> (u8, String) {
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let mut out = Vec::new();
        let code = screen_check(&args, &mut out);
        (code, String::from_utf8(out).unwrap())
    }

    #[test]
    fn bad_arguments() {
        for bad in [
            vec!["--bogus"],
            vec!["--region", "0,0,1,1"],
            vec!["--out", "result.bmp", "--region"],
            vec!["--out", "result.bmp", "--region", "0,0,0,1"],
            vec!["--out"],
            vec!["--display"],
            vec!["--display", "x"],
        ] {
            assert_eq!(run(&bad).0, crate::EXIT_USAGE, "{bad:?}");
        }
    }

    #[test]
    fn permission_hints_are_printed() {
        let mut out = Vec::new();
        let denied = PermissionStatus {
            screen_capture: false,
            input_injection: true,
        };
        print_hints(denied, &mut out);
        assert!(String::from_utf8(out).unwrap().contains("屏幕与系统录音"));
    }

    #[test]
    fn missing_display_is_an_error() {
        let (code, text) = run(&["--display", "999"]);
        assert_eq!(code, EXIT_FAILED);
        assert!(text.contains("无法采集屏幕"), "{text}");
    }

    #[test]
    fn snapshot_json_local_uses_selected_display_and_sanitizes_errors() {
        fn fake(opts: CaptureOptions) -> Result<Captured, PlatformError> {
            assert_eq!(opts.display, 2);
            Err(PlatformError::Os("private".into()))
        }
        let args = ["--json", "--display", "2", "--out", "private.bmp"].map(str::to_owned);
        let mut out = Vec::new();
        assert_eq!(check_with(&args, &mut out, fake, Vec::new), EXIT_FAILED);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\"version\":1,\"ok\":false,\"error\":\"capture_failed\"}\n"
        );
        let mut out = Vec::new();
        assert_eq!(
            check_with(
                &["--json".into()],
                &mut out,
                |_| panic!("不应采集"),
                Vec::new
            ),
            crate::EXIT_USAGE
        );
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("invalid_arguments"));
    }

    #[test]
    fn captures_through_the_given_function() {
        fn fake(opts: CaptureOptions) -> Result<Captured, PlatformError> {
            assert_eq!(opts.display, 2);
            Ok(Captured {
                screen: Screen::new(3, 3, 0x0010_2030),
                first_frame: Duration::from_millis(5),
                stats: CaptureStats::default(),
            })
        }
        let args: Vec<String> = ["--display", "2"].iter().map(|s| (*s).to_owned()).collect();
        let mut out = Vec::new();
        assert_eq!(check_with(&args, &mut out, fake, Vec::new), EXIT_OK);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("画面          3x3"), "{text}");
    }

    #[test]
    fn screen_check_missing_frame_never_reports_a_successful_grab() {
        let result = Captured::from_frame(None, Duration::ZERO, || panic!("无画面不读取采集统计"));
        assert!(
            matches!(result,Err(PlatformError::Os(reason)) if reason.contains("没有采集到画面"))
        );
    }

    #[test]
    fn screen_check_region_is_exact_and_failures_do_not_replace_the_image() {
        fn frame(opts: CaptureOptions) -> Result<Captured, PlatformError> {
            assert_eq!((opts.display, opts.max_fps), (2, 60));
            Captured::from_frame(
                Some(Screen::from_pixels(3, 2, (1..=6).collect()).unwrap()),
                Duration::from_millis(11),
                CaptureStats::default,
            )
        }
        let dir = std::env::temp_dir().join(format!("peerdesk-crop-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let check = |path: &Path, region: &str, json: bool, out: &mut dyn Write| {
            let mut args = [
                "--display",
                "2",
                "--out",
                path.to_str().unwrap(),
                "--region",
                region,
            ]
            .map(str::to_owned)
            .to_vec();
            if json {
                args.push("--json".into());
            }
            check_with(&args, out, frame, Vec::new)
        };
        let path = dir.join("private.bmp");
        let mut out = Vec::new();
        assert_eq!(check(&path, "2,1,2,1", false, &mut out), EXIT_FAILED);
        assert!(String::from_utf8(out).unwrap().contains("超出实际画面"));
        assert!(!path.exists());
        let mut out = Vec::new();
        assert_eq!(check(&path, "1,1,2,1", false, &mut out), EXIT_OK);
        let report = String::from_utf8(out).unwrap();
        assert!(report.contains("2x1") && report.contains("11.0 ms"));
        let selected = to_bmp(&Screen::from_pixels(2, 1, vec![5, 6]).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), selected);

        let other = dir.join("other.bmp");
        let missing = dir.join("missing/private.bmp");
        for (file, region, why) in [
            (&path, "0,0,1,1", "output_exists"),
            (&other, "0,1,1,2", "region_out_of_bounds"),
            (&missing, "1,1,1,1", "write_failed"),
        ] {
            let mut out = Vec::new();
            assert_eq!(check(file, region, true, &mut out), EXIT_FAILED);
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&out).unwrap(),
                serde_json::json!({"version":1,"ok":false,"error":why})
            );
        }
        assert_eq!(std::fs::read(&path).unwrap(), selected);
        assert!(!other.exists());
        assert!(!missing.exists());
        let mut out = Vec::new();
        assert_eq!(check(&other, "1,1,2,1", true, &mut out), EXIT_OK);
        let info: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            info,
            serde_json::json!({
                "version":1,"ok":true,"source":"local","display":2,
                "frame_width":3,"frame_height":2,"x":1,"y":1,"width":2,"height":1,
                "format":"bmp","bytes":selected.len(),"all_black":false
            })
        );
        assert_eq!(std::fs::read(&other).unwrap(), selected);
        // 写完文件才发现 stdout 断开，不能向调用者报成功，也不能清除已写的文件。
        let saved = dir.join("saved.bmp");
        assert_eq!(
            check(&saved, "1,1,2,1", true, &mut &mut [][..]),
            EXIT_FAILED
        );
        assert_eq!(std::fs::read(saved).unwrap(), selected);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn report_prints_and_saves() {
        let display = DisplayInfo {
            index: 0,
            name: "test".into(),
            x: 0,
            y: 0,
            width: 4,
            height: 2,
            scale: 2.0,
            primary: true,
        };
        let other = DisplayInfo {
            index: 1,
            primary: false,
            ..display.clone()
        };
        let mut captured = Captured {
            screen: Screen::new(4, 2, 0x0080_8080),
            first_frame: Duration::from_millis(12),
            stats: CaptureStats {
                last_grab: Duration::from_micros(2500),
                ..CaptureStats::default()
            },
        };
        let path = std::env::temp_dir().join(format!("peerdesk-check-{}.bmp", std::process::id()));
        let mut out = Vec::new();
        let code = report(&[display, other], &captured, Some(&path), &mut out);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(code, EXIT_OK, "{text}");
        assert!(text.contains("显示器 0（主）：4x2"));
        assert!(text.contains("显示器 1："));
        assert!(text.contains("画面          4x2"));
        assert!(text.contains("第一帧        12.0 ms"));
        assert!(text.contains("读取一帧      2.5 ms"));
        assert!(!text.contains("全黑"));
        assert_eq!(std::fs::read(&path).unwrap(), to_bmp(&captured.screen));
        std::fs::remove_file(&path).unwrap();

        // 全黑的画面给出警告；存不下来时报错
        captured.screen = Screen::new(4, 2, 0);
        let bad = std::env::temp_dir().join("peerdesk-no-such-dir/x.bmp");
        let mut out = Vec::new();
        assert_eq!(report(&[], &captured, Some(&bad), &mut out), EXIT_FAILED);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("全黑"));
        assert!(text.contains("保存"));
        // 不保存
        assert_eq!(report(&[], &captured, None, &mut Vec::new()), EXIT_OK);
    }
}
