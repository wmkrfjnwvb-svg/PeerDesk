//! 会整帧丢弃的硬件编码器（VideoToolbox 低延迟码控）刚打开时的账：第一个关键帧怎么不欠码控的账，
//! 以及实机日志要的三行：每个关键帧当时的限制、连丢了几帧、前 2 秒交了几帧出了几帧。
//!
//! 为什么（2027-01-02 Mac 真机，24 场）：按 1036 kbps 打开，第一个关键帧照样 74–209 KB，之后正好连丢 15 帧，
//! 再出一帧又丢 7、3、1 帧。关键帧编完再把码率抬到 30 Mbps 没有用，账已经欠下；交的时候就是 30 Mbps 的关键帧
//! （171–422 KB）之后一帧不丢，19 场都是。所以码率要在第一个关键帧**之前**抬上去，不是之后。
//! 光抬码率，编码器会把这个关键帧编得很细，在还没量过的链路上发得更久；同时把每帧最低 QP 定在以前它自己选的
//! [`FIRST_KEY_QP`]，字节数就和以前一样。关键帧出来了就撤掉最低 QP。
//!
//! 推断的：24 场里第一个关键帧都是低码率交的，“第一个关键帧就按 30 Mbps 交也不丢”要看真机的 `hw_start v=1`。

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// 第一个关键帧最细到这个 QP：真机上按最低码率打开时，编码器自己选的就是 38。
pub(crate) const FIRST_KEY_QP: u8 = 38;
/// 起步这一行统计打开之后多久。
const START: Duration = Duration::from_secs(2);

/// 交给编码器时的限制。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Limits {
    pub(crate) bps: u64,
    pub(crate) min_qp: Option<u8>,
    pub(crate) max_qp: Option<u8>,
}

/// 一个硬件会话的账。丢掉时（会话结束、换编码器）没写过的起步行补写。
#[derive(Debug)]
pub(crate) struct HwStart {
    opened: Instant,
    /// 第一个关键帧还没出来，最低 QP 压着。
    holding: bool,
    /// 提前编清晰帧的会话。
    spare: bool,
    /// 交了还没出来的，各自交的时候的限制。
    sent: VecDeque<Limits>,
    submitted: u32,
    emitted: u32,
    dropped: u32,
    /// 第一个关键帧：字节数、交的时候的限制。
    first_key: Option<(usize, Limits)>,
    /// 最近一个关键帧。
    last_key: Option<(usize, Limits)>,
    /// 正在连丢：几帧、从什么时候。
    run: Option<(u32, Instant)>,
    written: bool,
}

/// 没有就写 NA，不写 0。
fn or_na<T: ToString>(v: Option<T>) -> String {
    v.map_or_else(|| "NA".to_owned(), |v| v.to_string())
}

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

impl HwStart {
    pub(crate) const fn new(now: Instant, holding: bool, spare: bool) -> Self {
        Self {
            opened: now,
            holding,
            spare,
            sent: VecDeque::new(),
            submitted: 0,
            emitted: 0,
            dropped: 0,
            first_key: None,
            last_key: None,
            run: None,
            written: false,
        }
    }

    /// 这一帧的最低 QP。有 QP 上限时不高过它，两个一样就是定死在上限。
    pub(crate) fn min_qp(&self, max: Option<u8>) -> Option<u8> {
        self.holding
            .then(|| max.map_or(FIRST_KEY_QP, |m| m.min(FIRST_KEY_QP)))
    }

    pub(crate) fn submitted(&mut self, at: Limits) {
        self.sent.push_back(at);
        self.submitted = self.submitted.saturating_add(1);
    }

