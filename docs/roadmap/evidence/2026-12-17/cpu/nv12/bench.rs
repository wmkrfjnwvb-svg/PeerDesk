#![allow(dead_code)]
use openh264::{decoder::Decoder, formats::YUVSource};
use std::{fs, hint::black_box, time::Instant};
#[derive(Debug)]
enum Error {
    Inconsistent(&'static str),
    InvalidArgument(&'static str),
}
mod original {
    use crate::Error;
    include!("original.rs");
}
mod candidate {
    use crate::Error;
    include!("candidate.rs");
}

// Linux 复核时同时保留线程 CPU 时间与单调时钟，排队和调度波动不能从墙钟删去。
fn cpu_ns() -> i128 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    i128::from(t.tv_sec) * 1_000_000_000 + i128::from(t.tv_nsec)
}

fn main() {
    let src = std::env::args_os().nth(1).unwrap();
    let mut dec = Decoder::new().unwrap();
    let count: usize = std::env::args().nth(2).unwrap().parse().unwrap();
    let repeats: usize = std::env::args().nth(3).unwrap().parse().unwrap();
    println!("frame,round,new_first,original_ns,candidate_ns,y_stride,u_stride,v_stride,original_cpu_ns,candidate_cpu_ns");
    for n in 8..8 + count {
        let data = fs::read(std::path::Path::new(&src).join(format!("{n}.bin"))).unwrap();
        let input = dec.decode(&data).unwrap().unwrap();
        assert_eq!(input.dimensions(), (2560, 1440));
        let (a, b, c) = input.strides();
        let y = (input.y(), a);
        let u = (input.u(), b);
        let v = (input.v(), c);
        let old = || {
            let start = Instant::now();
            let cpu = cpu_ns();
            let nv =
                original::Nv12::from_i420(2560, 1440, black_box(y), black_box(u), black_box(v))
                    .unwrap();
            black_box(nv.data());
            (start.elapsed().as_nanos(), cpu_ns() - cpu, nv)
        };
        let new = || {
            let start = Instant::now();
            let cpu = cpu_ns();
            let nv =
                candidate::Nv12::from_i420(2560, 1440, black_box(y), black_box(u), black_box(v))
                    .unwrap();
            black_box(nv.data());
            (start.elapsed().as_nanos(), cpu_ns() - cpu, nv)
        };
        for k in 0..=repeats {
            let flag = (n + k) % 2;
            let ((x, xc, p), (z, zc, q)) = if flag == 0 {
                (old(), new())
            } else {
                let r = new();
                (old(), r)
            };
            assert!(p.data() == q.data());
            if k > 0 {
                println!("{n},{k},{flag},{x},{z},{a},{b},{c},{xc},{zc}");
            }
        }
    }
}
