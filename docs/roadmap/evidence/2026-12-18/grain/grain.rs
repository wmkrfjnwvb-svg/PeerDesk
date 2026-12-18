// 独立夹具。输入为原有轨迹的 I420 序列。仅在可见区域做处理。
use peerdesk_media::{
    backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted},
    soft::OpenH264Backend,
};
use std::io::{BufWriter, Read, Write};
use std::time::Instant;
const W: usize = 2560;
const H: usize = 1440;
const N: usize = W * H;
const LEN: usize = N * 3 / 2;

// 一张源图只用前一张原图判断变化，展示过程由 score.cpp 独立处理。
// 每个 16 × 16 块中等距取 64 个点，有一半的亮度变化超出 3 才处理。
// 不改最外一圈。超出亮度阈值的邻点没有贡献，分母仍按邻域大小计算。
fn filter(
    src: &[u8],
    prev: &[u8],
    out: &mut [u8],
    threshold: i16,
    edge_gain: i16,
    flat_gain: i16,
    taps: i16,
) {
    out.copy_from_slice(src);
    for row in (0..H).step_by(16) {
        for x in (0..W).step_by(16) {
            let j = row * W + x;
            if (0..4).all(|r| {
                let i = j + 4 * r * W;
                src[i..i + 16] == prev[i..i + 16]
            }) {
                continue;
            }
            let mut changed = 0;
            for dy in (0..16).step_by(2) {
                let i = j + dy * W;
                for dx in (0..16).step_by(2) {
                    changed += usize::from(src[i + dx].abs_diff(prev[i + dx]) > 3);
                }
            }
            if changed < 32 {
                continue;
            }
            for y in row.max(1)..(row + 16).min(H - 1) {
                let i = y * W + x;
                for dx in usize::from(x == 0)..(16 - usize::from(x + 16 == W)) {
                    let z = i + dx;
                    let c = i16::from(src[z]);
                    let delta = |v: u8| {
                        let d = i16::from(v) - c;
                        if d.abs() <= threshold {
                            d
                        } else {
                            0
                        }
                    };
                    let mut sum = delta(src[z - 1])
                        + delta(src[z + 1])
                        + delta(src[z - W])
                        + delta(src[z + W]);
                    if taps >= 6 {
                        sum += delta(src[z - W + 1]) + delta(src[z + W - 1]);
                    }
                    if taps == 8 {
                        sum += delta(src[z - W - 1]) + delta(src[z + W + 1]);
                    }
                    // 原图强边优先保结构，低对比区域优先减少量化后残留的颗粒。
                    let gain = if edge_gain != flat_gain {
                        let edge = [z - 1, z + 1, z - W, z + W]
                            .iter()
                            .any(|&j| src[j].abs_diff(src[z]) >= 32);
                        if edge {
                            edge_gain
                        } else {
                            flat_gain
                        }
                    } else {
                        flat_gain
                    };
                    let den = 16 * taps;
                    out[z] = (c + (sum * gain + den / 2).div_euclid(den)) as u8;
                }
            }
        }
    }
}

// 仅固定试验。启用时间由 QP 序列决定。接收侧复核也读同一张表，未实现端上协商。
fn schedule(qps: &str, limit: i16, extra: u8, gradual: bool) -> Vec<(u8, bool)> {
    let mut last = None;
    let mut same = 0;
    qps.lines()
        .map(|row| {
            let q: u8 = row.split_whitespace().last().unwrap().parse().unwrap();
            same = if last == Some(q) { same + 1 } else { 0 };
            last = Some(q);
            if (3..=32).contains(&q) && limit > 0 {
                if same < 2 {
                    (q - 1 - if gradual && same == 0 { 0 } else { extra }, false)
                } else {
                    (q - 1, true)
                }
            } else {
                (q, false)
            }
        })
        .collect()
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let limit: i16 = args[1].parse().unwrap();
    let taps: i16 = args[2].parse().unwrap();
    let extra: u8 = args[3].parse().unwrap();
    let edge_gain: i16 = args[4].parse().unwrap();
    let flat_gain: i16 = args[5].parse().unwrap();
    assert!(matches!(taps, 4 | 6 | 8) && (0..=32).contains(&limit));
    assert!(extra <= 2 && (0..=16).contains(&edge_gain) && (0..=16).contains(&flat_gain));
    let qps = std::fs::read_to_string("qps.txt").unwrap();
    let steps = schedule(
        &qps,
        limit,
        extra,
        args.get(7).is_some_and(|v| v == "gradual"),
    );
    assert_eq!(steps.len(), 705);
    let mut input = std::io::stdin().lock();
    let mut out = BufWriter::new(std::fs::File::create(&args[6]).unwrap());
    let mut frame = vec![0u8; LEN];
    let mut previous = vec![0u8; N];
    let mut filtered = vec![0u8; N];
    let mut encoder = if limit == 0 {
        OpenH264Backend::new()
    } else {
        OpenH264Backend::main_profile()
    };
    encoder
        .reconfigure(
            (W as u16, H as u16),
            Rates {
                bps: 16790400,
                fps: 360,
            },
        )
        .unwrap();
    println!("frame_id,qp,filtered,body_bytes,filter_us,encode_us");
    for (i, (qp, active)) in steps.into_iter().enumerate() {
        input.read_exact(&mut frame).unwrap();
        let t = Instant::now();
        let raw = &frame[..N];
        if active {
            filter(
                raw,
                &previous,
                &mut filtered,
                limit,
                edge_gain,
                flat_gain,
                taps,
            );
        }
        if limit > 0 {
            previous.copy_from_slice(raw);
        }
        let y = if active { &filtered[..] } else { raw };
        let us = t.elapsed().as_micros();
        let id = i + 8;
        let (len, enc) = {
            let t = Instant::now();
            let req = FrameAsk {
                token: id as u64,
                budget: 16790,
                qp: Some(qp),
                keyframe: i == 0,
            };
            let pic = FrameInput::I420 {
                y,
                u: &frame[N..N + N / 4],
                v: &frame[N + N / 4..],
            };
            let Submitted::Ready(Finished::Frame(f)) = encoder.submit(pic, req).unwrap() else {
                panic!()
            };
            let enc = t.elapsed().as_micros();
            assert_eq!(f.key, i == 0);
            out.write_all(&f.data).unwrap();
            (f.data.len() + 6, enc)
        };
        println!("{id},{qp},{active},{len},{us},{enc}");
    }
    out.flush().unwrap();
    assert_eq!(input.read(&mut [0]).unwrap(), 0);
}
