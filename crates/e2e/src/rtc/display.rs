//! A receiver's simulated scanout. This is distinct from the WebRTC sink
//! timestamp and does not claim to measure a physical display. Each phase runs
//! its own copy of the GUI scanout policy over shared immutable decoded images.
use super::desktop::{Mode, Produced, Scene};
use super::marker::{self, Mark};
use super::text::{TextPhase, TextProbe, TextScore};
use peerdesk_core::frame::Picture;
use peerdesk_core::policy::scanout::{Meta, Scanout};
use peerdesk_core::Error;
use peerdesk_rtc::Decoded;
use std::collections::{BTreeSet, VecDeque};
use std::io::{self, Write};
use std::sync::Arc;

const SECOND: u64 = 1_000_000;
const CHECKS: [u64; 4] = [100_000, 250_000, 500_000, SECOND];

#[derive(Debug, Clone)]
pub struct Refresh {
    pub at_us: u64,
    pub slot: u64,
    /// Identity in the scene catalogue, not the RTP timestamp or the SEI id.
    pub source: Option<u64>,
    pub generated_us: Option<u64>,
    /// Newly visible input receipts. Never inferred from an input watermark.
    pub actions: Vec<u64>,
    pub fresh: bool,
    pub replaced: bool,
    /// Some(0) means pixels arrived without a trustworthy SEI frame number.
    pub frame_id: Option<u32>,
    pub submitted_us: Option<u64>,
}

#[derive(Debug)]
struct Submitted {
    at_us: u64,
    decoded: Decoded,
}

#[derive(Debug)]
struct Visible {
    image: Submitted,
    source: Option<u64>,
    mismatch: bool,
}

#[derive(Debug)]
struct Observation {
    at_us: u64,
    elapsed_us: u64,
    checkpoint: bool,
    expected: u64,
    actual: Option<u64>,
    frame_id: Option<u32>,
    target: Arc<TextScore>,
    same: Option<Arc<TextScore>>,
}

#[derive(Debug, Default)]
struct Startup {
    at_us: Option<u64>,
    source: Option<u64>,
    first_db: Option<f64>,
    sharp_at_us: Option<u64>,
}

#[derive(Debug)]
pub struct Display {
    hz: u32,
    phase_us: u64,
    fraction: Option<(u64, u64)>,
    observed_until: u64,
    slot: u64,
    pending: Scanout<Submitted>,
    visible: Option<Visible>,
    startup: Startup,
    latest_source: u64,
    latest_action: u32,
    invalid: u64,
    disagreements: u64,
    regressions: u64,
    checked: u64,
    mode: Option<Mode>,
    observed_source: u64,
    deadlines: BTreeSet<u64>,
    changed: bool,
    readings: Vec<Observation>,
    slots: Vec<(Refresh, Option<u64>, bool, u64)>,
}

impl Display {
    pub fn new(hz: u32, phase_us: u64) -> Result<Self, Error> {
        if !(1..=1000).contains(&hz) || phase_us >= SECOND.div_ceil(u64::from(hz)) {
            return Err(Error::InvalidArgument("显示刷新率或相位越界"));
        }
        Ok(Self {
            hz,
            phase_us,
            fraction: None,
            observed_until: 0,
            slot: 0,
            pending: Scanout::default(),
            visible: None,
            startup: Startup::default(),
            latest_source: 0,
            latest_action: 0,
            invalid: 0,
            disagreements: 0,
            regressions: 0,
            checked: 0,
            mode: None,
            observed_source: 0,
            deadlines: BTreeSet::new(),
            changed: false,
            readings: Vec::new(),
            slots: Vec::new(),
        })
    }

    /// Split one refresh period in equal fractions before quantizing to
    /// integer microseconds. Rounding the phase separately can shift scanout
    /// across an exact arrival boundary by one microsecond.
    pub fn new_phase(hz: u32, index: u64, count: u64) -> Result<Self, Error> {
        if index >= count || count > SECOND {
            return Err(Error::InvalidArgument("相位序号或数量越界"));
        }
        let mut display = Self::new(hz, 0)?;
        display.fraction = Some((index, count));
        display.phase_us = display.next_due();
        Ok(display)
    }

    #[must_use]
    pub fn next_due(&self) -> u64 {
        let hz = u128::from(self.hz);
        let (index, count) = self.fraction.unwrap_or((0, 1));
        let ticks = u128::from(self.slot) * u128::from(count) + u128::from(index);
        let at = (ticks * u128::from(SECOND)).div_ceil(hz * u128::from(count));
        let base = if self.fraction.is_some() {
            0
        } else {
            self.phase_us
        };
        base.saturating_add(u64::try_from(at).unwrap_or(u64::MAX))
    }

