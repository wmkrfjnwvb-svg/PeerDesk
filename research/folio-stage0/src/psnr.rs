//! 对手编码器的清晰度量尺：画面停下 0.5 秒时，刚变过的文字区域的亮度 PSNR。
//!
//! 定义：
//! - “停下”：源画面连续 15 帧（30 fps 下 0.5 秒）和前一帧完全相同。
//! - “一段变化”：上一次评估之后、这次停下之前所有变过的 16×16 格子。
//! - “文字格子”：源画面的亮度格子里，出现最多的那个值占 30% 以上，且不是纯色。
//! - 评估：在停下后的第 15 帧，对这段变化里的文字格子算解码亮度和源亮度的 PSNR。
//!
//! 只比亮度、所有编码器都用 4:2:0，这对对手有利（色度损失不计）。

use crate::read_frame;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};

const T: usize = 16;
const STOP_FRAMES: u32 = 15;

/// 亮度格子是不是文字类：众数占比 ≥ 30% 且不是纯色。
fn is_text_tile(y: &[u8], w: usize, h: usize, tx: usize, ty: usize) -> bool {
    let mut hist = [0u16; 256];
    let mut n = 0u32;
    for yy in (ty * T)..((ty + 1) * T).min(h) {
        for xx in (tx * T)..((tx + 1) * T).min(w) {
            if let Some(v) = y.get(yy * w + xx) {
                if let Some(c) = hist.get_mut(usize::from(*v)) {
                    *c += 1;
                }
                n += 1;
            }
        }
    }
    let mode = hist.iter().copied().max().unwrap_or(0);
    let distinct = hist.iter().filter(|c| **c > 0).count();
    distinct > 1 && u32::from(mode) * 10 >= n * 3
}

pub fn run(w: usize, h: usize, src: &str, dec: &str, out: &str) -> io::Result<()> {
    let fsz = w * h * 3 / 2;
    let (tw, th) = (w.div_ceil(T), h.div_ceil(T));
    let mut rs = BufReader::with_capacity(1 << 22, File::open(src)?);
    let mut rd = BufReader::with_capacity(1 << 22, File::open(dec)?);
    let mut o = BufWriter::new(File::create(out)?);
    writeln!(o, "kind,frame,pixels,psnr_y")?;
    let (mut s, mut d, mut prev) = (vec![0u8; fsz], vec![0u8; fsz], vec![0u8; fsz]);
    let mut episode = vec![false; tw * th];
    let mut pending = false;
    let mut still = 0u32;
    let mut frame = 0u64;
    while read_frame(&mut rs, &mut s)? && read_frame(&mut rd, &mut d)? {
        let mut changed_now = vec![false; tw * th];
        let mut any = false;
        if frame > 0 {
            // 亮度按格子比；色度变了但亮度没变的情况算整帧变（少见，保守处理）。
            for ty in 0..th {
                for tx in 0..tw {
                    let mut diff = false;
                    for yy in (ty * T)..((ty + 1) * T).min(h) {
                        let a = s.get(yy * w + tx * T..yy * w + ((tx + 1) * T).min(w));
                        let b = prev.get(yy * w + tx * T..yy * w + ((tx + 1) * T).min(w));
                        if a != b {
                            diff = true;
                            break;
                        }
                    }
                    if diff {
                        if let Some(c) = changed_now.get_mut(ty * tw + tx) {
                            *c = true;
                        }
                        any = true;
                    }
                }
            }
            if !any && s.get(w * h..) != prev.get(w * h..) {
                any = true;
                changed_now.iter_mut().for_each(|c| *c = true);
            }
        } else {
            any = true;
            changed_now.iter_mut().for_each(|c| *c = true);
        }
        if any {
            still = 0;
            pending = true;
            for (e, c) in episode.iter_mut().zip(&changed_now) {
                *e |= *c;
            }
            // 运动中的文字清晰度：这一帧变过的文字格子。
            let (sse, n) = sse_text(&s, &d, w, h, tw, &changed_now);
            writeln!(o, "moving,{frame},{n},{:.2}", psnr(sse, n))?;
        } else {
            still += 1;
            if pending && still == STOP_FRAMES {
                let (sse, n) = sse_text(&s, &d, w, h, tw, &episode);
                writeln!(o, "stop,{frame},{n},{:.2}", psnr(sse, n))?;
                episode.iter_mut().for_each(|e| *e = false);
                pending = false;
            }
        }
        std::mem::swap(&mut s, &mut prev);
        frame += 1;
    }
    o.flush()
}

fn psnr(sse: u64, n: u64) -> f64 {
    if n == 0 {
        return f64::NAN;
    }
    if sse == 0 {
        return 99.0;
    }
    10.0 * (255.0f64 * 255.0 * n as f64 / sse as f64).log10()
}

/// 选中的格子里属于文字类的那些，返回（平方误差和，像素数）。
fn sse_text(s: &[u8], d: &[u8], w: usize, h: usize, tw: usize, sel: &[bool]) -> (u64, u64) {
    let (mut sse, mut n) = (0u64, 0u64);
    for (i, on) in sel.iter().enumerate() {
        if !*on {
            continue;
        }
        let (tx, ty) = (i % tw, i / tw);
        if !is_text_tile(s, w, h, tx, ty) {
            continue;
        }
        for yy in (ty * T)..((ty + 1) * T).min(h) {
            for xx in (tx * T)..((tx + 1) * T).min(w) {
                let a = i64::from(s.get(yy * w + xx).copied().unwrap_or(0));
                let b = i64::from(d.get(yy * w + xx).copied().unwrap_or(0));
                sse += ((a - b) * (a - b)).unsigned_abs();
                n += 1;
            }
        }
    }
    (sse, n)
}
