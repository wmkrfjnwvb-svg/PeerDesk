use super::{acknowledge, feedback, offer, screen, session, Frame, Screen, Stamp, Time};
use peerdesk_rtc::Encoder as _;

#[test]
fn queued_refresh_does_not_force_a_second_idr_or_hide_a_native_request() {
    for native_key in [false, true] {
        let (mut d, mut e) = session();
        e.h264 = e
            .h264
            .with_hardware(|_, _, _, _| Err("软编测试".to_owned()));
        let first = offer(&mut d, 0, 1, 0).unwrap();
        let idr = e
            .encode(&first, 10, 1, true, 6_000_000, 30.0, 6_000_000)
            .unwrap()
            .unwrap();
        assert!(idr.key);
        // A slow encoder leaves the next capture queued before OnEncodedImage
        // has confirmed the first. The new pixels must still be encoded.
        let mut next = Screen::new(320, 192, 0x00af_33ff);
        next.fill(20, 20, 16, 16, 0);
        let queued = d
            .offer(Time(33_334), Frame::rgb(next), Some(2), 1, None, None, 1)
            .unwrap();
        assert_eq!(queued.refresh_id, first.refresh_id);
        e.accepted(10);
        let out = e
            .encode(&queued, 20, 33_334, native_key, 6_000_000, 30.0, 6_000_000)
            .unwrap()
            .unwrap();
        assert_eq!(out.key, native_key);
        assert_eq!(Stamp::find(&out.annex_b).unwrap().source, queued.source);
        e.accepted(20);
        assert_eq!(d.take_records().len(), 2);
    }
}

#[test]
fn overlapping_refreshes_at_the_same_tick_survive_old_acknowledgements() {
    let (mut d, _) = session();
    let first = offer(&mut d, 0, 1, 0).unwrap();
    d.refresh();
    assert!(offer(&mut d, 0, 1, 0).is_none());
    acknowledge(&d, &first);
    let second = offer(&mut d, 33_334, 1, 0).unwrap();
    assert!(second.refresh_id > first.refresh_id);
    let restart = d
        .offer(Time(33_334), screen(), Some(1), 2, None, None, 0)
        .unwrap();
    assert!(restart.refresh_id > second.refresh_id);
    acknowledge(&d, &second);
    let retry = d
        .offer(Time(66_668), screen(), Some(1), 2, None, None, 0)
        .unwrap();
    assert_eq!(retry.refresh_id, restart.refresh_id);
    acknowledge(&d, &retry);
    assert!(!d.busy());
}

/// The first IDR becomes available on the next poll. Only the key flag
/// and Annex B NAL type are consumed by the handoff under test.
#[derive(Debug)]
struct DelayedIdr(u32, u32);

impl peerdesk_media::HardwareEncoder for DelayedIdr {
    fn name(&self) -> &str {
        "delayed IDR"
    }

    fn size(&self) -> (u32, u32) {
        (self.0, self.1)
    }

    fn encode(
        &mut self,
        _: &[u8],
        _: u64,
        force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        assert!(force_key);
        Ok(None)
    }

    fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
        Ok(Some((vec![0, 0, 1, 0x65, 7], true)))
    }
}

#[test]
fn delayed_idr_retires_only_the_refresh_attached_to_its_original_submission() {
    let (mut d, mut e) = session();
    e.h264 = e
        .h264
        .with_hardware(|w, h, _, _| Ok(Box::new(DelayedIdr(w, h))));
    let first = offer(&mut d, 0, 1, 0).unwrap();
    assert!(e
        .encode(&first, 10, 1, true, 6_000_000, 30.0, 6_000_000)
        .unwrap()
        .is_none());
    d.refresh();
    let second = offer(&mut d, 33_334, 1, 0).unwrap();
    let out = e
        .encode(&second, 20, 33_334, false, 6_000_000, 30.0, 6_000_000)
        .unwrap()
        .unwrap();
    assert!(out.key);
    assert_eq!(out.rtp_timestamp, 10);
    e.accepted(20);
    assert_eq!(feedback(&d.feedback).completed_refresh, 0);
    e.accepted(10);
    assert_eq!(
        feedback(&d.feedback).completed_refresh,
        first.refresh_id.unwrap()
    );
    let retry = offer(&mut d, 66_667, 1, 0).unwrap();
    assert!(retry.refresh_id > first.refresh_id);
    assert_eq!(retry.refresh_id, second.refresh_id);
    assert!(e
        .encode(&retry, 30, 66_667, false, 6_000_000, 30.0, 6_000_000)
        .unwrap()
        .is_none());
    assert!(e.pending.iter().any(|input| input.requested_key));
}
