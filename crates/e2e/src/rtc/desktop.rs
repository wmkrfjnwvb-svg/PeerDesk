//! Scenario time is measured from establishment. The scene can change between
//! two WebRTC submissions. Only the latest actual picture is kept as capture
//! input, while the small source catalogue retains every generated change.
use super::marker::{self, Mark};
use super::text::{TextPhase, TextProbe, TextScore};
use crate::{Action, Phase, RealisticDesktop, Scenario};
use peerdesk_core::frame::Frame;
use peerdesk_core::screen::Screen;
use peerdesk_core::{Error, Time};
use peerdesk_net::rtc_desktop::Desktop;
use peerdesk_rtc::Sample;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The archived visual workload, unmodified. SEI gives source provenance
    /// but cannot prove input causality in this mode.
    Original,
    /// The same actions, with a visual receipt outside the scored regions.
    Marked,
    /// Separate fixed bilingual reading task with visual receipts.
    Text,
}

#[derive(Debug, Clone, Copy)]
pub struct Applied {
    pub action_id: u64,
    pub issued_us: u64,
    pub injected_us: u64,
    pub seq: u32,
    pub action: Action,
}

#[derive(Debug)]
pub(super) struct Produced {
    pub at_us: u64,
    pub mark: Mark,
    pub text: Option<TextPhase>,
    pub action: Option<Applied>,
    pub sample_source: Option<u64>,
    pub inputs: Option<u32>,
}

#[derive(Debug)]
enum Content {
    Office(Box<RealisticDesktop>),
    Reading {
        probe: Box<TextProbe>,
        background: Box<RealisticDesktop>,
        phase: TextPhase,
        ticks: u64,
    },
}

#[derive(Debug)]
pub struct Scene {
    pub(super) mode: Mode,
    pub(super) epoch: u64,
    pub(super) pixels: RefCell<super::display::PixelCache>,
    content: Content,
    latest: Frame,
    current: Mark,
    generated_us: u64,
    catalogue: Vec<Produced>,
    submissions: BTreeMap<u64, u32>,
    animations: BTreeMap<u64, u32>,
}

fn render(probe: &TextProbe, phase: TextPhase, background: &Screen) -> Result<Screen, Error> {
    let mut pixels = background.pixels().to_vec();
    probe.render(phase, &mut pixels)?;
    Screen::from_pixels(background.width(), background.height(), pixels)
}

/// A nominal change in a covered window, or a change hidden under the mark,
/// must not activate the marker itself. That would manufacture new sources.
fn same_view(old: &Screen, new: &Screen, marked: bool) -> bool {
    if !marked {
        return old == new;
    }
    (0..old.height()).all(|y| {
        let x = if y < marker::HEIGHT { marker::WIDTH } else { 0 };
        old.row(x, y, old.width()) == new.row(x, y, new.width())
    })
}

impl Scene {
    pub fn new(s: &Scenario, mode: Mode, epoch: u64) -> Result<Self, Error> {
        let (content, mut screen, text) = match mode {
            Mode::Original | Mode::Marked => {
                let office = Box::new(RealisticDesktop::new(s.width, s.height, s.seed)?);
                let screen = office.screen().clone();
                (Content::Office(office), screen, None)
            }
            Mode::Text => {
                let probe = Box::new(TextProbe::new(s.width, s.height, s.seed)?);
                let background = Box::new(RealisticDesktop::new(s.width, s.height, s.seed)?);
                let phase = TextPhase {
                    revision: 0,
                    scroll_px: 0,
                };
                let screen = render(&probe, phase, background.screen())?;
                (
                    Content::Reading {
                        probe,
                        background,
                        phase,
                        ticks: 0,
                    },
                    screen,
                    Some(phase),
                )
            }
        };
        let current = Mark {
            scene: 1,
            applied: 0,
        };
        if mode != Mode::Original {
            marker::paint(&mut screen, epoch, current);
        }
        Ok(Self {
            mode,
            epoch,
            pixels: RefCell::default(),
            content,
            latest: Frame::rgb(screen),
            current,
            generated_us: 0,
            catalogue: vec![Produced {
                at_us: 0,
                mark: current,
                text,
                action: None,
                sample_source: None,
                inputs: None,
            }],
            submissions: BTreeMap::new(),
            animations: BTreeMap::new(),
        })
    }

