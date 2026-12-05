//! “显卡画面在显卡上直接交给编码器”这条路的开关（Windows 的 Media Foundation 用，见 `mf.rs`）。
//!
//! 这条路失败时（打不开采集的共享纹理、拿不到锁、编码器不收显卡上的画面）那一帧马上改为读回内存再交，不丢帧，
//! 所以试一次的代价只是一次失败的调用。失败之后怎么办写成状态机，每个状态都有出口，每次转移都写日志：
//!
//! - **开着**：每帧在显卡上交。失败一次 → 停用；
//! - **停用**（到某个时间为止）：读回内存再交。到时间 → 再试一帧；
//! - 再试成功 → 回到开着，连续失败次数清零；再试又失败 → 再停用；
//! - 连续失败超过 [`RETRY_MAX`] 次 → **不再试**：这个进程之后都读回（驱动不支持这类不会自己好的毛病）。
//!
//! 为什么不是失败一次就一直读回：被控端常驻运行几个星期，显卡驱动重置、睡眠唤醒、切换会话都会让某一帧失败，过后就好了；
//! 失败一次就永远读回的话，每帧多出读回的几毫秒（2240×1400 实测约 7.5 ms），而且没有人知道。
//! 次数和间隔跟硬件编码器出错后再试的规则一样（`lib.rs` 的 `HW_RETRY_AFTER`、`HW_RETRY_MAX`）。

use std::time::{Duration, Instant};

/// 失败之后隔多久再试。
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// 连续失败最多再试几次；超过就不再试。
const RETRY_MAX: u32 = 3;

/// 停用中：原因，和什么时候再试（`None`：不再试）。
#[derive(Debug)]
struct Off {
    why: String,
    retry_at: Option<Instant>,
}

/// 开关的状态（见模块说明）。
#[derive(Debug)]
pub struct TextureGate {
    /// 连续失败了几次（成功一次清零）。
    failures: u32,
    /// 停用中（`None`：开着）。
    off: Option<Off>,
}

impl TextureGate {
    /// 开着。
    pub const fn new() -> Self {
        Self {
            failures: 0,
            off: None,
        }
    }

    /// 现在不走这条路的原因（写日志用，带上什么时候再试）；`None` 表示可以走。停用到时间了就放开，让下一帧再试。
    pub fn off(&mut self, now: Instant) -> Option<String> {
        let off = self.off.as_ref()?;
        match off.retry_at {
            Some(at) if now >= at => {
                log::info!(
                    "视频编码：再试一次在显卡上直接交画面（之前连续失败 {} 次：{}）",
                    self.failures,
                    off.why
                );
                self.off = None;
                None
            }
            Some(_) => Some(format!(
                "在显卡上直接交失败过（{}），{} 秒后再试",
                off.why,
                RETRY_AFTER.as_secs()
            )),
            None => Some(format!(
                "在显卡上直接交连续失败 {} 次（{}），这个进程不再试",
                self.failures, off.why
            )),
        }
    }

    /// 这条路失败了一次：停用，过一阵再试；连续失败太多次就不再试。
    pub fn failed(&mut self, now: Instant, why: &str) {
        self.failures = self.failures.saturating_add(1);
        let retry_at = if self.failures <= RETRY_MAX {
            log::warn!(
                "视频编码：在显卡上直接交画面失败（{why}），改为读回内存再交，{} 秒后再试（连续第 {} 次失败，最多再试 {RETRY_MAX} 次）",
                RETRY_AFTER.as_secs(),
                self.failures
            );
            now.checked_add(RETRY_AFTER)
        } else {
            log::warn!(
                "视频编码：在显卡上直接交画面连续失败 {} 次（{why}），这个进程之后都读回内存再交",
                self.failures
            );
            None
        };
        self.off = Some(Off {
            why: why.to_owned(),
            retry_at,
        });
    }

    /// 这条路成功交了一帧：失败过的话，说明已经恢复，连续失败次数清零。
    pub fn worked(&mut self) {
        if self.failures > 0 {
            log::info!(
                "视频编码：在显卡上直接交画面恢复了（之前连续失败 {} 次）",
                self.failures
            );
            self.failures = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失败一次：停用、说明原因和再试的时间；到时间放开；再试成功就清零，之后的失败重新从第一次算。
    #[test]
    fn a_failure_turns_the_path_off_until_the_retry_time() {
        let mut gate = TextureGate::new();
        let t0 = Instant::now();
        assert_eq!(gate.off(t0), None);
        gate.worked();
        gate.failed(t0, "打不开共享纹理");
        let why = gate.off(t0).unwrap_or_default();
        assert!(
            why.contains("打不开共享纹理") && why.contains("30 秒后再试"),
            "{why}"
        );
        assert!(gate
            .off(t0 + RETRY_AFTER - Duration::from_millis(1))
            .is_some());
        let t1 = t0 + RETRY_AFTER;
        assert_eq!(gate.off(t1), None, "到时间：放开再试");
        assert_eq!(gate.off(t1), None, "再试的那一帧还没出结果，一直开着");
        gate.worked();
        assert_eq!(gate.failures, 0);
        gate.failed(t1, "拿不到锁");
        assert_eq!(gate.failures, 1, "恢复之后重新从第一次算");
        assert!(gate.off(t1).is_some_and(|w| w.contains("拿不到锁")));
    }

    /// 连续失败超过上限：不再试，说明原因；这是终态。
    #[test]
    fn too_many_failures_in_a_row_turn_the_path_off_for_good() {
        let mut gate = TextureGate::new();
        let mut now = Instant::now();
        for n in 1..=RETRY_MAX {
            gate.failed(now, "编码器不收显卡上的画面");
            assert_eq!(gate.failures, n);
            now += RETRY_AFTER;
            assert_eq!(gate.off(now), None, "第 {n} 次失败之后还会再试");
        }
        gate.failed(now, "编码器不收显卡上的画面");
        let why = gate.off(now + RETRY_AFTER * 100).unwrap_or_default();
        assert!(
            why.contains("连续失败 4 次") && why.contains("不再试"),
            "{why}"
        );
    }
}
