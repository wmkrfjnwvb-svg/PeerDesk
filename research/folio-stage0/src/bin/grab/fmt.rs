//! 录制文件的两种格式，和读它们的统一入口。
//!
//! * 录制时（`.fgr`，魔数 `FGR1`）：只存变了的帧，每帧是“和上一帧异或”后用 zstd 1 级压的，
//!   便宜到能实时做。头：魔数、宽、高、帧率（u32 小端）。记录：`F` 节拍号 长度 数据；结尾 `E` 总节拍数。
//! * 上传前重新打包（`.fgp`，魔数 `FGP1`）：变了的帧按 BGR 原样排成一条流，zstd 开长距离匹配
//!   （窗口 128 MB，够得着上一帧），滚动时移位重复的内容也能压掉。头多两项：总节拍数、帧数。
//!
//! 两种都是无损的；`unpack` 按固定帧率把没变的节拍补成重复帧，输出 bgr0，和 Linux 语料的口径一样。

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::thread::JoinHandle;

const MAGIC_RAW: [u8; 4] = *b"FGR1";
const MAGIC_PACK: [u8; 4] = *b"FGP1";
/// 打包用的窗口：2^27 = 128 MB。3840×2160 的一帧 BGR 是 25 MB，上一帧在窗口里。
const WINDOW_LOG: u32 = 27;

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_owned())
}

fn put_u32(w: &mut impl Write, v: u32) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

fn get_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

/// 录制端的写入线程：主线程只管按节拍取帧、比较，异或和压缩在这里做，不拖慢节拍。
pub struct RawWriter {
    tx: Option<SyncSender<Msg>>,
    thread: Option<JoinHandle<io::Result<u64>>>,
}

enum Msg {
    Frame(u32, Vec<u8>),
    End(u32),
}

impl RawWriter {
    pub fn create(path: &Path, w: u32, h: u32, fps: u32) -> io::Result<Self> {
        let mut out = BufWriter::new(File::create(path)?);
        out.write_all(&MAGIC_RAW)?;
        for v in [w, h, fps] {
            put_u32(&mut out, v)?;
        }
        // 队列里最多压 8 帧：写盘跟不上时主线程会被挡住（计入“迟到的节拍”），不会吃光内存。
        let (tx, rx) = sync_channel::<Msg>(8);
        let len = (w as usize) * (h as usize) * 4;
        let thread = std::thread::spawn(move || -> io::Result<u64> {
            let mut prev = vec![0u8; len];
            let mut bytes = 16u64;
            for msg in rx {
                match msg {
                    Msg::Frame(tick, mut frame) => {
                        for (a, b) in frame.iter_mut().zip(prev.iter_mut()) {
                            let cur = *a;
                            *a ^= *b;
                            *b = cur;
                        }
                        let z = zstd::bulk::compress(&frame, 1)?;
                        out.write_all(b"F")?;
                        put_u32(&mut out, tick)?;
                        put_u32(&mut out, u32::try_from(z.len()).map_err(|_| bad("帧太大"))?)?;
                        out.write_all(&z)?;
                        bytes += 9 + z.len() as u64;
                    }
                    Msg::End(ticks) => {
                        out.write_all(b"E")?;
                        put_u32(&mut out, ticks)?;
                        bytes += 5;
                    }
                }
            }
            out.flush()?;
            Ok(bytes)
        });
        Ok(Self {
            tx: Some(tx),
            thread: Some(thread),
        })
    }

    /// 交一帧（bgr0，第 4 个字节必须是 0）。
    pub fn frame(&mut self, tick: u32, frame: Vec<u8>) -> io::Result<()> {
        match &self.tx {
            Some(tx) => tx
                .send(Msg::Frame(tick, frame))
                .map_err(|_| bad("写入线程已经停了")),
            None => Err(bad("已经结束")),
        }
    }

