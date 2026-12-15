mod qp;
use qp::{Budget, Coded, Kind, Pressure, QpControl, Queue};
use std::io::{BufWriter, Write};
fn main() -> std::io::Result<()> {
    let mut q = QpControl::default();
    let mut out = BufWriter::new(std::io::stdout().lock());
    for i in 0..300_000u64 {
        let kind = match i % 19 {
            0 => Kind::Key,
            1..=5 | 10..=12 => Kind::Change,
            _ => Kind::Refine,
        };
        if i % 41 == 0 {
            q.on_still();
        }
        let cap = (i % 2 == 0).then_some(32);
        let step = (i % 3 == 0).then_some(i % 23_341);
        #[cfg(legacy)]
        {
            q.set_cap(cap);
            q.set_refine_step(step);
        }
        #[cfg(not(legacy))]
        q.set_limits(cap, step);
        let budget = Budget {
            target: [0, 1, 489, 1_023, 4_294, 12_119, 100_000][(i % 7) as usize],
            key_allowed: (i * 527) % 90_001,
            queue: match i % 11 {
                0 => Queue::Unknown,
                1 => Queue::Below,
                2 => Queue::Recovering,
                3 => Queue::Unreported,
                4 => Queue::Full(Pressure::Ordinary),
                _ => q.full_queue(i % 3 == 1, i % 2 == 1, |b| b < 2_300),
            },
        };
        let area = (i % 5 != 0).then_some((i * 17) % 1100);
        let pixels = [320 * 180, 1280 * 720, 1920 * 1080, 3840 * 2160][(i % 4) as usize];
        let selection = q.choose(kind, budget, pixels, area, None);
        writeln!(out, "{selection:?}")?;
        q.commit_frame(
            kind,
            (i * 2153) % 20_011,
            selection.qp,
            pixels,
            Coded::Unknown,
            budget,
        );
    }
    out.flush()
}
