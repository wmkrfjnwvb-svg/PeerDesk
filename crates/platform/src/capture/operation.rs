//! 对照会话中，从离散输入注入到第一次取到变化。按序号对齐控制端，
//! 不从相近耗时猜配对，不改变操作戳、取帧和派发决策。
use super::response::Read;
use peerdesk_core::reaction::REACTION_LIMIT_US;
use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_micros(REACTION_LIMIT_US);
const PENDING: usize = 64;
const DETAILS: usize = 24;

#[derive(Debug, Default)]
pub(crate) struct Activity {
    idle: AtomicU32,
    other: AtomicU32,
}

impl Activity {
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn incomplete(&self, idle: bool) {
        let counter = if idle { &self.idle } else { &self.other };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    fn snapshot(&self) -> [u32; 2] {
        [
            self.idle.load(Ordering::Relaxed),
            self.other.load(Ordering::Relaxed),
        ]
    }
}

#[derive(Debug)]
struct Input {
    seq: u32,
    at: Instant,
    counters: Option<[u32; 2]>,
}

#[derive(Debug)]
struct Sample {
    input: Input,
    read: Read,
    pickup: Instant,
    counters: Option<[u32; 2]>,
}

#[derive(Debug, Default)]
pub(super) struct Operations {
    pub(super) activity: Option<Arc<Activity>>,
    pending: VecDeque<Input>,
    samples: Vec<Sample>,
    omitted: u32,
    expired: u32,
    reopened: u32,
}

impl Operations {
    pub(super) fn input(&mut self, seq: u32, at: Instant) {
        if self.pending.len() == PENDING {
            self.pending.pop_front();
            self.omitted = self.omitted.saturating_add(1);
        }
        if self.samples.capacity() == 0 {
            self.samples.reserve_exact(DETAILS);
        }
        self.pending.push_back(Input {
            seq,
            at,
            counters: self.activity.as_deref().map(Activity::snapshot),
        });
    }

    fn expire(&mut self, now: Instant) {
        while self
            .pending
            .front()
            .is_some_and(|i| now.saturating_duration_since(i.at) > LIMIT)
        {
            self.pending.pop_front();
            self.expired = self.expired.saturating_add(1);
        }
    }

    pub(super) fn pickup(&mut self, read: Read, pickup: Instant, reopened: bool) {
        if self.pending.is_empty() {
            return;
        }
        self.expire(pickup);
        let counters = self.activity.as_deref().map(Activity::snapshot);
        for input in self.pending.drain(..) {
            if reopened {
                self.reopened = self.reopened.saturating_add(1);
            } else if self.samples.len() == DETAILS {
                self.omitted = self.omitted.saturating_add(1);
            } else {
                self.samples.push(Sample {
                    input,
                    read,
                    pickup,
                    counters,
                });
            }
        }
    }

    // 全部在会话统计节拍格式化。负数明确标示输入前的时间，缺少系统时钟不补零。
    pub(super) fn append(&mut self, out: &mut String, now: Instant) {
        self.expire(now);
        if self.samples.is_empty() && self.omitted == 0 && self.expired == 0 && self.reopened == 0 {
            return;
        }
        out.push_str(" capture_input_us=");
        for (i, sample) in self.samples.drain(..).enumerate() {
            if i != 0 {
                out.push(',');
            }
            let Sample {
                input,
                read,
                pickup,
                counters,
            } = sample;
            let us = |t: Instant| {
                if t >= input.at {
                    i64::try_from(t.duration_since(input.at).as_micros()).unwrap_or(i64::MAX)
                } else {
                    -i64::try_from(input.at.duration_since(t).as_micros())
                        .unwrap_or(i64::MAX)
                        .max(1)
                }
            };
            let _ = write!(out, "{}/{}/", input.seq, us(read.waiting));
            if let Some(p) = read.presentation {
                if let Some(t) = p.composed {
                    let _ = write!(out, "{}", us(t));
                } else {
                    out.push_str("NA");
                }
                let _ = write!(out, "/{}", us(p.acquired));
            } else {
                out.push_str("NA/NA");
            }
            let _ = write!(
                out,
                "/{}/{}/{}",
                us(read.ready),
                us(read.published),
                us(pickup)
            );
            if let (Some([a, b]), Some([c, d])) = (input.counters, counters) {
                let _ = write!(out, "/{}/{}", c.wrapping_sub(a), d.wrapping_sub(b));
            } else {
                out.push_str("/NA/NA");
            }
        }
        let _ = write!(
            out,
            " capture_omitted={} capture_expired={} capture_reopened={}",
            std::mem::take(&mut self.omitted),
            std::mem::take(&mut self.expired),
            std::mem::take(&mut self.reopened)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Presentation;

    #[test]
    fn one_picture_two_inputs_and_pre_input_composition_keep_their_own_times() {
        let t = Instant::now();
        let at = |n| t + Duration::from_micros(n);
        let activity = Arc::new(Activity::default());
        let mut log = Operations {
            activity: Some(activity.clone()),
            ..Operations::default()
        };
        log.input(u32::MAX, at(2));
        activity.incomplete(true);
        log.input(0, at(7));
        activity.incomplete(false);
        log.pickup(
            Read {
                waiting: t,
                ready: at(12),
                published: at(13),
                presentation: Some(Presentation {
                    composed: Some(at(5)),
                    acquired: at(10),
                }),
            },
            at(20),
            false,
        );
        let mut line = String::new();
        log.append(&mut line, at(21));
        assert!(
            line.contains("4294967295/-2/3/8/10/11/18/1/1,0/-7/-2/3/5/6/13/0/1"),
            "{line}"
        );
        line.clear();
        log.append(&mut line, at(22));
        assert!(line.is_empty());
    }

    #[test]
    fn bounded_windows_report_expiry_restart_and_missing_system_clocks() {
        let t = Instant::now();
        let mut log = Operations::default();
        let mut read = Read {
            waiting: t,
            ready: t,
            published: t,
            presentation: None,
        };
        log.pickup(read, t, false);
        for n in 0..65 {
            log.input(n, t);
        }
        log.pickup(read, t, false);
        log.input(66, t);
        log.pickup(read, t, true);
        log.input(67, t);
        let mut line = String::new();
        log.append(&mut line, t + LIMIT + Duration::from_micros(1));
        assert!(line.contains("capture_input_us=1/0/NA/NA/0/0/0/NA/NA"));
        assert!(line.contains("capture_omitted=41 capture_expired=1 capture_reopened=1"));
        read.presentation = Some(Presentation::callback(t));
        log.input(68, t);
        log.pickup(read, t, false);
        log.append(&mut line, t);
        assert!(line.contains("68/0/NA/0/0/0/0/NA/NA"));
    }
}
