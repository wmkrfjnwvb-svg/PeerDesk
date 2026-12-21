//! Measure only at virtual display refresh. A media callback, a QUIC receipt,
//! and even a decoded picture are all earlier events than a visible change.
//! Keep the old sliding one-second gate independent of the new plan.

use std::collections::BTreeMap;
use std::io::{self, Write};

use super::control::Issued;
use super::desktop::{Mode, Scene};
use super::display::Refresh;
use crate::{Action, Phase};

const SECOND: u64 = 1_000_000;
const TRIM: u64 = 100_000;
const STALL: u64 = 100_000;
const HZ: u64 = 60;

#[derive(Clone, Copy, Debug)]
pub(super) struct Window {
    /// Fixed, half-open source workload. Never anchor this on first display.
    pub start_us: u64,
    pub end_us: u64,
}

impl Window {
    fn contains(self, at: u64) -> bool {
        self.start_us <= at && at < self.end_us
    }

    fn duration(self) -> u64 {
        self.end_us.saturating_sub(self.start_us)
    }

    fn steady(self) -> Self {
        Self {
            start_us: self.start_us.saturating_add(TRIM),
            end_us: self.end_us.saturating_sub(TRIM),
        }
    }
}

/// Count every integer-microsecond start of a complete [s,s+1s) interval.
/// Equivalent to scripts/office30/compare.py::windows, O(N log N) in changes.
#[derive(Debug, Default)]
struct Sliding {
    window_us: u64,
    eq30_us: u64,
    lt25_us: u64,
    longest_lt25_us: u64,
    gt30_us: u64,
    min: Option<i64>,
    max: Option<i64>,
}

fn sliding(times: &[u64], window: Window) -> Sliding {
    if window.duration() < SECOND {
        return Sliding::default();
    }
    let stop = window.end_us - SECOND + 1;
    let start = window.start_us;
    let mut changes = BTreeMap::<u64, i64>::from([(start, 0), (stop, 0)]);
    for &t in times.iter().filter(|&&t| window.contains(t)) {
        *changes
            .entry(start.max(t.saturating_sub(SECOND - 1)))
            .or_default() += 1;
        *changes.entry(stop.min(t + 1)).or_default() -= 1;
    }
    let mut stats = Sliding {
        window_us: stop - start,
        ..Sliding::default()
    };
    let (mut prior, mut count, mut run) = (start, 0i64, 0u64);
    for (at, delta) in changes {
        let elapsed = at - prior;
        if elapsed > 0 {
            stats.min = Some(stats.min.map_or(count, |n| n.min(count)));
            stats.max = Some(stats.max.map_or(count, |n| n.max(count)));
            if count < 25 {
                stats.lt25_us += elapsed;
                run += elapsed;
                stats.longest_lt25_us = stats.longest_lt25_us.max(run);
            } else {
                run = 0;
            }
            if count == 30 {
                stats.eq30_us += elapsed;
            }
            if count > 30 {
                stats.gt30_us += elapsed;
            }
        }
        count += delta;
        prior = at;
    }
    stats
}

/// Nearest-rank quantile of samples. Empty evidence stays empty.
fn p(values: &[u64], percentile: usize) -> Option<u64> {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let index = sorted
        .len()
        .checked_mul(percentile)?
        .div_ceil(100)
        .checked_sub(1)?;
    sorted.get(index).copied()
}

fn show(value: Option<impl std::fmt::Display>) -> String {
    value.map_or_else(|| "NA".into(), |n| n.to_string())
}

fn status(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "pass",
        Some(false) => "fail",
        None => "unknown",
    }
}

