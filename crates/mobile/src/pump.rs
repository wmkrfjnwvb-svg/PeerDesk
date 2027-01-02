//! 系统解码器的进出：送进去的帧，一解完就取出来交给屏幕，不等下一帧（纯逻辑，Linux 上能测）。
//!
//! 为什么要单独管：系统解码器是异步的，送进一帧、过一会儿才有输出，得有人去取，取了才上屏。
//! 原来只在送帧时顺便取（最多等 10 毫秒），解码更慢的手机上，打字停下后的最后一帧要到又来一帧时才显示。
//!
//! 现在按状态走：
//! - 里面没有帧：没什么可等，解码线程去等新任务；
//! - 里面有帧（[`Pump::awaiting`] 为真）：解码线程在没有新任务时一小段一小段地调 [`Pump::wait`] 取输出，
//!   每段之间看一眼新任务（循环在 `peerdesk_net::controller`），所以取输出不会挡住新帧；
//! - 超过 [`GIVE_UP`] 既没有新帧送进去、也没有输出：写一行日志，不再专门等。之后送帧时仍然会取它，
//!   在统计里记成 `held`，还没出来的记成 `stuck`。
//!
//! 送帧和取输出都在同一个解码线程上，不需要跨线程共用解码器。

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::timing::PhoneTimer;

/// 等输入缓冲最多多久：解码器满了说明它跟不上，等太久会拖住整个接收。
pub const INPUT_WAIT: Duration = Duration::from_millis(20);
/// 等输入缓冲时每段多久：段与段之间取一次输出，解码器可能正等着我们腾地方。
const INPUT_SLICE: Duration = Duration::from_millis(2);
/// 送进一帧后当场等它出来最多多久（硬件解码一帧一般几毫秒）；没等到由 [`Pump::wait`] 接着等。
pub const OUTPUT_WAIT: Duration = Duration::from_millis(10);
/// 这么久没有进展就不再专门等：有的解码器要再来一帧才肯吐上一帧，等多久都没用。
pub const GIVE_UP: Duration = Duration::from_millis(250);
/// 时间戳每帧加多少（微秒）：解码器只要求单调递增。
const FRAME_US: u64 = 16_667;

/// 系统解码器要提供的两个动作。
pub trait SystemCodec {
    /// 送进一帧，最多等 `wait`。返回 `false` 表示没有空的输入缓冲。
    ///
    /// # Errors
    /// 解码器出错。
    fn submit(&mut self, data: &[u8], pts_us: u64, wait: Duration) -> Result<bool, String>;

    /// 取出下一幅解完的画面并交给屏幕，最多等 `wait`。返回它的时间戳，没有就是 `None`。
    ///
    /// # Errors
    /// 解码器出错。
    fn show_next(&mut self, wait: Duration) -> Result<Option<u64>, String>;
}

/// 一个打开了的系统解码器的进出状态。重开解码器就换一个新的。
#[derive(Debug)]
pub struct Pump {
    timer: PhoneTimer,
    pts_us: u64,
    /// 送进去还没出来的帧，按先后。没有 B 帧，输出的顺序和输入一样。
    inside: VecDeque<u64>,
    /// 最近一次有进展（送进或取出）的时间。
    progress: Instant,
    /// 已经判定等不来，到下一次有进展为止不再专门等。
    gave_up: bool,
    /// 写过“等不来”的日志：同一个解码器只写一次，之后看统计。
    reported: bool,
}

impl Pump {
    /// 新打开的解码器。
    #[must_use]
    pub fn new(timer: PhoneTimer) -> Self {
        Self {
            timer,
            pts_us: 0,
            inside: VecDeque::new(),
            progress: Instant::now(),
            gave_up: false,
            reported: false,
        }
    }

