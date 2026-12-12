use super::*;
use peerdesk_core::video::{Codec, FrameHeader, VideoDecoder};
use std::sync::atomic::{AtomicUsize, Ordering};

static FRAMES: AtomicUsize = AtomicUsize::new(0);
static RELEASED: AtomicUsize = AtomicUsize::new(0);

extern "C" fn show(context: usize, packet: *const Packet) -> bool {
    // SAFETY: The decoder owns the packet and its buffers for the entire callback.
    let packet = unsafe { &*packet };
    let content = unsafe { std::slice::from_raw_parts(packet.video, packet.video_len) };
    if context == 7
        && content == [0, 0, 0, 2, 0x65, 0x88]
        && packet.sps_len == 2
        && packet.pps_len == 2
    {
        FRAMES.fetch_add(1, Ordering::Relaxed);
        true
    } else {
        false
    }
}
extern "C" fn release(context: usize) {
    if context == 7 {
        RELEASED.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn decoder_waits_for_a_keyframe_and_owns_the_renderer_until_the_last_user_leaves() {
    let output = Arc::new(Output {
        context: 7,
        show,
        release,
    });
    let mut decoder = AppleDecoder::new(Arc::clone(&output));
    drop(output);
    assert_eq!(RELEASED.load(Ordering::Relaxed), 0);
    let mut header = FrameHeader {
        codec: Codec::H264,
        key: false,
        width: 640,
        height: 480,
    };
    assert!(decoder
        .decode_picture(&header, &[0, 0, 1, 0x41, 1])
        .unwrap()
        .is_none());
    header.key = true;
    assert!(decoder
        .decode_picture(&header, &[0, 0, 1, 0x65, 1])
        .is_err());
    let bytes = [0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 2, 0, 0, 1, 0x65, 0x88];
    let frame = decoder.decode_picture(&header, &bytes).unwrap();
    assert!(matches!(
        frame,
        Some(Picture::Presented {
            width: 640,
            height: 480
        })
    ));
    header.key = false;
    header.width = 320;
    assert!(decoder.decode_picture(&header, &bytes).unwrap().is_none());
    header.width = 640;
    assert!(decoder
        .decode_picture(&header, &[0, 0, 1, 0x41, 1])
        .is_err());
    assert!(decoder.decode_picture(&header, &bytes).unwrap().is_none());
    header.codec = Codec::Tile;
    assert!(decoder.decode_picture(&header, &bytes).is_err());
    drop(decoder);
    assert_eq!(FRAMES.load(Ordering::Relaxed), 1);
    assert_eq!(RELEASED.load(Ordering::Relaxed), 1);
}

#[test]
fn missing_password_cannot_open_an_unauthenticated_session() {
    let dir = CString::new("unused").unwrap();
    let empty = CString::default();
    let code = CString::new("123456789").unwrap();
    // SAFETY: Each argument lives through the call and the returned handle is consumed once.
    unsafe {
        let h = pd_start(
            dir.as_ptr(),
            empty.as_ptr(),
            code.as_ptr(),
            empty.as_ptr(),
            0,
            show,
            release,
        );
        assert!(h.is_null());
        pd_stop(h);
        pd_free_string(pd_poll(h));
    }
}

#[test]
fn polling_and_input_are_safe_after_failure() {
    let view = View {
        left: 0.,
        top: 0.,
        width: 0.,
        height: 0.,
    };
    let h = Box::into_raw(Box::new(Handle {
        session: Session::failed("test".into()),
        gestures: Gestures::new(view, 8., 36.),
    }));
    let text = CString::new("example").unwrap();
    // SAFETY: h is owned exclusively by this test and all returned strings are freed once.
    unsafe {
        let event = pd_poll(h);
        assert!(!event.is_null());
        assert!(CStr::from_ptr(event).to_str().unwrap().contains("ended"));
        pd_free_string(event);
        assert!(pd_poll(h).is_null());
        pd_view(h, 0., 0., 640., 360., 1280, 720);
        assert!(!pd_text(h, text.as_ptr()));
        assert!(!pd_key(h, 0x2a, false));
        let finger = Finger {
            id: 1,
            x: 50.,
            y: 150.,
        };
        assert!(pd_touch(h, 9, &finger, 1, 1).is_null());
        assert!(pd_touch(h, 0, ptr::null(), 1, 1).is_null());
        assert!(pd_touch(h, 0, &finger, 1, 1).is_null());
        let tap = pd_touch(h, 2, &finger, 1, 70);
        assert!(!tap.is_null());
        assert!(CStr::from_ptr(tap).to_str().unwrap().contains("tap"));
        pd_free_string(tap);
        assert!(pd_touch(h, 0, ptr::null(), 0, 100).is_null());
        pd_stop(h);
    }
}
