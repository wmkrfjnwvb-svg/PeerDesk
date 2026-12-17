use peerdesk_e2e::content::{Action, RealisticDesktop};
use std::{hint::black_box, io::BufRead, time::Instant};
mod new;
mod old;
type Convert = fn(&[u32], usize, &mut Vec<u8>, &mut Vec<u8>, &mut Vec<u8>);
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let w = args[1].parse::<u16>().unwrap();
    let h = args[2].parse::<u16>().unwrap();
    let mut desktop = RealisticDesktop::new(w, h, 1).unwrap();
    let mut next = 0;
    let mut left = (vec![], vec![], vec![]);
    let mut right = left.clone();
    println!("frame,trial,a_first,before_ns,after_ns");
    for line in std::io::stdin().lock().lines().skip(1) {
        let line = line.unwrap();
        let fields: Vec<_> = line.split(',').collect();
        let id = fields[0].parse::<u32>().unwrap();
        let target = fields[1].parse::<u32>().unwrap() / 2777 + 1;
        while next < target {
            desktop.step(Action::Video).unwrap();
            next += 1;
        }
        let px = desktop.screen().pixels();
        let run = |f: Convert, planes: &mut (Vec<u8>, Vec<u8>, Vec<u8>)| {
            let start = Instant::now();
            black_box(f)(
                black_box(px),
                w as usize,
                &mut planes.0,
                &mut planes.1,
                &mut planes.2,
            );
            let time = start.elapsed().as_nanos();
            black_box(planes);
            time
        };
        for trial in 0..=4 {
            let prior = (trial + id) % 2 == 0;
            let (a, b) = if prior {
                let a = run(old::rgb_to_i420, &mut left);
                (a, run(new::rgb_to_i420, &mut right))
            } else {
                let b = run(new::rgb_to_i420, &mut right);
                (run(old::rgb_to_i420, &mut left), b)
            };
            assert!(
                left == right
                    && left.0.len() == px.len()
                    && left.1.len() == px.len() / 4
                    && left.2.len() == px.len() / 4
            );
            if trial != 0 {
                println!("{id},{trial},{prior},{a},{b}");
            }
        }
    }
}
