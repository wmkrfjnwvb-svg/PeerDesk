//! 只在相邻移动证明生效时建立细粒度状态。每个目标像素要么有明确的来源，
//! 要么整份用本次未滤波解码替换。不能让填入的像素在后续平移中恢复旧内容。
use super::motion::Visible;
use super::{Anchor, Hint, Proof, Quality};
use crate::screen::Screen;
use std::sync::Arc;

impl Visible {
    fn origin(self, x: u16, y: u16, stationary: bool) -> Option<(u16, u16)> {
        let m = self.motion;
        let columns = m.x..m.x.checked_add(m.width)?;
        let rows = m.y..m.y.checked_add(m.height)?;
        if !columns.contains(&x) || !rows.contains(&y) {
            return Some((x, y));
        }
        if self
            .exclude
            .is_some_and(|r| (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y))
        {
            return stationary.then_some((x, y));
        }
        let a = u16::try_from(i32::from(x) - m.dx).ok()?;
        let b = u16::try_from(i32::from(y) - m.dy).ok()?;
        (columns.contains(&a) && rows.contains(&b)).then_some((a, b))
    }
}

/// 每段只存终点和原始参考的质量。全屏最大像素数小于 u32::MAX。
#[derive(Clone, Copy, Debug)]
pub(super) struct Run {
    end: u32,
    quality: Quality,
}

impl Run {
    fn append(runs: &mut Vec<Self>, end: u32, quality: Quality) {
        if let Some(last) = runs.last_mut() {
            if last.quality == quality {
                last.end = end;
                return;
            }
        }
        runs.push(Self { end, quality });
    }
}

// 行内只可能在矩形、重合区和遮挡的边界改变映射，所有行共用一份分界。
fn boundaries(width: u16, mapping: Option<Visible>) -> Option<[u16; 8]> {
    let mut points = [width; 8];
    if let Some(first) = points.first_mut() {
        *first = 0;
    }
    if let Some(visible) = mapping {
        let m = visible.motion;
        let overlap = m.overlap()?;
        let exclude = visible.exclude.unwrap_or(overlap);
        points = [
            0,
            width,
            m.x,
            m.x.checked_add(m.width)?,
            overlap.left,
            overlap.right,
            exclude.left,
            exclude.right,
        ];
        points.sort_unstable();
        if points.last() != Some(&width) {
            return None;
        }
    }
    Some(points)
}

struct Output {
    shown: Screen,
    raw: Screen,
    runs: Vec<Run>,
    retained: bool,
}

impl Output {
    fn copy_reference(
        &mut self,
        old: &Screen,
        source: u32,
        target: (u16, u16),
        count: u16,
        delta: u8,
    ) -> Option<()> {
        let (x, y) = target;
        let start = usize::try_from(source).ok()?;
        let saved = old
            .pixels()
            .get(start..start.checked_add(usize::from(count))?)?;
        let stored = self.raw.row_mut(x, y, count);
        if stored.len() != saved.len() {
            return None;
        }
        stored.copy_from_slice(saved);
        let weight = super::weight_for(delta);
        for (out, &base) in self.shown.row_mut(x, y, count).iter_mut().zip(saved) {
            *out = super::mix_rgb(base, *out, weight);
        }
        self.retained = true;
        Some(())
    }
}

impl Anchor {
    pub(super) fn move_pixels(
        &mut self,
        id: u32,
        key: bool,
        hint: Hint,
        rgb: &Screen,
    ) -> Option<Arc<Screen>> {
        let (mapping, band) = match hint.proof {
            Proof::Moved(proof, band) => (Some(proof), band),
            Proof::Whole(_) => (None, None),
            Proof::Adjacent(_) => return None,
        };
        let uniform = *self.quality.first()?;
        if self.pixel_quality.is_none()
            && (uniform.qp >= uniform.reference_qp || !self.quality.iter().all(|q| *q == uniform))
        {
            return None;
        }
        let width = rgb.width();
        let points = boundaries(width, mapping)?;
        let full = [Run {
            end: u32::try_from(rgb.pixels().len()).ok()?,
            quality: uniform,
        }];
        let history = self.pixel_quality.as_deref().unwrap_or(&full);
        let mut output = Output {
            shown: rgb.clone(),
            raw: rgb.clone(),
            runs: Vec::with_capacity(history.len()),
            retained: false,
        };
        let current = Quality::new(hint.qp);
        let offset = |x: u16, y: u16| u32::from(y) * u32::from(width) + u32::from(x);
        for y in 0..rgb.height() {
            let stationary = band.is_some_and(|b| b.contains(y));
            for pair in points.windows(2) {
                let &[mut x, end] = pair else {
                    return None;
                };
                if x == end {
                    continue;
                }
                let source = mapping.map_or(Some((x, y)), |m| m.origin(x, y, stationary));
                let Some((a, b)) = source else {
                    Run::append(&mut output.runs, offset(end, y), current);
                    continue;
                };
                if a.checked_add(end - x)? > width || b >= rgb.height() {
                    return None;
                }
                let mut source = offset(a, b);
                let first = history.partition_point(|r| r.end <= source);
                for run in history.get(first..)? {
                    let count = u16::try_from((run.end - source).min(u32::from(end - x))).ok()?;
                    let mut quality = run.quality;
                    if let Some(delta) = quality.advance(true, key, hint.qp) {
                        output.copy_reference(&self.rgb, source, (x, y), count, delta)?;
                    }
                    x += count;
                    source += u32::from(count);
                    Run::append(&mut output.runs, offset(x, y), quality);
                    if x == end {
                        break;
                    }
                }
                if x != end {
                    return None;
                }
            }
        }
        if !output.retained {
            return None;
        }
        self.id = id;
        self.rgb = Arc::new(output.raw);
        self.pixel_quality = Some(output.runs);
        Some(Arc::new(output.shown))
    }
}
