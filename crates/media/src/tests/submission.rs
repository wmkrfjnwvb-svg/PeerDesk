//! 接纳、交回和取回旧帧时的变化归属。
use super::*;
use peerdesk_core::video::RefineStatus;

#[derive(Debug)]
struct Delayed {
    soft: H264Encoder,
    held: Option<(Vec<u8>, bool)>,
    calls: u32,
}

impl HardwareEncoder for Delayed {
    fn name(&self) -> &'static str {
        "忙时取回"
    }

    fn size(&self) -> (u32, u32) {
        (320, 192)
    }

    fn encode(
        &mut self,
        data: &[u8],
        _: u64,
        key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        self.calls += 1;
        if self.last_rejected() {
            return Ok(self.held.take());
        }
        assert_eq!(key, self.calls == 1, "只要求首帧是关键帧");
        if key {
            self.soft.on_lost(0);
        }
        let gray = if data[0] > 200 { 255 } else { 0 };
        let image = Screen::new(320, 192, gray * 0x0001_0101);
        let f = self
            .soft
            .encode(self.calls, &image, true, 50_000)
            .unwrap()
            .unwrap();
        let (_, bytes) = FrameHeader::parse(&f.payload).unwrap();
        let output = Some((bytes.to_vec(), f.key));
        if self.calls == 2 {
            self.held = output;
            return Ok(None);
        }
        Ok(output)
    }

    fn last_rejected(&self) -> bool {
        self.calls == 3
    }
}

fn delayed() -> H264Encoder {
    H264Encoder::new(30).with_hardware(|_, _, fps, _| {
        Ok(Box::new(Delayed {
            soft: H264Encoder::new(fps).with_hardware(fake_none),
            held: None,
            calls: 0,
        }))
    })
}

/// 首帧正常，第二幅留在后台。第三次不收新图，却交回第二幅。此时桌面停在白色。
#[test]
fn hw_busy_last_change_survives_an_older_output() {
    let mut enc = delayed();
    let mut dec = H264Decoder::new().unwrap();
    let dark = Screen::new(320, 192, 0);
    let white = Screen::new(320, 192, 0x00ff_ffff);
    let first = enc.encode(1, &white, true, 50_000).unwrap().unwrap();
    assert!(decode(&mut dec, &first).unwrap().row(8, 8, 1)[0] & 255 > 200);
    assert!(enc.encode(2, &dark, true, 8_000).unwrap().is_none());
    let old = enc.encode(2, &white, true, 4_000).unwrap().unwrap();
    assert!(decode(&mut dec, &old).unwrap().row(8, 8, 1)[0] & 255 < 30);
    assert_eq!(enc.timing().budget_bytes, 8_000);
    assert!(enc.wants_refine());
    let last = enc
        .encode(3, &white, false, 6_000)
        .unwrap()
        .expect("未接纳的变化在下次准入重交，不能等静止细化");
    assert_eq!(enc.timing().budget_bytes, 6_000);
    assert!(decode(&mut dec, &last).unwrap().row(8, 8, 1)[0] & 255 > 200);
    assert!(enc.encode(4, &white, false, 6_000).unwrap().is_none());
}

#[derive(Debug, Clone, Copy)]
enum Interrupt {
    Reject,
    Drop,
    LateDrop,
    AlwaysDrop,
    AlwaysReject,
}

#[derive(Debug)]
struct Lost(u32, Interrupt);