    pub(super) fn input(&mut self, now_us: u64) {
        self.pending.input(now_us);
    }

    pub fn present(&mut self, now_us: u64, decoded: Decoded) {
        // Every native callback reaches each phase. The simulator has no
        // upstream mailbox that can discard a burst before this handoff.
        let meta = Meta {
            source: decoded.source,
            inputs: decoded.inputs,
            size: decoded.picture.size(),
            burst: false,
        };
        self.pending.push(
            now_us,
            meta,
            Submitted {
                at_us: now_us,
                decoded,
            },
        );
    }

    fn identify<'a>(
        &mut self,
        scene: &'a Scene,
        decoded: &Decoded,
    ) -> (Option<&'a Produced>, bool) {
        let metadata = decoded.source.and_then(|s| scene.submitted(s));
        if scene.mode == Mode::Original {
            // This run deliberately contains no instrumented pixels.
            return (metadata.filter(|_| has_pixels(&decoded.picture)), false);
        }
        self.checked += 1;
        let mark = scene.pixels.borrow_mut().mark(scene, &decoded.picture);
        let actual = mark.and_then(|m| {
            scene
                .lookup(u64::from(m.scene))
                .filter(|p| p.mark == m && p.sample_source.is_some())
        });
        if actual.is_none() {
            self.invalid += 1;
        }
        let mismatch = actual.is_some_and(|row| {
            (decoded.source.is_some() && row.sample_source != decoded.source)
                || (decoded.inputs.is_some() && row.inputs != decoded.inputs)
        });
        if mismatch {
            self.disagreements += 1;
        }
        (actual, mismatch)
    }

    /// First actual scanout, same-source brightness PSNR on that scanout,
    /// and first sharp scanout of that same image. These timestamps exclude
    /// the bootstrap handshake, as in the static startup world.
    #[must_use]
    pub fn startup(&self) -> (Option<u64>, Option<f64>, Option<u64>) {
        (
            self.startup.at_us,
            self.startup.first_db,
            self.startup.sharp_at_us,
        )
    }

    fn observe_startup(
        &mut self,
        scene: &Scene,
        now_us: u64,
        picture: &Picture,
        source: Option<u64>,
    ) -> Result<(), Error> {
        if !has_pixels(picture) || self.startup.sharp_at_us.is_some() {
            return Ok(());
        }
        let first = self.startup.at_us.is_none();
        if first {
            self.startup.at_us = Some(now_us);
            self.startup.source = source;
        }
        let Some(id) = source.filter(|s| Some(*s) == self.startup.source) else {
            return Ok(());
        };
        if let Some(db) = scene.pixels.borrow_mut().startup_psnr(scene, picture, id)? {
            if first {
                self.startup.first_db = Some(db);
            }
            if db >= crate::SHARP_DB {
                self.startup.sharp_at_us = Some(now_us);
            }
        }
        Ok(())
    }

    pub fn tick(&mut self, now_us: u64, scene: &Scene) -> Result<Refresh, Error> {
        if now_us != self.next_due() || self.pending.newest_us().is_some_and(|at| at > now_us) {
            return Err(Error::Inconsistent("错过显示时钟或提前使用未来的画面"));
        }
        self.mode = Some(scene.mode);
        let mut fresh = false;
        let mut actions = Vec::new();
        let selected = self.pending.pop(now_us);
        let replaced = selected.is_some();
        if let Some(image) = selected {
            self.changed = true;
            let (actual, mismatch) = self.identify(scene, &image.decoded);
            let source = actual.map(|row| u64::from(row.mark.scene));
            self.observe_startup(
                scene,
                now_us,
                &image.decoded.picture,
                source.filter(|_| !mismatch),
            )?;
            if let Some(row) = actual {
                let id = u64::from(row.mark.scene);
                if row.at_us > image.at_us {
                    return Err(Error::Inconsistent("源图晚于接收端提交时刻"));
                }
                if id < self.latest_source {
                    self.regressions += 1;
                }
                fresh = id > self.latest_source;
                self.latest_source = id.max(self.latest_source);
                if scene.mode != Mode::Original && row.mark.applied > self.latest_action {
                    let applied = scene
                        .lookup(u64::from(row.mark.applied))
                        .and_then(|p| p.action)
                        .ok_or(Error::Inconsistent("像素指向不存在的操作"))?;
                    if applied.injected_us > row.at_us {
                        return Err(Error::Inconsistent("像素早于输入注入"));
                    }
                    actions.push(applied.action_id);
                    self.latest_action = row.mark.applied;
                }
            }
            self.visible = Some(Visible {
                image,
                source,
                mismatch,
            });
        }
        let visible = self.visible.as_ref();
        let source = visible.and_then(|v| v.source);
        let refresh = Refresh {
            at_us: now_us,
            slot: self.slot,
            source,
            generated_us: source.and_then(|s| scene.lookup(s)).map(|row| row.at_us),
            actions,
            fresh,
            replaced,
            frame_id: visible.map(|v| v.image.decoded.frame_id),
            submitted_us: visible.map(|v| v.image.at_us),
        };
        let sei = visible.and_then(|v| v.image.decoded.source);
        self.slots.push((
            refresh.clone(),
            sei,
            visible.is_some_and(|v| v.mismatch),
            self.pending.superseded(),
        ));
        self.slot += 1;
        Ok(refresh)
    }

    #[must_use]
    pub fn next_observation(&self) -> Option<u64> {
        self.deadlines.first().copied()
    }

    /// Called after all changes and scanouts at a given instant. A revision
    /// superseded before its checkpoint cannot still be the target of that
    /// checkpoint. Continuous motion is sampled at each actual change instead.
    pub fn observe(&mut self, now_us: u64, scene: &Scene) -> Result<(), Error> {
        self.mode = Some(scene.mode);
        let Some(probe) = scene.probe() else {
            return Ok(());
        };
        if now_us < self.observed_until {
            return Err(Error::Inconsistent("显示观察时钟回退"));
        }
        self.observed_until = now_us;
        if self.next_observation().is_some_and(|t| t < now_us) {
            return Err(Error::Inconsistent("跳过了文字可读性采样窗口"));
        }
        let expected = scene.source();
        if self.observed_source != expected {
            self.observed_source = expected;
            self.deadlines.clear();
            for offset in CHECKS {
                self.deadlines
                    .insert(scene.generated_us().saturating_add(offset));
            }
            self.changed = true;
        }
        let checkpoint = self.deadlines.remove(&now_us);
        if !checkpoint && !self.changed {
            return Ok(());
        }
        self.changed = false;
        let elapsed_us = now_us
            .checked_sub(scene.generated_us())
            .ok_or(Error::Inconsistent("采样时间早于文本变化"))?;
        let phase = scene
            .lookup(expected)
            .and_then(|p| p.text)
            .ok_or(Error::Inconsistent("当前源缺少文字版面"))?;
        let actual = self.visible.as_ref().and_then(|v| v.source);
        let frame_id = self.visible.as_ref().map(|v| v.image.decoded.frame_id);
        let (target, same) = match &self.visible {
            Some(visible) if has_pixels(&visible.image.decoded.picture) => {
                let mut pixels = scene.pixels.borrow_mut();
                let image = &visible.image.decoded.picture;
                let score = pixels.score(scene, image, probe, phase)?;
                let same = actual
                    .and_then(|s| scene.lookup(s))
                    .and_then(|row| row.text)
                    .map(|p| pixels.score(scene, image, probe, p))
                    .transpose()?;
                (score, same)
            }
            Some(_) | None => (Arc::new(probe.missing(phase)?), None),
        };
        self.readings.push(Observation {
            at_us: now_us,
            elapsed_us,
            checkpoint,
            expected,
            actual,
            frame_id,
            target,
            same,
        });
        Ok(())
    }

    /// This verdict covers observable identity and stable reading only. It
    /// does not grant a pass for latency, source supply or the archived v1 bar.
    #[must_use]
    pub fn verdict(&self) -> Option<bool> {
        let mode = self.mode?;
        if mode == Mode::Original {
            return None;
        }
        if self.invalid + self.disagreements + self.regressions != 0 {
            return Some(false);
        }
        if mode == Mode::Marked {
            return (self.checked > 0).then_some(true);
        }
        // Each prescribed checkpoint has its own denominator. Otherwise
        // repeated clear refinements can dilute an unreadable initial state.
        let mut checkpoints = 0;
        for offset in [500_000, SECOND] {
            let mut chars = 0_u64;
            let mut edits = 0_u64;
            for row in self
                .readings
                .iter()
                .filter(|r| r.checkpoint && r.elapsed_us == offset)
            {
                if row.actual != Some(row.expected) || row.target.critical_errors > 0 {
                    return Some(false);
                }
                chars += u64::from(row.target.chars);
                edits += u64::from(row.target.edits);
            }
            if chars > 0 {
                checkpoints += 1;
                if edits.saturating_mul(100) > chars {
                    return Some(false);
                }
            }
        }
        // Check subsequent changes for regressions too. Pool by duration
        // for stable displays, including the time spent holding a bad image.
        let mut chars_us = 0_u128;
        let mut edits_us = 0_u128;
        for (i, row) in self
            .readings
            .iter()
            .enumerate()
            .filter(|(_, r)| r.elapsed_us >= 500_000)
        {
            if row.actual != Some(row.expected) || row.target.critical_errors > 0 {
                return Some(false);
            }
            let duration = u128::from(self.held_us(i, row));
            chars_us += u128::from(row.target.chars) * duration;
            edits_us += u128::from(row.target.edits) * duration;
        }
        if edits_us.saturating_mul(100) > chars_us {
            return Some(false);
        }
        (checkpoints == 2 && self.checked > 0).then_some(true)
    }

    fn held_us(&self, index: usize, row: &Observation) -> u64 {
        self.readings
            .get(index + 1)
            .map_or(self.observed_until, |next| next.at_us)
            .saturating_sub(row.at_us)
    }

    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out, "phase_us,at_us,held_us,elapsed_us,checkpoint,expected,actual,frame_id,status,chars,edits,unknown,critical_digits,critical_errors,psnr_db,ssim,edge_mse,same_psnr_db,same_ssim")?;
        for (index, r) in self.readings.iter().enumerate() {
            let status = if r.frame_id.is_none() {
                "missing"
            } else if r.actual.is_none() {
                "unknown"
            } else if r.actual != Some(r.expected) {
                "stale"
            } else {
                "current"
            };
            let actual = optional(r.actual);
            let frame = optional(r.frame_id);
            let t = &r.target;
            writeln!(
                out,
                "{},{},{},{},{},{},{actual},{frame},{status},{},{},{},{},{},{},{},{},{},{}",
                self.phase_us,
                r.at_us,
                self.held_us(index, r),
                r.elapsed_us,
                u8::from(r.checkpoint),
                r.expected,
                t.chars,
                t.edits,
                t.unknown,
                t.critical_digits,
                t.critical_errors,
                metric(t.psnr_db),
                metric(t.ssim),
                metric(t.edge_mse),
                metric(r.same.as_ref().map_or(f64::NAN, |s| s.psnr_db)),
                metric(r.same.as_ref().map_or(f64::NAN, |s| s.ssim)),
            )?;
        }
        Ok(())
    }

    pub fn write_rows(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(
            out,
            "phase_us,at_us,expected_scene,actual_scene,basis,{}",
            TextScore::ROW_HEADER
        )?;
        for r in &self.readings {
            let prefix = format!(
                "{},{},{},{}",
                self.phase_us,
                r.at_us,
                r.expected,
                optional(r.actual)
            );
            r.target.write_rows(&mut out, &format!("{prefix},target"))?;
            if let Some(same) = &r.same {
                same.write_rows(&mut out, &format!("{prefix},same"))?;
            }
        }
        Ok(())
    }

    pub fn write_slots(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out, "phase_us,slot,at_us,submitted_us,frame_id,sei_source,scene,generated_us,fresh,replaced,action_id,mismatch,superseded_total")?;
        for (r, sei, mismatch, superseded) in &self.slots {
            writeln!(
                out,
                "{},{},{},{},{},{},{},{},{},{},{},{},{superseded}",
                self.phase_us,
                r.slot,
                r.at_us,
                optional(r.submitted_us),
                optional(r.frame_id),
                optional(*sei),
                optional(r.source),
                optional(r.generated_us),
                u8::from(r.fresh),
                u8::from(r.replaced),
                optional(r.actions.first().copied()),
                u8::from(*mismatch),
            )?;
        }
        Ok(())
    }
}