    /// 送进一帧，并取出已经解完的。返回交给屏幕几幅。
    ///
    /// # Errors
    /// 解码器出错，或者一直没有空的输入缓冲（这一帧送不进去，后面的也就接不上，要重新要关键帧）。
    pub fn feed(
        &mut self,
        codec: &mut (impl SystemCodec + ?Sized),
        data: &[u8],
    ) -> Result<u32, String> {
        let started = Instant::now();
        let mut shown = 0u32;
        while !codec.submit(data, self.pts_us, INPUT_SLICE)? {
            shown = shown.saturating_add(self.drain(codec, Duration::ZERO)?);
            if started.elapsed() >= INPUT_WAIT {
                return Err("解码器忙，送不进去".to_owned());
            }
        }
        let now = Instant::now();
        self.timer.codec_submitted(self.pts_us, now);
        self.inside.push_back(self.pts_us);
        self.pts_us = self.pts_us.saturating_add(FRAME_US);
        self.progressed(now);
        Ok(shown.saturating_add(self.drain(codec, OUTPUT_WAIT)?))
    }

    /// 里面有没有值得等的帧。
    #[must_use]
    pub fn awaiting(&self) -> bool {
        !self.inside.is_empty() && !self.gave_up
    }

    /// 等输出最多 `wait`，一有就交给屏幕。返回交出几幅。
    ///
    /// # Errors
    /// 解码器出错。
    pub fn wait(
        &mut self,
        codec: &mut (impl SystemCodec + ?Sized),
        wait: Duration,
    ) -> Result<u32, String> {
        let shown = self.drain(codec, wait)?;
        if self.awaiting() && self.progress.elapsed() >= GIVE_UP {
            self.gave_up = true;
            self.timer.codec_gave_up();
            if !self.reported {
                self.reported = true;
                peerdesk_net::note!(
                    warn,
                    "视频解码：{} 帧送进去 {} 毫秒没有出来，不再专门等，下一帧到了再取",
                    self.inside.len(),
                    GIVE_UP.as_millis()
                );
            }
        }
        Ok(shown)
    }

    fn progressed(&mut self, now: Instant) {
        self.progress = now;
        self.gave_up = false;
    }