impl HardwareEncoder for Lost {
    fn name(&self) -> &str {
        "丢弃变化"
    }
    fn size(&self) -> (u32, u32) {
        (64, 64)
    }
    fn encode(&mut self, _: &[u8], _: u64, key: bool) -> Result<Option<(Vec<u8>, bool)>, String> {
        self.0 += 1;
        match (self.0, self.1) {
            (2, Interrupt::Reject | Interrupt::LateDrop) | (2.., Interrupt::AlwaysReject) => {
                Ok(None)
            }
            (2, Interrupt::Drop) | (3, Interrupt::LateDrop) | (2.., Interrupt::AlwaysDrop) => {
                Ok(Some((Vec::new(), false)))
            }
            _ => Ok(Some((vec![1], key))),
        }
    }
    fn last_rejected(&self) -> bool {
        (self.0 == 2 && matches!(self.1, Interrupt::Reject))
            || (self.0 >= 2 && matches!(self.1, Interrupt::AlwaysReject))
    }
    fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
        assert!(matches!(self.1, Interrupt::LateDrop));
        Ok(Some((vec![1], false)))
    }
}

fn interruption(at: Interrupt) -> H264Encoder {
    let open: HardwareOpener = match at {
        Interrupt::Reject => |_, _, _, _| Ok(Box::new(Lost(0, Interrupt::Reject))),
        Interrupt::Drop => |_, _, _, _| Ok(Box::new(Lost(0, Interrupt::Drop))),
        Interrupt::LateDrop => |_, _, _, _| Ok(Box::new(Lost(0, Interrupt::LateDrop))),
        Interrupt::AlwaysReject => |_, _, _, _| Ok(Box::new(Lost(0, Interrupt::AlwaysReject))),
        Interrupt::AlwaysDrop => |_, _, _, _| Ok(Box::new(Lost(0, Interrupt::AlwaysDrop))),
    };
    let mut enc = H264Encoder::with_max_bps(30, 500_000).with_hardware(open);
    assert!(
        enc.encode(1, &picture(64, 64), true, 10_000)
            .unwrap()
            .unwrap()
            .key
    );
    enc
}

#[test]
fn hw_busy_lost_last_change_uses_the_next_grant_only_once() {
    for loss in [Interrupt::Reject, Interrupt::Drop] {
        let mut enc = interruption(loss);
        let image = picture(64, 64);
        assert!(enc.encode(2, &image, true, 3_000).unwrap().is_none());
        assert_eq!(enc.timing().dropped, matches!(loss, Interrupt::Drop));
        assert_eq!(enc.refine_status(), RefineStatus::RetryChange);
        assert!(enc.wants_refine());
        let retry = enc.encode(2, &image, false, 5_000).unwrap().unwrap();
        assert!(!retry.key);
        assert_eq!(enc.timing().budget_bytes, 5_000);
        assert!(!enc.timing().dropped);
        assert!(enc.encode(3, &image, false, 5_000).unwrap().is_none());
    }
}

#[test]
fn hw_busy_dropped_older_change_does_not_duplicate_an_accepted_successor() {
    let mut enc = interruption(Interrupt::LateDrop);
    let image = picture(64, 64);
    assert!(enc.encode(2, &image, true, 3_000).unwrap().is_none());
    assert!(enc.encode(2, &image, true, 5_000).unwrap().is_none());
    assert!(enc.timing().dropped);
    assert_eq!(enc.refine_status(), RefineStatus::Pending);
    assert!(enc.encode(2, &image, false, 1_000).unwrap().is_some());
    assert_eq!(enc.timing().budget_bytes, 5_000);
    assert!(enc.encode(3, &image, false, 1_000).unwrap().is_none());
}

#[test]
fn hw_busy_quiet_work_cannot_become_an_input() {
    for loss in [Interrupt::Reject, Interrupt::Drop] {
        let mut enc = interruption(loss);
        let image = picture(64, 64);
        for n in 1..=6 {
            assert!(enc.encode(2, &image, false, 3_000).unwrap().is_none());
            assert_ne!(enc.refine_status(), RefineStatus::RetryChange, "第 {n} 拍");
        }
        assert_eq!(enc.timing().dropped, matches!(loss, Interrupt::Drop));
    }
}

