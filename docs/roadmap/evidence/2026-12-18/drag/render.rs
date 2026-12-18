use peerdesk_e2e::{Action, RealisticDesktop};
use std::io::Write;
fn main() {
    let mut desk = RealisticDesktop::new(2240, 1400, 1).unwrap();
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    for id in 0..=60u16 {
        if id > 0 {
            assert!(desk.step(Action::Dragging).unwrap());
        }
        let mut s = desk.screen().clone();
        s.fill(0, 32, 2240, 32, 0xffffff);
        s.fill(0, 32, id * 32, 32, 0);
        let v: Vec<u8> = s.pixels().iter().flat_map(|p| p.to_le_bytes()).collect();
        out.write_all(&v).unwrap();
    }
}
