use peerdesk_core::screen::Screen;
use peerdesk_e2e::content::{Action, RealisticDesktop};
use std::{hint::black_box, time::Instant};
fn main() {
    let mut args = std::env::args().skip(1);
    let w: u16 = args.next().unwrap().parse().unwrap();
    let h: u16 = args.next().unwrap().parse().unwrap();
    let mut source = RealisticDesktop::new(w, h, 1).unwrap();
    source.step(Action::Idle).unwrap();
    let screen = source.screen();
    let (dw, dh) = (w / 2, h / 2);
    let start = Instant::now();
    let mut sample = Vec::new();
    for trial in 0..=32 {
        let t = Instant::now();
        let output: Screen = black_box(screen)
            .downscale(black_box(dw), black_box(dh))
            .unwrap();
        let elapsed = t.elapsed().as_nanos();
        if trial == 0 {
            assert_eq!(output.pixels().len(), usize::from(dw) * usize::from(dh));
            for (y, row) in output.pixels().chunks_exact(usize::from(dw)).enumerate() {
                for (x, &p) in row.iter().enumerate() {
                    let i = 2 * y * usize::from(w) + 2 * x;
                    for shift in [0, 8, 16] {
                        let total: u32 = [i, i + 1, i + usize::from(w), i + usize::from(w) + 1]
                            .into_iter()
                            .map(|j| (screen.pixels()[j] >> shift) & 255u32)
                            .sum();
                        assert_eq!((p >> shift) & 255u32, (total + 2) / 4);
                    }
                }
            }
        } else {
            sample.push(elapsed);
            println!("{trial},{elapsed}");
        }
        black_box(&output);
    }
    sample.sort();
    eprintln!(
        "P50 {} P95 {} total {:?}",
        sample[15],
        sample[30],
        start.elapsed()
    );
}