fn optional<T: ToString>(n: Option<T>) -> String {
    n.map(|v| v.to_string()).unwrap_or_default()
}

fn metric(n: f64) -> String {
    if n.is_nan() {
        "NA".to_owned()
    } else {
        n.to_string()
    }
}

fn has_pixels(p: &Picture) -> bool {
    match p {
        Picture::Rgb(_) | Picture::Nv12(_) => true,
        Picture::Presented { .. } | Picture::Described(_) => false,
    }
}

#[derive(Debug, Default)]
pub(super) struct PixelCache {
    entries: VecDeque<PixelFrame>,
}

#[derive(Debug)]
struct PixelFrame {
    picture: Picture,
    mark: Option<Mark>,
    startup_db: Option<(u64, f64)>,
    luma: Option<Vec<u8>>,
    scores: VecDeque<(TextPhase, Arc<TextScore>)>,
}

impl PixelFrame {
    fn matches(&self, incoming: &Picture) -> bool {
        match &self.picture {
            Picture::Rgb(a) => matches!(incoming, Picture::Rgb(b) if Arc::ptr_eq(a, b)),
            Picture::Nv12(a) => matches!(incoming, Picture::Nv12(b) if Arc::ptr_eq(a, b)),
            Picture::Presented { .. } | Picture::Described(_) => false,
        }
    }
}

