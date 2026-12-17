// 测量用后端。亮度由实际交入的 NV12 决定。黑色延后，白色第一次回来时拒收，同时交回黑色。
#[derive(Debug)]
struct DelayOne {
    w: u16,
    h: u16,
    calls: u32,
    soft: H264Encoder,
    held: Option<(Vec<u8>, bool)>,
    rejected: bool,
}

impl peerdesk_media::HardwareEncoder for DelayOne {
    fn name(&self) -> &str {
        "延迟一幅"
    }

    fn size(&self) -> (u32, u32) {
        (u32::from(self.w), u32::from(self.h))
    }

    fn encode(&mut self, raw: &[u8], _: u64, key: bool) -> Result<Option<(Vec<u8>, bool)>, String> {
        let gray = if raw[0] > 127 { 255 } else { 0 };
        self.rejected = self.held.is_some() && gray == 255;
        if self.rejected {
            return Ok(self.held.take());
        }
        if key {
            self.soft.on_lost(0);
        }
        self.calls += 1;
        let image = peerdesk_core::screen::Screen::new(self.w, self.h, gray * 0x0001_0101);
        let output = self
            .soft
            .encode(self.calls, &image, true, 50_000)
            .unwrap()
            .unwrap();
        let (_, data) = FrameHeader::parse(&output.payload).unwrap();
        let result = Some((data.to_vec(), output.key));
        if gray == 0 {
            assert!(self.held.is_none());
            self.held = result;
            return Ok(None);
        }
        Ok(result)
    }

    fn last_rejected(&self) -> bool {
        self.rejected
    }
}

fn delayed_hardware(
    w: u32,
    h: u32,
    fps: u32,
    _: u64,
) -> Result<Box<dyn peerdesk_media::HardwareEncoder>, String> {
    Ok(Box::new(DelayOne {
        w: w as u16,
        h: h as u16,
        calls: 0,
        soft: H264Encoder::new(fps).with_hardware(|_, _, _, _| Err("仅软件".to_string())),
        held: None,
        rejected: false,
    }))
}
