//! 真实 H.264 的源变化和实际显示序列。保留同刻事件的会话顺序，离线按显示区间积分。
use peerdesk_core::time::Time;
use std::io::{self, Write};

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Source {
        source: usize,
        at_us: u64,
    },
    Shown {
        source: usize,
        at_us: u64,
        frame_id: u32,
        captured_source: usize,
        captured_us: u64,
        psnr: f64,
    },
    End {
        source: usize,
        at_us: u64,
    },
}

#[derive(Default)]
pub(crate) struct Trace {
    changes: Vec<Time>,
    events: Vec<Event>,
}

impl Trace {
    pub(crate) fn step(&mut self, now: Time, moved: bool) {
        if moved || self.changes.is_empty() {
            self.changes.push(now);
            self.events.push(Event::Source {
                source: self.changes.len(),
                at_us: now.micros(),
            });
        }
    }

    pub(crate) fn shown(&mut self, now: Time, frame_id: u32, captured: Time, psnr: f64) {
        // 每次采集都在本帧 step 之后。使用实际交付帧的采集时刻，编码期间可能已经切窗。
        self.events.push(Event::Shown {
            source: self.changes.len(),
            at_us: now.micros(),
            frame_id,
            captured_source: self.changes.partition_point(|t| *t <= captured),
            captured_us: captured.micros(),
            psnr,
        });
    }

    pub(crate) fn finish(mut self, now: Time) -> Vec<Event> {
        self.events.push(Event::End {
            source: self.changes.len(),
            at_us: now.micros(),
        });
        self.events
    }
}

/// 每段的最后一次实际显示。跨段沿用同一张图时保留原来的时间和版本。
#[derive(Debug, Clone, Default)]
pub struct Freshness(Vec<Boundary>);

#[derive(Debug, Clone)]
struct Boundary {
    at: Time,
    source: usize,
    current_db: f64,
    shown: Option<Displayed>,
}

#[derive(Debug, Clone)]
struct Displayed {
    frame: u32,
    source: usize,
    capture_us: u64,
    shown_us: u64,
    capture_db: f64,
    lag_db: Option<f64>,
}

impl Freshness {
    pub(crate) fn record(
        &mut self,
        trace: &Trace,
        at: Time,
        current_db: f64,
        compare_capture: impl Fn(u32) -> Option<f64>,
    ) {
        let shown = trace.events.iter().rev().find_map(|event| {
            let Event::Shown {
                frame_id,
                captured_source,
                captured_us,
                at_us,
                psnr,
                ..
            } = *event
            else {
                return None;
            };
            Some(Displayed {
                frame: frame_id,
                source: captured_source,
                capture_us: captured_us,
                shown_us: at_us,
                capture_db: psnr,
                lag_db: compare_capture(frame_id),
            })
        });
        self.0.push(Boundary {
            at,
            source: trace.changes.len(),
            current_db,
            shown,
        });
    }

    /// 三个比较对象独立计量。没有显示不写旧阶段样本，也不补零。
    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        let db = |x: Option<f64>| {
            x.filter(|v| v.is_finite())
                .map_or_else(|| "NA".to_owned(), |v| v.to_string())
        };
        writeln!(out, "phase,end_us,current_source,frame_id,captured_source,captured_us,shown_us,pending_changes,shown_to_capture_db,shown_to_current_db,capture_to_current_db")?;
        for (i, b) in self.0.iter().enumerate() {
            write!(out, "{},{},{},", i + 1, b.at.micros(), b.source)?;
            let Some(d) = &b.shown else {
                writeln!(out, "NA,NA,NA,NA,NA,NA,NA,NA")?;
                continue;
            };
            let changes = b
                .source
                .checked_sub(d.source)
                .ok_or_else(|| io::Error::other("显示版本越过当前采集"))?;
            writeln!(
                out,
                "{},{},{},{},{changes},{},{},{}",
                d.frame,
                d.source,
                d.capture_us,
                d.shown_us,
                db(Some(d.capture_db)),
                db(Some(b.current_db)),
                db(d.lag_db)
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freshness_uses_the_last_presented_identity_across_boundaries() -> io::Result<()> {
        let mut trace = Trace::default();
        let mut f = Freshness::default();
        trace.step(Time(0), true);
        f.record(&trace, Time(1), 0., |_| panic!("无显示不应计算画质"));
        trace.shown(Time(2), 3, Time(0), 21.);
        trace.shown(Time(2), 4, Time(0), 40.);
        trace.step(Time(3), true);
        f.record(&trace, Time(4), 14., |id| (id == 4).then_some(13.));
        trace.step(Time(5), true);
        f.record(&trace, Time(6), 15., |_| None);
        let mut rows = Vec::new();
        f.write(&mut rows)?;
        let data = String::from_utf8(rows).unwrap();
        assert_eq!(
            data.lines().skip(1).collect::<Vec<_>>(),
            [
                "1,1,1,NA,NA,NA,NA,NA,NA,NA,NA",
                "2,4,2,4,1,0,2,1,40,14,13",
                "3,6,3,4,1,0,2,2,40,15,NA",
            ]
        );
        Ok(())
    }
}
