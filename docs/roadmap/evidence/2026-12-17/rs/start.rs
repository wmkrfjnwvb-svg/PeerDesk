// 用同一进程串行验证两版的校验、单片缺失修复和达到保护上限的恢复。
use std::{fs, hint::black_box, time::Instant};
mod candidate;
pub mod error;
mod original;
type Recovery = Option<Vec<(usize, Vec<u8>)>>;
fn run(frame: usize, data: &[&[u8]], m: usize, round: usize) {
    let start = (frame + round + std::env::args().nth(3).unwrap().parse::<usize>().unwrap()) & 1;
    let mut times = [[0; 3]; 2];
    let mut checks = [Vec::new(), Vec::new()];
    for which in [start, 1 - start] {
        let enc = [original::encode, candidate::encode][which];
        let t = Instant::now();
        let parity = black_box(enc(black_box(data), m).unwrap());
        times[which][0] = t.elapsed().as_nanos();
        checks[which] = parity;
    }
    assert_eq!(checks[0], checks[1]);
    for (index, missing) in [1, m].into_iter().enumerate() {
        let mut inputs: Vec<_> = data.iter().copied().map(Some).collect();
        for j in 0..missing {
            inputs[(j + frame) % data.len()] = None;
        }
        for which in [1 - start, start] {
            let received: Vec<_> = checks[1 - which]
                .iter()
                .map(|r| Some(r.as_slice()))
                .collect();
            let dec = [original::reconstruct, candidate::reconstruct][which];
            let t = Instant::now();
            let fixed: Recovery = black_box(dec(black_box(&inputs), &received, m));
            times[which][index + 1] = t.elapsed().as_nanos();
            let fixed = fixed.unwrap();
            assert_eq!(fixed.len(), missing);
            for (i, packet) in fixed {
                assert!(inputs[i].is_none());
                assert_eq!(data[i], &packet[..data[i].len()]);
                assert!(packet[data[i].len()..].iter().all(|v| *v == 0));
            }
        }
    }
    println!(
        "{frame},{round},{start},{},{},{},{},{},{}",
        times[0][0], times[1][0], times[0][1], times[1][1], times[0][2], times[1][2]
    );
}
fn main() {
    let dir = std::env::args().nth(1).unwrap();
    let rounds: usize = std::env::args().nth(2).unwrap().parse().unwrap();
    println!(
        "id,round,first,old_encode_ns,new_encode_ns,old_one_ns,new_one_ns,old_all_ns,new_all_ns"
    );
    for line in fs::read_to_string("records.csv").unwrap().lines().skip(1) {
        let fields: Vec<usize> = line
            .split(',')
            .take(5)
            .map(|f| f.parse().unwrap())
            .collect();
        let [i, n, width, k, m] = fields[..] else {
            unreachable!()
        };
        let mut pixels = if i == 8 {
            vec![1, 1, 10, 0, 5, 160]
        } else {
            vec![1, u8::from(i == 1), 5, 0, 2, 208]
        };
        pixels.extend(fs::read(format!("{dir}/{i}.bin")).unwrap());
        assert_eq!(pixels.len(), n);
        let series: Vec<_> = pixels.chunks(width).collect();
        assert_eq!(series.len(), k);
        for r in 0..rounds {
            run(i, &series, m, r);
        }
    }
}
