//! 只核算 720p 首幅原片。与现有行间复制实验共用拆图、索引和解码逻辑。
#[path = "../src/palette/indices.rs"]
mod indices;
#[path = "../src/palette/map.rs"]
mod map;

use peerdesk_core::{
    proto::{HEADER_LEN, MAX_DATAGRAM, VIDEO_HEADER_LEN},
    transport::RS_PARITY_PREFIX,
    video::{FrameHeader, VideoDecoder, VideoEncoder},
};
use peerdesk_e2e::{luma_psnr, ContentPolicy, RealisticDesktop, SHARP_DB};
use peerdesk_media::{
    annexb::{nal_type, nal_units, NAL_IDR},
    slice_qp::SliceQp,
    soft::OpenH264Backend,
    H264Decoder, H264Encoder,
};
use std::io::{self, Write};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const HEAD: usize = HEADER_LEN + VIDEO_HEADER_LEN;
const DATA: usize = MAX_DATAGRAM - HEAD - RS_PARITY_PREFIX;
const OUTER: usize = 9 + 5; // palette::attach 的签名和长度，Reference::rows_key 的编号和类型

fn wire(payload: usize) -> usize {
    payload + HEAD * payload.div_ceil(DATA)
}

// 末片只有报头装得下时，不能把这部分空间当作净荷。
fn room(limit: usize, fixed: usize) -> Option<usize> {
    let packet = DATA + HEAD;
    let payload = limit / packet * DATA + (limit % packet).saturating_sub(HEAD);
    payload.checked_sub(fixed)
}

// 只统计最常用非零索引的二值图。每种邻域的概率表免费，其他颜色也不计费。
// 左四点、前两行各五点用原索引，图外补零。只用于量级对比，不是通用压缩下界。
fn binary_bytes(data: &[u8], width: usize) -> f64 {
    let primary = (1..=8)
        .max_by_key(|color| data.iter().filter(|p| *p == color).count())
        .unwrap_or(1);
    let mut counts = std::collections::BTreeMap::new();
    let mut prev = vec![0u8; width + 6];
    let mut older = prev.clone();
    for row in data.chunks_exact(width) {
        let mut current = vec![0u8; 4];
        current.extend_from_slice(row);
        for ((left, up), top) in current
            .windows(5)
            .zip(prev.windows(7))
            .zip(older.windows(7))
        {
            if let [a, b, c, d, bit] = left {
                let key = [a, b, c, d]
                    .into_iter()
                    .chain(up.iter().skip(2))
                    .chain(top.iter().skip(2))
                    .fold(0u64, |v, &p| (v << 4) | u64::from(p));
                let (zero, one) = counts.entry(key).or_insert((0u32, 0u32));
                if *bit == primary {
                    *one += 1;
                } else {
                    *zero += 1;
                }
            }
        }
        current.extend([0u8; 2]);
        older = prev;
        prev = current;
    }
    let cost = |n: u32| f64::from(n) * f64::from(n.max(1)).log2();
    counts
        .values()
        .map(|&(a, b)| cost(a + b) - cost(a) - cost(b))
        .sum::<f64>()
        / 8.0
}

struct Sample {
    binary: f64,
    idr: usize,
    fixed: usize,
    old: usize,
    rows: usize,
    db: f64,
}

fn measure(seed: u64) -> Result<Sample> {
    let desk = RealisticDesktop::new(1280, 720, seed)?;
    let source = desk.screen();
    let (background, layer, _) = map::Layer::split(source, true)?.ok_or("没有色层")?;
    let mut encoder = H264Encoder::with_max_bps(30, 30_000_000)
        .with_policy(&ContentPolicy::OFFICE)
        .with_startup_qp(Some(30))
        .with_hardware(|_, _, _, _| Err("只测软件编码".into()))
        .with_soft_backend(Box::new(OpenH264Backend::experimental_main_cabac()));
    let frame = encoder
        .encode(1, &background, true, usize::MAX)?
        .ok_or("没有首图")?;
    let (header, data) = FrameHeader::parse(&frame.payload)?;
    if !frame.key
        || !header.key
        || !nal_units(data).iter().any(|n| nal_type(n) == NAL_IDR)
        || SliceQp::new().frame(data).qp != Some(30)
    {
        return Err("首图不是 QP30 IDR".into());
    }
    let mut decoder = H264Decoder::new()?;
    let decoded = decoder.decode(&header, data)?.ok_or("没有回解画面")?;
    let old = layer.compress()?;
    let rows = layer.compress_rows()?;
    let restored = map::Layer::read_rows(&rows, decoded)?;
    if restored != layer || map::Layer::read(&old, decoded)? != layer {
        return Err("索引回解不一致".into());
    }
    let db = luma_psnr(&restored.apply(decoded)?, source);
    if !db.is_finite() || db < SHARP_DB {
        return Err("固定 QP30 未通过采集画质核验".into());
    }
    let index = indices::rows::compress_rows(&layer.indices, layer.size.0, layer.size.1)
        .ok_or("索引编码失败")?;
    let table = rows
        .strip_suffix(index.as_slice())
        .ok_or("无法分离色表")?
        .len();
    let idr = frame.payload.len();
    Ok(Sample {
        binary: binary_bytes(&layer.indices, layer.size.0),
        idr,
        fixed: idr + OUTER + table,
        old: old.len() - table,
        rows: index.len(),
        db,
    })
}

fn main() -> Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "seed,idr_with_header,wrapper_table,old_index,rows_index,payload,wire,room_20000,room_22668,room_23250,binary_estimate,db")?;
    for seed in 1..=12 {
        let Sample {
            binary,
            idr,
            fixed,
            old,
            rows,
            db,
        } = measure(seed)?;
        let payload = fixed + rows;
        let available =
            |limit| room(limit, fixed).map_or_else(|| "NA".to_string(), |n| n.to_string());
        writeln!(
            out,
            "{seed},{idr},{},{old},{rows},{payload},{},{},{},{},{binary:.1},{db:.6}",
            fixed - idr,
            wire(payload),
            available(20_000),
            available(22_668),
            available(23_250)
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn one_free_model_per_context_counts_only_unpredictable_bits() {
        assert_eq!(binary_bytes(&[1, 0], 2), 0.0);
        assert_eq!(binary_bytes(&[0, 1], 2), 0.25);
        assert_eq!(binary_bytes(&[2, 0, 2], 3), 0.0);
        assert_eq!(binary_bytes(&[2, 1, 0, 1], 4), 0.0);
    }
    use super::*;

    #[test]
    fn headers_and_partial_fragment_cost_wire_space() {
        assert_eq!(wire(1162), 1194);
        assert_eq!(wire(1163), 1227);
        assert_eq!(wire(30077), 30909);
        assert_eq!(room(20000, 19000), Some(456));
        assert_eq!(room(20000, 19457), None);
    }

    #[test]
    fn seed_four_matches_recorded_original_packets() -> Result<()> {
        let sample = measure(4)?;
        assert_eq!(wire(sample.fixed + sample.rows), 30909);
        assert!(sample.db >= 38.0 && sample.rows <= sample.old);
        Ok(())
    }
}
