//! 一件要分好几步的事，每一步用了多久，写成一行日志。
//!
//! 给打开 Windows 硬件编码器用：2027-01-02 真机（Intel HD 520）26 次打开都用了 620–760 毫秒，之后的第一帧只编
//! 8–12 毫秒。这段时间每场都压在第一幅画面前面，日志里只看得到头尾，不知道花在哪一步。
use std::time::{Duration, Instant};

/// 从创建或上一次 [`Self::mark`] 起各步的耗时。
#[derive(Debug, Clone)]
pub struct Stages {
    last: Instant,
    steps: Vec<(&'static str, Duration)>,
}

impl Stages {
    /// 从 `now` 开始计。
    #[must_use]
    pub const fn new(now: Instant) -> Self {
        Self {
            last: now,
            steps: Vec::new(),
        }
    }

    /// 刚做完 `step`：记下离上一步多久。
    pub fn mark(&mut self, step: &'static str, now: Instant) {
        self.steps
            .push((step, now.saturating_duration_since(self.last)));
        self.last = now;
    }

    /// `激活 12.3，建设备 40.0，共 52.3 ms`。
    #[must_use]
    pub fn line(&self) -> String {
        let ms = |d: Duration| {
            let tenths = d.as_micros() / 100;
            format!("{}.{}", tenths / 10, tenths % 10)
        };
        let total = self.steps.iter().map(|(_, d)| *d).sum();
        let steps: Vec<_> = self
            .steps
            .iter()
            .map(|(name, d)| format!("{name} {}", ms(*d)))
            .collect();
        format!("{}，共 {} ms", steps.join("，"), ms(total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_step_counts_from_the_one_before_it() {
        let t0 = Instant::now();
        let mut s = Stages::new(t0);
        s.mark("激活", t0 + Duration::from_micros(12_340));
        s.mark("建设备", t0 + Duration::from_micros(52_340));
        assert_eq!(s.line(), "激活 12.3，建设备 40.0，共 52.3 ms");
    }
}
