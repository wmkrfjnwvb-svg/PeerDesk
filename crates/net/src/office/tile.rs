//! Optional lossless text overlay. Learn a horizontal period for the darkest
//! palette entry, then predict the other colours from its neighbours and phase.
//! Keep all corrections and the model in the same datagram.
const MAX_PAYLOAD: usize = 1100;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Error {
    Invalid,
    Bounds,
    Stale,
}

#[derive(Debug)]
pub(super) struct Packet {
    #[cfg(test)]
    x: u16,
    #[cfg(test)]
    y: u16,
    w: u16,
    h: u16,
    #[cfg(all(feature = "h264-scroll-strip", feature = "h264-plan-repair"))]
    model_offset: usize,
    pub(super) bytes: Vec<u8>,
}

#[cfg(feature = "h264-scroll-strip")]
impl Packet {
    /// Fixed-point model and correction bytes per pixel, excluding the header.
    pub(super) fn detail_density(&self) -> usize {
        let area = usize::from(self.w) * usize::from(self.h);
        self.bytes.len().saturating_sub(HEADER) * 65536 / area.max(1)
    }
}

type Rect = (u16, u16, u16, u16);
pub(super) const TAG: u8 = 0x72;
const HEADER: usize = 26;
const LIMIT: usize = 32768;
const MAX_PERIOD: usize = 16;

pub(super) fn rect(bytes: &[u8]) -> Result<Rect, Error> {
    let header = bytes.first_chunk::<HEADER>().ok_or(Error::Invalid)?;
    if header[0] != TAG
        || !(HEADER + 1..=MAX_PAYLOAD).contains(&bytes.len())
        || !(1..=MAX_PERIOD).contains(&usize::from(header[1] & 0x7f))
    {
        return Err(Error::Invalid);
    }
    let width = u16::from_le_bytes([header[10], header[11]]);
    let height = u16::from_le_bytes([header[12], header[13]]);
    let x = u16::from_le_bytes([header[14], header[15]]);
    let y = u16::from_le_bytes([header[16], header[17]]);
    let w = u16::from_le_bytes([header[18], header[19]]);
    let h = u16::from_le_bytes([header[20], header[21]]);
    if w < 3
        || h == 0
        || usize::from(w) * usize::from(h) > LIMIT
        || x.checked_add(w).is_none_or(|e| e > width)
        || y.checked_add(h).is_none_or(|e| e > height)
    {
        return Err(Error::Bounds);
    }
    Ok((x, y, w, h))
}

struct Bits {
    bytes: Vec<u8>,
    buf: u32,
    count: usize,
}
impl Bits {
    fn push(&mut self, value: u16, n: usize) {
        self.buf |= u32::from(value) << self.count;
        self.count += n;
        while self.count >= 8 {
            self.bytes.push(self.buf.to_le_bytes()[0]);
            self.buf >>= 8;
            self.count -= 8;
        }
    }
    fn flush(&mut self) {
        if self.count != 0 {
            self.bytes.push(self.buf.to_le_bytes()[0]);
        }
    }
}

struct Reader<'a> {
    input: &'a [u8],
    buf: u32,
    count: usize,
}
impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<u16, Error> {
        while self.count < n {
            let (b, rest) = self.input.split_first().ok_or(Error::Invalid)?;
            self.input = rest;
            self.buf |= u32::from(*b) << self.count;
            self.count += 8;
        }
        let value = self.buf & ((1u32 << n) - 1);
        self.buf >>= n;
        self.count -= n;
        u16::try_from(value).map_err(|_| Error::Invalid)
    }
}

fn slot(line: &[u8], i: usize, p: usize) -> Option<usize> {
    let left = *line.get(i.checked_sub(1)?)?;
    let right = *line.get(i + 1)?;
    Some((i % p) * 4 + 2 * usize::from(left == 0) + usize::from(right == 0))
}

