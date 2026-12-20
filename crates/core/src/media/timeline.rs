//! Counterfactual office admission on the events the live sender actually saw.
//! Only real dispatches consume a slot. A "start" in this trace is conditional
//! on the entire preceding real history. It is not a second stream of frames.
use super::admission::{Decision, Demand, Opportunity};
use super::{office, MediaSender, Time};
use std::fmt;

const RATE: u64 = 30;
const SECOND: u64 = 1_000_000;

fn tick_at(origin: Time, tick: u64) -> Time {
    let delta = (u128::from(tick) * u128::from(SECOND)).div_ceil(u128::from(RATE));
    origin.plus(u64::try_from(delta).unwrap_or(u64::MAX))
}

fn tick_of(origin: Time, now: Time) -> u64 {
    let us = now.since(origin);
    (us / SECOND) * RATE + ((us % SECOND) * RATE) / SECOND
}

/// Device lower bounds and non-clock constraints. No access to the next
/// source, frame size, receiver clock or feedback still in transit.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    min_gap: u64,
    drain: Option<Time>,
    probes_allow: bool,
}

impl MediaSender {
    #[must_use]
    pub fn timeline_limits(&self, now: Time) -> Limits {
        let fps = u64::from(self.fps().max(1));
        let device = self.capacity.interval_us(now);
        Limits {
            min_gap: if fps < RATE {
                SECOND.div_ceil(fps)
            } else {
                office::NORMAL_US
            }
            .max(device),
            drain: self.capacity.drain_until(now),
            probes_allow: self.probe_allows_media(),
        }
    }

    /// Host skips request_capture while the worker is busy. Never call
    /// request_at just for the trace: that would change the CC history.
    #[must_use]
    pub fn timeline_busy(
        &self,
        now: Time,
        demand: Demand,
        changed: bool,
        pacer_busy: bool,
    ) -> Opportunity {
        Opportunity {
            wanted: demand.wanted(),
            due: self.capture_due(now, demand, changed),
            encoding: true,
            pacer_busy,
            admission: self.admission(now),
        }
    }
}

#[derive(Default, Clone, Debug)]
struct Timeline {
    origin: Option<Time>,
    last_slot: Option<u64>,
    last_job: Option<Time>,
    idle_since: Option<Time>,
    epoch: u64,
}

#[derive(Clone, Copy, Debug)]
struct Window {
    epoch: u64,
    slot: u64,
    start: Time,
    next: Time,
    earliest: Time,
    reanchor: bool,
}

impl Timeline {
    fn window(&self, now: Time, limits: Limits, new_burst: bool) -> Window {
        let reanchor = self.origin.is_none() || new_burst;
        let origin = self.origin.filter(|_| !reanchor).unwrap_or(now);
        let slot = tick_of(origin, now);
        let start = tick_at(origin, slot);
        let next = tick_at(origin, slot + 1);
        let used = !reanchor && self.last_slot == Some(slot);
        let mut earliest = if used { next } else { start };
        if let Some(last) = self.last_job {
            let gap = if new_burst {
                limits.min_gap.max(SECOND.div_ceil(RATE))
            } else {
                limits.min_gap
            };
            earliest = earliest.max(last.plus(gap));
        }
        Window {
            epoch: self.epoch + u64::from(reanchor),
            slot,
            start,
            next,
            earliest: earliest.max(limits.drain.unwrap_or_default()),
            reanchor,
        }
    }

    fn record_start(&mut self, now: Time, window: Window, motion: bool) {
        self.last_job = Some(now);
        if motion {
            if window.reanchor {
                self.origin = Some(now);
                self.epoch = window.epoch;
            }
            self.last_slot = Some(window.slot);
        }
    }
}

/// One instance per sender, never consulted by the controller or pacer.
#[derive(Clone, Default, Debug)]
pub struct Shadow {
    clock: Timeline,
    route: u64,
    generation: u64,
    source: u64,
    source_at: Option<Time>,
    tasks: u64,
    events: u64,
    new_burst: bool,
    last_offer: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    event: u64,
    now: Time,
    generation: u64,
    route: u64,
    source: u64,
    source_at: Option<Time>,
    /// Session-local actual submission ordinal, independent of protocol frame IDs.
    pub task: Option<u64>,
    window: Window,
    limits: Limits,
    motion: bool,
    actual: Opportunity,
    candidate: Decision,
    changed: bool,
    demand: Demand,
    job_started: Option<Time>,
    job_slot: Option<u64>,
    first_offer: bool,
}