    /// 写结尾，等写入线程收工，返回文件字节数。
    pub fn finish(mut self, ticks: u32) -> io::Result<u64> {
        if let Some(tx) = self.tx.take() {
            tx.send(Msg::End(ticks)).map_err(|_| bad("写入线程已经停了"))?;
        }
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(r)) => r,
            Some(Err(_)) => Err(bad("写入线程崩溃")),
            None => Err(bad("已经结束")),
        }
    }
}

enum Body {
    Raw(BufReader<File>),
    Pack(Box<zstd::stream::Decoder<'static, BufReader<File>>>, u32),
}

/// 读录制文件（两种格式都认）。
pub struct Reader {
    pub w: u32,
    pub h: u32,
    pub fps: u32,
    /// 总节拍数。`.fgr` 要读到结尾才知道，没读到之前是 `None`；文件没写完（录制中途被杀）一直是 `None`。
    pub ticks: Option<u32>,
    /// 当前帧，bgr0。
    pub cur: Vec<u8>,
    body: Body,
    scratch: Vec<u8>,
}

impl Reader {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut f = BufReader::new(File::open(path)?);
        let mut magic = [0u8; 4];
        f.read_exact(&mut magic)?;
        let (w, h, fps) = (get_u32(&mut f)?, get_u32(&mut f)?, get_u32(&mut f)?);
        if w == 0 || h == 0 || w > 16384 || h > 16384 {
            return Err(bad("尺寸不对"));
        }
        let len = (w as usize) * (h as usize) * 4;
        let (body, ticks) = if magic == MAGIC_RAW {
            (Body::Raw(f), None)
        } else if magic == MAGIC_PACK {
            let ticks = get_u32(&mut f)?;
            let frames = get_u32(&mut f)?;
            let mut d = zstd::stream::Decoder::with_buffer(f)?;
            d.window_log_max(WINDOW_LOG)?;
            (Body::Pack(Box::new(d), frames), Some(ticks))
        } else {
            return Err(bad("不是 grab 的录制文件"));
        };
        Ok(Self {
            w,
            h,
            fps,
            ticks,
            cur: vec![0u8; len],
            body,
            scratch: Vec::new(),
        })
    }

    /// 读下一个变了的帧到 `cur`，返回它的节拍号；没有了返回 `None`。
    pub fn next_frame(&mut self) -> io::Result<Option<u32>> {
        match &mut self.body {
            Body::Raw(f) => {
                let mut tag = [0u8; 1];
                match f.read_exact(&mut tag) {
                    Ok(()) => {}
                    // 没有结尾记录：录制没正常收尾，能读的都读了。
                    Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
                    Err(e) => return Err(e),
                }
                match tag[0] {
                    b'E' => {
                        self.ticks = Some(get_u32(f)?);
                        Ok(None)
                    }
                    b'F' => {
                        let tick = get_u32(f)?;
                        let n = get_u32(f)? as usize;
                        self.scratch.resize(n, 0);
                        f.read_exact(&mut self.scratch)?;
                        let x = zstd::bulk::decompress(&self.scratch, self.cur.len())?;
                        if x.len() != self.cur.len() {
                            return Err(bad("帧长度不对"));
                        }
                        for (c, d) in self.cur.iter_mut().zip(&x) {
                            *c ^= *d;
                        }
                        Ok(Some(tick))
                    }
                    _ => Err(bad("记录类型不认识")),
                }
            }
            Body::Pack(d, left) => {
                if *left == 0 {
                    return Ok(None);
                }
                *left -= 1;
                let tick = get_u32(d)?;
                self.scratch.resize(self.cur.len() / 4 * 3, 0);
                d.read_exact(&mut self.scratch)?;
                for (c, s) in self.cur.chunks_exact_mut(4).zip(self.scratch.chunks_exact(3)) {
                    c[..3].copy_from_slice(s);
                }
                Ok(Some(tick))
            }
        }
    }
}