    #[must_use]
    pub fn source(&self) -> u64 {
        u64::from(self.current.scene)
    }

    #[must_use]
    pub fn generated_us(&self) -> u64 {
        self.generated_us
    }

    pub(super) fn size(&self) -> (u16, u16) {
        self.latest.size()
    }

    /// Only the latest image is retained. Never compare a late or unlabelled
    /// picture to a newer desktop and report that as a same-source PSNR.
    pub(super) fn current_rgb(&self, source: u64) -> Option<&Screen> {
        match &self.latest {
            Frame::Rgb(frame) => (source == self.source()).then_some(frame.as_ref()),
            Frame::Gpu(_) => None,
        }
    }

    pub(super) fn probe(&self) -> Option<&TextProbe> {
        match &self.content {
            Content::Reading { probe, .. } => Some(probe),
            Content::Office(_) => None,
        }
    }

    pub(super) fn lookup(&self, source: u64) -> Option<&Produced> {
        self.catalogue
            .get(usize::try_from(source.checked_sub(1)?).ok()?)
    }

    pub(super) fn submitted(&self, source: u64) -> Option<&Produced> {
        self.lookup(u64::from(*self.submissions.get(&source)?))
    }

    /// An automatic scenario tick. For an input-driven phase, call inject
    /// when the control path actually applies the event, not also step.
    pub fn step(&mut self, now_us: u64, phase: Phase) -> Result<bool, Error> {
        self.change(now_us, phase, None, None)
    }

    pub fn video(&mut self, now_us: u64, frame: u32) -> Result<bool, Error> {
        let phase = Phase {
            action: Action::Video,
            frames: 1,
        };
        self.change(now_us, phase, Some(frame), None)
    }

    /// Record the planned animation length at the time of the click. Only
    /// applying that very click starts the action, even if delivery was late.
    pub fn animation(&mut self, action_id: u64, frames: u32) {
        self.animations.insert(action_id, frames);
    }

    pub fn inject(&mut self, event: Applied) -> Result<bool, Error> {
        if event.issued_us > event.injected_us {
            return Err(Error::Inconsistent("输入生成时刻晚于注入时刻"));
        }
        let frames = if event.action == Action::Minimizing {
            self.animations
                .remove(&event.action_id)
                .filter(|&n| n > 0)
                .ok_or(Error::Inconsistent("缺少缩窗动作对应的源动画长度"))?
        } else {
            1
        };
        let phase = Phase {
            action: event.action,
            frames,
        };
        self.change(event.injected_us, phase, None, Some(event))
    }

    fn change(
        &mut self,
        now_us: u64,
        tick: Phase,
        video: Option<u32>,
        input: Option<Applied>,
    ) -> Result<bool, Error> {
        if now_us < self.generated_us {
            return Err(Error::Inconsistent("场景时钟回退"));
        }
        let (mut frame, text) = match &mut self.content {
            Content::Office(office) => {
                let mut moved = if let Some(frame) = video {
                    office.video_at(frame)?
                } else {
                    office.step_phase(tick)?
                };
                // The scripted workload types one character every three ticks.
                // A real injected text event already represents one character.
                if input.is_some() && tick.action == Action::Typing {
                    for _ in 0..2 {
                        if moved {
                            break;
                        }
                        moved = office.step_phase(tick)?;
                    }
                }
                if !moved {
                    return Ok(false);
                }
                (office.screen().clone(), None)
            }
            Content::Reading {
                probe,
                background,
                phase,
                ticks,
            } => {
                *ticks = ticks.wrapping_add(1);
                let mut next = *phase;
                match tick.action {
                    Action::Idle => return Ok(false),
                    Action::Typing if input.is_none() && !ticks.is_multiple_of(3) => {
                        return Ok(false);
                    }
                    Action::Typing | Action::Switching => {
                        next.revision = next.revision.wrapping_add(1);
                    }
                    Action::Scrolling => next.scroll_px = next.scroll_px.wrapping_add(4),
                    Action::Pointer | Action::Dragging | Action::Minimizing | Action::Video => {
                        return Err(Error::InvalidArgument(
                            "文字场景仅支持打字、切换、滚动与静止",
                        ));
                    }
                }
                // Keep the office area's texture and moving document. A tiny
                // panel on a flat background would underestimate rate pressure.
                background.step_phase(tick)?;
                let screen = render(probe, next, background.screen())?;
                *phase = next;
                (screen, Some(next))
            }
        };
        let Frame::Rgb(last) = &self.latest else {
            return Err(Error::Inconsistent("仿真源必须有可核对的原始像素"));
        };
        if same_view(last, &frame, self.mode != Mode::Original) {
            return Ok(false);
        }
        let scene = self
            .current
            .scene
            .checked_add(1)
            .ok_or(Error::InvalidArgument("单场源图数量超出标记范围"))?;
        self.current.scene = scene;
        if input.is_some() {
            self.current.applied = scene;
        }
        if self.mode != Mode::Original {
            marker::paint(&mut frame, self.epoch, self.current);
        }
        self.latest = Frame::rgb(frame);
        self.generated_us = now_us;
        self.catalogue.push(Produced {
            at_us: now_us,
            mark: self.current,
            text,
            action: input,
            sample_source: None,
            inputs: None,
        });
        Ok(true)
    }

