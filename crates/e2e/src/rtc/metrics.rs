//! Measure only at virtual display refresh. A media callback, a QUIC receipt,
//! and even a decoded picture are all earlier events than a visible change.
//! Keep the old sliding one-second gate independent of the new plan.

use std::collections::BTreeMap;
use std::io::{self, Write};

use super::control::Issued;
use super::desktop::{Mode, Scene};
use super::display::Refresh;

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

#[derive(Debug)]
struct Movement {
    window: Window,
    full: Sliding,
    strict: Sliding,
    sources: Option<u64>,
    steady_sources: Option<u64>,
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
                if r.fresh && window.contains(t) && r.source.is_some() {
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
        if !matches!(fps, 30 | 60)
            || self.strict.window_us == 0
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

    fn write(&self, out: &mut impl Write, i: usize, fps: u32) -> io::Result<()> {
        let old = &self.strict;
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
    let mut valid = refresh
        .windows(2)
        .all(|pair| matches!(pair,[a,b] if a.at_us < b.at_us && a.slot < b.slot));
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
        let mut sources = Vec::new();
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
            sources.push((src, row.at_us));
        }
        for event in &mut self.events {
            event.generated_us = changes.remove(&event.input.action_id);
            if let Some(t) = event.seen_us {
                self.valid &= event.generated_us.is_some_and(|generated| generated <= t);
            }
        }
        self.valid &= changes.is_empty() && self.first.keys().all(|src| *src <= scene.source());
        for motion in &mut self.motions {
            let mut count = 0;
            let mut steady_count = 0;
            for &(src, at) in sources.iter().filter(|(_, t)| motion.window.contains(*t)) {
                count += 1;
                steady_count += u64::from(motion.window.steady().contains(at));
                motion.last_source = Some(src);
            }
            motion.sources = Some(count);
            motion.steady_sources = Some(steady_count);
            motion.last_at = motion
                .last_source
                .and_then(|src| self.first.get(&src).map(|&(_, t)| t));
        }
    }

    pub(super) fn cadence(&self) -> Option<bool> {
        if !self.valid {
            return None;
        }
        self.motions
            .iter()
            .map(|m| m.cadence(self.fps))
            .reduce(combine)
            .flatten()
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
        combine(self.cadence(), self.input())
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
        writeln!(out,
            "responses issued={} injected={} acked={} no_change={} changed_unseen={} visible={} injected_p95_us={} ack_p95_us={} visible_p50_us={} visible_p95_us={} visible_p99_us={} unloaded_r_us={} d_visible_p95_us={} d_budget_us={}",
            self.events.len(),injected.len(),acknowledgements.len(),no_change,unseen,responses.len(),show(p(&injected,95)),show(p(&acknowledgements,95)),show(p(&responses,50)),show(p95),show(p(&responses,99)),show(self.r_us),show(delta),show(response_budget(self.fps)))?;
        for (i, motion) in self.motions.iter().enumerate() {
            motion.write(&mut out, i, self.fps)?;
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
            self.insufficient += u64::from(m.cadence(phase.fps).is_none());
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
    use crate::Action;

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
    fn held_frames_do_not_inflate_fps_and_short_phases_have_no_gate() {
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
            m.sources = Some(u64::from(fps) * 3);
            m.steady_sources = Some(m.steady_fresh);
            assert_eq!(m.fresh, u64::from(fps) * 3);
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
        let mut frame = slot(6, 30);
        let mut report = evaluate(
            &[frame.clone()],
            std::slice::from_ref(&input),
            &[],
            30,
            Some(19_999),
        );
        report.receipts = Some(true);
        assert_eq!(report.input(), Some(false));
        frame.actions.push(1);
        let mut report = evaluate(&[frame], &[input], &[], 30, Some(20_000));
        assert_eq!(report.input(), None);
        report.receipts = Some(true);
        assert_eq!(report.input(), Some(true));
        report.r_us = Some(19_999);
        assert_eq!(report.input(), Some(false));
        report.r_us = None;
        assert_eq!(report.input(), None);
    }
}