/// 重新打包成 `.fgp`。返回（总节拍数，帧数，输出字节数）。
pub fn pack(src: &Path, dst: &Path, level: i32) -> io::Result<(u32, u32, u64)> {
    // 先扫一遍数帧、拿总节拍数（头里要写），再扫一遍压。
    let mut r = Reader::open(src)?;
    let (mut frames, mut last) = (0u32, 0u32);
    while let Some(t) = r.next_frame()? {
        frames += 1;
        last = t;
    }
    let ticks = r.ticks.unwrap_or(last + 1);
    let mut r = Reader::open(src)?;
    let mut out = BufWriter::new(File::create(dst)?);
    out.write_all(&MAGIC_PACK)?;
    for v in [r.w, r.h, r.fps, ticks, frames] {
        put_u32(&mut out, v)?;
    }
    let mut enc = zstd::stream::Encoder::new(out, level)?;
    enc.long_distance_matching(true)?;
    enc.window_log(WINDOW_LOG)?;
    let mut bgr = vec![0u8; r.cur.len() / 4 * 3];
    while let Some(t) = r.next_frame()? {
        for (s, c) in bgr.chunks_exact_mut(3).zip(r.cur.chunks_exact(4)) {
            s.copy_from_slice(&c[..3]);
        }
        put_u32(&mut enc, t)?;
        enc.write_all(&bgr)?;
    }
    let mut out = enc.finish()?;
    out.flush()?;
    drop(out);
    Ok((ticks, frames, std::fs::metadata(dst)?.len()))
}

/// 按固定帧率展开成 bgr0：没变的节拍重复上一帧。返回写出的帧数。
pub fn unpack(src: &Path, out: &mut impl Write) -> io::Result<u32> {
    let mut r = Reader::open(src)?;
    let mut held: Option<(u32, Vec<u8>)> = None;
    let mut written = 0u32;
    let mut last = 0u32;
    while let Some(t) = r.next_frame()? {
        if let Some((from, frame)) = &held {
            for _ in *from..t {
                out.write_all(frame)?;
                written += 1;
            }
        }
        held = Some((t, r.cur.clone()));
        last = t;
    }
    let ticks = r.ticks.unwrap_or(last + 1);
    if let Some((from, frame)) = &held {
        for _ in *from..ticks {
            out.write_all(frame)?;
            written += 1;
        }
    }
    Ok(written)
}

/// 第 `tick` 个节拍的画面存成 BMP（核对用：人眼看一眼采到的是不是想要的内容）。
pub fn frame_bmp(src: &Path, tick: u32, dst: &Path) -> io::Result<u32> {
    let mut r = Reader::open(src)?;
    let mut shown: Option<(u32, Vec<u8>)> = None;
    while let Some(t) = r.next_frame()? {
        if t > tick && shown.is_some() {
            break;
        }
        shown = Some((t, r.cur.clone()));
    }
    let (t, px) = shown.ok_or_else(|| bad("文件里没有帧"))?;
    let (w, h) = (r.w as usize, r.h as usize);
    let row = (w * 3 + 3) & !3;
    let size = 54 + row * h;
    let mut out = BufWriter::new(File::create(dst)?);
    out.write_all(b"BM")?;
    for v in [size as u32, 0, 54, 40, r.w, r.h] {
        put_u32(&mut out, v)?;
    }
    out.write_all(&[1, 0, 24, 0])?;
    for v in [0u32, (row * h) as u32, 2835, 2835, 0, 0] {
        put_u32(&mut out, v)?;
    }
    let pad = [0u8; 3];
    // BMP 的行序是自下而上
    for y in (0..h).rev() {
        for p in px[y * w * 4..(y + 1) * w * 4].chunks_exact(4) {
            out.write_all(&p[..3])?;
        }
        out.write_all(&pad[..row - w * 3])?;
    }
    out.flush()?;
    Ok(t)
}
