//! 硬件解码器的降级链：一个接一个试，每降一级写一条日志（原因），不静默降级。
//!
//! 现在的用法（Windows）：我们自己的 D3D11 解码器 → 系统解码器（Media Foundation）→（链外）OpenH264 软解。
//! 链的最后一步（软解）在 [`crate::AutoH264Decoder`] 里：链返回 [`HwError::Hardware`] 就是“链里已经没有能用的了”。
//!
//! 换解码器之后新解码器手里没有参考帧，所以换的那一次调用返回 [`HwError::Stream`]（请求关键帧），不假装解出了画面。

use peerdesk_core::frame::Nv12;

use crate::{HardwareDecoder, HwError};

/// 打开下一级解码器。
pub type OpenNext = Box<dyn FnOnce() -> Result<Box<dyn HardwareDecoder>, String> + Send>;

/// 降级链：现在用的解码器，加最多一个备用（要用时才打开，打不开的原因写进日志和错误）。
pub struct HardwareChain {
    current: Box<dyn HardwareDecoder>,
    next: Option<OpenNext>,
    label: String,
}

impl std::fmt::Debug for HardwareChain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HardwareChain")
            .field("current", &self.current)
            .field("has_next", &self.next.is_some())
            .finish()
    }
}

impl HardwareChain {
    /// `current` 是首选；它出硬件故障时打开 `next` 顶上。
    #[must_use]
    pub fn new(current: Box<dyn HardwareDecoder>, next: OpenNext) -> Self {
        let label = current.name().to_owned();
        Self {
            current,
            next: Some(next),
            label,
        }
    }

    /// 首选出了硬件故障 `why`：换成备用。换成了返回 `Stream`（新解码器要等关键帧），换不成返回 `Hardware`（链用完了）。
    fn step_down(&mut self, why: String) -> HwError {
        let from = self.current.name().to_owned();
        let Some(open) = self.next.take() else {
            log::warn!("硬件解码：{from} 失败（{why}），没有下一级了");
            return HwError::Hardware(why);
        };
        log::warn!("硬件解码：{from} 失败（{why}），降级到下一级解码器");
        match open() {
            Ok(next) => {
                log::warn!("硬件解码：已降级到 {}，等关键帧", next.name());
                self.label = format!("{}（{from} 失败后降级）", next.name());
                self.current = next;
                HwError::Stream(format!(
                    "{from} 失败后换成了 {}，新的解码器没有参考帧",
                    self.current.name()
                ))
            }
            Err(open_why) => {
                log::warn!("硬件解码：下一级解码器也打不开（{open_why}）");
                HwError::Hardware(format!("{why}；下一级解码器也打不开：{open_why}"))
            }
        }
    }
}

impl HardwareDecoder for HardwareChain {
    fn name(&self) -> &str {
        &self.label
    }

    fn decode(&mut self, data: &[u8]) -> Result<Option<(usize, usize, Vec<u32>)>, String> {
        match self.current.decode(data) {
            Err(why) => match self.step_down(why) {
                HwError::Stream(msg) | HwError::Hardware(msg) => Err(msg),
            },
            ok => ok,
        }
    }

    fn decode_nv12_classified(&mut self, data: &[u8]) -> Result<Option<Nv12>, HwError> {
        match self.current.decode_nv12_classified(data) {
            Err(HwError::Hardware(why)) => Err(self.step_down(why)),
            other => other,
        }
    }

    // 这里必须转发显示接口。默认实现会调用 decode_nv12_classified，绕过显卡直显。
    #[cfg(feature = "soft")]
    fn decode_display(
        &mut self,
        data: &[u8],
        size: (u16, u16),
    ) -> Result<Option<peerdesk_core::frame::Picture>, HwError> {
        match self.current.decode_display(data, size) {
            Err(HwError::Hardware(why)) => Err(self.step_down(why)),
            other => other,
        }
    }