fn combine(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn sufficient(count: u64, duration: u64, fps: u32) -> bool {
    // 29.5 / 59 different, visible sources per second. Keep exact comparison.
    u128::from(count) * u128::from(SECOND) * 60 >= u128::from(duration) * u128::from(fps) * 59
}

fn rate(count: u64, duration: u64) -> Option<String> {
    let milli_fps = (u128::from(count) * 1_000_000_000).checked_div(u128::from(duration))?;
    Some(format!("{}.{:03}", milli_fps / 1000, milli_fps % 1000))
}

fn hz_limit(slots: u64) -> u64 {
    // A 1 us tolerance on the rational (not a second rounding allowance).
    slots * SECOND / HZ + 1
}

fn response_budget(fps: u32) -> Option<u64> {
    let f = u64::from(fps);
    if !matches!(fps, 30 | 60) {
        return None;
    }
    Some((SECOND * (HZ + f)).div_ceil(HZ * f) + 30_000)
}

/// Short workloads have no complete steady one-second window. Count exact
/// source ids produced by the scheduled workload, allowing the actual last
/// image to arrive during the drain. An unrelated later source is no credit.
#[derive(Default, Debug)]
struct Delivery {
    generated: u64,
    shown: u64,
    first: Option<u64>,
    last: Option<u64>,
    first_generated: Option<u64>,
    first_visible: Option<u64>,
    first_at: Option<u64>,
    last_at: Option<u64>,
    previous_visible: Option<u64>,
    gaps: Vec<u64>,
    fresh_ages: Vec<u64>,
}

impl Delivery {
    fn record(&mut self, src: u64, generated: u64, at: Option<u64>) {
        if self.generated == 0 {
            self.first = Some(src);
            self.first_generated = Some(generated);
            self.first_at = at;
        }
        self.generated += 1;
        self.last = Some(src);
        if let Some(t) = at {
            self.first_visible.get_or_insert(t);
            self.fresh_ages.push(t.saturating_sub(generated));
            if let Some(earlier) = self.previous_visible.replace(t) {
                self.gaps.push(t.saturating_sub(earlier));
            }
            self.shown += 1;
        }
        self.last_at = at;
    }

    fn endpoints(&self) -> Option<bool> {
        (self.generated > 0).then_some(self.first_at.is_some() && self.last_at.is_some())
    }

    fn first_wait(&self) -> Option<u64> {
        self.first_visible?.checked_sub(self.first_generated?)
    }

    // Use the first scanout of each distinct source, including drain time.
    // Time-weighted display age (including holds) remains a separate metric.
    fn timely(&self, limit: Option<u64>) -> Option<bool> {
        if self.generated == 0 {
            return None;
        }
        let limit = limit?;
        Some(self.shown > 0 && self.first_wait()? <= limit && p(&self.fresh_ages, 95)? <= limit)
    }

    fn short(&self, duration: u64, fps: u32, continues: bool) -> Option<bool> {
        if duration == 0 || !matches!(fps, 30 | 60) || !sufficient(self.generated, duration, fps) {
            return None;
        }
        // At a direct transition between moving phases the next change can
        // supersede the outgoing image. The crossing gap is still measured.
        let superseded = continues && self.last_at.is_none() && self.shown + 1 == self.generated;
        if self.first_at.is_none() || (self.shown != self.generated && !superseded) {
            return Some(false);
        }
        if self.shown == 1 {
            return Some(true);
        }
        let step = HZ / u64::from(fps);
        Some(p(&self.gaps, 95)? <= hz_limit(step) && p(&self.gaps, 99)? <= hz_limit(step + 1))
    }
}

/// A settled state belongs to the actual source, even if it was generated
/// by a delayed action during the following idle period.
#[derive(Debug)]
struct Tail {
    source: u64,
    generated_us: u64,
    visible_us: Option<u64>,
}

impl Tail {
    fn timely(&self, limit: Option<u64>, observed_until: Option<u64>) -> Option<bool> {
        let due = self.generated_us.checked_add(limit?)?;
        match self.visible_us {
            Some(at) => Some(at <= due),
            None => (observed_until? > due).then_some(false),
        }
    }
}

/// Keep adjacent short phases from each claiming one free transition.
/// Adjacent motion forms one interval population even across phase labels.
#[derive(Debug)]
struct Continuous {
    window: Window,
    generated: u64,
    shown: u64,
    p95: Option<u64>,
    p99: Option<u64>,
}

impl Continuous {
    fn check(&self, fps: u32) -> Option<bool> {
        if !matches!(fps, 30 | 60) || !sufficient(self.generated, self.window.duration(), fps) {
            return None;
        }
        let step = HZ / u64::from(fps);
        Some(
            sufficient(self.shown, self.window.duration(), fps)
                && self.p95? <= hz_limit(step)
                && self.p99? <= hz_limit(step + 1),
        )
    }
}

#[derive(Debug, Default)]
struct Startup {
    first_us: Option<u64>,
    psnr_db: Option<f64>,
    clear_us: Option<u64>,
    bad: Option<u64>,
}

impl Startup {
    /// Same inclusive one-second limit and strict half-second blur gate as
    /// tests/startup_blur_gate.rs. No QP or encoder metadata substitutes.
    fn check(&self, observed_until: Option<u64>) -> Option<bool> {
        if self.bad.is_some_and(|n| n != 0) {
            return Some(false);
        }
        let Some(at) = self.first_us else {
            return (observed_until? >= SECOND).then_some(false);
        };
        if at > SECOND {
            return Some(false);
        }
        let db = self.psnr_db?;
        if !db.is_finite() || db < crate::SHARP_DB {
            return Some(false);
        }
        let clear = self.clear_us?;
        Some(self.bad? == 0 && clear == at && clear.checked_sub(at)? < 500_000)
    }
}

#[derive(Debug)]
struct Movement {
    window: Window,
    full: Sliding,
    strict: Sliding,
    sources: Option<u64>,
    steady_sources: Option<u64>,
    delivery: Delivery,
    continues: bool,
    incoming_gap: Option<u64>,
    last_source: Option<u64>,
    last_at: Option<u64>,
    fresh: u64,
    steady_fresh: u64,
    max_steady_gap: Option<u64>,
    gaps: Vec<u64>,
    off_slot: u64,
    age: Vec<u64>,
    blank: u64,
    stalls: u64,
    stalled_us: u64,
    longest_us: u64,
}

impl Movement {
    fn new(window: Window, refresh: &[Refresh], fps: u32) -> Self {
        let fixed = window.steady();
        let mut at = Vec::new();
        let mut age = Vec::new();
        let mut slots = Vec::new();
        let mut blank = 0;
        for r in refresh.iter().filter(|r| window.contains(r.at_us)) {
            if let Some(t) = r.generated_us.filter(|&t| t <= r.at_us) {
                // Time-weighted picture age includes held frames at every refresh.
                age.push(r.at_us - t);
                if r.fresh && window.contains(t) && r.source.is_some_and(|s| s > 1) {
                    at.push(r.at_us);
                    if fixed.contains(r.at_us) {
                        slots.push((r.at_us, r.slot));
                    }
                }
            } else {
                blank += 1;
            }
        }
        let mut gaps = Vec::new();
        let mut off_slot = 0;
        let mut maximum = 0;
        let mut prev = fixed.start_us;
        let mut prior = None;
        for &(t, slot) in &slots {
            let gap = t.saturating_sub(prev);
            maximum = maximum.max(gap);
            if let Some(before) = prior {
                gaps.push(gap);
                if slot.saturating_sub(before) * u64::from(fps) != HZ {
                    off_slot += 1;
                }
            }
            prev = t;
            prior = Some(slot);
        }
        maximum = maximum.max(fixed.end_us.saturating_sub(prev));
        let mut prev = window.start_us;
        let (mut stalls, mut stalled_us, mut longest_us) = (0, 0, 0);
        // Include the unseen head and tail, also when there is no picture at all.
        for t in at.iter().copied().chain(std::iter::once(window.end_us)) {
            let gap = t.saturating_sub(prev);
            longest_us = longest_us.max(gap);
            if gap > STALL {
                stalls += 1;
                stalled_us += gap;
            }
            prev = t;
        }
        Self {
            full: sliding(&at, window),
            strict: sliding(&at, fixed),
            window,
            sources: None,
            steady_sources: None,
            delivery: Delivery::default(),
            continues: false,
            incoming_gap: None,
            last_source: None,
            last_at: None,
            fresh: u64::try_from(at.len()).unwrap_or(u64::MAX),
            steady_fresh: u64::try_from(slots.len()).unwrap_or(u64::MAX),
            max_steady_gap: (fixed.duration() >= SECOND).then_some(maximum),
            gaps,
            off_slot,
            age,
            blank,
            stalls,
            stalled_us,
            longest_us,
        }
    }

    fn strict30(&self, fps: u32) -> Option<bool> {
        if fps != 30 || self.strict.window_us == 0 {
            return None;
        }
        Some(self.strict.eq30_us == self.strict.window_us && self.max_steady_gap? <= 50_001)
    }

    fn cadence(&self, fps: u32) -> Option<bool> {
        if self.strict.window_us == 0 {
            return self
                .delivery
                .short(self.window.duration(), fps, self.continues);
        }
        if !matches!(fps, 30 | 60)
            || !sufficient(self.steady_sources?, self.window.steady().duration(), fps)
        {
            return None;
        }
        if !sufficient(self.steady_fresh, self.window.steady().duration(), fps) {
            return Some(false);
        }
        let expected = HZ / u64::from(fps);
        Some(
            p(&self.gaps, 95)? <= hz_limit(expected)
                && p(&self.gaps, 99)? <= hz_limit(expected + 1),
        )
    }

    fn worst_gap(&self) -> Option<u64> {
        self.delivery
            .gaps
            .iter()
            .copied()
            .chain(self.incoming_gap)
            .max()
    }

    fn smooth(&self, fps: u32, limit: Option<u64>) -> Option<bool> {
        // Only changes during continuous motion count toward this cutoff.
        // Propagation of the first frame is covered by the latency budget.
        if self.worst_gap().is_some_and(|gap| gap > STALL) {
            return Some(false);
        }
        combine(self.cadence(fps), self.delivery.timely(limit))
    }

    fn write(
        &self,
        out: &mut impl Write,
        i: usize,
        fps: u32,
        limit: Option<u64>,
    ) -> io::Result<()> {
        let old = &self.strict;
        if old.window_us == 0 {
            let d = &self.delivery;
            writeln!(out,"short index={i} generated={} delivered={} first={} first_at_us={} last={} last_at_us={} gap_p95_us={} gap_p99_us={} steady_applicable=false",
                d.generated,d.shown,show(d.first),show(d.first_at),show(d.last),show(d.last_at),show(p(&d.gaps,95)),show(p(&d.gaps,99)))?;
        }
        writeln!(out, "fresh index={i} generated={} displayed={} first_wait_us={} age_p95_us={} incoming_gap_us={} max_gap_us={} continues={} smooth={}",
            self.delivery.generated,self.delivery.shown,show(self.delivery.first_wait()),show(p(&self.delivery.fresh_ages,95)),
            show(self.incoming_gap),show(self.worst_gap()),self.continues,status(self.smooth(fps,limit)))?;
        writeln!(out,
            "motion index={i} start_us={} end_us={} sources={} fresh={} steady_us={} steady_sources={} steady_fresh={} steady_fps={} gap_p95_us={} gap_p99_us={} off_slot={} gaps={} age_p95_us={} blank_or_unidentified_slots={} stalls_gt100ms={} stalled_us={} longest_gap_us={} last_source={} last_visible_us={} cadence={}",
            self.window.start_us,self.window.end_us,show(self.sources),self.fresh,self.window.steady().duration(),show(self.steady_sources),self.steady_fresh,show(rate(self.steady_fresh,self.window.steady().duration())),
            show(p(&self.gaps,95)),show(p(&self.gaps,99)),self.off_slot,self.gaps.len(),show(p(&self.age,95)),self.blank,self.stalls,self.stalled_us,self.longest_us,
            show(self.last_source),show(self.last_at),status(self.cadence(fps)))?;
        writeln!(out,
            "strict index={i} full_window_us={} full_eq30_us={} steady_window_us={} steady_eq30_us={} steady_lt25_us={} steady_longest_lt25_us={} steady_gt30_us={} steady_min_1s={} steady_max_1s={} steady_max_gap_us={} steady_30fps={}",
            self.full.window_us,self.full.eq30_us,old.window_us,old.eq30_us,old.lt25_us,old.longest_lt25_us,old.gt30_us,show(old.min),show(old.max),show(self.max_steady_gap),status(self.strict30(fps)))
    }
}

#[derive(Debug)]
struct Response {
    input: Issued,
    generated_us: Option<u64>,
    seen_us: Option<u64>,
}

#[derive(Debug)]
pub(super) struct Report {
    fps: u32,
    r_us: Option<u64>,
    events: Vec<Response>,
    motions: Vec<Movement>,
    first: BTreeMap<u64, (u64, u64)>,
    receipts: Option<bool>,
    startup: Startup,
    updates: Delivery,
    // Source id, actual generation, scheduled origin (before input transport).
    changes: Vec<(u64, u64, u64)>,
    tails: Vec<Tail>,
    runs: Vec<Continuous>,
    scope: &'static str,
    needs_input: bool,
    valid: bool,
    refreshes: usize,
    unidentified: usize,
    observed_until: Option<u64>,
}

pub(super) fn evaluate(
    refresh: &[Refresh],
    actions: &[Issued],
    windows: &[Window],
    fps: u32,
    r_us: Option<u64>,
) -> Report {
    let mut first = BTreeMap::new();
    let mut visible = BTreeMap::new();
    // A missing scanout is a measurement hole, not proof of smoothness.
    // Time is rounded only after adding the display phase and slot offset.
    let mut valid = refresh
        .first()
        .is_some_and(|r| r.slot == 0 && r.at_us < hz_limit(1))
        && refresh.windows(2).all(|pair| {
            matches!(pair, [a,b] if a.slot.checked_add(1) == Some(b.slot)
                && (SECOND / HZ..=hz_limit(1)).contains(&b.at_us.saturating_sub(a.at_us)))
        });
    let mut unidentified = 0;
    let mut max_source = 0;
    for r in refresh {
        if r.replaced && r.source.is_none() {
            unidentified += 1;
        }
        if let (Some(src), Some(generated)) = (r.source, r.generated_us) {
            valid &= generated <= r.at_us;
            if r.fresh {
                valid &= src > max_source;
                max_source = max_source.max(src);
                first.entry(src).or_insert((generated, r.at_us));
            }
            for &action in &r.actions {
                visible.entry(action).or_insert(r.at_us);
            }
        } else {
            valid &= !r.fresh && r.actions.is_empty();
        }
    }
    let events = actions
        .iter()
        .map(|input| {
            let seen_us = visible.remove(&input.action_id);
            if let Some(at) = seen_us {
                valid &= input
                    .injected_us
                    .is_some_and(|t| t >= input.issued_us && t <= at);
            }
            Response {
                input: input.clone(),
                generated_us: None,
                seen_us,
            }
        })
        .collect();
    valid &= visible.is_empty();
    let motions = windows
        .iter()
        .map(|&w| Movement::new(w, refresh, fps))
        .collect();
    Report {
        fps,
        r_us,
        events,
        motions,
        first,
        receipts: None,
        startup: Startup::default(),
        updates: Delivery::default(),
        changes: Vec::new(),
        tails: Vec::new(),
        runs: Vec::new(),
        scope: "unknown",
        needs_input: true,
        valid,
        refreshes: refresh.len(),
        unidentified,
        observed_until: refresh.last().map(|r| r.at_us),
    }
}

impl Report {
    /// The source catalogue is independent of what arrived. Reconstruct the
    /// denominator and exact tail from it, including completely lost actions.
    pub fn observe_sources(&mut self, scene: &Scene) {
        self.receipts = Some(scene.mode != Mode::Original);
        let mut changes = BTreeMap::new();
        for src in 1..=scene.source() {
            let Some(row) = scene.lookup(src) else {
                self.valid = false;
                continue;
            };
            if let Some((generated, _)) = self.first.get(&src) {
                self.valid &= *generated == row.at_us;
            }
            if let Some(applied) = row.action {
                changes.insert(applied.action_id, row.at_us);
            }
            let origin = row.action.map_or(row.at_us, |applied| applied.issued_us);
            // Creation of the initial background is never a motion event.
            if src > 1 {
                self.updates
                    .record(src, row.at_us, self.first.get(&src).map(|&(_, t)| t));
                self.changes.push((src, row.at_us, origin));
            }
        }
        for event in &mut self.events {
            event.generated_us = changes.remove(&event.input.action_id);
            if let Some(t) = event.seen_us {
                self.valid &= event.generated_us.is_some_and(|generated| generated <= t);
            }
        }
        self.valid &= changes.is_empty() && self.first.keys().all(|src| *src <= scene.source());
        self.index_motion();
    }

    fn index_motion(&mut self) {
        for motion in &mut self.motions {
            let mut count = 0;
            let mut steady_count = 0;
            for &(src, at, origin) in &self.changes {
                // A phase's last input can land outside its scheduled window.
                if motion.window.contains(origin) {
                    motion
                        .delivery
                        .record(src, at, self.first.get(&src).map(|&(_, t)| t));
                }
                if motion.window.contains(at) {
                    count += 1;
                    steady_count += u64::from(motion.window.steady().contains(at));
                    motion.last_source = Some(src);
                }
            }
            motion.sources = Some(count);
            motion.steady_sources = Some(steady_count);
            motion.last_at = motion
                .last_source
                .and_then(|src| self.first.get(&src).map(|&(_, t)| t));
        }
    }

    fn boundaries(&mut self, stops: impl IntoIterator<Item = u64>) {
        self.tails.clear();
        for stop in stops {
            let Some(&(source, generated_us, _)) = self
                .changes
                .iter()
                .rev()
                .find(|&&(_, _, origin)| origin < stop)
            else {
                continue;
            };
            if self.tails.last().is_some_and(|last| last.source == source) {
                continue;
            }
            self.tails.push(Tail {
                source,
                generated_us,
                visible_us: self.first.get(&source).map(|&(_, at)| at),
            });
        }
        self.runs.clear();
        for group in self
            .motions
            .chunk_by(|a, b| a.window.end_us == b.window.start_us)
        {
            if group.len() < 2 || !group.iter().any(|m| m.strict.window_us == 0) {
                continue;
            }
            let (Some(first), Some(last)) = (group.first(), group.last()) else {
                continue;
            };
            let window = Window {
                start_us: first.window.start_us,
                end_us: last.window.end_us,
            };
            let mut joined = Delivery::default();
            for &(source, generated, origin) in &self.changes {
                if window.contains(origin) {
                    joined.record(
                        source,
                        generated,
                        self.first.get(&source).map(|&(_, at)| at),
                    );
                }
            }
            self.runs.push(Continuous {
                window,
                generated: joined.generated,
                shown: joined.shown,
                p95: p(&joined.gaps, 95),
                p99: p(&joined.gaps, 99),
            });
        }
        let mut motions = self.motions.iter_mut();
        let Some(mut prev) = motions.next() else {
            return;
        };
        for next in motions {
            if prev.window.end_us == next.window.start_us {
                prev.continues = true;
                next.incoming_gap = next
                    .delivery
                    .first_visible
                    .zip(prev.delivery.previous_visible)
                    .and_then(|(end, start)| end.checked_sub(start));
            }
            prev = next;
        }
    }

    /// Classify from planned phases only, before looking at delivered frames.
    /// An empty input log can only be inapplicable for an explicitly passive
    /// workload (or Original, where the trace is driven without input).
    pub fn requirements(
        &mut self,
        phases: &[Phase],
        startup: (Option<u64>, Option<f64>, Option<u64>),
        bad: Option<u64>,
    ) {
        let Some(marked) = self.receipts else {
            self.valid = false;
            return;
        };
        let (first_us, psnr_db, clear_us) = startup;
        self.startup = Startup {
            first_us,
            psnr_db,
            clear_us,
            bad,
        };
        let mut passive = true;
        let mut idle = true;
        if self.fps == 0 {
            self.valid = false;
            return;
        }
        let mut events = self.events.iter();
        let mut frames = 0u64;
        let mut windows = 0usize;
        let mut stops = Vec::new();
        for phase in phases.iter().filter(|p| p.frames > 0) {
            let n = u64::from(phase.frames);
            let start = frames;
            frames += n;
            idle &= phase.action == Action::Idle;
            if phase.action == Action::Idle {
                stops.push(super::frame_time(start, self.fps));
            }
            if matches!(
                phase.action,
                Action::Dragging | Action::Scrolling | Action::Video
            ) {
                self.valid &= self.motions.get(windows).is_some_and(|m| {
                    m.window.start_us == super::frame_time(start, self.fps)
                        && m.window.end_us == super::frame_time(frames, self.fps)
                });
                windows += 1;
            }
            let ops = match phase.action {
                Action::Idle | Action::Video => 0,
                Action::Switching | Action::Minimizing => 1,
                Action::Typing => n.div_ceil(3),
                Action::Dragging | Action::Pointer | Action::Scrolling => n,
            };
            passive &= ops == 0;
            if marked {
                let stride = if phase.action == Action::Typing { 3 } else { 1 };
                for i in 0..ops {
                    self.valid &= events.next().is_some_and(|e| {
                        e.input.action == phase.action
                            && e.input.issued_us == super::frame_time(start + i * stride, self.fps)
                    });
                }
            }
        }
        self.needs_input = marked && !passive;
        self.valid &= frames > 0
            && self
                .observed_until
                .is_some_and(|t| t >= super::frame_time(frames, self.fps))
            && windows == self.motions.len()
            && events.next().is_none();
        stops.push(super::frame_time(frames, self.fps));
        self.boundaries(stops);
        self.scope = if idle {
            "startup"
        } else if passive {
            "playback"
        } else if windows == 0 {
            "interaction"
        } else if self.motions.iter().all(|m| m.strict.window_us == 0) {
            "short"
        } else {
            "motion"
        };
    }

    pub fn scope(&self) -> &'static str {
        self.scope
    }
    pub fn input_required(&self) -> bool {
        self.needs_input
    }

    // R includes both directions. It is a conservative upper bound for the
    // downstream propagation of an already generated picture, not a one-way
    // measurement. Never subtract observed queuing from the picture's age.
    fn age_limit(&self) -> Option<u64> {
        self.r_us?.checked_add(response_budget(self.fps)?)
    }

    fn settled(&self) -> Option<bool> {
        let limit = self.age_limit();
        self.tails
            .iter()
            .map(|tail| tail.timely(limit, self.observed_until))
            .reduce(combine)
            .flatten()
    }

    /// Applicable non-input criteria. A short result can never satisfy
    /// strict30(), which continues to require a full steady sliding window.
    pub(super) fn cadence(&self) -> Option<bool> {
        if !self.valid {
            return None;
        }
        match self.scope {
            "startup" => {
                if self.updates.generated != 0 {
                    return None;
                }
                if !self.startup.check(self.observed_until)? {
                    return Some(false);
                }
                Some(self.first.get(&1)?.1 == self.startup.first_us?)
            }
            "interaction" => combine(
                combine(
                    self.updates.endpoints(),
                    self.updates.timely(self.age_limit()),
                ),
                self.settled(),
            ),
            "motion" | "playback" | "short" => {
                let windows = self
                    .motions
                    .iter()
                    .map(|m| m.smooth(self.fps, self.age_limit()))
                    .chain(self.runs.iter().map(|r| r.check(self.fps)))
                    .reduce(combine)
                    .flatten();
                combine(windows, self.settled())
            }
            _ => None,
        }
    }

    pub(super) fn strict30(&self) -> Option<bool> {
        if !self.valid {
            return None;
        }
        self.motions
            .iter()
            .map(|m| m.strict30(self.fps))
            .reduce(combine)
            .flatten()
    }

    pub(super) fn input(&self) -> Option<bool> {
        if !self.valid {
            return None;
        }
        if self.receipts != Some(true) || self.events.is_empty() {
            return None;
        }
        let limit = self.r_us?.checked_add(response_budget(self.fps)?)?;
        let mut failed = 0;
        let mut incomplete = false;
        for response in &self.events {
            let due = response.input.issued_us.checked_add(limit)?;
            if let Some(t) = response.seen_us {
                failed += usize::from(t > due);
            } else {
                // A response past its deadline cannot become timely through
                // censoring. Missing proof never becomes positive evidence.
                incomplete = true;
                if self.observed_until? > due {
                    failed += 1;
                }
            }
        }
        if failed > self.events.len() / 20 {
            return Some(false);
        }
        (!incomplete).then_some(true)
    }

    /// Smoothness for this simulated phase only. Text and v1 gates are separate.
    pub fn verdict(&self) -> Option<bool> {
        if !self.valid {
            return None;
        }
        if self.input_required() {
            combine(self.cadence(), self.input())
        } else {
            self.cadence()
        }
    }

    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        let mut responses = Vec::new();
        let mut acknowledgements = Vec::new();
        let mut injected = Vec::new();
        let mut no_change = 0;
        let mut unseen = 0;
        for item in &self.events {
            let input = &item.input;
            let elapsed = |at: u64| at.saturating_sub(input.issued_us);
            if let Some(t) = input.injected_us {
                injected.push(elapsed(t));
            }
            if let Some(t) = input.ack_us {
                acknowledgements.push(elapsed(t));
            }
            if let Some(t) = item.seen_us {
                responses.push(elapsed(t));
            }
            if item.generated_us.is_none() && input.injected_us.is_some() {
                no_change += 1;
            }
            if item.generated_us.is_some() && item.seen_us.is_none() {
                unseen += 1;
            }
        }
        let p95 = p(&responses, 95);
        let delta = p95
            .zip(self.r_us)
            .map(|(total, r)| i128::from(total) - i128::from(r));
        let last = self
            .motions
            .iter()
            .filter(|m| m.last_source.is_some())
            .count();
        let seen = self.motions.iter().filter(|m| m.last_at.is_some()).count();
        writeln!(out,
            "smoothness fps={} valid={} refreshes={} unidentified={} last_targets={} last_seen={} cadence={} strict_30={} input={} verdict={} display=simulated_60Hz codec_time=wall_only gpu=unmeasured os_input=unmeasured audio=unmeasured files=unmeasured",
            self.fps,self.valid,self.refreshes,self.unidentified,last,seen,status(self.cadence()),status(self.strict30()),status(self.input()),status(self.verdict()))?;
        let d = &self.updates;
        writeln!(out,"requirements scope={} input_required={} changed={} delivered={} first={} first_at_us={} last={} last_at_us={} first_picture_us={} first_picture_db={} clear_us={} bad={}",
            self.scope(),self.input_required(),d.generated,d.shown,show(d.first),show(d.first_at),show(d.last),show(d.last_at),show(self.startup.first_us),show(self.startup.psnr_db),show(self.startup.clear_us),show(self.startup.bad))?;
        let limit = self.age_limit();
        writeln!(out,"freshness r_upper_bound_us={} age_limit_us={} first_wait_us={} age_p95_us={} settled_targets={} settled_seen={} settled={}",
            show(self.r_us),show(limit),show(d.first_wait()),show(p(&d.fresh_ages,95)),self.tails.len(),
            self.tails.iter().filter(|t| t.visible_us.is_some()).count(),status(self.settled()))?;
        for tail in &self.tails {
            writeln!(
                out,
                "tail source={} generated_us={} visible_us={} age_us={} timely={}",
                tail.source,
                tail.generated_us,
                show(tail.visible_us),
                show(
                    tail.visible_us
                        .and_then(|at| at.checked_sub(tail.generated_us))
                ),
                status(tail.timely(limit, self.observed_until))
            )?;
        }
        for run in &self.runs {
            writeln!(out,"continuous start_us={} end_us={} generated={} delivered={} gap_p95_us={} gap_p99_us={} cadence={}",
                run.window.start_us,run.window.end_us,run.generated,run.shown,show(run.p95),show(run.p99),status(run.check(self.fps)))?;
        }
        writeln!(out,
            "responses issued={} injected={} acked={} no_change={} changed_unseen={} visible={} injected_p95_us={} ack_p95_us={} visible_p50_us={} visible_p95_us={} visible_p99_us={} unloaded_r_us={} d_visible_p95_us={} d_budget_us={}",
            self.events.len(),injected.len(),acknowledgements.len(),no_change,unseen,responses.len(),show(p(&injected,95)),show(p(&acknowledgements,95)),show(p(&responses,50)),show(p95),show(p(&responses,99)),show(self.r_us),show(delta),show(response_budget(self.fps)))?;
        for (i, motion) in self.motions.iter().enumerate() {
            motion.write(&mut out, i, self.fps, limit)?;
        }
        for item in &self.events {
            let event = &item.input;
            writeln!(out, "action id={} seq={} kind={} issued_us={} injected_us={} ack_us={} changed_us={} visible_us={}",
                event.action_id,event.seq,event.action.name(),event.issued_us,show(event.injected_us),show(event.ack_us),show(item.generated_us),show(item.seen_us))?;
        }
        Ok(())
    }
}

