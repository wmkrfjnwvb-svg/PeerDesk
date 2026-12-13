//! 只在相邻移动证明生效时建立细粒度状态。每个目标像素要么有明确的来源，
//! 要么整份用本次未滤波解码替换。不能让填入的像素在后续平移中恢复旧内容。
use super::motion::Visible;
use super::{Anchor, Hint, Proof, Quality};
use crate::screen::Screen;
use std::sync::Arc;

impl Visible {
    fn origin(self, x: u16, y: u16) -> Option<(u16, u16)> {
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
            return None;
        }
        let a = u16::try_from(i32::from(x) - m.dx).ok()?;
        let b = u16::try_from(i32::from(y) - m.dy).ok()?;
        (columns.contains(&a) && rows.contains(&b)).then_some((a, b))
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
        let overtaken = self.pixel_quality.is_some() && matches!(hint.proof, Proof::Superseded(_));
        let mapping = match hint.proof {
            Proof::Moved(proof) | Proof::Superseded(proof) => Some(proof),
            Proof::Whole(_) => None,
            Proof::Adjacent(_) => return None,
        };
        let uniform = *self.quality.first()?;
        if self.pixel_quality.is_none()
            && (uniform.qp >= uniform.reference_qp || !self.quality.iter().all(|q| *q == uniform))
        {
            return None;
        }
        let width = rgb.width();
        let mut shown = rgb.clone();
        let mut raw = rgb.clone();
        let mut qualities = Vec::with_capacity(rgb.pixels().len());
        let mut retained = false;
        let current = Quality::new(hint.qp);
        for y in 0..rgb.height() {
            let display = shown.row_mut(0, y, width);
            let stored = raw.row_mut(0, y, width);
            for (x, (target, save)) in (0u16..).zip(display.iter_mut().zip(stored)) {
                let source = mapping.map_or(Some((x, y)), |m| m.origin(x, y));
                let Some((a, b)) = source else {
                    qualities.push(current);
                    continue;
                };
                if a >= width || b >= rgb.height() {
                    return None;
                }
                let index = usize::from(b) * usize::from(width) + usize::from(a);
                let mut quality = match &self.pixel_quality {
                    Some(history) => *history.get(index)?,
                    None => uniform,
                };
                if let Some(delta) = quality.advance(true, key, hint.qp) {
                    retained = true;
                    *save = *self.rgb.pixels().get(index)?;
                    // 已有下一次变化且证据跨越多次平移，暂缓增强运动区域。
                    // 仍逐点推进原始基准，最新位置可立即使用，静止区照常重建。
                    if !overtaken || (a, b) == (x, y) {
                        *target = super::mix_rgb(*save, *target, super::weight_for(delta));
                    }
                }
                qualities.push(quality);
            }
        }
        if !retained {
            return None;
        }
        self.id = id;
        self.rgb = Arc::new(raw);
        self.pixel_quality = Some(qualities);
        Some(Arc::new(shown))
    }
}