    pub fn offer(
        &mut self,
        desktop: &mut Desktop,
        now_us: u64,
        view: Option<(u16, u16)>,
        inputs: u32,
    ) -> Option<Sample> {
        let sample = desktop.offer(
            Time(now_us),
            self.latest.clone(),
            Some(self.source()),
            self.epoch,
            Some(self.latest.size()),
            view,
            inputs,
        )?;
        self.submissions.insert(sample.source, self.current.scene);
        if let Some(row) = self.catalogue.last_mut() {
            row.sample_source = Some(sample.source);
            row.inputs = Some(sample.inputs);
        }
        Some(sample)
    }

    /// The raw classifier baseline for each actual generated revision. A
    /// rejected glyph on the uncompressed source remains in the evidence.
    pub fn write_reference(&self, mut out: impl Write) -> io::Result<()> {
        let Some(probe) = self.probe() else {
            return Err(io::Error::other("无文字场景，缺少可对照的原始字形"));
        };
        writeln!(
            out,
            "scene,generated_us,revision,scroll_px,{}",
            TextScore::ROW_HEADER
        )?;
        let (width, height) = self.size();
        let len = usize::from(width) * usize::from(height);
        let mut rgb = vec![0; len];
        let mut luma = vec![0; len];
        let (x, y, w, h) = probe.roi();
        for row in &self.catalogue {
            let phase = row
                .text
                .ok_or_else(|| io::Error::other("文字场景缺少版面"))?;
            probe.render(phase, &mut rgb).map_err(io::Error::other)?;
            // TextProbe emits only greyscale pixels in its rectangle. The
            // exact luminance is any one of those three equal components.
            for scan in y..y + h {
                let base = usize::from(scan) * usize::from(width) + usize::from(x);
                let span = base..base + usize::from(w);
                let from = rgb
                    .get(span.clone())
                    .ok_or_else(|| io::Error::other("原图越界"))?;
                let to = luma
                    .get_mut(span)
                    .ok_or_else(|| io::Error::other("亮度越界"))?;
                for (dst, src) in to.iter_mut().zip(from) {
                    *dst = u8::try_from(*src & 255).unwrap_or_default();
                }
            }
            let score = probe.score(phase, &luma).map_err(io::Error::other)?;
            let prefix = format!(
                "{},{},{},{}",
                row.mark.scene, row.at_us, phase.revision, phase.scroll_px
            );
            score.write_rows(&mut out, &prefix)?;
        }
        Ok(())
    }

    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out, "epoch,scene,generated_us,source,inputs,receipt,action_id,seq,issued_us,injected_us,kind,revision,scroll_px")?;
        for row in &self.catalogue {
            let number = |v: Option<u64>| v.map(|n| n.to_string()).unwrap_or_default();
            let action = row.action;
            writeln!(
                out,
                "{},{},{},{},{},{},{},{},{},{},{},{},{}",
                self.epoch,
                row.mark.scene,
                row.at_us,
                number(row.sample_source),
                number(row.inputs.map(u64::from)),
                row.mark.applied,
                number(action.map(|a| a.action_id)),
                number(action.map(|a| u64::from(a.seq))),
                number(action.map(|a| a.issued_us)),
                number(action.map(|a| a.injected_us)),
                action.map(|a| a.action.name()).unwrap_or(""),
                number(row.text.map(|p| p.revision)),
                number(row.text.map(|p| u64::from(p.scroll_px))),
            )?;
        }
        Ok(())
    }
}