fn choose_period(raster: &[u8], w: usize) -> usize {
    let mut costs = [0usize; MAX_PERIOD];
    let mut sampled = 0;
    for row in raster.chunks_exact(w) {
        if !row.contains(&0) {
            continue;
        }
        let mut masks = [0u16; MAX_PERIOD];
        for (i, &c) in row.iter().enumerate() {
            if c == 0 {
                for (j, mask) in masks.iter_mut().enumerate() {
                    *mask |= 1 << (i % (j + 1));
                }
            }
        }
        for (j, (cost, mask)) in costs.iter_mut().zip(masks).enumerate() {
            let active = usize::try_from(mask.count_ones()).unwrap_or(MAX_PERIOD);
            *cost += j + 1 + (active * w).div_ceil(j + 1);
        }
        sampled += 1;
        if sampled >= 12 {
            break;
        }
    }
    costs
        .iter()
        .enumerate()
        .min_by_key(|(_, c)| **c)
        .map_or(1, |(i, _)| i + 1)
}

struct Image<'a> {
    source: u64,
    width: u16,
    height: u16,
    px: &'a [u32],
}

impl Image<'_> {
    fn pack(&self, (x, y, w, h): Rect) -> Option<Packet> {
        let width = usize::from(self.width);
        let n = usize::from(w);
        let area = n * usize::from(h);
        if area > LIMIT || n < 3 {
            return None;
        }
        let start = usize::from(y) * width + usize::from(x);
        let mut table = [0u8; 4];
        let mut ncolors = 0;
        let mut raster = Vec::with_capacity(area);
        for j in 0..usize::from(h) {
            let i = start + j * width;
            for &pix in self.px.get(i..i + n)? {
                let c = pix.to_le_bytes()[0];
                if pix != u32::from(c) * 0x10101 {
                    return None;
                }
                if !table.get(..ncolors)?.contains(&c) {
                    *table.get_mut(ncolors)? = c;
                    ncolors += 1;
                }
                raster.push(c);
            }
        }
        if ncolors < 2 {
            return None;
        }
        let used = table.get_mut(..ncolors)?;
        used.sort_unstable();
        let mut ids = [0u8; 256];
        for (id, &c) in used.iter().enumerate() {
            *ids.get_mut(usize::from(c))? = u8::try_from(id).ok()?;
        }
        for c in &mut raster {
            *c = *ids.get(usize::from(*c))?;
        }
        let p = choose_period(&raster, n);
        let mut bytes = Vec::with_capacity(MAX_PAYLOAD);
        bytes.extend_from_slice(&[TAG, u8::try_from(p).ok()?]);
        bytes.extend_from_slice(&self.source.to_le_bytes());
        for val in [self.width, self.height, x, y, w, h] {
            bytes.extend_from_slice(&val.to_le_bytes());
        }
        bytes.extend_from_slice(&table);
        let mut bits = Bits {
            bytes,
            buf: 0,
            count: 0,
        };
        let mut counts = [[0u16; 4]; MAX_PERIOD * 4];
        for row in raster.chunks_exact(n) {
            let mut mask = 0;
            for (i, &id) in row.iter().enumerate() {
                if id == 0 {
                    mask |= 1u16 << (i % p)
                } else if i != 0 && i != n - 1 {
                    *counts.get_mut(slot(row, i, p)?)?.get_mut(usize::from(id))? += 1;
                }
            }
            bits.push(u16::from(mask != 0), 1);
            if mask != 0 {
                bits.push(mask, p);
                for (i, &id) in row.iter().enumerate() {
                    if mask & (1 << (i % p)) != 0 {
                        bits.push(u16::from(id == 0), 1);
                    }
                }
            }
            bits.push(u16::from(*row.first()?), 2);
            bits.push(u16::from(*row.last()?), 2);
            if bits.bytes.len() > MAX_PAYLOAD {
                return None;
            }
        }
        // The preview representation can omit the row masks without parsing
        // the bitstream a second time. The model starts mid-byte.
        #[cfg(all(feature = "h264-scroll-strip", feature = "h264-plan-repair"))]
        let model_offset = (bits.bytes.len() - HEADER) * 8 + bits.count;
        let mut model = [0u8; 4 * MAX_PERIOD];
        for (entry, histogram) in model.iter_mut().zip(counts).take(4 * p) {
            let (id, _) = histogram
                .iter()
                .enumerate()
                .skip(1)
                .max_by_key(|(_, n)| **n)?;
            *entry = u8::try_from(id).ok()?;
            bits.push(u16::from(*entry), 2);
        }
        bits.flush();
        let mut bytes = bits.bytes;
        let tail = bytes.len();
        for (j, row) in raster.chunks_exact(n).enumerate() {
            for (i, &id) in row.iter().enumerate().take(n - 1).skip(1) {
                if id != 0 && *model.get(slot(row, i, p)?)? != id {
                    bytes.extend_from_slice(&u16::try_from(j * n + i).ok()?.to_le_bytes());
                    bytes.push(id);
                    if bytes.len() > MAX_PAYLOAD {
                        return None;
                    }
                }
            }
        }
        if bytes.len() > MAX_PAYLOAD {
            return None;
        }
        // Signal the presence and end of corrections in spare high bits.
        // A cut exactly at a correction boundary must not decode silently.
        if bytes.len() > tail {
            *bytes.get_mut(1)? |= 0x80;
            *bytes.last_mut()? |= 0x80;
        }
        bytes.shrink_to_fit();
        Some(Packet {
            #[cfg(all(feature = "h264-scroll-strip", feature = "h264-plan-repair"))]
            model_offset,
            #[cfg(test)]
            x,
            #[cfg(test)]
            y,
            w,
            h,
            bytes,
        })
    }

    fn emit(&self, (x, y, w, h): Rect, out: &mut Vec<Packet>) {
        if let Some(packet) = self.pack((x, y, w, h)) {
            out.push(packet);
        } else if w >= 32 && h >= 32 {
            if w >= h {
                self.emit((x, y, w / 2, h), out);
                self.emit((x + w / 2, y, w - w / 2, h), out);
            } else {
                self.emit((x, y, w, h / 2), out);
                self.emit((x, y + h / 2, w, h - h / 2), out);
            }
        }
    }

    fn band(&self, x: u16, y: u16, w: u16, h: u16, out: &mut Vec<Packet>) {
        if h < 4 {
            return;
        }
        let columns = w.div_ceil(176);
        let rows = h.div_ceil(24500 / w.div_ceil(columns));
        let split = |i: u16, len: u16, count: u16| {
            u16::try_from(u32::from(i) * u32::from(len) / u32::from(count)).unwrap_or(len)
        };
        for i in 0..columns {
            let a = split(i, w, columns);
            let b = split(i + 1, w, columns);
            for j in 0..rows {
                let c = split(j, h, rows);
                let d = split(j + 1, h, rows);
                self.emit((x + a, y + c, b - a, d - c), out);
            }
        }
    }
}