    fn gives_nv12(&self) -> bool {
        self.current.gives_nv12()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    type Log = Arc<Mutex<Vec<&'static str>>>;

    #[derive(Debug)]
    struct Scripted {
        name: &'static str,
        script: Vec<Result<Option<Nv12>, HwError>>,
        log: Log,
    }

    impl HardwareDecoder for Scripted {
        fn name(&self) -> &str {
            self.name
        }
        fn decode(&mut self, _data: &[u8]) -> Result<Option<(usize, usize, Vec<u32>)>, String> {
            self.log.lock().unwrap().push(self.name);
            Ok(None)
        }
        fn decode_nv12_classified(&mut self, _data: &[u8]) -> Result<Option<Nv12>, HwError> {
            self.log.lock().unwrap().push(self.name);
            if self.script.is_empty() {
                Ok(None)
            } else {
                self.script.remove(0)
            }
        }
        fn gives_nv12(&self) -> bool {
            true
        }
    }

    /// 没有下一级可开：打开下一级的闭包总是返回这个错误。
    fn no_next() -> Result<Box<dyn HardwareDecoder>, String> {
        Err("没有系统解码器".to_owned())
    }

    #[test]
    fn no_next_reports_why_there_is_no_next_step() {
        assert_eq!(no_next().err().as_deref(), Some("没有系统解码器"));
    }

    fn scripted(
        name: &'static str,
        script: Vec<Result<Option<Nv12>, HwError>>,
        log: &Log,
    ) -> Box<dyn HardwareDecoder> {
        Box::new(Scripted {
            name,
            script,
            log: Arc::clone(log),
        })
    }

    #[cfg(feature = "soft")]
    #[test]
    fn display_preserves_native_frame_then_falls_back_to_nv12() {
        use peerdesk_core::frame::{Picture, TestGpuFrame};

        #[derive(Debug)]
        struct Native(Arc<TestGpuFrame>);

        impl HardwareDecoder for Native {
            fn name(&self) -> &str {
                "native"
            }
            fn decode(&mut self, _: &[u8]) -> Result<Option<(usize, usize, Vec<u32>)>, String> {
                Err("不应转 RGB".into())
            }
            fn decode_display(
                &mut self,
                data: &[u8],
                size: (u16, u16),
            ) -> Result<Option<Picture>, HwError> {
                assert_eq!(size, (2, 2));
                if data.is_empty() {
                    return Err(HwError::Hardware("设备丢失".into()));
                }
                Ok(Some(Picture::Gpu(self.0.clone())))
            }
        }

        let bytes = Nv12::new(2, 2, vec![16, 63, 171, 235, 23, 203]).unwrap();
        let image = Arc::new(TestGpuFrame::new(bytes.clone()));
        let next = scripted("staging", vec![Ok(Some(bytes.clone()))], &Log::default());
        let mut chain =
            HardwareChain::new(Box::new(Native(image.clone())), Box::new(move || Ok(next)));
        let frame = chain.decode_display(b"x", (2, 2)).unwrap().unwrap();
        assert_eq!(image.reads(), 0);
        assert!(matches!(frame, Picture::Gpu(ref gpu) if gpu.read_nv12().unwrap() == bytes));
        assert_eq!(image.reads(), 1);
        assert!(matches!(
            chain.decode_display(&[], (2, 2)),
            Err(HwError::Stream(_))
        ));
        let next = chain.decode_display(b"k", (2, 2)).unwrap().unwrap();
        assert!(matches!(next, Picture::Nv12(ref pixels) if **pixels == bytes));
    }

    #[test]
    fn stream_problems_pass_through_and_keep_the_first_decoder() {
        let log = Log::default();
        let first = scripted(
            "A",
            vec![Err(HwError::Stream("丢帧".into())), Ok(None)],
            &log,
        );
        let mut chain = HardwareChain::new(first, Box::new(no_next));
        assert_eq!(
            chain.decode_nv12_classified(&[]),
            Err(HwError::Stream("丢帧".into()))
        );
        assert_eq!(chain.decode_nv12_classified(&[]), Ok(None));
        assert_eq!(chain.name(), "A");
        assert!(chain.gives_nv12());
        assert_eq!(*log.lock().unwrap(), vec!["A", "A"]);
    }

    #[test]
    fn a_hardware_failure_steps_down_once_and_asks_for_a_keyframe() {
        let log = Log::default();
        let first = scripted("A", vec![Err(HwError::Hardware("设备丢了".into()))], &log);
        let log2 = Arc::clone(&log);
        let mut chain =
            HardwareChain::new(first, Box::new(move || Ok(scripted("B", vec![], &log2))));
        let got = chain.decode_nv12_classified(&[]);
        assert!(
            matches!(&got, Err(HwError::Stream(msg)) if msg.contains('A') && msg.contains('B')),
            "{got:?}"
        );
        assert!(chain.name().contains('B') && chain.name().contains("降级"));
        // 之后用 B
        assert_eq!(chain.decode_nv12_classified(&[]), Ok(None));
        assert_eq!(*log.lock().unwrap(), vec!["A", "B"]);
        assert!(format!("{chain:?}").contains("has_next: false"));
    }

    #[test]
    fn when_the_chain_is_used_up_the_hardware_error_reaches_the_caller() {
        let log = Log::default();
        let first = scripted("A", vec![Err(HwError::Hardware("坏了".into()))], &log);
        let mut chain = HardwareChain::new(first, Box::new(no_next));
        let got = chain.decode_nv12_classified(&[]);
        assert!(
            matches!(&got, Err(HwError::Hardware(msg)) if msg.contains("坏了") && msg.contains("没有系统解码器")),
            "{got:?}"
        );
        // 备用已经用掉：再失败直接交回
        let log = Log::default();
        let second = scripted("B", vec![Err(HwError::Hardware("也坏了".into()))], &log);
        let mut chain = HardwareChain::new(
            scripted("A", vec![Err(HwError::Hardware("坏了".into()))], &log),
            Box::new(move || Ok(second)),
        );
        let _ = chain.decode_nv12_classified(&[]);
        assert_eq!(
            chain.decode_nv12_classified(&[]),
            Err(HwError::Hardware("也坏了".into()))
        );
    }

    #[test]
    fn the_rgb_path_steps_down_too() {
        let log = Log::default();
        #[derive(Debug)]
        struct Broken;
        impl HardwareDecoder for Broken {
            fn name(&self) -> &str {
                "坏的"
            }
            fn decode(&mut self, _: &[u8]) -> Result<Option<(usize, usize, Vec<u32>)>, String> {
                Err("RGB 失败".into())
            }
        }
        let log2 = Arc::clone(&log);
        let mut chain = HardwareChain::new(
            Box::new(Broken),
            Box::new(move || Ok(scripted("B", vec![], &log2))),
        );
        assert!(chain.decode(&[]).unwrap_err().contains("新的解码器"));
        assert_eq!(chain.decode(&[]), Ok(None));
        assert!(!HardwareChain::new(Box::new(Broken), Box::new(no_next)).gives_nv12());
    }
}
