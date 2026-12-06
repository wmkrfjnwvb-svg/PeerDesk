//! 一次访问的累计数（`docs/design/peerdesk/pages/relay.md` 的“会话统计”）。
//!
//! 会话期间随时更新；调用方（桌面界面、手机端）拿着同一份 [`VisitMeter`]：工具条从它读当前路径、往返和
//! “本次中继 120 MB”，结束汇总也从它取。以前汇总只来自最后一次会话的报告，用户关窗口时会话被直接丢掉，
//! 汇总就是空的（12-05 的日志写“画面 0 KB，RTT None”）。
//!
//! 一次访问里可能有好几次会话（断线重连、升级直连），画面字节和中继字节跨会话累计。

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use crate::node::LinkTap;
use crate::rendezvous::{Path as Route, Rtts};

/// 读出来的累计数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// 收到的画面字节（整次访问，含重连、升级直连之前的会话）。
    pub video_bytes: u64,
    /// 经过中继的字节：中继连接在网络上收发的 UDP 字节之和（含握手、确认、重传），和服务器记账的口径一致
    /// （服务器另算每个包的中继包头）。
    pub relay_bytes: u64,
    /// 最近量到的往返。
    pub rtt: Option<Duration>,
    /// 当前路径；还没连上、会话之间（正在重连、换路径）为 `None`。
    pub route: Option<Route>,
    /// 连接时测得的往返（工具条据此给“改用中继”“改回直连”的建议）：直连、中继各是这次访问里最近一次
    /// 测到的。只试一种路径的拨号（升级、用户换路径）量不到另一种，沿用之前的。
    pub rtts: Rtts,
}

/// 内部状态：已结束的会话累计在 `done` 里，当前会话的数单独放，会话结束时并进去。
#[derive(Debug, Default)]
struct Tally {
    /// `video_bytes`、`relay_bytes` 是已结束的会话的合计；其余是当前的值。
    done: Counts,
    /// 当前会话到现在收到的画面字节。
    video_now: u64,
    /// 当前中继连接到现在的线上字节（走直连时为 0）。
    relay_now: u64,
}

/// 一次访问的累计数。调用方和访问驱动（`viewer::drive_with`）各拿一份（`Arc`）。
#[derive(Debug, Default)]
pub struct VisitMeter {
    tally: Mutex<Tally>,
}

impl VisitMeter {
    /// 新的一次访问，全是 0。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 到现在的累计数。
    #[must_use]
    pub fn counts(&self) -> Counts {
        let t = self.lock();
        Counts {
            video_bytes: t.done.video_bytes.saturating_add(t.video_now),
            relay_bytes: t.done.relay_bytes.saturating_add(t.relay_now),
            ..t.done
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Tally> {
        self.tally.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 一次新的会话连上了：走的路径、连接时测得的往返。
    pub(crate) fn begin(&self, route: Route, rtts: Rtts) {
        let mut t = self.lock();
        fold(&mut t);
        t.done.route = Some(route);
        t.done.rtts = Rtts {
            direct_us: rtts.direct_us.or(t.done.rtts.direct_us),
            relay_us: rtts.relay_us.or(t.done.rtts.relay_us),
        };
    }

    /// 当前会话到现在收到的画面字节（累计值）。
    pub(crate) fn video(&self, session_bytes: u64) {
        self.lock().video_now = session_bytes;
    }

    /// 量一次当前连接：往返；走中继时还有线上字节（累计值）。
    pub(crate) fn sample(&self, tap: &LinkTap, route: Route) {
        let relay = match route {
            Route::Relay => Some(tap.wire_bytes()),
            Route::Direct => None,
        };
        self.observe(tap.rtt(), relay);
    }

    /// 记一次量到的数：往返，中继连接的线上字节（走直连时为 `None`）。
    fn observe(&self, rtt: Duration, relay_bytes: Option<u64>) {
        let mut t = self.lock();
        t.done.rtt = Some(rtt);
        if let Some(bytes) = relay_bytes {
            t.relay_now = bytes;
        }
    }

    /// 这次会话结束了：它的数并入整次访问，当前路径清空。
    pub(crate) fn end(&self) {
        let mut t = self.lock();
        fold(&mut t);
        t.done.route = None;
    }
}

/// 把当前会话的数并进已结束的合计（并过之后当前会话从 0 开始，重复调用不会多算）。
fn fold(t: &mut Tally) {
    t.done.video_bytes = t.done.video_bytes.saturating_add(t.video_now);
    t.done.relay_bytes = t.done.relay_bytes.saturating_add(t.relay_now);
    t.video_now = 0;
    t.relay_now = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_add_up_across_sessions() {
        let meter = VisitMeter::new();
        assert_eq!(meter.counts(), Counts::default());
        // 第一次会话走中继：画面、中继字节随时更新（都是累计值，后一次覆盖前一次）
        let rtts = Rtts {
            direct_us: None,
            relay_us: Some(22_000),
        };
        meter.begin(Route::Relay, rtts);
        meter.video(1_000);
        meter.observe(Duration::from_millis(25), Some(3_000));
        meter.video(5_000);
        meter.observe(Duration::from_millis(24), Some(9_000));
        let now = meter.counts();
        assert_eq!(
            (
                now.video_bytes,
                now.relay_bytes,
                now.rtt,
                now.route,
                now.rtts
            ),
            (
                5_000,
                9_000,
                Some(Duration::from_millis(24)),
                Some(Route::Relay),
                rtts
            )
        );
        // 会话结束：数留下，路径清空；重复结束不多算
        meter.end();
        meter.end();
        let after = meter.counts();
        assert_eq!((after.video_bytes, after.relay_bytes), (5_000, 9_000));
        assert_eq!(after.route, None);
        // 升级成直连：画面接着累计，直连不算中继字节
        meter.begin(
            Route::Direct,
            Rtts {
                direct_us: Some(9_000),
                relay_us: None,
            },
        );
        meter.video(2_000);
        meter.observe(Duration::from_millis(8), None);
        let direct = meter.counts();
        assert_eq!(
            (direct.video_bytes, direct.relay_bytes, direct.route),
            (7_000, 9_000, Some(Route::Direct))
        );
        assert_eq!(direct.rtt, Some(Duration::from_millis(8)));
        assert_eq!(
            direct.rtts.relay_us,
            Some(22_000),
            "升级时没量中继：沿用之前的"
        );
        // 没调 end 就开始下一次会话（例如用户改用中继）：上一次的数也并进去；只量了中继，直连的沿用
        meter.begin(Route::Relay, rtts);
        assert_eq!(meter.counts().rtts.direct_us, Some(9_000));
        meter.observe(Duration::from_millis(30), Some(1_000));
        assert_eq!(meter.counts().video_bytes, 7_000);
        assert_eq!(meter.counts().relay_bytes, 10_000);
    }
}