/// Exposure across every scanned phase, including blanks and stalls. The
/// denominator for rates is elapsed time; for gap/response percentiles it is
/// the actual set of transitions/events. Never take a percentile of per-phase
/// percentiles. The individual phase verdicts are retained as separate gates.
#[derive(Default, Debug)]
pub(super) struct Weighted {
    phases: u64,
    invalid: u64,
    insufficient: u64,
    motions: u64,
    steady_us: u64,
    fresh: u64,
    full_us: u64,
    stalls: u64,
    stalled_us: u64,
    window_us: u64,
    eq30_us: u64,
    off_slot: u64,
    gaps: Vec<u64>,
    ages: Vec<u64>,
    blank: u64,
    tails: u64,
    last_seen: u64,
    issued: usize,
    visible: Vec<u64>,
}

impl Weighted {
    pub fn add(&mut self, phase: &Report) {
        self.phases += 1;
        self.invalid += u64::from(!phase.valid);
        for m in &phase.motions {
            self.motions += 1;
            self.insufficient +=
                u64::from(m.strict.window_us == 0 || m.cadence(phase.fps).is_none());
            self.steady_us += m.window.steady().duration();
            self.full_us += m.window.duration();
            self.fresh += m.steady_fresh;
            self.stalls += m.stalls;
            self.stalled_us += m.stalled_us;
            self.window_us += m.strict.window_us;
            self.eq30_us += m.strict.eq30_us;
            self.off_slot += m.off_slot;
            self.gaps.extend_from_slice(&m.gaps);
            self.ages.extend_from_slice(&m.age);
            self.blank += m.blank;
            self.tails += u64::from(m.last_source.is_some());
            self.last_seen += u64::from(m.last_at.is_some());
        }
        self.issued += phase.events.len();
        self.visible.extend(
            phase
                .events
                .iter()
                .filter_map(|r| r.seen_us?.checked_sub(r.input.issued_us)),
        );
    }

    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out,"aggregate phases={} invalid={} motion_windows={} insufficient={} steady_us={} steady_fresh={} steady_fps={} strict_window_us={} strict_eq30_us={}",
            self.phases,self.invalid,self.motions,self.insufficient,self.steady_us,self.fresh,show(rate(self.fresh,self.steady_us)),self.window_us,self.eq30_us)?;
        writeln!(out,"motion full_us={} stalls_gt100ms={} stalled_us={} gaps={} off_slot={} gap_p95_us={} gap_p99_us={} age_p95_us={} blank_or_unidentified_slots={} last_targets={} last_seen={}",
            self.full_us,self.stalls,self.stalled_us,self.gaps.len(),self.off_slot,show(p(&self.gaps,95)),show(p(&self.gaps,99)),show(p(&self.ages,95)),self.blank,self.tails,self.last_seen)?;
        writeln!(
            out,
            "responses issued={} visible={} visible_p50_us={} visible_p95_us={} visible_p99_us={}",
            self.issued,
            self.visible.len(),
            show(p(&self.visible, 50)),
            show(p(&self.visible, 95)),
            show(p(&self.visible, 99))
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(n: u64, fps: u64) -> Refresh {
        let step = HZ / fps;
        let source = n / step + 1;
        let at_us = (n * SECOND).div_ceil(HZ);
        let generated = (n / step * step * SECOND).div_ceil(HZ);
        Refresh {
            at_us,
            slot: n,
            source: Some(source),
            generated_us: Some(generated),
            actions: vec![],
            fresh: n.is_multiple_of(step),
            replaced: true,
            frame_id: Some(1),
            submitted_us: Some(at_us),
        }
    }

    #[test]
    fn rolling_gate_keeps_integer_endpoints_and_blank_tail() {
        let w = Window {
            start_us: 4,
            end_us: SECOND + 6,
        };
        let s = sliding(&[4, 5, SECOND + 4], w);
        assert_eq!(s.window_us, 3);
        assert_eq!((s.min, s.max), (Some(1), Some(2)));
        let blank = Movement::new(
            Window {
                start_us: 0,
                end_us: 2 * SECOND,
            },
            &[],
            30,
        );
        assert_eq!(blank.strict30(30), Some(false));
        assert_eq!(blank.max_steady_gap, Some(1_800_000));
        assert_eq!(blank.stalls, 1);
        assert_eq!(blank.stalled_us, 2 * SECOND);
        assert_eq!(blank.cadence(30), None);
    }

    #[test]
    fn held_frames_do_not_inflate_fps_and_short_phases_have_no_steady_gate() {
        for fps in [30, 60] {
            let trace: Vec<_> = (0..180).map(|n| slot(n, u64::from(fps))).collect();
            let mut m = Movement::new(
                Window {
                    start_us: 0,
                    end_us: 3 * SECOND,
                },
                &trace,
                fps,
            );
            m.sources = Some(u64::from(fps) * 3 - 1);
            m.steady_sources = Some(m.steady_fresh);
            assert_eq!(m.fresh, u64::from(fps) * 3 - 1);
            assert_eq!(m.cadence(fps), Some(true));
            assert_eq!(m.strict30(fps), (fps == 30).then_some(true));
            assert_eq!(m.off_slot, 0);
            m.steady_sources = Some(1);
            assert_eq!(m.cadence(fps), None);
        }
        let short = Movement::new(
            Window {
                start_us: 0,
                end_us: 1_199_999,
            },
            &[],
            30,
        );
        assert_eq!(short.strict30(30), None);
        assert_eq!(short.cadence(30), None);
    }

    #[test]
    fn startup_requires_a_clear_measured_first_picture_and_no_bad_decodes() {
        let mut evidence = Startup {
            first_us: Some(SECOND),
            psnr_db: Some(crate::SHARP_DB),
            clear_us: Some(SECOND),
            bad: Some(0),
        };
        assert_eq!(evidence.check(Some(2 * SECOND)), Some(true));
        evidence.first_us = Some(SECOND + 1);
        assert_eq!(evidence.check(Some(2 * SECOND)), Some(false));
        evidence.first_us = Some(SECOND);
        evidence.clear_us = Some(SECOND + 1);
        assert_eq!(evidence.check(Some(2 * SECOND)), Some(false));
        evidence.clear_us = Some(SECOND);
        evidence.psnr_db = None;
        assert_eq!(evidence.check(Some(2 * SECOND)), None);
        for db in [crate::SHARP_DB - 0.001, f64::NAN, f64::INFINITY] {
            evidence.psnr_db = Some(db);
            assert_eq!(evidence.check(Some(2 * SECOND)), Some(false));
        }
        evidence.psnr_db = Some(crate::SHARP_DB);
        evidence.bad = None;
        assert_eq!(evidence.check(Some(2 * SECOND)), None);
        evidence.bad = Some(1);
        assert_eq!(evidence.check(Some(2 * SECOND)), Some(false));
        let missing = Startup::default();
        assert_eq!(missing.check(Some(SECOND - 1)), None);
        assert_eq!(missing.check(Some(SECOND)), Some(false));
    }

    #[test]
    fn idle_requires_the_actual_initial_source_and_uninterrupted_scanouts() {
        let mut trace: Vec<_> = (0..=60).map(|n| slot(n, 30)).collect();
        for r in &mut trace {
            r.source = Some(1);
            r.generated_us = Some(0);
            r.fresh = r.slot == 0;
            r.replaced = r.fresh;
        }
        let idle = [Phase {
            action: Action::Idle,
            frames: 30,
        }];
        let with_trace = |trace: &[Refresh]| {
            let mut report = evaluate(trace, &[], &[], 30, None);
            report.receipts = Some(true);
            report.requirements(&idle, (Some(0), Some(crate::SHARP_DB), Some(0)), Some(0));
            report
        };
        let mut report = with_trace(&trace);
        assert_eq!(report.scope(), "startup");
        assert!(!report.input_required());
        assert_eq!(report.verdict(), Some(true));
        assert_eq!(report.strict30(), None);
        report.first.clear();
        assert_eq!(report.verdict(), None);
        trace.remove(30);
        assert_eq!(with_trace(&trace).verdict(), None);
    }

    #[test]
    fn short_tracks_exact_endpoints_missing_middle_and_observable_intervals() {
        let delivery = |times: [Option<u64>; 3]| {
            let mut d = Delivery::default();
            for (src, at) in (2..).zip(times) {
                d.record(src, (src - 2) * SECOND / 30, at);
            }
            d
        };
        let complete = delivery([Some(50_000), Some(83_334), Some(116_667)]);
        assert_eq!(complete.short(100_000, 30, false), Some(true));
        assert_eq!(complete.short(100_000, 60, false), None);
        let lost = delivery([Some(50_000), None, Some(116_667)]);
        assert_eq!(lost.short(100_000, 30, false), Some(false));
        assert_eq!(lost.short(100_000, 30, true), Some(false));
        assert_eq!(lost.gaps, [66_667]);
        for times in [
            [None, Some(83_334), Some(116_667)],
            [Some(50_000), Some(83_334), None],
            [Some(50_000), Some(100_000), Some(133_334)],
        ] {
            assert_eq!(delivery(times).short(100_000, 30, false), Some(false));
        }
        let mut one = Delivery::default();
        one.record(2, 0, Some(50_000));
        assert_eq!(one.short(33_333, 30, false), Some(true));
        assert!(one.gaps.is_empty());
    }

    #[test]
    fn planned_video_may_pass_playback_but_missing_planned_input_never_passes() {
        let trace: Vec<_> = (0..=7)
            .map(|n| {
                let mut r = slot(n, 30);
                r.generated_us = r.source.map(|id| id.saturating_sub(2) * SECOND / 30);
                r
            })
            .collect();
        let windows = [Window {
            start_us: 0,
            end_us: 100_000,
        }];
        let mut report = evaluate(&trace, &[], &windows, 30, Some(20_000));
        report.receipts = Some(true);
        report.changes = vec![(2, 0, 0), (3, 33_333, 33_333), (4, 66_666, 66_666)];
        report.index_motion();
        let phase = |action| [Phase { action, frames: 3 }];
        report.requirements(&phase(Action::Video), (None, None, None), Some(0));
        assert_eq!(report.scope(), "playback");
        assert!(!report.input_required());
        assert_eq!(report.input(), None);
        assert_eq!(report.verdict(), Some(true));
        assert_eq!(report.strict30(), None);
        report.requirements(&phase(Action::Scrolling), (None, None, None), Some(0));
        assert_eq!(report.scope(), "short");
        assert!(report.input_required());
        assert_eq!(report.verdict(), None);
    }

    #[test]
    fn smooth_video_with_a_full_pipeline_can_fail_age_without_changing_strict30() {
        for (frames, delay_slots) in [(3u32, 90u64), (90, 6)] {
            // 1.5 seconds late in the short trace, 100 ms late throughout
            // the long one. Every surviving interval is exactly two slots.
            let count = u64::from(frames);
            let trace: Vec<_> = (0..delay_slots + 2 * count)
                .map(|n| {
                    let mut r = slot(n, 30);
                    if n < delay_slots {
                        r.source = Some(1);
                        r.generated_us = Some(0);
                        r.fresh = n == 0;
                    } else {
                        let index = (n - delay_slots) / 2;
                        r.source = Some(index + 2);
                        r.generated_us = Some(index * SECOND / 30);
                        r.fresh = (n - delay_slots).is_multiple_of(2);
                    }
                    r.replaced = r.fresh;
                    r
                })
                .collect();
            let windows = [Window {
                start_us: 0,
                end_us: count * SECOND / 30,
            }];
            let mut report = evaluate(&trace, &[], &windows, 30, Some(0));
            report.receipts = Some(true);
            for i in 0..count {
                let t = i * SECOND / 30;
                report.changes.push((i + 2, t, t));
            }
            report.index_motion();
            report.requirements(
                &[Phase {
                    action: Action::Video,
                    frames,
                }],
                (None, None, None),
                Some(0),
            );
            assert_eq!(report.scope(), "playback");
            assert_eq!(
                report.motions.first().and_then(|m| m.cadence(30)),
                Some(true)
            );
            assert_eq!(report.strict30(), (frames == 90).then_some(true));
            assert_eq!(report.verdict(), Some(false));
            report.r_us = None;
            assert_eq!(report.verdict(), None);
        }
    }

    #[test]
    fn exact_age_budget_and_a_rare_stall_are_independent_of_percentiles() {
        let mut d = Delivery::default();
        d.record(2, 10_000, Some(73_334));
        assert_eq!(d.timely(response_budget(60)), Some(true));
        assert_eq!(d.timely(Some(63_333)), Some(false));
        let mut m = Movement::new(
            Window {
                start_us: 0,
                end_us: 10 * SECOND,
            },
            &[],
            30,
        );
        for i in 0..300 {
            let generated = i * SECOND / 30;
            let visible = (!(100..=102).contains(&i)).then_some(generated);
            m.delivery.record(i + 2, generated, visible);
        }
        assert_eq!(m.delivery.timely(Some(80_000)), Some(true));
        assert_eq!(p(&m.delivery.gaps, 99), Some(33_334));
        assert!(m.worst_gap().is_some_and(|gap| gap > STALL));
        assert_eq!(m.smooth(30, Some(80_000)), Some(false));
    }

    #[test]
    fn adjacent_motion_may_supersede_the_last_image_but_not_hide_a_stall() {
        let windows = [
            Window {
                start_us: 0,
                end_us: 100_000,
            },
            Window {
                start_us: 100_000,
                end_us: 200_000,
            },
        ];
        let mut report = evaluate(&[], &[], &windows, 30, Some(20_000));
        report.changes = (0..6)
            .map(|i| {
                let at = i * SECOND / 30;
                (i + 2, at, at)
            })
            .collect();
        for &(id, t, _) in &report.changes {
            if id != 4 {
                report.first.insert(id, (t, t));
            }
        }
        report.index_motion();
        report.boundaries([200_000]);
        assert_eq!(report.tails.len(), 1);
        assert_eq!(report.settled(), Some(true));
        assert!(report
            .motions
            .iter()
            .all(|m| m.smooth(30, report.age_limit()) == Some(true)));
        if let Some(next) = report.motions.last_mut() {
            assert_eq!(next.incoming_gap, Some(66_667));
            next.incoming_gap = Some(100_000);
            assert_eq!(next.smooth(30, Some(100_000)), Some(true));
            next.incoming_gap = Some(100_001);
            assert_eq!(next.smooth(30, Some(100_000)), Some(false));
        }
    }

    #[test]
    fn many_two_frame_phases_do_not_hide_half_rate_playback() {
        for (stages, every_boundary) in [(10u64, true), (60, false)] {
            let count = stages * 2;
            let trace: Vec<_> = (0..=2 * count)
                .map(|n| {
                    let mut r = slot(n, 30);
                    let index = (n / 2).min(count - 1);
                    let held =
                        index % 2 == 1 && index + 1 < count && (every_boundary || index == 1);
                    let shown = index - u64::from(held);
                    r.source = Some(shown + 2);
                    r.generated_us = Some(shown * SECOND / 30);
                    r.fresh = n.is_multiple_of(2) && !held && n < 2 * count;
                    r.replaced = r.fresh;
                    r
                })
                .collect();
            let windows: Vec<_> = (0..stages)
                .map(|i| Window {
                    start_us: i * 2 * SECOND / 30,
                    end_us: (i + 1) * 2 * SECOND / 30,
                })
                .collect();
            let phases: Vec<_> = (0..stages)
                .map(|_| Phase {
                    action: Action::Video,
                    frames: 2,
                })
                .collect();
            let mut report = evaluate(&trace, &[], &windows, 30, Some(20_000));
            report.receipts = Some(true);
            for i in 0..count {
                let at = i * SECOND / 30;
                report.changes.push((i + 2, at, at));
            }
            report.index_motion();
            report.requirements(&phases, (None, None, None), Some(0));
            assert_eq!(report.tails.len(), 1);
            assert_eq!(report.runs.len(), 1);
            assert_eq!(
                report.runs.first().and_then(|run| run.check(30)),
                Some(!every_boundary)
            );
            assert_eq!(report.verdict(), Some(!every_boundary));
        }
    }

    #[test]
    fn actual_idle_tails_include_late_inputs_and_missing_final_images() {
        let mut report = evaluate(&[], &[], &[], 30, Some(20_000));
        // The last action from the first movement lands during idle.
        report.changes = vec![(2, 0, 0), (3, 115_000, 90_000), (4, 300_000, 300_000)];
        report.first.insert(2, (0, 50_000));
        report.first.insert(4, (300_000, 350_000));
        report.boundaries([100_000, 200_000, 400_000]);
        assert_eq!(report.tails.len(), 2);
        assert_eq!(report.tails.first().map(|t| t.source), Some(3));
        report.observed_until = Some(1_000_000);
        assert_eq!(report.settled(), Some(false));
        report.first.insert(3, (115_000, 215_000));
        report.boundaries([100_000, 400_000]);
        assert_eq!(report.settled(), Some(true));
        report.first.insert(4, (300_000, 400_001));
        report.boundaries([100_000, 400_000]);
        assert_eq!(report.settled(), Some(false));
        report.first.remove(&4);
        report.boundaries([100_000, 400_000]);
        assert_eq!(report.settled(), Some(false));
        report.observed_until = Some(399_999);
        assert_eq!(report.settled(), None);
    }

    #[test]
    fn pooled_interval_includes_silent_phases() {
        let w = [Window {
            start_us: 0,
            end_us: 3 * SECOND,
        }];
        let trace: Vec<_> = (0..180).map(|n| slot(n, 30)).collect();
        let mut pooled = Weighted::default();
        for phase in [trace.as_slice(), &[]] {
            pooled.add(&evaluate(phase, &[], &w, 30, None));
        }
        assert_eq!(
            rate(pooled.fresh, pooled.steady_us).as_deref(),
            Some("15.000")
        );
        assert_eq!(pooled.window_us, 2 * pooled.eq30_us);
        assert_eq!(pooled.stalled_us, 3 * SECOND);
        assert!(pooled.visible.is_empty());
    }

    #[test]
    fn acknowledgement_never_counts_as_visible_and_limits_use_the_same_event() {
        assert_eq!(response_budget(30), Some(80_000));
        assert_eq!(response_budget(60), Some(63_334));
        let input = Issued {
            action_id: 1,
            action: Action::Typing,
            issued_us: 0,
            injected_us: Some(5_000),
            ack_us: Some(11_000),
            seq: 1,
        };
        let mut trace: Vec<_> = (0..=6).map(|n| slot(n, 30)).collect();
        let mut report = evaluate(&trace, std::slice::from_ref(&input), &[], 30, Some(19_999));
        report.receipts = Some(true);
        assert_eq!(report.input(), Some(false));
        if let Some(frame) = trace.last_mut() {
            frame.actions.push(1);
        }
        let mut report = evaluate(&trace, &[input], &[], 30, Some(20_000));
        assert_eq!(report.input(), None);
        report.receipts = Some(true);
        assert_eq!(report.input(), Some(true));
        report.r_us = Some(19_999);
        assert_eq!(report.input(), Some(false));
        report.r_us = None;
        assert_eq!(report.input(), None);
    }
}
