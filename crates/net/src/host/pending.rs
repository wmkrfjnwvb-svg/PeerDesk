//! 单编码器仍只接受一项任务。编码忙时额外持有一份源图引用，直到知道
//! 下一次变化是否属于另一笔操作。没有第二笔操作时仍然只交最新内容。
use super::change_wait::ChangeWait;
use peerdesk_core::frame::Frame;
use peerdesk_core::media::FrameStart;
use peerdesk_core::reaction::{HostStamper, REACTION_LIMIT_US};
use peerdesk_core::Time;

#[derive(Clone, Copy)]
pub(super) struct SampleTime {
    pub at: Time,
    pub unix_us: u64,
}

pub(super) struct Sample {
    pub frame: Frame,
    pub time: SampleTime,
    pub generation: u64,
}

#[derive(Default)]
pub(super) struct Pending {
    // 只保留引用，不读回显存。未确认第二笔操作前，普通重绘仍可合并。
    first: Option<Sample>,
    // 后继第一次被看见的时间用于计算排队，最新一次采集的时间写入逐帧日志。
    following: Option<(Time, SampleTime)>,
}

impl Pending {
    pub(super) fn has_pair(&self) -> bool {
        self.following.is_some()
    }

    pub(super) fn observe(
        &mut self,
        sample: &Sample,
        changed: bool,
        stamper: &mut HostStamper,
        wait: &mut ChangeWait,
    ) {
        let Some(first) = &self.first else { return };
        if first.generation != sample.generation || first.frame.size() != sample.frame.size() {
            // picture_epoch 由 PictureSource 在每次取图前后核对。采集器重开或
            // 尺寸变化也不能带出旧画面，未产生变化的新输入仍由下次 changed 认领。
            *self = Self::default();
            stamper.drop_pending_changes();
            wait.reset_pending();
            return;
        }
        let now = sample.time.at;
        if stamper
            .pending_age_us(now)
            .is_some_and(|age| age > REACTION_LIMIT_US)
        {
            // 已超过控制端操作跟踪期限，不能在长时间断流后回放历史画面。
            *self = Self::default();
            stamper.discard_retained();
            wait.discard_retained();
            return;
        }
        if changed {
            if let Some((_, latest)) = &mut self.following {
                *latest = sample.time;
            } else if stamper.retain_pending(now) {
                wait.retain_pending();
                self.following = Some((now, sample.time));
            } else {
                // 未收到另一笔离散操作。当前内容更新，旧引用不再使用。
                self.first = None;
            }
        }
    }

    pub(super) fn remember(&mut self, sample: Sample) {
        if self.following.is_none() {
            self.first = Some(sample);
        }
    }