    /// 取出所有已经解完的。第一幅最多等 `wait`，之后不等。
    fn drain(
        &mut self,
        codec: &mut (impl SystemCodec + ?Sized),
        wait: Duration,
    ) -> Result<u32, String> {
        let mut shown = 0u32;
        let mut wait = wait;
        while let Some(pts) = codec.show_next(wait)? {
            let now = Instant::now();
            self.timer.codec_output(pts, now);
            // 比它早的不会再出来了（解码器跳过的帧）
            while self.inside.front().is_some_and(|first| *first <= pts) {
                self.inside.pop_front();
            }
            self.progressed(now);
            shown = shown.saturating_add(1);
            wait = Duration::ZERO;
        }
        Ok(shown)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// 假的系统解码器：每帧送进去 `delay` 之后才有输出，最多同时装 `slots` 帧。
    struct Fake {
        delay: Duration,
        slots: usize,
        /// 要后面再有几帧才肯吐这一帧。
        lag: usize,
        inside: VecDeque<(u64, Instant)>,
        shown: Vec<u64>,
        late: Vec<Duration>,
    }

    impl Fake {
        fn new(delay_ms: u64, slots: usize, lag: usize) -> Self {
            Self {
                delay: Duration::from_millis(delay_ms),
                slots,
                lag,
                inside: VecDeque::new(),
                shown: Vec::new(),
                late: Vec::new(),
            }
        }
    }

    impl SystemCodec for Fake {
        fn submit(&mut self, data: &[u8], pts: u64, wait: Duration) -> Result<bool, String> {
            if data.is_empty() {
                return Err("空帧".into());
            }
            if self.inside.len() >= self.slots {
                std::thread::sleep(wait);
                return Ok(false);
            }
            self.inside.push_back((pts, Instant::now() + self.delay));
            Ok(true)
        }

        fn show_next(&mut self, wait: Duration) -> Result<Option<u64>, String> {
            let next = self.inside.front().copied();
            let Some((pts, ready)) = next.filter(|_| self.inside.len() > self.lag) else {
                std::thread::sleep(wait);
                return Ok(None);
            };
            let left = ready.saturating_duration_since(Instant::now());
            std::thread::sleep(left.min(wait));
            if left > wait {
                return Ok(None);
            }
            self.inside.pop_front();
            self.shown.push(pts);
            self.late.push(ready.elapsed());
            Ok(Some(pts))
        }
    }

    fn idle(pump: &mut Pump, codec: &mut Fake) -> u32 {
        let mut shown = 0;
        while pump.awaiting() {
            shown += pump.wait(codec, Duration::from_millis(2)).unwrap();
        }
        shown
    }

    #[test]
    fn a_slow_frame_is_shown_when_ready_without_another_frame() {
        let timer = PhoneTimer::new();
        let (mut pump, mut codec) = (Pump::new(timer.clone()), Fake::new(15, 4, 0));
        assert!(!pump.awaiting());
        assert_eq!(pump.feed(&mut codec, b"x").unwrap(), 0, "10 毫秒内出不来");
        assert!(pump.awaiting());
        assert_eq!(idle(&mut pump, &mut codec), 1);
        assert!(!pump.awaiting());
        assert!(
            codec.late.iter().all(|l| *l < Duration::from_millis(8)),
            "{:?}",
            codec.late
        );
        let line = timer.take().pop().unwrap();
        assert!(
            line.contains(" on_time=1 ") && line.contains(" held=0 "),
            "{line}"
        );
        assert!(line.contains(" stuck=0 "), "{line}");
    }

    #[test]
    fn a_codec_that_never_delivers_is_given_up_once_and_recovers() {
        let timer = PhoneTimer::new();
        // 总要再来一帧才吐上一帧
        let (mut pump, mut codec) = (Pump::new(timer.clone()), Fake::new(0, 4, 1));
        pump.feed(&mut codec, b"x").unwrap();
        let started = Instant::now();
        assert_eq!(idle(&mut pump, &mut codec), 0);
        let waited = started.elapsed();
        assert!(
            waited >= GIVE_UP - OUTPUT_WAIT * 2 && waited < GIVE_UP * 3,
            "{waited:?}"
        );
        assert!(pump.reported);
        assert!(timer.take().pop().unwrap().contains(" stuck=1 "));
        // 又来一帧：上一帧出来，算压着的；新的一帧重新值得等
        assert_eq!(pump.feed(&mut codec, b"y").unwrap(), 1);
        assert!(pump.awaiting());
        let line = timer.take().pop().unwrap();
        assert!(
            line.contains(" held=1 ") && line.contains(" stuck=0 "),
            "{line}"
        );
    }

    #[test]
    fn a_full_codec_is_drained_while_waiting_for_room() {
        let (mut pump, mut codec) = (Pump::new(PhoneTimer::new()), Fake::new(12, 1, 0));
        pump.feed(&mut codec, b"x").unwrap();
        // 只装得下一帧：腾出地方才送得进去，腾的办法就是取输出
        assert_eq!(pump.feed(&mut codec, b"y").unwrap(), 1);
        idle(&mut pump, &mut codec);
        assert_eq!(codec.shown, [0, FRAME_US]);
    }

    #[test]
    fn a_codec_with_no_room_fails_within_the_limit() {
        let (mut pump, mut codec) = (Pump::new(PhoneTimer::new()), Fake::new(10_000, 1, 0));
        pump.feed(&mut codec, b"x").unwrap();
        let started = Instant::now();
        assert!(pump.feed(&mut codec, b"y").unwrap_err().contains("忙"));
        assert!(started.elapsed() >= INPUT_WAIT && started.elapsed() < INPUT_WAIT * 5);
        assert!(pump.feed(&mut codec, b"").is_err());
    }
}