impl PixelCache {
    // A reference may survive a display stall. Bound both the number of
    // retained pictures and the number of target versions scored against one.
    fn image(&mut self, scene: &Scene, picture: &Picture) -> Option<&mut PixelFrame> {
        if !has_pixels(picture) {
            return None;
        }
        let index = if let Some(i) = self.entries.iter().position(|e| e.matches(picture)) {
            i
        } else {
            if self.entries.len() >= 3 {
                self.entries.pop_back();
            }
            let pixels = Pixels {
                picture,
                size: scene.size(),
            };
            self.entries.push_front(PixelFrame {
                picture: picture.clone(),
                mark: marker::read(scene.epoch, |x, y| pixels.at(x, y)),
                startup_db: None,
                luma: None,
                scores: VecDeque::new(),
            });
            0
        };
        self.entries.get_mut(index)
    }

    fn mark(&mut self, scene: &Scene, picture: &Picture) -> Option<Mark> {
        self.image(scene, picture)?.mark
    }

    fn startup_psnr(
        &mut self,
        scene: &Scene,
        picture: &Picture,
        source: u64,
    ) -> Result<Option<f64>, Error> {
        let Some(reference) = scene.current_rgb(source) else {
            return Ok(None);
        };
        let Some(entry) = self.image(scene, picture) else {
            return Ok(None);
        };
        if let Some((_, db)) = entry.startup_db.filter(|(id, _)| *id == source) {
            return Ok(Some(db));
        }
        // Use the archived PixelStage conversion and luma_psnr exactly.
        // The independent text test continues to simulate the viewport shader.
        let db = crate::luma_psnr(&picture.to_screen()?, reference);
        if !db.is_finite() {
            return Ok(None);
        }
        entry.startup_db = Some((source, db));
        Ok(Some(db))
    }