/// Scan for broad runs of grayscale text. The remainder stays on the base image.
pub(super) fn encode_priority(
    source: u64,
    width: u16,
    height: u16,
    pixels: &[u32],
) -> Result<Vec<Packet>, Error> {
    let stride = usize::from(width);
    if width == 0 || height == 0 || pixels.len() != stride * usize::from(height) {
        return Err(Error::Bounds);
    }
    let image = Image {
        source,
        width,
        height,
        px: pixels,
    };
    let mut out = Vec::new();
    let gray = |c: u32| (c & 0xff_ffff) == (c & 255) * 0x10101;
    // Segment vertical runs at window boundaries. A horizontal grayscale
    // projection alone would conflate adjacent windows with different grids.
    let mut coverage = vec![0u16; stride];
    for row in pixels.chunks_exact(stride) {
        for (hits, &c) in coverage.iter_mut().zip(row) {
            *hits += u16::from(gray(c));
        }
    }
    let mut i = 0;
    while let Some(&hits) = coverage.get(i) {
        let x = i;
        i += 1;
        while coverage
            .get(i)
            .is_some_and(|&other| hits.abs_diff(other) <= 20)
        {
            i += 1;
        }
        if i - x < 24 || hits < 8 {
            continue;
        }
        let mut start = None;
        let mut end = 0;
        for j in 0..=usize::from(height) {
            let line = if j < usize::from(height) {
                pixels
                    .get(j * stride + x..j * stride + i)
                    .ok_or(Error::Bounds)?
            } else {
                &[]
            };
            let valid = !line.is_empty() && line.iter().all(|&c| gray(c));
            let active = valid
                && line
                    .first()
                    .is_some_and(|first| line.iter().any(|c| c != first));
            if !valid || j > end + 16 {
                if let Some(y) = start.take() {
                    image.band(
                        u16::try_from(x).map_err(|_| Error::Bounds)?,
                        u16::try_from(y).map_err(|_| Error::Bounds)?,
                        u16::try_from(i - x).map_err(|_| Error::Bounds)?,
                        u16::try_from(end - y).map_err(|_| Error::Bounds)?,
                        &mut out,
                    );
                }
            }
            if active {
                start.get_or_insert(j);
                end = j + 1;
            }
        }
    }
    out.sort_by_key(|p| std::cmp::Reverse(u32::from(p.w) * u32::from(p.h)));
    Ok(out)
}

