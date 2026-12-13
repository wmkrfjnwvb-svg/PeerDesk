//! 只用于单阶段视频实验。绝对时刻与视频帧号共用同一个从零开始的采集序号。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Clock {
    pub source: u32,
    pub absolute: bool,
    pub uniform: bool,
}

impl Clock {
    pub fn time(self, index: u32) -> u64 {
        let fps = u64::from(self.source);
        if self.absolute {
            u64::from(index) * 1_000_000 / fps
        } else {
            u64::from(index) * (1_000_000 / fps)
        }
    }

    pub fn video_frame(self, index: u32) -> u32 {
        // 720 是五档采集频率的最小公倍数。每档从同一幅画开始，整步取样。
        let stride = if self.uniform { 720 / self.source } else { 1 };
        index * stride + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rate_reaches_the_same_scene_at_shared_instants() {
        for source in [30, 60, 144, 240, 360] {
            let clock = Clock {
                source,
                absolute: true,
                uniform: true,
            };
            for i in 0..=24 {
                let n = i * source / 6;
                assert_eq!(clock.time(n), u64::from(i) * 1_000_000 / 6);
                assert_eq!(clock.video_frame(n), 1 + 120 * i);
            }
        }
    }

    #[test]
    fn isolate_rounding_from_content() {
        let old = Clock {
            source: 240,
            absolute: false,
            uniform: false,
        };
        assert_eq!(old.time(960), 3_999_360);
        assert_eq!(old.video_frame(959), 960);
        let exact = Clock {
            absolute: true,
            ..old
        };
        assert_eq!(exact.time(960), 4_000_000);
        assert_eq!(exact.video_frame(959), 960);
    }
}
