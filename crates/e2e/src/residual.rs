//! 仅用于同一采集源的连续软件 H.264 实显。只输出误差与修正方向的内积。
use crate::Screen;
use std::io::{self, Write};
use std::sync::{Arc, Weak};

#[derive(Debug, Default, Clone)]
pub struct Audit {
    previous: Option<(u32, Weak<Screen>, Arc<Screen>)>,
}

#[derive(Debug, Clone, Default)]
struct Sample {
    frame: u32,
    pixels: usize,
    dot: f64,
    change: f64,
    error: f64,
    gain_16: f64,
    gain_4: f64,
}

impl Audit {
    pub(crate) fn observe(
        &mut self,
        id: u32,
        source: &Arc<Screen>,
        shown: &Arc<Screen>,
        out: &mut Samples,
    ) {
        let generation = Arc::downgrade(source);
        let current = (id, generation.clone(), Arc::clone(shown));
        let Some((previous, old_generation, old)) = self.previous.replace(current) else {
            return;
        };
        if previous.checked_add(1) != Some(id)
            || !old_generation.ptr_eq(&generation)
            || dimensions(source) != dimensions(shown)
            || dimensions(&old) != dimensions(shown)
        {
            return;
        }
        out.0.push(Sample::measure(id, source, &old, shown));
    }
}

fn dimensions(screen: &Screen) -> (u16, u16) {
    (screen.width(), screen.height())
}

// 与原来的亮度评分逐帧独立核对。离线实验不更改原有评分函数。
fn luma(v: u32) -> f64 {
    0.299 * f64::from((v >> 16) & 255)
        + 0.587 * f64::from((v >> 8) & 255)
        + 0.114 * f64::from(v & 255)
}

/// 每个块有自己的连续亮度系数。使用真实源，故只能评估该类方法的理论上限。
/// 所有块共享同一行扫描，右边缘和下边缘按真实像素数计算，不补黑。
struct Grid<const SIZE: usize> {
    columns: usize,
    moments: Vec<(f64, f64)>,
}

impl<const SIZE: usize> Grid<SIZE> {
    fn new(width: usize, height: usize) -> Self {
        let columns = width.div_ceil(SIZE);
        Self {
            columns,
            moments: vec![(0.0, 0.0); columns * height.div_ceil(SIZE)],
        }
    }

    fn add(&mut self, x: usize, y: usize, xy: f64, xx: f64) {
        if let Some((dot, energy)) = self.moments.get_mut((y / SIZE) * self.columns + x / SIZE) {
            *dot += xy;
            *energy += xx;
        }
    }

    fn gain(&self) -> f64 {
        self.moments
            .iter()
            .filter(|(_, energy)| *energy > 0.0)
            .map(|(dot, energy)| dot * dot / energy)
            .sum()
    }
}

impl Sample {
    fn measure(frame: u32, source: &Screen, old: &Screen, shown: &Screen) -> Self {
        let mut result = Self {
            frame,
            pixels: shown.pixels().len(),
            ..Self::default()
        };
        let width = usize::from(shown.width()).max(1);
        let height = usize::from(shown.height());
        let mut large = Grid::<16>::new(width, height);
        let mut small = Grid::<4>::new(width, height);
        let pixels = old.pixels().iter().zip(shown.pixels()).zip(source.pixels());
        for (i, ((&a, &b), &c)) in pixels.enumerate() {
            let y = luma(b);
            let delta = y - luma(a);
            let error = luma(c) - y;
            let product = delta * error;
            let energy = delta * delta;
            result.dot += product;
            result.change += energy;
            result.error += error * error;
            large.add(i % width, i / width, product, energy);
            small.add(i % width, i / width, product, energy);
        }
        result.gain_16 = large.gain();
        result.gain_4 = small.gain();
        result
    }
}

#[derive(Debug, Default, Clone)]
pub struct Samples(Vec<Sample>);

impl Samples {
    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(
            out,
            "frame_id,pixels,error_sq,change_sq,error_dot_change,gain_sq_16,gain_sq_4"
        )?;
        for s in &self.0 {
            writeln!(
                out,
                "{},{},{},{},{},{},{}",
                s.frame, s.pixels, s.error, s.change, s.dot, s.gain_16, s.gain_4
            )?;
        }
        out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn gray(y: u32) -> Arc<Screen> {
        Arc::new(Screen::new(2, 2, y * 0x10101))
    }

    #[test]
    fn inner_product_distinguishes_undershoot_and_overshoot() -> Result<(), &'static str> {
        let mut log = Audit::default();
        let mut rows = Samples::default();
        let s = gray(12);
        for (i, y) in [(1, 8), (2, 10), (3, 14), (4, 14)] {
            log.observe(i, &s, &gray(y), &mut rows);
        }
        let [a, b, c] = rows.0.as_slice() else {
            return Err("需要三次连续修正");
        };
        assert_eq!(a.frame, 2);
        assert!((a.dot / a.change - 1.0).abs() < 1e-9);
        assert!((b.dot / b.change + 0.5).abs() < 1e-9);
        assert!((b.error - 16.0).abs() < 1e-9);
        assert!(c.change.abs() < 1e-9);
        Ok(())
    }

    #[test]
    fn a_new_generation_with_the_same_pixels_breaks_the_pair() {
        let mut log = Audit::default();
        let mut rows = Samples::default();
        log.observe(1, &gray(12), &gray(8), &mut rows);
        log.observe(2, &gray(12), &gray(10), &mut rows);
        assert!(rows.0.is_empty());
    }

    #[test]
    fn never_project_across_scaling_or_a_missing_display() {
        let mut log = Audit::default();
        let mut rows = Samples::default();
        let source = gray(12);
        let smaller = Arc::new(Screen::new(1, 1, 0));
        log.observe(1, &source, &smaller, &mut rows);
        log.observe(2, &source, &smaller, &mut rows);
        log.observe(3, &source, &gray(12), &mut rows);
        log.observe(5, &source, &gray(10), &mut rows);
        assert!(rows.0.is_empty());
    }

    #[test]
    fn opposite_corrections_in_one_macroblock_and_a_partial_right_edge(
    ) -> Result<(), peerdesk_core::Error> {
        let from_gray = |values: Vec<u32>| {
            Screen::from_pixels(19, 1, values.into_iter().map(|v| v * 0x10101).collect())
        };
        let old = from_gray(vec![8; 19])?;
        let shown = from_gray(vec![10; 19])?;
        let source = from_gray(
            (0..19)
                .map(|x| if (8..16).contains(&x) { 8 } else { 12 })
                .collect(),
        )?;
        let measured = Sample::measure(1, &source, &old, &shown);
        assert!((measured.error - 76.0).abs() < 1e-8);
        assert!((measured.gain_16 - 12.0).abs() < 1e-8);
        assert!((measured.gain_4 - 76.0).abs() < 1e-8);
        Ok(())
    }
}