    /// 出来一帧（空的是被码控丢了）：返回要写的日志。
    pub(crate) fn output(&mut self, now: Instant, bytes: usize, key: bool) -> Vec<String> {
        let at = self.sent.pop_front().unwrap_or_default();
        let mut lines = Vec::new();
        if now.saturating_duration_since(self.opened) >= START {
            lines.extend(self.summary(now));
        }
        if bytes == 0 {
            self.dropped = self.dropped.saturating_add(1);
            let run = self.run.get_or_insert((0, now));
            run.0 = run.0.saturating_add(1);
            return lines;
        }
        self.emitted = self.emitted.saturating_add(1);
        if let Some((count, since)) = self.run.take() {
            let (key_bytes, limits) = self.last_key.unzip();
            lines.push(format!(
                "hw_drop v=1 count={count} span_us={} after_key_bytes={} key_rate_kbps={} rate_kbps={} max_qp={} resumed_bytes={bytes} resumed_key={}",
                micros(now.saturating_duration_since(since)),
                or_na(key_bytes),
                or_na(limits.map(|l| l.bps / 1000)),
                at.bps / 1000,
                or_na(at.max_qp),
                u8::from(key),
            ));
        }
        if key {
            self.holding = false;
            self.first_key.get_or_insert((bytes, at));
            self.last_key = Some((bytes, at));
            lines.push(format!(
                "hw_key v=1 since_open_us={} bytes={bytes} rate_kbps={} min_qp={} max_qp={} spare={}",
                micros(now.saturating_duration_since(self.opened)),
                at.bps / 1000,
                or_na(at.min_qp),
                or_na(at.max_qp),
                u8::from(self.spare),
            ));
        }
        lines
    }

    /// 起步那一行，只写一次。
    fn summary(&mut self, now: Instant) -> Option<String> {
        if self.written || self.submitted == 0 {
            return None;
        }
        self.written = true;
        let (bytes, at) = self.first_key.unzip();
        Some(format!(
            "hw_start v=1 span_us={} submitted={} emitted={} dropped={} first_key_bytes={} first_key_rate_kbps={} first_key_min_qp={} spare={}",
            micros(now.saturating_duration_since(self.opened)),
            self.submitted,
            self.emitted,
            self.dropped,
            or_na(bytes),
            or_na(at.map(|l| l.bps / 1000)),
            or_na(at.and_then(|l| l.min_qp)),
            u8::from(self.spare),
        ))
    }
}

impl Drop for HwStart {
    fn drop(&mut self) {
        if let Some(line) = self.summary(Instant::now()) {
            log::info!("{line}");
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const AT: Limits = Limits {
        bps: 30_000_000,
        min_qp: Some(38),
        max_qp: None,
    };

    #[test]
    fn the_floor_is_held_until_the_first_key_is_out() {
        let t = Instant::now();
        let mut s = HwStart::new(t, true, false);
        assert_eq!(s.min_qp(None), Some(38));
        assert_eq!(s.min_qp(Some(25)), Some(25), "不能比上限还粗");
        s.output(t, 0, false);
        assert_eq!(s.min_qp(None), Some(38), "关键帧被丢了，还没完");
        s.output(t, 90_000, true);
        assert_eq!(s.min_qp(None), None);
        assert_eq!(HwStart::new(t, false, false).min_qp(None), None);
    }

    #[test]
    fn the_log_tells_what_was_in_force_and_what_was_dropped() {
        let t = Instant::now();
        let mut s = HwStart::new(t, true, false);
        let later = Limits {
            min_qp: None,
            max_qp: Some(30),
            ..AT
        };
        for at in [AT, AT, AT, later, later] {
            s.submitted(at);
        }
        let ms = |n| t + Duration::from_millis(n);
        assert_eq!(
            s.output(ms(30), 110_000, true),
            ["hw_key v=1 since_open_us=30000 bytes=110000 rate_kbps=30000 min_qp=38 max_qp=NA spare=0"]
        );
        assert!(s.output(ms(50), 0, false).is_empty());
        assert!(s.output(ms(70), 0, false).is_empty());
        assert_eq!(
            s.output(ms(2_000), 900, false),
            [
                "hw_start v=1 span_us=2000000 submitted=5 emitted=1 dropped=2 first_key_bytes=110000 first_key_rate_kbps=30000 first_key_min_qp=38 spare=0",
                "hw_drop v=1 count=2 span_us=1950000 after_key_bytes=110000 key_rate_kbps=30000 rate_kbps=30000 max_qp=30 resumed_bytes=900 resumed_key=0",
            ]
        );
        assert!(s.summary(ms(3_000)).is_none(), "只写一次");
    }
}
