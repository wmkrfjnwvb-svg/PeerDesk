//! Folio 阶段 0：离线测量工具（不是编码器，不产生码流）。
//!
//! 子命令（原始帧都从标准输入或文件读，由 ffmpeg 解出来）：
//! - `static 宽 高`：0a，静止画面每一帧是否和第一帧逐像素相同（输入 bgr0）。
//! - `analyze 宽 高 输出.csv`：0c/0d/0e 和文字类占比（输入 bgr0），每帧一行。
//! - `psnr 宽 高 源.yuv 解码.yuv 输出.csv`：对手编码器在“停下 0.5 秒时”文字区域的亮度 PSNR（输入 yuv420p）。
//!
//! 量法的定义都写在各函数的注释里，报告里的每个数都能对到这里的一段代码。

mod analyze;
mod psnr;

use std::io::{self, Read};

/// 读满一帧；流在帧边界结束返回 `Ok(false)`。
pub fn read_frame(r: &mut impl Read, buf: &mut [u8]) -> io::Result<bool> {
    let mut got = 0;
    while got < buf.len() {
        let n = r.read(buf.get_mut(got..).unwrap_or(&mut []))?;
        if n == 0 {
            return if got == 0 {
                Ok(false)
            } else {
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "帧不完整"))
            };
        }
        got += n;
    }
    Ok(true)
}

fn arg_usize(args: &[String], i: usize) -> Result<usize, String> {
    args.get(i)
        .ok_or_else(|| format!("缺第 {i} 个参数"))?
        .parse()
        .map_err(|e| format!("第 {i} 个参数不是数字：{e}"))
}

/// 0a：静止画面的每一帧和第一帧比，数出不同的帧和不同的像素。
fn run_static(w: usize, h: usize) -> io::Result<()> {
    let mut first = vec![0u8; w * h * 4];
    let mut cur = vec![0u8; w * h * 4];
    let mut stdin = io::stdin().lock();
    if !read_frame(&mut stdin, &mut first)? {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "没有帧"));
    }
    let (mut frames, mut bad_frames, mut bad_px_max) = (1u64, 0u64, 0u64);
    while read_frame(&mut stdin, &mut cur)? {
        frames += 1;
        let bad = first
            .chunks_exact(4)
            .zip(cur.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count() as u64;
        if bad > 0 {
            bad_frames += 1;
            bad_px_max = bad_px_max.max(bad);
        }
    }
    println!("frames={frames} differing_frames={bad_frames} max_differing_pixels={bad_px_max}");
    Ok(())
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(String::as_str).unwrap_or("");
    let w = arg_usize(&args, 2)?;
    let h = arg_usize(&args, 3)?;
    let path = |i: usize| args.get(i).cloned().ok_or_else(|| format!("缺第 {i} 个参数"));
    match cmd {
        "static" => run_static(w, h).map_err(|e| e.to_string()),
        "analyze" => analyze::run(w, h, &path(4)?).map_err(|e| e.to_string()),
        "psnr" => psnr::run(w, h, &path(4)?, &path(5)?, &path(6)?).map_err(|e| e.to_string()),
        other => Err(format!("未知子命令 {other:?}")),
    }
}