    fn score(
        &mut self,
        scene: &Scene,
        picture: &Picture,
        probe: &TextProbe,
        phase: TextPhase,
    ) -> Result<Arc<TextScore>, Error> {
        let entry = self
            .image(scene, picture)
            .ok_or(Error::Inconsistent("文字测量缺失真实画面"))?;
        if let Some((_, score)) = entry.scores.iter().find(|(p, _)| *p == phase) {
            return Ok(Arc::clone(score));
        }
        let (w, h) = scene.size();
        let luma = entry.luma.get_or_insert_with(|| {
            let pixels = Pixels {
                picture,
                size: (w, h),
            };
            let mut buf = vec![0; usize::from(w) * usize::from(h)];
            let (x, y, width, height) = probe.roi();
            // Only the scored ROI is materialized. Interpolation still sees
            // the whole original image, including pixels beyond this region.
            for row in y..y.saturating_add(height).min(h) {
                let base = usize::from(row) * usize::from(w);
                for col in x..x.saturating_add(width).min(w) {
                    if let Some(dst) = buf.get_mut(base + usize::from(col)) {
                        *dst = pixels.at(col, row);
                    }
                }
            }
            buf
        });
        let score = Arc::new(probe.score(phase, luma)?);
        if entry.scores.len() >= 4 {
            entry.scores.pop_front();
        }
        entry.scores.push_back((phase, Arc::clone(&score)));
        Ok(score)
    }
}

/// Pixel-centre mapping and clamp-to-edge mirror the desktop GL renderer.
/// At native size the luma tap is exact. Upscaling NV12 uses Catmull-Rom on
/// Y and linear filtering on UV. RGB surfaces use bilinear filtering.
struct Pixels<'a> {
    picture: &'a Picture,
    size: (u16, u16),
}

fn axis(point: u16, input: u16, output: u16) -> (i64, f32) {
    let den = 2 * i64::from(output.max(1));
    let num = (2 * i64::from(point) + 1) * i64::from(input) - i64::from(output);
    (num.div_euclid(den), num.rem_euclid(den) as f32 / den as f32)
}