#[cfg(all(feature = "h264-scroll-strip", feature = "h264-plan-repair"))]
#[path = "tile/refine.rs"]
pub(super) mod refine;

pub(super) fn apply(
    bytes: &[u8],
    expected_source: u64,
    width: u16,
    height: u16,
    dst: &mut [u32],
) -> Result<(), Error> {
    apply_inner(bytes, expected_source, width, height, dst, None)
}

fn apply_inner(
    bytes: &[u8],
    expected_source: u64,
    width: u16,
    height: u16,
    dst: &mut [u32],
    hash: Option<&[u8]>,
) -> Result<(), Error> {
    let (x, y, w, h) = rect(bytes)?;
    let (header, input) = bytes.split_first_chunk::<HEADER>().ok_or(Error::Invalid)?;
    if header.get(2..10) != Some(expected_source.to_le_bytes().as_slice()) {
        return Err(Error::Stale);
    }
    if u16::from_le_bytes([header[10], header[11]]) != width
        || u16::from_le_bytes([header[12], header[13]]) != height
        || dst.len() != usize::from(width) * usize::from(height)
    {
        return Err(Error::Bounds);
    }
    let p = usize::from(header[1] & 0x7f);
    let mut rd = Reader {
        input,
        buf: 0,
        count: 0,
    };
    let n = usize::from(w);
    let mut raster = vec![1u8; n * usize::from(h)];
    for (j, line) in raster.chunks_exact_mut(n).enumerate() {
        if hash.is_some() {
            // Only the darkest class is inferred. The full reconstructed
            // interior is checked below before any pixels are committed.
            let i = (usize::from(y) + j) * usize::from(width) + usize::from(x);
            let cut = u16::from(header[22]) + u16::from(header[23]);
            for (v, pixel) in line.iter_mut().zip(dst.get(i..i + n).ok_or(Error::Bounds)?) {
                if 2 * u16::from(pixel.to_le_bytes()[1]) < cut {
                    *v = 0
                }
            }
            continue;
        }
        if rd.take(1)? != 0 {
            let mask = rd.take(p)?;
            for (i, c) in line.iter_mut().enumerate() {
                if mask & (1 << (i % p)) != 0 && rd.take(1)? != 0 {
                    *c = 0;
                }
            }
        }
        *line.first_mut().ok_or(Error::Bounds)? =
            u8::try_from(rd.take(2)?).map_err(|_| Error::Invalid)?;
        *line.last_mut().ok_or(Error::Bounds)? =
            u8::try_from(rd.take(2)?).map_err(|_| Error::Invalid)?;
    }
    let mut model = [0u8; 4 * MAX_PERIOD];
    for c in model.iter_mut().take(4 * p) {
        *c = u8::try_from(rd.take(2)?).map_err(|_| Error::Invalid)?;
        if *c == 0 {
            return Err(Error::Invalid);
        }
    }
    for line in raster.chunks_exact_mut(n) {
        for i in 1..n - 1 {
            if line.get(i) != Some(&0) {
                let index = slot(line, i, p).ok_or(Error::Bounds)?;
                *line.get_mut(i).ok_or(Error::Bounds)? = *model.get(index).ok_or(Error::Invalid)?;
            }
        }
    }
    if rd.buf != 0 || !rd.input.len().is_multiple_of(3) {
        return Err(Error::Invalid);
    }
    if (header[1] & 0x80 != 0) == rd.input.is_empty() {
        return Err(Error::Invalid);
    }
    for (k, corr) in rd.input.as_chunks::<3>().0.iter().enumerate() {
        if (corr[2] & 0x80 != 0) != ((k + 1) * 3 == rd.input.len()) {
            return Err(Error::Invalid);
        }
        let id = corr[2] & 0x7f;
        let pos = usize::from(u16::from_le_bytes([corr[0], corr[1]]));
        if pos >= raster.len() || id > 3 || id == 0 {
            return Err(Error::Invalid);
        }
        *raster.get_mut(pos).ok_or(Error::Invalid)? = id;
    }
    let colors = [header[22], header[23], header[24], header[25]].map(|c| u32::from(c) * 0x10101);
    if let Some(expected) = hash {
        let decoded = raster
            .chunks_exact(n)
            .flat_map(|v| v.iter().take(n - 1).skip(1))
            .map(|&c| colors.get(usize::from(c)).map(|v| v.to_le_bytes()[0]))
            .collect::<Option<Vec<_>>>()
            .ok_or(Error::Invalid)?;
        if peerdesk_core::kv::content_hash(&decoded).as_bytes() != expected {
            return Ok(());
        }
    }
    let start = usize::from(y) * usize::from(width) + usize::from(x);
    for (j, line) in raster.chunks_exact(n).enumerate() {
        let i = start + j * usize::from(width);
        let inset = usize::from(hash.is_some());
        for (target, &c) in dst
            .get_mut(i..i + n)
            .ok_or(Error::Bounds)?
            .iter_mut()
            .zip(line)
            .take(n - inset)
            .skip(inset)
        {
            *target = *colors.get(usize::from(c)).ok_or(Error::Invalid)?;
        }
    }
    Ok(())
}

