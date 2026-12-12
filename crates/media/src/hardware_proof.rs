//! 仅显式实验。只接收新硬件实例唯一一次提交的即时输出或紧接着的一次轮询结果。
//! 异步接口没有输出 token，不能拿下一次采集去给队首帧评分。

use crate::verified_idr::{checked_pixels, Reference, MAX_PACKET};
use crate::{color, micros_since, note_capture_adapter, H264Encoder, Hw, Input};
use peerdesk_core::frame::GpuHandle;
use peerdesk_core::video::{Codec, FrameHeader, InputPath};
use peerdesk_core::Error;

impl H264Encoder {
    /// 为硬件和可能的同次软件重试一次性准备输入，保证两者使用相同的平面。
    pub(super) fn proof_input<'a>(
        &mut self,
        input: Input<'a>,
        size: (u16, u16),
    ) -> Result<(usize, usize, Reference<'a>), Error> {
        checked_pixels(size)?;
        match input {
            Input::Rgb(rgb) => {
                if (rgb.width(), rgb.height()) != size {
                    return Err(Error::Inconsistent("硬件首图核验不支持缩放后的 RGB"));
                }
                let (w, h) = self.rgb_planes(rgb, size)?;
                Ok((w, h, Reference::Rgb(rgb)))
            }
            Input::Gpu(frame) => {
                // 这个实验显式以一次读回换取像素证据。随后提交读回内容，避免直接交纹理后再取样。
                if let GpuHandle::D3d11Texture { adapter_luid, .. } = frame.handle() {
                    note_capture_adapter(adapter_luid);
                }
                self.timing.input = InputPath::Readback;
                self.timing.nv12_direct = true;
                let reading = std::time::Instant::now();
                let nv12 = frame.read_nv12()?;
                self.timing.wait_us = micros_since(reading);
                let reference = Reference::readback(&nv12, size)?;
                let (w, h) = (usize::from(size.0), usize::from(size.1));
                let (y, u, v) = &mut self.planes;
                color::nv12_to_i420(nv12.data(), w, h, y, u, v);
                Ok((w, h, reference))
            }
            Input::Described(_) => Err(Error::Inconsistent("硬件首图核验缺少像素")),
        }
    }

    /// 不等下一次采集，不调用可能阻塞的 drain，也不对同一个开局反复尝试硬件。
    pub(super) fn first_submission(&mut self, w: usize, h: usize, bps: u64, changed: bool) -> Hw {
        if self.hw_off {
            // 软件还未发布首图时不受重试计时器影响。核验成功后恢复常规硬件重试。
            return Hw::Off(None);
        }
        if self.hw.is_some() || !self.hw_sent.is_empty() || !self.hw_sent_qp.is_empty() {
            return self.reject_first("启用硬件首图核验时已有旧实例或未取出的帧");
        }
        let output = self.encode_hardware(w, h, bps, changed);
        if !matches!(output, Hw::Pending) || self.hw_sent.len() != 1 {
            return output;
        }
        // 新实例只收了一次输入。现在取得的输出也只能属于这一帧。
        match self.hw.as_mut().map(|hw| hw.poll()) {
            Some(Ok(Some((data, key)))) => self.hardware_output(data, key, true),
            Some(Err(why)) => self.reject_first(&why),
            Some(Ok(None)) | None => Hw::Pending,
        }
    }

    /// 保留成功的硬件参考。其他情况丢弃整个硬件参考链，再由原有软件首图流程决定能否发布。
    pub(super) fn proof_output(
        &mut self,
        output: Hw,
        source: &Reference<'_>,
        size: (u16, u16),
    ) -> Hw {
        let reason = match &output {
            Hw::Off(_) => return output,
            Hw::Frame(data, true, true)
                if !data.is_empty() && self.hw.as_ref().is_some_and(|hw| !hw.last_rejected()) =>
            {
                match score(source, size, data) {
                    Ok(()) => {
                        self.verify_start = false;
                        return output;
                    }
                    Err(why) => why.to_string(),
                }
            }
            Hw::Frame(..) | Hw::Pending | Hw::Skipped => {
                "硬件首图没有可立即配对的独立关键帧".to_owned()
            }
        };
        self.reject_first(&reason)
    }

    fn reject_first(&mut self, reason: &str) -> Hw {
        self.hardware_failed(reason);
        self.hw_out_qp = None;
        self.timing.dropped = false;
        Hw::Off(None)
    }
}

fn score(source: &Reference<'_>, size: (u16, u16), data: &[u8]) -> Result<(), Error> {
    if data.len() > MAX_PACKET - peerdesk_core::video::FRAME_HEADER_LEN {
        return Err(Error::Inconsistent("硬件首图核验超出资源限制"));
    }
    let header = FrameHeader {
        codec: Codec::H264,
        key: true,
        width: size.0,
        height: size.1,
    };
    let verified = source.verify(&header.frame(data))?;
    log::debug!(
        "硬件首图回解（{}）亮度 {:.4} dB",
        source.label(),
        verified.luma_psnr()
    );
    if verified.is_sharp() {
        Ok(())
    } else {
        Err(Error::Inconsistent("硬件首图回解未达到 38 dB"))
    }
}
