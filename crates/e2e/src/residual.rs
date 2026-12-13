//! 仅用于同一采集源的连续软件 H.264 实显。只输出误差与修正方向的内积。
use crate::Screen;
use std::sync::Arc;

#[derive(Debug, Default, Clone)]
pub struct Audit {
    previous: Option<(u32, Arc<Screen>, Arc<Screen>)>,
    rows: Vec<Sample>,
}

#[derive(Debug, Clone, Default)]
struct Sample {
    frame: u32,
    dot: f64,
    change: f64,
    error: f64,
}

impl Audit {
    pub(crate) fn observe(&mut self, id: u32, source: &Arc<Screen>, shown: &Arc<Screen>) {
        if let Some((previous, s, old)) =
            self.previous
                .replace((id, Arc::clone(source), Arc::clone(shown)))
        {
            if previous.checked_add(1) == Some(id)
                && *s == **source
                && shown.width() == old.width()
                && shown.height() == old.height()
            {
                let mut sample = Sample {
                    frame: id,
                    ..Sample::default()
                };
                for ((&a, &b), &c) in old.pixels().iter().zip(shown.pixels()).zip(source.pixels()) {
                    let luma = |v: u32| {
                        0.299 * f64::from((v >> 16) & 255)
                            + 0.587 * f64::from((v >> 8) & 255)
                            + 0.114 * f64::from(v & 255)
                    };
                    let delta = luma(b) - luma(a);
                    let e = luma(c) - luma(b);
                    sample.dot += delta * e;
                    sample.change += delta * delta;
                    sample.error += e * e;
                }
                self.rows.push(sample);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn gray(y: u32) -> Arc<Screen> {
        Arc::new(Screen::new(2, 2, y * 0x10101))
    }

    #[test]
    fn inner_product_distinguishes_undershoot_and_overshoot() {
        let mut log = Audit::default();
        let s = gray(12);
        for (i, y) in [(1, 8), (2, 10), (3, 14), (4, 14)] {
            log.observe(i, &s, &gray(y));
        }
        let [a, b, c] = log.rows.as_slice() else {
            panic!("需要三次连续修正")
        };
        assert_eq!(a.frame, 2);
        assert!((a.dot / a.change - 1.0).abs() < 1e-9);
        assert!((b.dot / b.change + 0.5).abs() < 1e-9);
        assert!((b.error - 16.0).abs() < 1e-9);
        assert!(c.change.abs() < 1e-9);
    }

    #[test]
    fn a_new_generation_with_the_same_pixels_breaks_the_pair() {
        let mut log = Audit::default();
        log.observe(1, &gray(12), &gray(8));
        log.observe(2, &gray(12), &gray(10));
        assert!(log.rows.is_empty());
    }

    #[test]
    fn never_project_across_scaling_or_a_missing_display() {
        let mut log = Audit::default();
        let source = gray(12);
        let smaller = Arc::new(Screen::new(1, 1, 0));
        log.observe(1, &source, &smaller);
        log.observe(2, &source, &smaller);
        log.observe(3, &source, &gray(12));
        log.observe(5, &source, &gray(10));
        assert!(log.rows.is_empty());
    }
}