#[cfg(feature = "h264-scroll-strip")]
pub(super) fn pack_strip(
    width: u16,
    height: u16,
    px: &[u32],
    area: (u16, u16, u16, u16),
) -> Option<Vec<u8>> {
    Image {
        source: 0,
        width,
        height,
        px,
    }
    .pack(area)
    .map(|p| p.bytes)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn text_roundtrip_is_independent_and_exact_with_irregular_pixels() {
        let mut src = vec![0xffffff; 128 * 96];
        for (y, row) in src.chunks_exact_mut(128).enumerate() {
            if y % 12 < 9 {
                for i in (1..121).step_by(9) {
                    row[i..i + 3].copy_from_slice(&[0xcccccc, 0x222222, 0x555555]);
                }
            }
        }
        src[400] = 0x555555;
        src[500] = 0xcccccc;
        let packets = encode_priority(77, 128, 96, &src).unwrap();
        assert!(!packets.is_empty());
        let mut overlay = vec![u32::MAX; 128 * 96];
        for p in packets.iter().rev() {
            assert_eq!(rect(&p.bytes), Ok((p.x, p.y, p.w, p.h)));
            assert!(p.bytes.len() <= MAX_PAYLOAD);
            apply(&p.bytes, 77, 128, 96, &mut overlay).unwrap();
            apply(&p.bytes, 77, 128, 96, &mut overlay).unwrap();
        }
        for (i, &c) in overlay.iter().enumerate() {
            if c != u32::MAX {
                assert_eq!(src[i], c)
            }
        }
        let p = packets.iter().find(|p| p.bytes[1] & 0x80 != 0).unwrap();
        let mut dst = vec![u32::MAX; src.len()];
        assert_eq!(apply(&p.bytes, 78, 128, 96, &mut dst), Err(Error::Stale));
        assert_eq!(apply(&p.bytes, 77, 96, 128, &mut dst), Err(Error::Bounds));
        for cut in 0..p.bytes.len() {
            assert!(apply(&p.bytes[..cut], 77, 128, 96, &mut dst).is_err());
        }
        let mut corrupt = p.bytes.clone();
        let end = corrupt.len();
        corrupt[end - 3..end - 1].copy_from_slice(&[255, 255]);
        assert!(apply(&corrupt, 77, 128, 96, &mut dst).is_err());
        assert!(dst.iter().all(|&p| p == u32::MAX));
    }

    #[test]
    fn grayscale_only_does_not_replace_colour_tiles() {
        let mut src = vec![0xffffff; 128 * 96];
        for (i, c) in src.iter_mut().enumerate() {
            if i % 16 == 1 {
                *c = 0xff0088
            }
        }
        assert!(encode_priority(77, 128, 96, &src).unwrap().is_empty());
    }
}
