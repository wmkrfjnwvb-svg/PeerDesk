//! 每秒从已收集的响应窗口读取一次。明细仍用原始微秒数；整场汇总按毫秒向上取整。
//! 不在输入、编解码或绘制回调里排序、写日志或保存输入内容。
use super::{Link, ReactionTracker, StatsWindow};

const LAST: usize = 2000; // ReactionTracker 的 2 s 超时上限。

/// 窗口关闭和换路会直接取消 controller::run。把最后一段明细和汇总交给同一处收尾，
/// 使正常返回、主动取消、错误退出都只写一次，并在导出日志前完成。
pub(super) struct Session<'a> {
    link: &'a Link,
    pub(super) tracker: ReactionTracker,
    pub(super) window: StatsWindow,
    pub(super) summary: Option<Summary>,
    pub(super) max_gap_us: u64,
    stamped: bool,
}

impl<'a> Session<'a> {
    pub(super) fn new(summary: Option<Summary>, stamped: bool, link: &'a Link) -> Self {
        Self {
            link,
            tracker: ReactionTracker::new(),
            window: StatsWindow::default(),
            summary,
            max_gap_us: 0,
            stamped,
        }
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        let Some(ab) = &mut self.summary else { return };
        // 只把超过 2 s 的待答输入算作超时，用户关闭前刚发出的输入单列。
        self.window
            .reaction
            .add_unanswered(self.tracker.expire(self.link.now()));
        ab.add(&self.window);
        if let Some(line) = self.window.reaction.line().filter(|_| self.stamped) {
            crate::note!(info, target: "peerdesk::stats", "{line}{}{}", self.window.receive.line(), ab.label);
        }
        crate::note!(info, target: "peerdesk::stats", "{} pending_at_close={}", ab.line(self.stamped, self.max_gap_us), self.tracker.waiting());
    }
}

pub(super) struct Summary {
    pub(super) label: String,
    buckets: Vec<u64>,
    responses: u64,
    within: u64,
    within_target: u64,
    slow: u64,
    unanswered: u64,
    gaps: u64,
    overflows: u64,
}

impl Summary {
    pub(super) fn new(id: u32, enabled: bool, ack: bool) -> Self {
        let group = if enabled { "B" } else { "A" };
        Self {
            label: format!(
                " ab_id={id:08x} ab_group={group} host_ack={}",
                u8::from(ack)
            ),
            buckets: vec![0; LAST + 1],
            responses: 0,
            within: 0,
            within_target: 0,
            slow: 0,
            unanswered: 0,
            gaps: 0,
            overflows: 0,
        }
    }

    fn record(&mut self, us: u64) {
        self.responses += 1;
        self.within_target += u64::from(us <= peerdesk_core::media::planner::Deadline::TARGET_US);
        self.within += u64::from(us <= 75_000);
        self.slow += u64::from(us > 200_000);
        let ms = usize::try_from(us.div_ceil(1000)).unwrap_or(LAST).min(LAST);
        if let Some(bucket) = self.buckets.get_mut(ms) {
            *bucket += 1;
        }
    }

    pub(super) fn add(&mut self, window: &StatsWindow) {
        for &us in window.reaction.totals() {
            self.record(us);
        }
        self.unanswered += u64::from(window.reaction.unanswered());
        self.gaps += u64::from(window.response_gaps);
        self.overflows += u64::from(window.decode_overflows);
    }

    fn quantile(&self, p: u64) -> String {
        if self.responses == 0 {
            return "NA".to_owned();
        }
        let target = (self.responses * p).div_ceil(100);
        let mut count = 0;
        for (ms, n) in self.buckets.iter().enumerate() {
            count += n;
            if count >= target {
                return ms.to_string();
            }
        }
        "NA".to_owned()
    }

    pub(super) fn line(&self, stamped: bool, max_gap: u64) -> String {
        format!("latency_ab_summary v=1{} stamped={stamped} responses={} p50_ceil_ms={} p95_ceil_ms={} le75={} gt200={} unanswered={} input_gap_gt200={} decode_overflows={} max_display_gap_us={max_gap} le60={}",
            self.label,self.responses,self.quantile(50),self.quantile(95),self.within,self.slow,self.unanswered,self.gaps,self.overflows,self.within_target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts_exact_thresholds_aggregates_windows_and_handles_no_responses() {
        let mut s = Summary::new(42, true, false);
        assert!(s.line(false, 0).contains(
            "ab_id=0000002a ab_group=B host_ack=0 stamped=false responses=0 p50_ceil_ms=NA"
        ));
        for us in [1, 75_000, 75_001, 200_000, 200_001] {
            s.record(us);
        }
        let mut w = StatsWindow {
            response_gaps: 2,
            decode_overflows: 1,
            ..Default::default()
        };
        w.reaction.add_unanswered(1);
        s.add(&w);
        assert!(s.line(true,400).contains("responses=5 p50_ceil_ms=76 p95_ceil_ms=201 le75=2 gt200=1 unanswered=1 input_gap_gt200=2 decode_overflows=1 max_display_gap_us=400 le60=1"));
        s.record(60_000);
        s.record(60_001);
        assert!(s.line(true, 400).contains("le60=2"));
        assert!(Summary::new(43, false, true)
            .line(true, 0)
            .contains("ab_group=A host_ack=1"));
    }
}