impl Shadow {
    pub fn change_route(&mut self) {
        self.route += 1;
        self.new_burst = false;
        self.clock.idle_since = None;
    }

    pub fn reset_source(&mut self) {
        self.generation += 1;
        self.source_at = None;
        self.clock = Timeline {
            epoch: self.clock.epoch,
            last_job: self.clock.last_job,
            ..Timeline::default()
        };
        self.last_offer = None;
        self.new_burst = false;
    }

    /// Observe one real offer, including busy offers. Do not schedule a wake
    /// from this method: missing wakes are a limit of this observation mode.
    #[must_use]
    pub fn observe(
        &mut self,
        now: Time,
        changed_at: Option<Time>,
        demand: Demand,
        actual: Opportunity,
        limits: Limits,
        job_started: Option<Time>,
    ) -> Sample {
        let changed = changed_at.is_some();
        debug_assert!(changed_at.is_none_or(|at| at <= now));
        debug_assert!(
            job_started.is_none_or(|at| at >= now && actual.decision() == Decision::Start)
        );
        self.events += 1;
        let unobstructed = !actual.encoding
            && actual.transport().is_none()
            && limits.probes_allow
            && limits.drain.is_none();
        if changed {
            self.source += 1;
            self.source_at = changed_at;
            self.new_burst = self.new_burst
                || (unobstructed
                    && self
                        .clock
                        .idle_since
                        .is_some_and(|idle| now >= tick_at(idle, 2)));
        }
        if !changed && !actual.wanted && unobstructed {
            self.clock.idle_since.get_or_insert(now);
        } else {
            self.clock.idle_since = None;
        }
        let window = self.clock.window(now, limits, self.new_burst);
        // Keep recovery, static refinement and resize on their own clocks.
        // No evidence of a new source in this capture generation => abstain.
        let motion = demand.changed
            && self.source_at.is_some()
            && !demand.loss_notice
            && !demand.refresh.view
            && !demand.refresh.restore
            && !actual.admission.follow_repair;
        let mut proposal = actual;
        if motion {
            proposal.due = limits.probes_allow && now >= window.earliest && now < window.next;
        }
        // De-duplicate conditional starts for analysis alone. They never consume a real slot.
        let candidate = proposal.decision();
        let key = (window.epoch, window.slot);
        let first_offer = motion && candidate == Decision::Start && self.last_offer != Some(key);
        if first_offer {
            self.last_offer = Some(key);
        }
        // A successful job consumes its creation slot. The host measures the enqueue
        // interval separately. A rejected submission consumes no slot.
        // A resize/repair that actually takes a changed source consumes that source slot.
        let job_window = job_started.map(|at| self.clock.window(at, limits, self.new_burst));
        let task = if let (Some(at), Some(sent)) = (job_started, job_window) {
            self.tasks += 1;
            self.clock
                .record_start(at, sent, demand.changed && self.source_at.is_some());
            self.new_burst = false;
            Some(self.tasks)
        } else {
            None
        };
        Sample {
            event: self.events,
            now,
            generation: self.generation,
            route: self.route,
            source: self.source,
            source_at: self.source_at,
            task,
            window,
            limits,
            motion,
            actual,
            candidate,
            changed,
            demand,
            job_started,
            job_slot: job_window.map(|w| w.slot),
            first_offer,
        }
    }
}

impl Sample {
    pub const HEADER: &'static str = "event,at_us,generation,route,source,source_at_us,task,epoch,slot,start_us,next_us,earliest_us,min_gap_us,drain_us,probe_allows,motion,actual,candidate,encoding,reference_blocked,over_window,input_busy,await_receipt,pacer_busy,recent_bytes,reference_reserve,window_bytes,job_started_us,job_slot,changed,pending,encoder_request,loss_notice,view_change,restore_native,follow_repair,first_offer";
}