    /// 已取得本轮准入后才消费。若派发较早的一幅，下一幅沿用原输入年龄，
    /// 由编码完成通知再次触发正常准入，绝不预先排进工作线程。
    pub(super) fn dispatch(
        &mut self,
        mut current: Sample,
        start: FrameStart,
    ) -> (Sample, FrameStart, bool) {
        if let Some(first) = self.first.take() {
            if let Some((since, latest)) = self.following.take() {
                current.time = latest;
                self.first = Some(current);
                return (first, start.followed_by(since), true);
            }
            return (first, start, false);
        }
        (current, start, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::change_wait::Gate;
    use peerdesk_core::reaction::Busy;
    use peerdesk_core::screen::Screen;

    fn sample(us: u64, generation: u64, width: u16) -> Sample {
        Sample {
            frame: Frame::rgb(Screen::new(width, 16, 0xffffff)),
            time: SampleTime {
                at: Time(us),
                unix_us: us + 1000,
            },
            generation,
        }
    }

    fn held() -> (Pending, HostStamper, ChangeWait) {
        let mut pending = Pending::default();
        let mut stamp = HostStamper::new();
        let mut wait = ChangeWait::default();
        for (id, at) in [(1, 10), (2, 30)] {
            stamp.injected(Time(at - 2), id);
            let frame = sample(at, 1, 16);
            pending.observe(&frame, true, &mut stamp, &mut wait);
            wait.pickup(Time(at), 1, true);
            stamp.changed(Time(at), Busy::Changed);
            wait.gate(Time(at), Gate::Encoder);
            pending.remember(frame);
        }
        (pending, stamp, wait)
    }

    #[test]
    fn first_and_latest_own_their_clocks_and_actual_input_ids() {
        let (mut pending, mut stamp, mut wait) = held();
        // 首幅仍被挡住时，后继可继续更新。一串变化最多增加一个待派发的源图。
        for at in 31..=100 {
            let fresh = sample(at, 1, 16);
            pending.observe(&fresh, true, &mut stamp, &mut wait);
            wait.pickup(Time(at), 1, true);
            stamp.changed(Time(at), Busy::Changed);
            wait.gate(Time(at), Gate::Encoder);
            pending.remember(fresh);
        }
        for (id, at, source, age, more) in [(1, 110, 10, 100, true), (2, 140, 100, 110, false)] {
            let retry = sample(at, 1, 16);
            pending.observe(&retry, false, &mut stamp, &mut wait);
            let (chosen, _, queued) = pending.dispatch(retry, Time(at).into());
            assert_eq!(chosen.time.at, Time(source));
            assert_eq!(chosen.time.unix_us, source + 1000);
            assert_eq!(queued, more);
            stamp.dispatched(Time(at), id);
            wait.dispatched(Time(at), id);
            let actual = stamp.encoded(Time(at + 1), id).unwrap();
            assert_eq!((actual.inputs, actual.wait_us), (id, age));
        }
        assert!(!stamp.pending_change());
        assert!(pending.first.is_none());
        let line = wait.take_line().unwrap();
        assert!(line.contains("count=2 sum_us=210 merged=70 frame=2 first_us=30 latest_us=100"));
        assert!(line.contains("gates_us=0/110/0/0/0/0/0"));
    }

    #[test]
    fn opaque_video_frames_remain_in_order_without_readback_or_copy() {
        use peerdesk_core::frame::{GpuFrame, Nv12, TestGpuFrame};
        use std::sync::Arc;
        let make = |seed: u8| {
            let data = (0_u8..=255)
                .cycle()
                .take(96 * 64 * 3 / 2)
                .map(|v| v.wrapping_mul(37) ^ seed)
                .collect();
            Arc::new(TestGpuFrame::new(Nv12::new(96, 64, data).unwrap()))
        };
        let (early, later) = (make(33), make(180));
        let gpu = |at, f: Arc<dyn GpuFrame>| Sample {
            frame: Frame::Gpu(f),
            time: SampleTime {
                at: Time(at),
                unix_us: at,
            },
            generation: 9,
        };
        let mut pending = Pending::default();
        let mut stamp = HostStamper::new();
        let mut wait = ChangeWait::default();
        stamp.injected(Time(0), 1);
        stamp.changed(Time(1), Busy::Changed);
        pending.remember(gpu(1, early.clone()));
        stamp.injected(Time(2), 2);
        let next = gpu(3, later.clone());
        pending.observe(&next, true, &mut stamp, &mut wait);
        stamp.changed(Time(3), Busy::Changed);
        let (first, _, queued) = pending.dispatch(next, Time(4).into());
        assert!(queued);
        let (last, _, queued) = pending.dispatch(gpu(5, later.clone()), Time(5).into());
        assert!(!queued);
        for (picked, expected) in [(first, &early), (last, &later)] {
            let Frame::Gpu(frame) = picked.frame else {
                panic!("不应读回")
            };
            let original: Arc<dyn GpuFrame> = expected.clone();
            assert!(Arc::ptr_eq(&frame, &original));
            assert_eq!(expected.reads(), 0);
        }
    }

    #[test]
    fn new_generation_or_size_can_never_dispatch_stale_pixels() {
        for (generation, width) in [(2, 16), (1, 32)] {
            let (mut pending, mut stamp, mut wait) = held();
            let current = sample(40, generation, width);
            pending.observe(&current, true, &mut stamp, &mut wait);
            let (chosen, _, more) = pending.dispatch(current, Time(41).into());
            assert_eq!(chosen.time.at, Time(40));
            assert!(!more);
            assert!(!stamp.pending_change());
            wait.dispatched(Time(41), 1);
            assert!(wait.take_line().is_none());
        }
    }

    #[test]
    fn expired_head_does_not_expire_the_newer_input() {
        let (mut pending, mut stamp, mut wait) = held();
        let now = Time(REACTION_LIMIT_US + 10);
        let latest = sample(now.micros(), 1, 16);
        pending.observe(&latest, false, &mut stamp, &mut wait);
        let (chosen, _, more) = pending.dispatch(latest, now.into());
        assert_eq!(chosen.time.at, now);
        assert!(!more);
        stamp.dispatched(now, 1);
        assert_eq!(stamp.encoded(now, 1).unwrap().inputs, 2);
    }
}
