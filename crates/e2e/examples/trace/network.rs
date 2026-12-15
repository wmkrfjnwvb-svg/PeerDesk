//! 写入和慢速时钟只存在于仿真入口。每个虚拟时刻对齐相同起点，不累加 sleep 误差。
use peerdesk_core::{
    trace::{
        network::{self, Observer, Row},
        TraceId,
    },
    Time,
};
use std::{
    cell::RefCell,
    fs::File,
    io::{self, BufWriter, Write},
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

struct Sink<W> {
    writer: RefCell<W>,
    error: RefCell<Option<io::Error>>,
    start: Instant,
    slow: bool,
}

fn id(n: Option<u32>) -> String {
    n.map_or_else(|| "NA".into(), |v| v.to_string())
}
fn remaining(at: Time, elapsed: Duration) -> Duration {
    Duration::from_micros(at.micros())
        .saturating_mul(10)
        .saturating_sub(elapsed)
}
impl<W: Write> Sink<W> {
    fn write(&self, op: impl FnOnce(&mut W) -> io::Result<()>) {
        if self.error.borrow().is_none() {
            if let Err(e) = op(&mut self.writer.borrow_mut()) {
                self.error.replace(Some(e));
            }
        }
    }
}
impl<W: Write> Observer for Sink<W> {
    fn clock(&self, now: Time) {
        if self.slow {
            self.write(Write::flush);
            let wait = remaining(now, self.start.elapsed());
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
        }
    }
    fn record(&self, row: Row<'_>) {
        let elapsed = self.start.elapsed().as_nanos();
        self.write(|out| {
            writeln!(
                out,
                "{:016x},{},{},{},{},{},{},{},{},{},{},\"{}\"",
                row.trace.0,
                row.step,
                row.at.micros(),
                elapsed,
                row.phase,
                row.call,
                row.parent,
                row.label,
                id(row.keys.frame),
                id(row.keys.media),
                id(row.keys.feedback),
                row.detail.replace('"', "\"\"")
            )
        });
    }
}

pub(super) fn capture<T>(
    path: &Path,
    world: &str,
    slow: bool,
    run: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let trace = u64::from_str_radix(world, 16).map_err(|e| e.to_string())?;
    let file = File::create(path).map_err(|e| e.to_string())?;
    let mut writer = BufWriter::new(file);
    writeln!(writer,"trace_id,step,at_us,elapsed_ns,phase,call_id,parent_id,function,frame_id,media_seq,feedback_seq,detail").map_err(|e|e.to_string())?;
    let sink = Rc::new(Sink {
        writer: RefCell::new(writer),
        start: Instant::now(),
        slow,
        error: RefCell::new(None),
    });
    let result = network::observe(TraceId(trace), sink.clone(), run);
    sink.write(Write::flush);
    if let Some(e) = sink.error.take() {
        return Err(e.to_string());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slow_clock_uses_the_original_deadline_even_after_an_overrun() {
        assert_eq!(
            remaining(Time(1000), Duration::from_millis(6)),
            Duration::from_millis(4)
        );
        assert!(remaining(Time(1000), Duration::from_millis(12)).is_zero());
    }
}
