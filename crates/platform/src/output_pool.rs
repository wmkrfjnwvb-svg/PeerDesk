//! 每个转换器独享的输出纹理。下游拿着这帧（含弱引用）时绝不能重写它。
//! 缓存满或忙时走原有分配路径，采集不排队。换尺寸、换设备时整个缓存随转换器销毁。

use std::sync::{Arc, Mutex};

pub(crate) struct OutputPool<T> {
    slots: Mutex<Vec<Arc<T>>>,
    capacity: usize,
}

impl<T> OutputPool<T> {
    pub(crate) fn nv12((w, h): (u16, u16)) -> Self {
        // 最新帧、编码中的帧和下一帧。按有效像素限制缓存，显存实际分配还取决于驱动对齐。
        let bytes = u64::from(w) * u64::from(h) * 3 / 2;
        let capacity = (1..=3).filter(|n| n * bytes <= 40 * 1024 * 1024).count();
        Self {
            slots: Mutex::new(Vec::with_capacity(capacity)),
            capacity,
        }
    }

    /// 用 get_mut 的独占检查，不能仅看 strong_count。取出后到写完为止不再对外可见。
    pub(crate) fn take_idle(&self) -> Option<Arc<T>> {
        let mut slots = self.slots.try_lock().ok()?;
        let index = slots.iter_mut().position(|f| Arc::get_mut(f).is_some())?;
        Some(slots.swap_remove(index))
    }

    pub(crate) fn track(&self, output: &Arc<T>) {
        if let Ok(mut slots) = self.slots.try_lock() {
            if slots.len() < self.capacity {
                slots.push(Arc::clone(output));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_frames_are_immutable_and_reuse_is_bounded() {
        let pool = OutputPool::nv12((1920, 1080));
        let held = Arc::new(1);
        let second = Arc::new(2);
        let third = Arc::new(3);
        for f in [&held, &second, &third, &Arc::new(4)] {
            pool.track(f);
        }
        assert!(pool.take_idle().is_none());
        let weak = Arc::downgrade(&second);
        drop(second);
        assert!(pool.take_idle().is_none());
        drop(weak);
        assert_eq!(pool.take_idle().as_deref(), Some(&2));
        assert_eq!(*held, 1);
        drop(pool);
        assert_eq!(*third, 3);
    }

    #[test]
    fn steady_capture_reuses_outputs_without_overwriting_readers() {
        let pool = OutputPool::nv12((3840, 2160));
        let mut pending = std::collections::VecDeque::new();
        let mut allocations = 0;
        for n in 1..=300 {
            let mut frame = pool.take_idle().unwrap_or_else(|| {
                allocations += 1;
                Arc::new(0)
            });
            if let Some(value) = Arc::get_mut(&mut frame) {
                *value = n;
            }
            pool.track(&frame);
            pending.push_back(frame);
            if n > 2 {
                assert_eq!(pending.pop_front().as_deref(), Some(&(n - 2)));
            }
        }
        assert_eq!(allocations, 3);
        let huge = OutputPool::nv12((7680, 4320));
        huge.track(&Arc::new(0));
        assert!(huge.take_idle().is_none());
    }
}
