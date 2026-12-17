//! 一次 H.264 调用只走一条路径。静止等待不读显存。轮询不提交新图。
//! 硬件确实不可用时才交给软件，出图时再按原请求结算。
use super::{
    encode_log, micros_since, EncodeTiming, EncodedFrame, Error, FrameSample, H264Encoder, Hw,
    Input, InputPath, PictureUpdate,
};
mod software;
pub(super) use software::{Detail, Plan};

impl super::qp::Kind {
    pub(super) const fn for_input(key: bool, changed: bool) -> Self {
        match (key, changed) {
            (true, _) => Self::Key,
            (false, true) => Self::Change,
            (false, false) => Self::Refine,
        }
    }
}

enum Action {
    Wait,
    Poll,
    Submit,
}

impl H264Encoder {
    pub(super) fn encode_input(
        &mut self,
        input: Input<'_>,
        sample: FrameSample,
        budget: usize,
    ) -> Result<Option<EncodedFrame>, Error> {
        let update = PictureUpdate::of(sample, std::mem::take(&mut self.retry_change));
        // 空轮询的转换时间必须为零，不能沿用上一拍。
        self.deferred = false;
        self.convert_us = 0;
        self.timing = EncodeTiming::default();
        self.last_budget = budget;
        let size = self.output_size(input);
        match self.action(size, update.changed()) {
            Action::Wait => Ok(None),
            Action::Poll => {
                let result = self.poll_hardware();
                Ok(self.take_output(result, size))
            }
            Action::Submit => self.submit_picture(input, size, update, budget),
        }
    }

    fn output_size(&self, input: Input<'_>) -> (u16, u16) {
        let original = match input {
            Input::Rgb(rgb) => (rgb.screen().width(), rgb.screen().height()),
            Input::Gpu(frame) => return frame.size(),
            Input::Described(content) => content.size,
        };
        self.resolution
            .size(original, self.scale_permille, self.view)
    }

    fn action(&mut self, size: (u16, u16), changed: bool) -> Action {
        let fresh = self.encoded_size != Some(size);
        let reason = self.resize_reason.take();
        if fresh && self.key_reason.is_empty() {
            self.key_reason = reason.unwrap_or_default();
        }
        if !fresh && !changed && !self.force_key {
            return self.still_action();
        }
        self.detail.interrupt();
        if changed && self.stopped() {
            self.qp.on_still();
        }
        self.still = 0;
        self.changed_at = self.frame_at;
        Action::Submit
    }

    fn still_action(&mut self) -> Action {
        self.still = self.still.saturating_add(1);
        if !self.hw_sent.is_empty() {
            return Action::Poll;
        }
        if self.refine_left > 0 && self.stopped() {
            return Action::Submit;
        }
        if self.hw.is_none() {
            let outcome = if self.refine_left == 0 {
                "inactive"
            } else {
                "wait"
            };
            encode_log::record(
                self.frame_id,
                self.frame_at,
                format_args!("outcome={outcome}"),
            );
        }
        Action::Wait
    }

    fn submit_picture(
        &mut self,
        input: Input<'_>,
        size: (u16, u16),
        update: PictureUpdate,
        budget: usize,
    ) -> Result<Option<EncodedFrame>, Error> {
        self.timing.width = size.0;
        self.timing.height = size.1;
        let bps = self.encode_bps(budget);
        let (w, h, hw) = self.prepare_picture(input, size, bps, update)?;
        self.timing.hardware = !matches!(hw, Hw::Off);
        self.timing.set_failures = self.hw.as_mut().map_or(0, |e| e.take_set_failures());
        if let Input::Gpu(frame) = input {
            match hw {
                Hw::Off => self.read_for_software(frame, w, h)?,
                // 显卡后端先决定是否编码。放弃细化时没有进行转换。
                Hw::Skipped => {
                    self.timing.width = 0;
                    self.timing.height = 0;
                }
                Hw::Frame(..) | Hw::Pending => {}
            }
        }
        self.timing.convert_us = self.convert_us.saturating_sub(self.timing.scale_us);
        if matches!(hw, Hw::Off) {
            let coded = (
                u16::try_from(w).unwrap_or(u16::MAX),
                u16::try_from(h).unwrap_or(u16::MAX),
            );
            return self.software_picture(input, size, coded, update.changed(), bps, budget);
        }
        Ok(self.take_output(hw, size))
    }

    fn take_output(&mut self, result: Hw, size: (u16, u16)) -> Option<EncodedFrame> {
        match result {
            Hw::Frame(data, key, request) if !data.is_empty() => {
                Some(self.finish_hardware(&data, key, size, request))
            }
            Hw::Frame(..) | Hw::Pending | Hw::Skipped | Hw::Off => None,
        }
    }

    fn prepare_picture(
        &mut self,
        input: Input<'_>,
        size: (u16, u16),
        bps: u64,
        update: PictureUpdate,
    ) -> Result<(usize, usize, Hw), Error> {
        Ok(match input {
            Input::Rgb(screen) => {
                let prepared = self.planes.prepare(screen, size)?;
                let (w, h) = prepared.coded;
                self.timing.scale_us = prepared.scale_us;
                self.convert_us = prepared.total_us;
                let encoding = std::time::Instant::now();
                let hw = self.encode_hardware(w, h, bps, update);
                self.timing.encode_us = micros_since(encoding);
                (w, h, hw)
            }
            Input::Gpu(frame) => {
                self.timing.nv12_direct = true;
                let encoding = std::time::Instant::now();
                let hw = self.encode_hardware_gpu(frame, bps, update)?;
                // 读回或在显卡上拷贝的时间记在“准备画面”（`convert_us`）里，其余是编码器本身
                self.timing.encode_us = micros_since(encoding).saturating_sub(self.convert_us);
                (usize::from(size.0), usize::from(size.1), hw)
            }
            // 内容描述没有像素：不转换，也不走硬件（模型后端接在软件后端的位置上）
            Input::Described(_) => (usize::from(size.0), usize::from(size.1), Hw::Off),
        })
    }

    fn read_for_software(
        &mut self,
        frame: &dyn super::GpuFrame,
        w: usize,
        h: usize,
    ) -> Result<(), Error> {
        // 软件编码：显卡画面读回一次（只拷贝、拆平面，不转颜色、不缩放）
        self.timing.input = InputPath::Readback;
        let reading = std::time::Instant::now();
        let nv12 = frame.read_nv12()?;
        // 读回是在等显卡（和它的锁），不是 CPU 在算；后面拆平面才是 CPU 的活
        self.timing.wait_us = self.timing.wait_us.saturating_add(micros_since(reading));
        self.planes.readback(nv12.data(), w, h);
        self.convert_us = self.convert_us.saturating_add(micros_since(reading));
        Ok(())
    }
}
