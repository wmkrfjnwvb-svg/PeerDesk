//! 采集源把画面与版本一起交给主机。变化判断只比较相邻的采样。
use peerdesk_core::frame::Frame;
use std::sync::Arc;

/// 交给会话的同一幅画面、内容序号和采集代号。授权代仍由会话在取帧前后检查。
#[derive(Debug, Clone)]
pub struct ScreenSample {
    pub frame: Frame,
    pub change_seq: Option<u64>,
    pub generation: u64,
}

/// 画面来源。屏幕采集实现这个接口；测试和演示用合成桌面。
pub trait ScreenSource: Send {
    /// 取当前画面。返回 `None` 表示没有更多画面，会话结束。
    ///
    /// 真实采集应当在自己的线程里进行，这里只交出最新的一幅，不能阻塞：
    /// 会话循环同时在处理输入，阻塞会让操作变卡。能在显卡上缩放、转颜色的来源交 [`Frame::Gpu`]
    /// （按 [`Self::set_target_size`] 的尺寸），其他交 [`Frame::Rgb`]。
    fn frame(&mut self) -> Option<Frame>;

    /// 外部来源默认先读变化计数，避免取帧期间的新变化被算到旧画面上。
    /// 持有已交付版本的来源应直接返回与这幅画面一起取得的序号。
    fn sample(&mut self) -> Option<ScreenSample> {
        let change_seq = self.change_seq();
        let frame = self.frame()?;
        Some(ScreenSample {
            frame,
            change_seq,
            generation: self.capture_generation(),
        })
    }

    /// 当前授权和屏幕的代号。默认仅供会话内固定单屏、固定授权的来源。
    /// 换屏或授权变化后不得复用旧号，撤权或无法确认归属时返回 `None`。
    fn picture_epoch(&self) -> Option<u64> {
        Some(0)
    }

    /// 最近一次 `frame()` 交出画面的采集代号。同一授权、同一屏幕下重开采集时递增。
    fn capture_generation(&self) -> u64 {
        0
    }

    /// 原始画面的尺寸（像素，例如 Retina 屏 2880×1800）；不知道时为 `None`（按交来的画面尺寸算）。
    fn native_size(&self) -> Option<(u16, u16)> {
        None
    }

    /// 要按多大采：编码尺寸（发送端按网络和控制端窗口定，见 `peerdesk_core::scale::encode_size`）。
    /// 能在采集时缩放的来源（显卡）照做，之后交来的画面就是这个尺寸；不能的忽略，由编码器缩放。
    fn set_target_size(&mut self, _size: (u16, u16)) {}

    /// 画面内容的变化计数：内容每变一次加一。没变时会话直接跳过编码，省下整屏比较的 CPU。
    /// 返回 `None` 表示来源不知道（合成画面、测试），会话每次都自己比较。
    fn change_seq(&self) -> Option<u64> {
        None
    }

    /// 采集这一秒的情况（帧数、读取耗时、尺寸、格式），诊断日志用；不知道时为 `None`。
    fn stats_line(&mut self) -> Option<String> {
        None
    }

    /// 登记“有新画面了”的通知：来源每交出一幅新画面就调一次 `wake`（可以在别的线程上调，不能阻塞），
    /// 会话马上去取、去编，不等下一个节拍。WebRTC 的桌面采集也是交来就编（采集回调直接进编码队列）。
    /// 不支持的来源不用管：会话照旧按节拍取。
    fn on_new_frame(&mut self, _wake: Arc<dyn Fn() + Send + Sync>) {}
}

/// 序号只在同一代采集中可比。未提供序号时才保留像素，换代或切换方式均视为新画面。
#[derive(Default)]
pub(super) enum Changes {
    #[default]
    Empty,
    Counted {
        generation: u64,
        seq: u64,
    },
    Pixels {
        generation: u64,
        frame: Frame,
    },
}

impl Changes {
    pub(super) fn observe(&mut self, sample: &ScreenSample) -> bool {
        let generation = sample.generation;
        let unchanged = match (&*self, sample.change_seq) {
            (
                Self::Counted {
                    generation: prior,
                    seq,
                },
                Some(next),
            ) => (*prior, *seq) == (generation, next),
            (
                Self::Pixels {
                    generation: prior,
                    frame,
                },
                None,
            ) => *prior == generation && frame.same_content(&sample.frame),
            _ => false,
        };
        if unchanged {
            return false;
        }
        *self = match sample.change_seq {
            Some(seq) => Self::Counted { generation, seq },
            None => Self::Pixels {
                generation,
                frame: sample.frame.clone(),
            },
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::screen::Screen;

    fn sample(seq: Option<u64>, generation: u64, color: u32) -> ScreenSample {
        ScreenSample {
            frame: Frame::rgb(Screen::new(16, 16, color)),
            change_seq: seq,
            generation,
        }
    }

    #[test]
    fn capture_reopen_cannot_reuse_a_content_number() {
        let mut changes = Changes::default();
        assert!(changes.observe(&sample(Some(1), 5, 1)));
        assert!(!changes.observe(&sample(Some(1), 5, 1)));
        assert!(changes.observe(&sample(Some(1), 6, 2)));
        assert!(changes.observe(&sample(Some(2), 6, 3)));
        assert!(!changes.observe(&sample(Some(2), 6, 3)));
    }

    #[test]
    fn comparing_pixels_cannot_reuse_a_frame_from_an_earlier_source_mode() {
        let mut changes = Changes::default();
        assert!(changes.observe(&sample(None, 1, 1)));
        assert!(!changes.observe(&sample(None, 1, 1)));
        assert!(changes.observe(&sample(None, 1, 2)));
        assert!(changes.observe(&sample(Some(1), 1, 3)));
        assert!(changes.observe(&sample(None, 1, 2)));
        assert!(changes.observe(&sample(Some(1), 1, 3)));
        assert!(changes.observe(&sample(None, 1, 3)));
        assert!(changes.observe(&sample(None, 2, 3)));
    }

    #[test]
    fn legacy_live_counter_is_read_before_capture() {
        struct Live(u64);
        impl ScreenSource for Live {
            fn frame(&mut self) -> Option<Frame> {
                self.0 += 1;
                Some(Frame::rgb(Screen::new(16, 16, 1)))
            }
            fn change_seq(&self) -> Option<u64> {
                Some(self.0)
            }
            fn capture_generation(&self) -> u64 {
                self.0
            }
        }
        let mut source = Live(3);
        let frame = source.sample().unwrap();
        assert_eq!(frame.change_seq, Some(3));
        assert_eq!(frame.generation, 4);
    }
}
