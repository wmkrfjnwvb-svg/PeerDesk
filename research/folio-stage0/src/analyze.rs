//! 0c / 0d / 0e 和“文字类占比”的测量。输入是 bgr0 原始帧，每帧输出一行 CSV。
//!
//! 每个变化的像素（和上一帧不同的像素；第 0 帧全部算变化）被分两次类：
//!
//! **内容类型**（回答“变化里有多少是文字/线条”，和怎么编码无关），按它所在的 16×16 格子：
//! - 纯色：格子里只有一种颜色；
//! - 文字/线条：出现最多的颜色占 30% 以上（有一个明确的底色）；
//! - 图像：其余（没有底色，自然图像、渐变、视频）。
//!
//! **能被什么精确解释**（0c），按优先级：
//! 1. 上一帧拷贝：被一个 16×16 块盖住，这个块和上一帧里某个位置的块逐像素相同（任意偏移）；
//! 2. 历史拷贝：同上，但那个块只在更早的帧里出现过；
//! 3. 底色填充：像素等于所在格子（或相邻格子）的底色；
//! 4. 字形块命中：像素属于一个墨迹连通块，这个块（含颜色）以前出现过；
//! 5. 字形块新增：连通块第一次出现；或者连通块有一部分已经被拷贝解释（滚动时从边缘露出的字），
//!    后者不进字典、不计入命中率，只为新露出的像素付费；
//!    （墨迹 = 不等于自己格子或相邻格子底色的像素；图像类格子自己没有底色）
//! 6. 线条：同一行连续 16 个以上同色、又不是底色的像素（滚动条、分隔线），
//!    以及宽超过 256 或高超过 128 像素的连通块（表格竖线、边框），按水平游程无损写出；
//! 7. 其他：过大的连通块里多数像素落在图像类格子的（照片、视频、渐变）。
//!
//! 块的查找是 rsync 式的：历史帧只登记对齐到格子的非纯色块，当前帧在每个像素偏移上算滚动哈希去查。
//! 匹配按 64 位哈希相等认定，没有再逐字节核对（碰撞概率可以忽略，但严格说是哈希相等）。
//!
//! **理想比特数**（0e）是按下面的模型算出来的，不是码流：
//! - 拷贝：每个矩形操作 64 bit；底色填充：每个矩形 48 bit；
//!   拷贝先认整块平移（上一帧匹配里出现最多的 8 个偏移，逐格核对），再认零散匹配（同一来源和偏移至少 4 个块）；
//! - 线条：游程字节进 zstd-19 流的实际输出字节；
//! - 字形块命中：自适应上下文模型的 −log2(概率)（以同一行前一个块为上下文，回退到无上下文），
//!   位置用行内间距和行内高度差的自适应模型，行首 22 bit；
//! - 字形块新增：逃逸代价加位图字节（按列写出，见代码注释；进跨帧连续的 zstd-19 流，取实际输出字节）；
//! - 其他：格子像素做左邻预测后进 zstd-9 流的实际输出字节，加每个矩形 48 bit。
//!
//! 字形块的身份包含墨迹颜色和底色（同一个字换颜色算新块），这是保守的。

use crate::read_frame;
use std::collections::HashMap;
use std::fs::File;
use std::hash::{BuildHasherDefault, Hasher};
use std::io::{self, BufWriter, Write};

const T: usize = 16;
/// 字形块的最大尺寸。2 倍缩放下粘连成词的块宽度常超过 96 像素，所以宽度放到 256。
const MAX_BLOB_W: usize = 256;
const MAX_BLOB_H: usize = 128;
const SENT: u32 = 0xFFFF_FFFF;
const TYPE_FLAT: u8 = 0;
const TYPE_TEXT: u8 = 1;
const TYPE_IMG: u8 = 2;

/// 键本身已经是哈希，不再算一遍。
#[derive(Default)]
struct IdHasher(u64);
impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, b: &[u8]) {
        for &x in b {
            self.0 = self.0.rotate_left(8) ^ u64::from(x);
        }
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = v;
    }
    fn write_u32(&mut self, v: u32) {
        self.0 = fmix(u64::from(v));
    }
    fn write_i32(&mut self, v: i32) {
        self.0 = fmix(v as u64);
    }
}
type IdMap<K, V> = HashMap<K, V, BuildHasherDefault<IdHasher>>;

fn fmix(mut k: u64) -> u64 {
    k ^= k >> 33;
    k = k.wrapping_mul(0xff51_afd7_ed55_8ccd);
    k ^= k >> 33;
    k = k.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    k ^ (k >> 33)
}