#[test]
fn hw_busy_last_change_cannot_spin_after_retry_without_progress() {
    for loss in [Interrupt::AlwaysReject, Interrupt::AlwaysDrop] {
        let mut enc = interruption(loss);
        let image = picture(64, 64);
        assert!(enc.encode(2, &image, true, 3_000).unwrap().is_none());
        assert_eq!(enc.refine_status(), RefineStatus::RetryChange);
        let fallback = enc.encode(2, &image, false, 5_000).unwrap().unwrap();
        assert!(fallback.key);
        assert!(!enc.timing().hardware);
        let mut dec = H264Decoder::new().unwrap();
        assert!(decode(&mut dec, &fallback).is_some());
    }
}

#[test]
fn hw_busy_new_picture_supersedes_the_unaccepted_change() {
    for loss in [Interrupt::AlwaysDrop, Interrupt::AlwaysReject] {
        let mut enc = interruption(loss);
        let first = Screen::new(64, 64, 0);
        let next = Screen::new(64, 64, 0x00ff_ffff);
        assert!(enc.encode(2, &first, true, 3_000).unwrap().is_none());
        assert!(enc.encode(2, &next, true, 5_000).unwrap().is_none());
        assert_eq!(enc.refine_status(), RefineStatus::RetryChange);
        let fallback = enc.encode(2, &next, false, 5_000).unwrap().unwrap();
        let mut dec = H264Decoder::new().unwrap();
        assert!(decode(&mut dec, &fallback).unwrap().row(8, 8, 1)[0] & 255 > 200);
    }
}

#[test]
fn submitted_capture_survives_rejection_reuse_and_retrieval() {
    use peerdesk_core::video::FrameSample;
    let mut enc = delayed();
    let white = Frame::rgb(Screen::new(320, 192, 0x00ff_ffff));
    let black = Frame::rgb(Screen::new(320, 192, 0));
    let changed = |us| FrameSample {
        captured_at: Time(us),
        changed: true,
    };
    let retry = FrameSample {
        captured_at: Time(99_981),
        changed: false,
    };
    assert!(enc
        .encode_sample(1, &white, changed(1), 50_000)
        .unwrap()
        .is_some());
    assert!(enc
        .encode_sample(2, &black, changed(33_322), 8_000)
        .unwrap()
        .is_none());
    assert_eq!(enc.timing().output_sample, None);
    assert!(enc
        .encode_sample(2, &white, changed(66_655), 4_000)
        .unwrap()
        .is_some());
    assert_eq!(enc.timing().output_sample, Some(changed(33_322)));
    assert!(enc
        .encode_sample(3, &white, retry, 6_000)
        .unwrap()
        .is_some());
    assert_eq!(enc.timing().output_sample, Some(changed(99_981)));
    assert!(enc
        .encode_sample(4, &white, retry, 6_000)
        .unwrap()
        .is_none());
    assert_eq!(enc.timing().output_sample, None);
}

#[test]
fn delayed_drop_identifies_the_lost_submission_without_charging_its_successor() {
    let mut enc = interruption(Interrupt::LateDrop);
    let image = Frame::rgb(picture(64, 64));
    let dark = FrameSample {
        captured_at: Time(33_320),
        changed: true,
    };
    let light = FrameSample {
        captured_at: Time(66_650),
        changed: true,
    };
    assert!(enc.encode_sample(2, &image, dark, 3_000).unwrap().is_none());
    assert_eq!(enc.timing().hardware_budget(), None);
    assert!(enc
        .encode_sample(2, &image, light, 5_000)
        .unwrap()
        .is_none());
    let loss = enc.timing();
    assert!(loss.dropped);
    assert_eq!(loss.hardware_budget(), Some(3_000));
    assert_eq!(loss.output_sample, Some(dark));
    let poll = FrameSample {
        captured_at: Time(99_980),
        changed: false,
    };
    assert!(enc.encode_sample(2, &image, poll, 1_000).unwrap().is_some());
    assert_eq!(enc.timing().hardware_budget(), Some(5_000));
    assert_eq!(enc.timing().output_sample, Some(light));
    assert!(!enc.timing().dropped);
}