impl fmt::Display for Sample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn decision(d: Decision) -> &'static str {
            use super::admission::Block;
            match d {
                Decision::Start => "start",
                Decision::Encoding => "encoding",
                Decision::Unchanged => "unchanged",
                Decision::Cadence => "cadence",
                Decision::Network(Block::Reference) => "key_pending",
                Decision::Network(Block::InFlight) => "in_flight",
                Decision::Network(Block::Pacer) => "pacer",
            }
        }
        let opt = |value: Option<u64>| value.map_or_else(|| "NA".to_owned(), |n| n.to_string());
        let a = self.actual.admission;
        let w = self.window;
        write!(
            f,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            self.event,
            self.now.0,
            self.generation,
            self.route,
            self.source,
            opt(self.source_at.map(Time::micros)),
            opt(self.task),
            w.epoch,
            w.slot,
            w.start.0,
            w.next.0,
            w.earliest.0,
            self.limits.min_gap,
            opt(self.limits.drain.map(Time::micros)),
            self.limits.probes_allow,
            self.motion,
            decision(self.actual.decision()),
            decision(self.candidate),
            self.actual.encoding,
            a.reference_blocked(),
            a.over_window(),
            a.input_slot_busy,
            a.awaiting_input_receipt,
            self.actual.pacer_busy,
            a.recent_bytes,
            a.reference_reserve,
            a.rate_window_bytes.max(a.frame_floor_bytes)
        )?;
        write!(
            f,
            ",{},{},{},{},{},{},{},{},{},{}",
            opt(self.job_started.map(Time::micros)),
            opt(self.job_slot),
            self.changed,
            self.demand.changed,
            self.demand.encoder,
            self.demand.loss_notice,
            self.demand.refresh.view,
            self.demand.refresh.restore,
            a.follow_repair,
            self.first_offer
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::admission::{Admission, Block, Refresh};
    const NORMAL: Limits = Limits {
        min_gap: 30_000,
        drain: None,
        probes_allow: true,
    };

    fn sample(s: &mut Shadow, us: u64, changed: bool, due: bool, encoding: bool) -> Sample {
        s.observe(
            Time(us),
            changed.then_some(Time(us)),
            Demand {
                changed,
                ..Default::default()
            },
            Opportunity {
                wanted: changed,
                encoding,
                due,
                pacer_busy: false,
                admission: Admission::new(10_000, 1_000_000, 2000, 0, false),
            },
            NORMAL,
            (changed && due && !encoding).then_some(Time(us)),
        )
    }

    #[test]
    fn rational_ticks_keep_phase_and_invert_at_microsecond_boundaries() {
        let start = Time(417);
        for i in 1..=108_000 {
            let at = tick_at(start, i);
            assert_eq!(tick_of(start, at), i);
            assert_eq!(tick_of(start, Time(at.0 - 1)), i - 1);
        }
        assert_eq!(tick_at(start, 108_000), Time(3_600_000_417));
        assert_eq!(tick_at(Time(u64::MAX - 1), 1), Time(u64::MAX));
        assert!(tick_at(start, tick_of(start, Time(u64::MAX))) <= Time(u64::MAX));
    }

    #[test]
    fn no_catch_up_even_after_late_wake() {
        let mut s = Shadow::default();
        assert_eq!(sample(&mut s, 0, true, true, false).task, Some(1));
        assert_eq!(
            sample(&mut s, 33_333, true, false, false).candidate,
            Decision::Cadence
        );
        let late = sample(&mut s, 65_000, true, true, false);
        assert_eq!(late.candidate, Decision::Start);
        let next = sample(&mut s, 66_667, true, false, false);
        assert_eq!(next.candidate, Decision::Cadence);
        assert_eq!(next.window.earliest, Time(95_000));
        let after = sample(&mut s, 95_000, true, true, false);
        assert_eq!(after.window.slot, 2);
        assert_eq!(after.candidate, Decision::Start);
        let after = sample(&mut s, 100_000, true, false, false);
        assert_eq!(after.window.earliest, Time(125_000));
        assert_eq!(after.task, None);
        assert_eq!(sample(&mut s, 500_000, true, true, false).window.slot, 15);
    }

    #[test]
    fn actual_prefix_only_and_idle_reanchor() {
        let mut s = Shadow::default();
        sample(&mut s, 0, true, true, false);
        let proposal = sample(&mut s, 33_435, true, false, false);
        assert_eq!(proposal.candidate, Decision::Start);
        assert_eq!(proposal.task, None);
        assert_eq!(s.clock.last_slot, Some(0));
        let done = sample(&mut s, 34_000, true, true, false);
        assert_eq!(done.task, Some(2));
        sample(&mut s, 66_667, false, true, true);
        assert_eq!(sample(&mut s, 150_000, true, true, false).window.slot, 4);
        sample(&mut s, 180_000, false, true, false);
        let resumed = sample(&mut s, 255_000, true, true, false);
        assert_eq!((resumed.window.epoch, resumed.window.slot), (2, 0));
        s.change_route();
        let route = sample(&mut s, 300_000, true, true, false);
        assert_eq!(
            (route.route, route.window.epoch, route.window.slot),
            (1, 2, 1)
        );
        s.reset_source();
        let new = sample(&mut s, 350_000, true, true, false);
        assert_eq!(
            (new.generation, new.route, new.window.epoch, new.task),
            (1, 1, 3, Some(6))
        );
        assert_eq!(
            new.to_string().split(',').count(),
            Sample::HEADER.split(',').count()
        );
    }

    #[test]
    fn only_accepted_submissions_advance_at_their_own_time() {
        let mut s = Shadow::default();
        let base = sample(&mut s, 0, true, true, false);
        let d = Demand {
            changed: true,
            ..Default::default()
        };
        let crossed = s.observe(
            Time(33_333),
            Some(Time(33_300)),
            d,
            base.actual,
            NORMAL,
            Some(Time(33_335)),
        );
        assert_eq!((crossed.window.slot, crossed.job_slot), (0, Some(1)));
        assert_eq!(crossed.source_at, Some(Time(33_300)));
        let early = s.observe(Time(64_000), None, d, base.actual, NORMAL, None);
        assert_eq!(early.candidate, Decision::Cadence);
        let first = s.observe(Time(66_667), None, d, base.actual, NORMAL, None);
        assert!(first.first_offer);
        assert_eq!(first.task, None);
        let second = s.observe(
            Time(67_000),
            None,
            d,
            base.actual,
            NORMAL,
            Some(Time(67_001)),
        );
        assert!(!second.first_offer);
        assert_eq!(second.task, Some(3));
        assert_eq!(second.source_at, crossed.source_at);
        s.reset_source();
        assert_eq!(
            sample(&mut s, 70_000, true, false, false).window.earliest,
            Time(97_001)
        );
    }

    #[test]
    fn network_and_hardware_constraints_are_not_cadence() {
        let mut s = Shadow::default();
        let base = sample(&mut s, 0, true, true, false);
        let d = Demand {
            changed: true,
            ..Default::default()
        };
        let slot = Opportunity {
            due: false,
            ..base.actual
        };
        for (admission, block) in [
            (
                Admission::new(10_000, 1_000_000, 2000, 0, true),
                Block::Reference,
            ),
            (
                Admission::new(10_000, 1_000_000, 2000, 90_000, false),
                Block::InFlight,
            ),
        ] {
            assert_eq!(
                s.observe(
                    Time(40_000),
                    Some(Time(40_000)),
                    d,
                    Opportunity { admission, ..slot },
                    NORMAL,
                    None
                )
                .candidate,
                Decision::Network(block)
            );
        }
        let busy = Opportunity {
            pacer_busy: true,
            ..slot
        };
        assert_eq!(
            s.observe(Time(40_000), Some(Time(40_000)), d, busy, NORMAL, None)
                .candidate,
            Decision::Network(Block::Pacer)
        );
        for limits in [
            Limits {
                drain: Some(Time(80_000)),
                ..NORMAL
            },
            Limits {
                probes_allow: false,
                ..NORMAL
            },
            Limits {
                min_gap: 70_000,
                ..NORMAL
            },
        ] {
            assert_eq!(
                s.observe(Time(40_000), Some(Time(40_000)), d, slot, limits, None)
                    .candidate,
                Decision::Cadence
            );
        }
        let view = Demand {
            refresh: Refresh {
                view: true,
                restore: false,
            },
            ..d
        };
        assert_eq!(
            s.observe(Time(40_000), Some(Time(40_000)), view, slot, NORMAL, None)
                .candidate,
            Decision::Cadence
        );
        assert_eq!(s.tasks, 1);
    }
}