fn sample(
    point: (u16, u16),
    size: (u16, u16),
    view: (u16, u16),
    cubic: bool,
    get: impl Fn(u16, u16) -> f32,
) -> f32 {
    let (w, h) = size;
    if size == view {
        return get(point.0, point.1);
    }
    let (x, fx) = axis(point.0, w, view.0);
    let (y, fy) = axis(point.1, h, view.1);
    let clamp = |i: i64, length: u16| {
        u16::try_from(i.clamp(0, i64::from(length.saturating_sub(1)))).unwrap_or_default()
    };
    let value = |i: i64, j: i64| get(clamp(i, w), clamp(j, h));
    if !cubic {
        let top = (1.0 - fx) * value(x, y) + fx * value(x + 1, y);
        let bottom = (1.0 - fx) * value(x, y + 1) + fx * value(x + 1, y + 1);
        return (1.0 - fy) * top + fy * bottom;
    }
    let taps = |p: i64, f: f32| {
        [
            (p - 1, f * (-0.5 + f * (1.0 - 0.5 * f))),
            (p, 1.0 + f * f * (-2.5 + 1.5 * f)),
            (p + 1, f * (0.5 + f * (2.0 - 1.5 * f))),
            (p + 2, f * f * (-0.5 + 0.5 * f)),
        ]
    };
    let mut sum = 0.0;
    for (i, wx) in taps(x, fx) {
        for (j, wy) in taps(y, fy) {
            sum += wx * wy * value(i, j);
        }
    }
    sum
}

#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
fn byte(v: f32) -> u8 {
    v.round().clamp(0.0, 255.0) as u8
}