fn pv(p: u32) -> u64 {
    (u64::from(p) ^ 0x5bd1_e995_1234_5678).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

const P: u64 = 0x0000_0100_0000_01B3;
const Q: u64 = 0xD6E8_FEB8_6659_FD93;

/// 每个像素位置上 16×16 块的滚动哈希（位置是块的左上角）。
fn block_hashes(px: &[u32], w: usize, h: usize, rowh: &mut [u64], bh: &mut [u64]) {
    let p16 = P.wrapping_pow(16);
    let q16 = Q.wrapping_pow(16);
    for y in 0..h {
        let row = &px[y * w..(y + 1) * w];
        let mut hs = 0u64;
        for &p in &row[..T] {
            hs = hs.wrapping_mul(P).wrapping_add(pv(p));
        }
        rowh[y * w] = hs;
        for x in 1..=w - T {
            hs = hs
                .wrapping_mul(P)
                .wrapping_add(pv(row[x + T - 1]))
                .wrapping_sub(pv(row[x - 1]).wrapping_mul(p16));
            rowh[y * w + x] = hs;
        }
    }
    let mut col = vec![0u64; w];
    for y in 0..T {
        for x in 0..=w - T {
            col[x] = col[x].wrapping_mul(Q).wrapping_add(rowh[y * w + x]);
        }
    }
    bh[..=w - T].copy_from_slice(&col[..=w - T]);
    for y in 1..=h - T {
        for x in 0..=w - T {
            col[x] = col[x]
                .wrapping_mul(Q)
                .wrapping_add(rowh[(y + T - 1) * w + x])
                .wrapping_sub(rowh[(y - 1) * w + x].wrapping_mul(q16));
        }
        bh[y * w..y * w + w - T + 1].copy_from_slice(&col[..=w - T]);
    }
}

#[derive(Clone, Copy)]
struct TileStat {
    mode: u32,
    kind: u8,
}

fn tile_stat(px: &[u32], w: usize, h: usize, tx: usize, ty: usize) -> TileStat {
    let mut v = [0u32; T * T];
    let mut n = 0;
    for y in (ty * T)..((ty + 1) * T).min(h) {
        for x in (tx * T)..((tx + 1) * T).min(w) {
            v[n] = px[y * w + x];
            n += 1;
        }
    }
    let v = &mut v[..n];
    v.sort_unstable();
    let (mut mode, mut best, mut run, mut distinct) = (v[0], 0usize, 0usize, 0usize);
    for i in 0..n {
        if i > 0 && v[i] == v[i - 1] {
            run += 1;
        } else {
            run = 1;
            distinct += 1;
        }
        if run > best {
            best = run;
            mode = v[i];
        }
    }
    let kind = if distinct == 1 {
        TYPE_FLAT
    } else if best * 10 >= n * 3 {
        TYPE_TEXT
    } else {
        TYPE_IMG
    };
    TileStat { mode, kind }
}

/// 自适应频率模型（PPM-C 的逃逸估计）：见过的符号代价 −log2(c/(n+d))，逃逸 −log2(d/(n+d))。
#[derive(Default)]
struct Model {
    counts: IdMap<u32, u32>,
    total: u32,
}
impl Model {
    fn cost(&self, s: u32) -> Option<f64> {
        let c = *self.counts.get(&s)?;
        let d = self.counts.len() as f64;
        Some(-(f64::from(c) / (f64::from(self.total) + d)).log2())
    }
    fn esc(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        let d = self.counts.len() as f64;
        -(d / (f64::from(self.total) + d)).log2()
    }
    fn add(&mut self, s: u32) {
        *self.counts.entry(s).or_insert(0) += 1;
        self.total += 1;
    }
    /// 编一个整数值（间距之类）：没见过的值逃逸后按 12 bit 原样发。
    fn cost_value(&mut self, s: u32) -> f64 {
        let c = self.cost(s).unwrap_or_else(|| self.esc() + 12.0);
        self.add(s);
        c
    }
}

struct Count(u64);
impl Write for Count {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0 += b.len() as u64;
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 跨帧连续的 zstd 流，每帧冲刷一次，返回这一帧实际多出来的字节数。
struct Stream {
    enc: zstd::stream::write::Encoder<'static, Count>,
    last: u64,
}
impl Stream {
    fn new(level: i32) -> io::Result<Self> {
        let mut enc = zstd::stream::write::Encoder::new(Count(0), level)?;
        enc.window_log(26)?;
        Ok(Self { enc, last: 0 })
    }
    fn push(&mut self, data: &[u8]) -> io::Result<u64> {
        if data.is_empty() {
            return Ok(0);
        }
        self.enc.write_all(data)?;
        self.enc.flush()?;
        let now = self.enc.get_ref().0;
        let d = now - self.last;
        self.last = now;
        Ok(d)
    }
}

/// 把格子标签图数成矩形操作数：同一行里标签相同的连续格子是一段；和上一行完全相同的段不另计。
fn count_rects(labels: &[u64], tw: usize, th: usize) -> u32 {
    let mut prev: Vec<(usize, usize, u64)> = Vec::new();
    let mut ops = 0u32;
    for ty in 0..th {
        let mut cur: Vec<(usize, usize, u64)> = Vec::new();
        let mut x = 0;
        while x < tw {
            let l = labels[ty * tw + x];
            if l == 0 {
                x += 1;
                continue;
            }
            let x0 = x;
            while x < tw && labels[ty * tw + x] == l {
                x += 1;
            }
            cur.push((x0, x, l));
        }
        for r in &cur {
            if !prev.contains(r) {
                ops += 1;
            }
        }
        prev = cur;
    }
    ops
}

/// 同 `count_rects`，但只有含“活跃”格子（盖住了变化像素）的段才计数；
/// 和上一行完全相同且已经计过数的段不另计。
fn count_rects_active(labels: &[u64], active: &[bool], tw: usize, th: usize) -> u32 {
    let mut prev: Vec<(usize, usize, bool)> = Vec::new();
    let mut ops = 0u32;
    for ty in 0..th {
        let mut cur: Vec<(usize, usize, bool)> = Vec::new();
        let mut x = 0;
        while x < tw {
            if labels[ty * tw + x] == 0 {
                x += 1;
                continue;
            }
            let x0 = x;
            let mut act = false;
            while x < tw && labels[ty * tw + x] != 0 {
                act |= active[ty * tw + x];
                x += 1;
            }
            let chained = prev.iter().any(|p| p.0 == x0 && p.1 == x && p.2);
            if act && !chained {
                ops += 1;
            }
            cur.push((x0, x, act || chained));
        }
        prev = cur;
    }
    ops
}

struct Comp {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    /// 0 = 字形块命中，1 = 字形块新增，2 = 其他（过大且多数像素在图像格子里），3 = 线条（过大的连通块：表格线、边框）
    class: u8,
    id: u32,
    /// 这一帧里的连通块编号（`lab` 里的值）
    lab_id: u32,
    /// 块所在格子的底色
    bg: u32,
}

#[derive(Default)]
struct Row {
    changed: u64,
    ty_flat: u64,
    ty_text: u64,
    ty_img: u64,
    cp: u64,
    ch: u64,
    fill: u64,
    ghit: u64,
    gnew: u64,
    other: u64,
    line: u64,
    bits_line: f64,
    bits_copy: f64,
    bits_fill: f64,
    bits_ghit: f64,
    bits_gnew: f64,
    bits_other: f64,
    blobs: u32,
    blobs_new: u32,
}

pub fn run(w: usize, h: usize, out: &str) -> io::Result<()> {
    let (tw, th) = (w.div_ceil(T), h.div_ceil(T));
    let mut o = BufWriter::new(File::create(out)?);
    writeln!(
        o,
        "frame,changed,ty_flat,ty_text,ty_img,cp,ch,fill,ghit,gnew,other,\
         bits_copy,bits_fill,bits_ghit,bits_gnew,bits_other,blobs,blobs_new,dict,line,bits_line"
    )?;
    let mut stdin = io::stdin().lock();
    let mut raw = vec![0u8; w * h * 4];
    let mut cur = vec![0u32; w * h];
    let mut prev = vec![0u32; w * h];
    let mut chg = vec![0u8; w * h];
    let mut integ = vec![0u32; (w + 1) * (h + 1)];
    let mut rowh = vec![0u64; w * h];
    let mut bh = vec![0u64; w * h];
    let mut cov = vec![0u8; w * h];
    let mut grid_prev = vec![0u64; tw * th];
    let mut lab = vec![0u32; w * h];
    let mut tile_last = vec![0u32; tw * th];
    let mut table: IdMap<u64, (u32, u32)> = IdMap::default();
    let mut dict: IdMap<u64, u32> = IdMap::default();
    let mut o0 = Model::default();
    let mut o1: IdMap<u32, Model> = IdMap::default();
    let mut gap_m = Model::default();
    let mut dy_m = Model::default();
    let mut z_blob = Stream::new(19)?;
    let mut z_other = Stream::new(9)?;
    let mut z_line = Stream::new(19)?;
    let mut is_rem = vec![0u8; w * h];
    let mut long_run = vec![0u8; w * h];
    let mut z_part = Stream::new(19)?;
    let cell = cell_from_env();
    let mut dump = match std::env::var("FOLIO_DUMP_OTHER") {
        Ok(p) => Some((File::create(format!("{p}.f0"))?, File::create(p)?)),
        Err(_) => None,
    };
    let mut frame = 0u32;

    // FOLIO_SETTLED=1：只分析“停住的状态”（连续 3 帧不变的画面，和上一个被分析的状态比）。
    // 用来给“滚动时露出的半个字能和字典匹配”的情况估一个下界：停住时露出的是整行整字。
    let settled = std::env::var("FOLIO_SETTLED").is_ok();
    let mut hold = vec![0u8; w * h * 4];
    let mut same = 0u32;
    while read_frame(&mut stdin, &mut raw)? {
        if settled && frame > 0 {
            if raw == hold {
                same += 1;
            } else {
                same = 0;
                hold.copy_from_slice(&raw);
            }
            if same != 3 {
                write_row(&mut o, frame, &Row::default(), dict.len())?;
                frame += 1;
                continue;
            }
        }
        for (d, s) in cur.iter_mut().zip(raw.chunks_exact(4)) {
            *d = u32::from(s[0]) | u32::from(s[1]) << 8 | u32::from(s[2]) << 16;
        }
        let mut r = Row::default();
        // 变化的像素
        let (mut miny, mut maxy) = (h, 0usize);
        if frame == 0 {
            chg.fill(1);
            r.changed = (w * h) as u64;
            miny = 0;
            maxy = h - 1;
        } else {
            for y in 0..h {
                let mut any = false;
                for x in 0..w {
                    let c = u8::from(cur[y * w + x] != prev[y * w + x]);
                    chg[y * w + x] = c;
                    any |= c != 0;
                    r.changed += u64::from(c);
                }
                if any {
                    miny = miny.min(y);
                    maxy = maxy.max(y);
                }
            }
        }
        if r.changed == 0 {
            write_row(&mut o, frame, &r, dict.len())?;
            frame += 1;
            continue;
        }
        let mut stats: Vec<Option<TileStat>> = vec![None; tw * th];
        let stat = |stats: &mut Vec<Option<TileStat>>, tx: usize, ty: usize| -> TileStat {
            *stats[ty * tw + tx].get_or_insert_with(|| tile_stat(&cur, w, h, tx, ty))
        };

        // 精确拷贝的查找（第 0 帧没有历史，不查）
        block_hashes(&cur, w, h, &mut rowh, &mut bh);
        cov.fill(0);
        let mut copy_ops = 0u32;
        if frame > 0 {
            for y in 0..h {
                let mut acc = 0u32;
                for x in 0..w {
                    acc += u32::from(chg[y * w + x]);
                    integ[(y + 1) * (w + 1) + x + 1] = integ[y * (w + 1) + x + 1] + acc;
                }
            }
            let touched = |x: usize, y: usize| -> bool {
                integ[(y + T) * (w + 1) + x + T] + integ[y * (w + 1) + x]
                    - integ[y * (w + 1) + x + T]
                    - integ[(y + T) * (w + 1) + x]
                    > 0
            };
            // 一个块只有盖住了“变化且还没被解释”的像素才算数；算数的块把它盖住的像素标成已解释。
            // 不这样做的话，纯色区域在任何偏移下都“相同”，会被重复算成很多次拷贝。
            let claim = |cov: &mut Vec<u8>, x: usize, y: usize, class: u8| -> bool {
                let mut any = false;
                for yy in y..y + T {
                    for xx in x..x + T {
                        if chg[yy * w + xx] != 0 && cov[yy * w + xx] == 0 {
                            cov[yy * w + xx] = class;
                            any = true;
                        }
                    }
                }
                any
            };
            // 第一步：在每个碰到变化像素的偏移上查表，收集候选匹配，统计“上一帧”匹配的偏移分布。
            struct Match {
                x: u32,
                y: u32,
                tile: u32,
                /// 0 = 上一帧；否则是登记帧号 + 1
                src: u32,
            }
            let mut matches: Vec<Match> = Vec::new();
            let mut off_hist: HashMap<(i32, i32), u32> = HashMap::new();
            let y_lo = miny.saturating_sub(T - 1);
            let y_hi = maxy.min(h - T);
            for y in y_lo..=y_hi {
                for x in 0..=w - T {
                    if !touched(x, y) {
                        continue;
                    }
                    let Some(&(f, tile)) = table.get(&fmix(bh[y * w + x])) else {
                        continue;
                    };
                    // 登记这个块的那一帧之后，那个格子没再变过：它就在上一帧里。
                    let is_prev = tile_last[tile as usize] == f;
                    if is_prev {
                        let dx = x as i32 - ((tile as usize % tw) * T) as i32;
                        let dy = y as i32 - ((tile as usize / tw) * T) as i32;
                        *off_hist.entry((dx, dy)).or_insert(0) += 1;
                    }
                    matches.push(Match { x: x as u32, y: y as u32, tile, src: if is_prev { 0 } else { f + 1 } });
                }
            }
            // 第二步：对出现最多的几个偏移（整块平移：滚动、拖窗口），直接检查上一帧的每个整格
            // 平移后是否和当前帧逐块相同（包括纯色格子，这样一次滚动是少数几个大矩形）。
            let mut top: Vec<((i32, i32), u32)> = off_hist.into_iter().filter(|(_, c)| *c >= 4).collect();
            top.sort_by_key(|(o, c)| (std::cmp::Reverse(*c), *o));
            top.truncate(8);
            for ((dx, dy), _) in &top {
                let mut labels = vec![0u64; tw * th];
                let mut active = vec![false; tw * th];
                for ty in 0..h / T {
                    for tx in 0..w / T {
                        let cx = (tx * T) as i32 + dx;
                        let cy = (ty * T) as i32 + dy;
                        if cx < 0 || cy < 0 || cx as usize + T > w || cy as usize + T > h {
                            continue;
                        }
                        let (cx, cy) = (cx as usize, cy as usize);
                        if fmix(bh[cy * w + cx]) != grid_prev[ty * tw + tx] {
                            continue;
                        }
                        labels[ty * tw + tx] = 1;
                        if touched(cx, cy) && claim(&mut cov, cx, cy, 1) {
                            active[ty * tw + tx] = true;
                        }
                    }
                }
                copy_ops += count_rects_active(&labels, &active, tw, th);
            }
            // 第三步：剩下的查表匹配（零散的上一帧匹配、历史帧匹配）按（来源帧，偏移）分组；
            // 一组至少 4 个块才算拷贝，更小的留给字形块去解释（一次拷贝 64 bit，比一个字形块贵）。
            let mut groups: HashMap<(u32, i32, i32), Vec<&Match>> = HashMap::new();
            for m in &matches {
                let dx = m.x as i32 - ((m.tile as usize % tw) * T) as i32;
                let dy = m.y as i32 - ((m.tile as usize / tw) * T) as i32;
                groups.entry((m.src, dx, dy)).or_default().push(m);
            }
            let mut labels = vec![0u64; tw * th];
            let mut keys: Vec<_> = groups.keys().copied().collect();
            keys.sort_unstable_by_key(|k| (std::cmp::Reverse(groups[k].len()), *k));
            for (gi, k) in keys.iter().enumerate() {
                let g = &groups[k];
                if g.len() < 4 {
                    break;
                }
                // 先数这一组还能解释多少块，不到 4 块就不要（不占用像素）。
                let fresh = g
                    .iter()
                    .filter(|m| {
                        let (x, y) = (m.x as usize, m.y as usize);
                        (y..y + T).any(|yy| (x..x + T).any(|xx| chg[yy * w + xx] != 0 && cov[yy * w + xx] == 0))
                    })
                    .count();
                if fresh < 4 {
                    continue;
                }
                let class = if k.0 == 0 { 1 } else { 2 };
                for m in g {
                    if claim(&mut cov, m.x as usize, m.y as usize, class) {
                        labels[m.tile as usize] = gi as u64 + 1;
                    }
                }
            }
            copy_ops += count_rects(&labels, tw, th);
        }

        // 逐像素归类
        lab.fill(0);
        let mut comps: Vec<Comp> = Vec::new();
        let mut fill_lab = vec![0u64; tw * th];
        let mut other_lab = vec![0u64; tw * th];
        let mut bg_cache: Vec<Option<([u32; 9], u8)>> = vec![None; tw * th];
        let mut stack: Vec<u32> = Vec::new();
        let mut new_blob_bytes: Vec<u8> = Vec::new();
        let mut rem: Vec<u32> = Vec::new();

        for y in miny..=maxy {
            for x in 0..w {
                if chg[y * w + x] == 0 {
                    continue;
                }
                let (tx, ty) = (x / T, y / T);
                match stat(&mut stats, tx, ty).kind {
                    TYPE_FLAT => r.ty_flat += 1,
                    TYPE_TEXT => r.ty_text += 1,
                    _ => r.ty_img += 1,
                }
                if cov[y * w + x] == 1 {
                    r.cp += 1;
                } else if cov[y * w + x] == 2 {
                    r.ch += 1;
                } else {
                    rem.push((y * w + x) as u32);
                }
            }
        }
        // 底色判断：像素等于自己格子或相邻格子的底色
        let mut is_bg = |stats: &mut Vec<Option<TileStat>>, pos: usize| -> (bool, bool) {
            let (x, y) = (pos % w, pos / w);
            let (tx, ty) = (x / T, y / T);
            let st = stat(stats, tx, ty);
            // 图像类格子自己没有底色，但格子里的像素仍可能等于相邻文字格子的底色
            // （例如滚动条滑块所在的格子）；这样小的活动物件能被当成字形块，而不是整格当图像。
            let img = st.kind == TYPE_IMG;
            let c = cur[pos];
            if !img && c == st.mode {
                return (true, false);
            }
            let (set, n) = *bg_cache[ty * tw + tx].get_or_insert_with(|| {
                let mut set = [0u32; 9];
                let mut n = 0u8;
                for ny in ty.saturating_sub(1)..=(ty + 1).min(th - 1) {
                    for nx in tx.saturating_sub(1)..=(tx + 1).min(tw - 1) {
                        let s = stat(stats, nx, ny);
                        if s.kind != TYPE_IMG {
                            set[usize::from(n)] = s.mode;
                            n += 1;
                        }
                    }
                }
                (set, n)
            });
            (set[..usize::from(n)].contains(&c), img)
        };

        // 长游程：同一行里连续 16 个以上同色像素（滚动条、分隔线、色块的边）。它们不算墨迹，
        // 否则贴着滚动条露出半行的字会和滚动条连成一个巨大的连通块（实测如此，见报告）。
        long_run.fill(0);
        for y in 0..h {
            let mut x = 0;
            while x < w {
                let x0 = x;
                while x < w && cur[y * w + x] == cur[y * w + x0] {
                    x += 1;
                }
                if x - x0 >= T {
                    long_run[y * w + x0..y * w + x].fill(1);
                }
            }
        }
        for &pos in &rem {
            let pos = pos as usize;
            let (bg, img0) = is_bg(&mut stats, pos);
            if bg || lab[pos] != 0 || long_run[pos] != 0 {
                continue;
            }
            // 从这个墨迹像素出发做 8 连通的泛洪
            let id = comps.len() as u32 + 1;
            let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0usize, 0usize);
            let (mut n_px, mut n_img, mut n_cov) = (1u32, u32::from(img0), 0u32);
            lab[pos] = id;
            stack.push(pos as u32);
            while let Some(p) = stack.pop() {
                let (x, y) = (p as usize % w, p as usize / w);
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
                for ny in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                    for nx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                        let np = ny * w + nx;
                        if lab[np] != 0 {
                            continue;
                        }
                        let (nbg, nimg) = is_bg(&mut stats, np);
                        // 可选：泛洪不跨终端的字符格边界（见 cell_from_env）。
                        if let Some((pitch, phase)) = cell {
                            if (nx + pitch - phase) / pitch != (x + pitch - phase) / pitch {
                                continue;
                            }
                        }
                        if !nbg && long_run[np] != 0 {
                            continue;
                        }
                        if !nbg {
                            n_px += 1;
                            n_img += u32::from(nimg);
                            n_cov += u32::from(cov[np] != 0);
                            lab[np] = id;
                            stack.push(np as u32);
                        }
                    }
                }
            }
            let big = x1 - x0 >= MAX_BLOB_W || y1 - y0 >= MAX_BLOB_H;
            // 过大的连通块：多数像素在图像类格子里的算“其他”（照片、视频），否则算线条。
            let class = if n_img * 2 > n_px { 2 } else { 3 };
            let mut comp = Comp { x0, y0, x1, y1, class, id: 0, lab_id: id, bg: 0 };
            if !big && n_cov > 0 {
                // 连通块有一部分已经由拷贝解释了（典型情况：滚动时从视口边缘一行一行露出来的字，
                // 上一帧露出的部分跟着滚动拷贝过来）。它不进字典，只为新露出的像素付费。
                // 注意判据是“含被拷贝解释的像素”，不是“含没变的像素”：原地换内容时新旧文字的像素
                // 会碰巧相同，那种块仍然是完整的字形块，走字典。
                comp.class = 4;
            } else if !big {
                let bgc = stat(&mut stats, pos % w / T, pos / w / T).mode;
                comp.bg = bgc;
                let mut hs = fmix(((x1 - x0) as u64) << 32 | (y1 - y0) as u64) ^ pv(bgc);
                for y in y0..=y1 {
                    for x in x0..=x1 {
                        let v = if lab[y * w + x] == id { cur[y * w + x] } else { SENT };
                        hs = fmix(hs ^ u64::from(v)).wrapping_add(0x9E37_79B9);
                    }
                }
                let next = dict.len() as u32;
                let bid = *dict.entry(hs).or_insert(next);
                comp.id = bid;
                if bid == next {
                    comp.class = 1;
                } else {
                    comp.class = 0;
                }
            }
            comps.push(comp);
        }
        for &pos in &rem {
            let pos = pos as usize;
            let tile = (pos / w / T) * tw + pos % w / T;
            let (bg, _) = is_bg(&mut stats, pos);
            if bg {
                r.fill += 1;
                fill_lab[tile] = u64::from(cur[pos]) + 1;
            } else if long_run[pos] != 0 {
                r.line += 1;
                is_rem[pos] = 2;
            } else {
                match comps[lab[pos] as usize - 1].class {
                    0 => r.ghit += 1,
                    1 => r.gnew += 1,
                    4 => {
                        r.gnew += 1;
                        is_rem[pos] = 3;
                    }
                    3 => {
                        r.line += 1;
                        is_rem[pos] = 1;
                    }
                    _ => {
                        r.other += 1;
                        other_lab[tile] = 1;
                    }
                }
            }
        }

        // 调试：FOLIO_DEBUG_FRAME=帧号 时把这一帧的归类画成图（out/debug.ppm），用来查某一类像素到底是什么。
        if std::env::var("FOLIO_DEBUG_FRAME").ok().and_then(|v| v.parse::<u32>().ok()) == Some(frame) {
            let mut img = Vec::with_capacity(w * h * 3);
            for (i, &c) in cur.iter().enumerate() {
                let b = c.to_le_bytes();
                let dim = |v: u8| v / 2 + 64;
                let mut px = [dim(b[2]), dim(b[1]), dim(b[0])];
                if cov[i] == 0 && chg[i] != 0 && lab[i] != 0 {
                    px = match comps[lab[i] as usize - 1].class {
                        0 => [0, 0, 255],
                        1 => [0, 160, 0],
                        3 => [255, 0, 0],
                        _ => [255, 0, 255],
                    };
                }
                img.extend_from_slice(&px);
            }
            let mut f = File::create("out/debug.ppm")?;
            write!(f, "P6\n{w} {h}\n255\n")?;
            f.write_all(&img)?;
        }

        // 线条类：只写含变化像素的水平游程（相对位置、长度、颜色），进 zstd-19 流。
        let mut line_bytes: Vec<u8> = Vec::new();
        // 长游程里含变化像素的，每段写一次（位置、长度、颜色）。
        let mut done_until = 0usize;
        for &pos in &rem {
            let pos = pos as usize;
            if is_rem[pos] != 2 || pos < done_until {
                continue;
            }
            let (y, col) = (pos / w, cur[pos]);
            let (mut a, mut b) = (pos, pos + 1);
            while a > y * w && cur[a - 1] == col {
                a -= 1;
            }
            while b < (y + 1) * w && cur[b] == col {
                b += 1;
            }
            done_until = b;
            line_bytes.extend_from_slice(&((a - y * w) as u16).to_le_bytes());
            line_bytes.extend_from_slice(&((b - a) as u16).to_le_bytes());
            line_bytes.extend_from_slice(&col.to_le_bytes()[..3]);
        }
        for c in comps.iter().filter(|c| c.class == 3) {
            for y in c.y0..=c.y1 {
                let mut x = c.x0;
                while x <= c.x1 {
                    if lab[y * w + x] != c.lab_id {
                        x += 1;
                        continue;
                    }
                    let (x0, col) = (x, cur[y * w + x]);
                    let mut hot = false;
                    while x <= c.x1 && lab[y * w + x] == c.lab_id && cur[y * w + x] == col {
                        hot |= is_rem[y * w + x] == 1;
                        x += 1;
                    }
                    if hot {
                        line_bytes.extend_from_slice(&((x0 - c.x0) as u16).to_le_bytes());
                        line_bytes.extend_from_slice(&((x - x0) as u16).to_le_bytes());
                        line_bytes.extend_from_slice(&col.to_le_bytes()[..3]);
                    }
                }
                line_bytes.extend_from_slice(&[0xFF, 0xFF]);
            }
        }
        r.bits_line = 8.0 * z_line.push(&line_bytes)? as f64;
        // 部分新增的连通块：只写新露出的像素，按行的游程（块内位置、长度、像素），进 zstd-19 流。
        // 没有建模“露出的半个字和字典里的整字匹配”，所以滚动时露出的字全按新像素计费，这是偏高的估计。
        let mut part_bytes: Vec<u8> = Vec::new();
        for c in comps.iter().filter(|c| c.class == 4) {
            for y in c.y0..=c.y1 {
                let mut x = c.x0;
                while x <= c.x1 {
                    if lab[y * w + x] != c.lab_id || is_rem[y * w + x] != 3 {
                        x += 1;
                        continue;
                    }
                    let x0 = x;
                    while x <= c.x1 && lab[y * w + x] == c.lab_id && is_rem[y * w + x] == 3 {
                        x += 1;
                    }
                    part_bytes.push((x0 - c.x0) as u8);
                    part_bytes.push((x - x0) as u8);
                    for xx in x0..x {
                        part_bytes.extend_from_slice(&cur[y * w + xx].to_le_bytes()[..3]);
                    }
                }
            }
        }
        let part_bits = 8.0 * z_part.push(&part_bytes)? as f64;

        for &pos in &rem {
            is_rem[pos as usize] = 0;
        }

        // 字形块的理想代价：分行，行内从左到右
        let mut blobs: Vec<&Comp> = comps.iter().filter(|c| c.class < 2).collect();
        blobs.sort_by_key(|c| (c.y0, c.x0));
        let mut lines: Vec<(usize, usize, Vec<&Comp>)> = Vec::new();
        for b in blobs {
            let cy = (b.y0 + b.y1) / 2;
            let n = lines.len();
            let found = lines[n.saturating_sub(3)..]
                .iter_mut()
                .find(|l| cy >= l.0 && cy <= l.1);
            match found {
                Some(l) => {
                    l.1 = l.1.max(b.y1);
                    l.2.push(b);
                }
                None => lines.push((b.y0, b.y1, vec![b])),
            }
        }
        let mut esc_bits = 0.0;
        for (top, _, mut line) in lines {
            line.sort_by_key(|c| c.x0);
            // 新块的位图按列写出：每列只写从第一个到最后一个墨迹像素的那一段，前面带
            // “这一段的顶比上一列的顶高/低多少”和段长。这样写出的字节和块在行里的位置、行高无关：
            // 粘连的字母（抗锯齿让相邻字母连成一个块）里，每个字母的各列和它以前出现时逐字节相同，
            // zstd 能匹配到。这等价于“编码端把新块切成以前见过的列序列”，解码端只管贴图，仍然精确。
            for b in line.iter().filter(|b| b.class == 1) {
                new_blob_bytes.extend_from_slice(&((b.x1 - b.x0) as u16).to_le_bytes());
                let mut prev_top = b.y0;
                for x in b.x0..=b.x1 {
                    let mut ys = (b.y0..=b.y1).filter(|y| lab[y * w + x] == b.lab_id);
                    let Some(first) = ys.next() else {
                        new_blob_bytes.extend_from_slice(&[0x80, 0]);
                        continue;
                    };
                    let last = ys.last().unwrap_or(first);
                    new_blob_bytes.push((first as i64 - prev_top as i64) as u8);
                    new_blob_bytes.push((last - first + 1) as u8);
                    prev_top = first;
                    for y in first..=last {
                        let v = if lab[y * w + x] == b.lab_id { cur[y * w + x] } else { b.bg };
                        new_blob_bytes.extend_from_slice(&v.to_le_bytes()[..3]);
                    }
                }
            }
            let mut prev_blob: Option<&Comp> = None;
            for b in line {
                let mut bits = match prev_blob {
                    None => 22.0,
                    Some(p) => {
                        let gap = (b.x0 as i64 - p.x1 as i64).clamp(-64, 4000) + 64;
                        gap_m.cost_value(gap as u32)
                    }
                };
                bits += dy_m.cost_value((b.y0 - top) as u32);
                let ctx = o1.entry(prev_blob.map_or(u32::MAX, |p| p.id)).or_default();
                let sym = match ctx.cost(b.id) {
                    Some(c) => c,
                    None => ctx.esc() + o0.cost(b.id).unwrap_or_else(|| o0.esc()),
                };
                ctx.add(b.id);
                o0.add(b.id);
                r.blobs += 1;
                if b.class == 1 {
                    r.blobs_new += 1;
                    esc_bits += bits + sym;
                } else {
                    r.bits_ghit += bits + sym;
                }
                prev_blob = Some(b);
            }
        }
        r.bits_gnew = part_bits + esc_bits + 8.0 * z_blob.push(&new_blob_bytes)? as f64;

        // 其他像素：整格做左邻预测后进 zstd
        let mut other_bytes: Vec<u8> = Vec::new();
        for ty in 0..th {
            for tx in 0..tw {
                if other_lab[ty * tw + tx] == 0 {
                    continue;
                }
                for y in (ty * T)..((ty + 1) * T).min(h) {
                    let mut left = [0u8; 3];
                    for x in (tx * T)..((tx + 1) * T).min(w) {
                        let b = cur[y * w + x].to_le_bytes();
                        for k in 0..3 {
                            other_bytes.push(b[k].wrapping_sub(left[k]));
                            left[k] = b[k];
                        }
                    }
                }
            }
        }
        if let Some(f) = dump.as_mut() {
            // 给有损图像的代理量尺用：把“其他”格子的原始像素写出去（第 0 帧写到 .f0 文件）。
            let mut rawt: Vec<u8> = Vec::new();
            for ty in 0..th {
                for tx in 0..tw {
                    if other_lab[ty * tw + tx] == 0 {
                        continue;
                    }
                    for y in ty * T..(ty + 1) * T {
                        for x in tx * T..(tx + 1) * T {
                            let v = if y < h && x < w { cur[y * w + x] } else { 0 };
                            rawt.extend_from_slice(&v.to_le_bytes()[..3]);
                        }
                    }
                }
            }
            if frame == 0 { f.0.write_all(&rawt)? } else { f.1.write_all(&rawt)? }
        }
        r.bits_other =
            8.0 * z_other.push(&other_bytes)? as f64 + 48.0 * f64::from(count_rects(&other_lab, tw, th));
        r.bits_copy = 64.0 * f64::from(copy_ops);
        r.bits_fill = 48.0 * f64::from(count_rects(&fill_lab, tw, th));

        // 登记这一帧变过的非纯色整格，供后面的帧引用
        for ty in 0..h / T {
            for tx in 0..w / T {
                let s = integ[(ty * T + T) * (w + 1) + tx * T + T] + integ[ty * T * (w + 1) + tx * T]
                    - integ[ty * T * (w + 1) + tx * T + T]
                    - integ[(ty * T + T) * (w + 1) + tx * T];
                if frame > 0 && s == 0 {
                    continue;
                }
                tile_last[ty * tw + tx] = frame;
                grid_prev[ty * tw + tx] = fmix(bh[ty * T * w + tx * T]);
                if stat(&mut stats, tx, ty).kind != TYPE_FLAT {
                    table.insert(fmix(bh[ty * T * w + tx * T]), (frame, (ty * tw + tx) as u32));
                }
            }
        }
        write_row(&mut o, frame, &r, dict.len())?;
        std::mem::swap(&mut cur, &mut prev);
        frame += 1;
    }
    o.flush()
}

/// 环境变量 `FOLIO_CELL=列宽:相位`：把连通块在等宽终端的字符格边界上切开。
/// 用来核实“字形块命中率低是因为抗锯齿让相邻字母粘成了词”这个原因；只对终端场景有意义。
fn cell_from_env() -> Option<(usize, usize)> {
    let v = std::env::var("FOLIO_CELL").ok()?;
    let (a, b) = v.split_once(':')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn write_row(o: &mut impl Write, frame: u32, r: &Row, dict: usize) -> io::Result<()> {
    writeln!(
        o,
        "{frame},{},{},{},{},{},{},{},{},{},{},{:.0},{:.0},{:.0},{:.0},{:.0},{},{},{dict},{},{:.0}",
        r.changed,
        r.ty_flat,
        r.ty_text,
        r.ty_img,
        r.cp,
        r.ch,
        r.fill,
        r.ghit,
        r.gnew,
        r.other,
        r.bits_copy,
        r.bits_fill,
        r.bits_ghit,
        r.bits_gnew,
        r.bits_other,
        r.blobs,
        r.blobs_new,
        r.line,
        r.bits_line,
    )
}