impl Pixels<'_> {
    fn at(&self, x: u16, y: u16) -> u8 {
        let size @ (w, h) = self.picture.size();
        let (r, g, b) = match self.picture {
            Picture::Rgb(screen) => {
                let channel = |shift: u32| {
                    sample((x, y), size, self.size, false, |u, v| {
                        let p = screen.row(u, v, 1).first().copied().unwrap_or(0);
                        f32::from(u8::try_from((p >> shift) & 255).unwrap_or_default())
                    })
                };
                (channel(16), channel(8), channel(0))
            }
            Picture::Nv12(frame) => {
                let (luma, uv) = frame.planes();
                let cubic = self.size.0 > w || self.size.1 > h;
                let lum = sample((x, y), size, self.size, cubic, |u, v| {
                    let offset = usize::from(v) * usize::from(w) + usize::from(u);
                    f32::from(luma.get(offset).copied().unwrap_or(16))
                });
                let chroma = |plane: usize| {
                    sample((x, y), (w / 2, h / 2), self.size, false, |u, v| {
                        let offset = usize::from(v) * usize::from(w) + usize::from(u) * 2 + plane;
                        f32::from(uv.get(offset).copied().unwrap_or(128))
                    }) - 128.0
                };
                let (cb, cr) = (chroma(0), chroma(1));
                let y = 1.1640625 * (lum - 16.0);
                (
                    y + 1.59765625 * cr,
                    y - 0.390625 * cb - 0.8125 * cr,
                    y + 2.015625 * cb,
                )
            }
            Picture::Presented { .. } | Picture::Described(_) => return 0,
        };
        byte(0.299 * f32::from(byte(r)) + 0.587 * f32::from(byte(g)) + 0.114 * f32::from(byte(b)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtc::desktop::Applied;
    use crate::{Action, Scenario};
    use peerdesk_core::frame::{Frame, Nv12};
    use peerdesk_core::screen::Screen;
    use peerdesk_net::rtc_desktop::Desktop;
    use peerdesk_rtc::Sample;

    fn scene(mode: Mode) -> Result<(Scene, Desktop), Error> {
        let mut s = Scenario::fixed("display", Vec::new());
        s.width = 320;
        s.height = 240;
        let scene = Scene::new(&s, mode, 7)?;
        let (desktop, _encoder) = Desktop::new(s.fps, s.max_bps, s.policy);
        Ok((scene, desktop))
    }

    fn pixels(sample: Sample) -> Result<Decoded, Error> {
        let Frame::Rgb(rgb) = sample.frame else {
            return Err(Error::Inconsistent("原始仿真图缺少像素"));
        };
        Ok(Decoded {
            picture: Picture::Rgb(rgb),
            source: Some(sample.source),
            inputs: Some(sample.inputs),
            frame_id: 1,
            rtp_timestamp: 91,
            bytes: 0,
            backend: "test".into(),
            decode_us: 0,
            render_ms: 0,
        })
    }

    #[test]
    fn phase_is_quantized_once_and_no_lookahead() -> Result<(), Error> {
        let (scene, _) = scene(Mode::Original)?;
        let mut display = Display::new_phase(60, 1, 16)?;
        assert_eq!(display.next_due(), 1042);
        assert!(display.tick(1041, &scene).is_err());
        let first = display.tick(1042, &scene)?;
        assert_eq!(first.frame_id, None);
        assert_eq!(first.slot, 0);
        assert_eq!(display.next_due(), 17_709);
        display.tick(17_709, &scene)?;
        assert_eq!(display.next_due(), 34_375);
        assert_eq!(display.verdict(), None);
        Ok(())
    }

    #[test]
    fn scanout_preserves_submission_times_and_local_input_prioritizes_latest() -> Result<(), Error>
    {
        let (mut scene, mut desktop) = scene(Mode::Marked)?;
        let mut passive = Display::new(60, 0)?;
        let mut active = Display::new(60, 0)?;
        let first = pixels(
            scene
                .offer(&mut desktop, 0, None, 0)
                .ok_or(Error::Inconsistent("缺少首图"))?,
        )?;
        for display in [&mut passive, &mut active] {
            display.present(0, first.clone());
            assert!(display.tick(0, &scene)?.fresh);
            display.tick(16_667, &scene)?;
        }

        let mut arrivals = Vec::new();
        for (frame, generated, received) in [(2, 33_334, 72_000), (3, 66_667, 80_000)] {
            assert!(scene.video(generated, frame)?);
            let mut decoded = pixels(
                scene
                    .offer(&mut desktop, generated, None, 0)
                    .ok_or(Error::Inconsistent("缺少视频帧"))?,
            )?;
            decoded.frame_id = frame;
            arrivals.push((received, decoded));
            for display in [&mut passive, &mut active] {
                display.tick(generated, &scene)?;
                if frame == 2 {
                    display.tick(50_000, &scene)?;
                }
            }
        }
        // An input is issued locally but has yet to reach the remote scene.
        active.input(70_000);
        for (received, decoded) in arrivals {
            passive.present(received, decoded.clone());
            active.present(received, decoded);
        }
        let earlier = passive.tick(83_334, &scene)?;
        let latest = active.tick(83_334, &scene)?;
        assert_eq!(
            (earlier.source, earlier.submitted_us),
            (Some(2), Some(72_000))
        );
        assert_eq!(
            (latest.source, latest.submitted_us),
            (Some(3), Some(80_000))
        );
        assert!(earlier.fresh && latest.fresh && latest.actions.is_empty());
        let tail = passive.tick(100_000, &scene)?;
        assert_eq!((tail.source, tail.submitted_us), (Some(3), Some(80_000)));
        assert!(tail.fresh && tail.replaced);
        assert!(!active.tick(100_000, &scene)?.replaced);
        assert_eq!(passive.pending.superseded(), 0);
        assert_eq!(active.pending.superseded(), 1);
        Ok(())
    }

    #[test]
    fn startup_records_the_first_blur_even_after_same_source_refinement() -> Result<(), Error> {
        let (mut scene, mut desktop) = scene(Mode::Original)?;
        let mut display = Display::new(60, 0)?;
        let sharp = pixels(
            scene
                .offer(&mut desktop, 0, None, 0)
                .ok_or(Error::Inconsistent("缺少首图"))?,
        )?;
        let mut blurred = sharp.clone();
        blurred.picture = Picture::Rgb(Arc::new(Screen::new(320, 240, 0)));
        display.tick(0, &scene)?;
        assert_eq!(display.startup(), (None, None, None));
        display.present(4_000, blurred);
        display.tick(16_667, &scene)?;
        let (first_at, first_db, clear) = display.startup();
        assert_eq!(first_at, Some(16_667));
        assert!(first_db.is_some_and(|db| db < crate::SHARP_DB));
        assert_eq!(clear, None);
        display.present(20_000, sharp);
        display.tick(33_334, &scene)?;
        assert_eq!(display.startup(), (first_at, first_db, Some(33_334)));
        Ok(())
    }

    #[test]
    fn startup_never_relabels_an_unknown_first_frame_as_clear() -> Result<(), Error> {
        let (mut scene, mut desktop) = scene(Mode::Original)?;
        let mut display = Display::new(60, 0)?;
        let sharp = pixels(
            scene
                .offer(&mut desktop, 0, None, 0)
                .ok_or(Error::Inconsistent("缺少首图"))?,
        )?;
        let mut unknown = sharp.clone();
        unknown.source = None;
        display.present(0, unknown);
        display.tick(0, &scene)?;
        display.present(500, sharp.clone());
        display.tick(16_667, &scene)?;
        assert_eq!(display.startup(), (Some(0), None, None));
        let mut other_phase = Display::new(60, 999)?;
        other_phase.present(500, sharp);
        other_phase.tick(999, &scene)?;
        assert_eq!(other_phase.startup(), (Some(999), Some(99.0), Some(999)));
        Ok(())
    }

    #[test]
    fn receipt_survives_a_new_capture_but_cannot_be_counted_twice() -> Result<(), Error> {
        let (mut scene, mut desktop) = scene(Mode::Marked)?;
        let mut display = Display::new(60, 0)?;
        let first = pixels(
            scene
                .offer(&mut desktop, 0, None, 0)
                .ok_or(Error::Inconsistent("缺少首图"))?,
        )?;
        display.tick(0, &scene)?;
        display.tick(16_667, &scene)?;
        assert!(scene.inject(Applied {
            issued_us: 4,
            injected_us: 20_000,
            seq: 0,
            action_id: 43,
            action: Action::Pointer,
        })?);
        assert!(scene.offer(&mut desktop, 20_000, None, 1).is_none());
        assert!(scene.video(31_000, 3)?);
        let mut last = pixels(
            scene
                .offer(&mut desktop, 33_334, None, 1)
                .ok_or(Error::Inconsistent("未投递最新源"))?,
        )?;
        last.frame_id = 0;
        last.source = None;
        last.inputs = None;
        display.present(32_000, first);
        display.present(33_334, last.clone());
        let visible = display.tick(33_334, &scene)?;
        assert_eq!(display.pending.superseded(), 1);
        assert_eq!(visible.actions, vec![43]);
        assert_eq!(visible.source, Some(3));
        assert_eq!(visible.generated_us, Some(31_000));
        assert!(visible.fresh);
        display.present(38_000, last);
        let refined = display.tick(50_000, &scene)?;
        assert!(refined.replaced && !refined.fresh && refined.actions.is_empty());
        let held = display.tick(66_667, &scene)?;
        assert!(!held.replaced && !held.fresh && held.actions.is_empty());
        assert_eq!(display.verdict(), Some(true));
        Ok(())
    }

    #[test]
    fn sei_alone_cannot_make_a_marked_action_visible() -> Result<(), Error> {
        let (mut scene, mut desktop) = scene(Mode::Marked)?;
        let mut display = Display::new(60, 0)?;
        let sample = scene
            .offer(&mut desktop, 0, None, 0)
            .ok_or(Error::Inconsistent("缺少首图"))?;
        let mut frame = pixels(sample)?;
        frame.picture = Picture::Rgb(Arc::new(Screen::new(320, 240, 0)));
        display.present(0, frame);
        let refresh = display.tick(0, &scene)?;
        assert!(refresh.replaced && !refresh.fresh);
        assert!(refresh.actions.is_empty() && refresh.source.is_none());
        assert_eq!(display.verdict(), Some(false));
        Ok(())
    }

    #[test]
    fn missing_stable_text_does_not_disappear_from_the_denominator() -> Result<(), Error> {
        let (scene, _) = scene(Mode::Text)?;
        let mut display = Display::new(60, 0)?;
        display.observe(0, &scene)?;
        for at in CHECKS {
            assert_eq!(display.next_observation(), Some(at));
            display.observe(at, &scene)?;
        }
        assert_eq!(display.next_observation(), None);
        assert_eq!(display.verdict(), Some(false));
        assert!(display
            .readings
            .iter()
            .all(|r| r.target.chars > 0 && r.target.edits == r.target.chars && r.same.is_none()));
        Ok(())
    }

    #[test]
    fn limited_range_luma_reaches_both_display_extremes() -> Result<(), Error> {
        let nv12 = Nv12::new(2, 2, vec![16, 235, 16, 235, 128, 128])?;
        let picture = Picture::Nv12(Arc::new(nv12));
        let pixels = Pixels {
            picture: &picture,
            size: (4, 4),
        };
        assert_eq!(pixels.at(0, 0), 0);
        assert_eq!(pixels.at(3, 3), 255);
        assert!(pixels.at(1, 1) < pixels.at(2, 1));
        Ok(())
    }
}
