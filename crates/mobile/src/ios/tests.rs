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
    let mut decoder = AppleDecoder::new(Arc::clone(&output), PhoneTimer::new());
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
    // 解码接口只把画面交给渲染器，不向调用者返回或保留可读的屏幕副本。
    assert_eq!(decoder.backend(), "AVFoundation H.264");
    assert!(decoder.decode(&header, &bytes).unwrap().is_none());
    assert!(decoder.screen().is_none());
    assert_eq!(FRAMES.load(Ordering::Relaxed), 1);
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
    let mut direct = Direct;
    direct.present(&frame.unwrap());
    drop(decoder);
    assert_eq!(FRAMES.load(Ordering::Relaxed), 2);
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
            empty.as_ptr(),
            empty.as_ptr(),
            0,
            show,
            release,
        );
        assert!(h.is_null());
        // 启动失败后 Swift 的视窗更新、触摸和输入都应被忽略。
        pd_view(h, 0., 0., 1., 1., 1, 1);
        assert!(pd_touch(h, 1, ptr::null(), 0, 5).is_null());
        assert!(!pd_text(h, dir.as_ptr()));
        assert!(!pd_key(h, 0x2a, true));
        assert!(!pd_view_only(h, true));
        assert!(!pd_switch_route(h, true));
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
        gestures: Gestures::new(view, 8., 36.).into(),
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
        assert!(!pd_view_only(h, true));
        assert!(!pd_switch_route(h, true));
        assert!(pd_touch(h, 0, &finger, 1, 200).is_null());
        let moved = Finger { x: 120., ..finger };
        let pan = pd_touch(h, 1, &moved, 1, 220);
        assert!(!pan.is_null());
        assert!(CStr::from_ptr(pan).to_str().unwrap().contains("pan"));
        pd_free_string(pan);
        pd_stop(h);
    }
}

#[test]
fn invalid_strings_and_failed_identity_creation_release_the_renderer_once_per_start() {
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    extern "C" fn count_drop(_: usize) {
        DROPS.fetch_add(1, Ordering::SeqCst);
    }
    // 用普通文件代替数据目录。创建身份时会在绑定端点之前失败，目标也只写回环数字地址。
    let path = std::env::temp_dir().join(format!("pd-ios-no-directory-{}", std::process::id()));
    let file = std::fs::File::create_new(&path).unwrap();
    let dir = CString::new(path.to_str().unwrap()).unwrap();
    let server = CString::new("127.0.0.1:0").unwrap();
    let code = CString::new("123456789").unwrap();
    let password = CString::new("test-password").unwrap();
    // SAFETY: 非空字符串在调用期间有效。主线程独占句柄，释放一次，回调只递增本测试计数器。
    unsafe {
        let start = |server| {
            pd_start(
                dir.as_ptr(),
                server,
                code.as_ptr(),
                password.as_ptr(),
                c"".as_ptr(),
                c"".as_ptr(),
                0,
                show,
                count_drop,
            )
        };
        assert!(start(ptr::null()).is_null());
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        let h = start(server.as_ptr());
        assert!(!h.is_null());
        let event = (*h).session.next_event(Duration::from_secs(5));
        assert!(
            matches!(event, Some(crate::Event::Ended {ok:false, ref text,..}) if text.contains("创建目录")),
            "{event:?}"
        );
        assert_eq!(DROPS.load(Ordering::SeqCst), 2);
        drop(file);
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn tools_validate_arguments_and_release_the_failure_message_and_session_once() {
    let path =
        std::env::temp_dir().join(format!("pd-ios-tools-no-directory-{}", std::process::id()));
    let file = std::fs::File::create_new(&path).unwrap();
    let dir = CString::new(path.to_str().unwrap()).unwrap();
    let server = c"127.0.0.1:0";
    let code = c"123456789";
    let password = c"local-test";
    // SAFETY: Swift may send a null handle or invalid UTF-8. Every live handle and event here
    // stays on this test thread, with exactly one matching deallocation.
    unsafe {
        let null = ptr::null_mut();
        let empty = c"".as_ptr();
        let start = |code, password, terminal| {
            pd_tool_start(
                dir.as_ptr(),
                server.as_ptr(),
                code,
                password,
                empty,
                empty,
                terminal,
            )
        };
        assert!(start(ptr::null(), password.as_ptr(), false).is_null());
        assert!(start(empty, password.as_ptr(), false).is_null());
        assert!(start(code.as_ptr(), empty, true).is_null());
        assert!(pd_tool_poll(null).is_null());
        assert!(!pd_tool_send(null, empty, empty, empty, empty));
        pd_tool_stop(null);
        for terminal in [false, true] {
            let h = start(code.as_ptr(), password.as_ptr(), terminal);
            assert!(!h.is_null());
            assert!(!pd_tool_send(h, ptr::null(), empty, empty, empty));
            assert!(!pd_tool_send(
                h,
                c"bad-command".as_ptr(),
                empty,
                empty,
                empty
            ));
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                let event = pd_tool_poll(h);
                if !event.is_null() {
                    let json = CStr::from_ptr(event).to_str().unwrap();
                    assert!(json.contains(r#""type":"ended""#));
                    assert!(!json.contains("local-test"));
                    pd_free_string(event);
                    break;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            pd_tool_stop(h);
        }
    }
    drop(file);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn https_rejects_missing_input_or_insufficient_output_before_network() {
    let empty = c"".as_ptr();
    let mut buffer = vec![7; crate::account_http::CAPACITY];
    // SAFETY: All non-null strings live throughout each invocation. The
    // writable output buffer is distinct and has the advertised capacity.
    unsafe {
        assert_eq!(
            pd_account_request(
                false,
                ptr::null(),
                empty,
                empty,
                empty,
                buffer.as_mut_ptr(),
                buffer.len()
            ),
            0
        );
        assert_eq!(
            pd_account_request(
                true,
                empty,
                empty,
                empty,
                empty,
                buffer.as_mut_ptr(),
                buffer.len() - 1
            ),
            0
        );
    }
    assert!(buffer.into_iter().all(|b| b == 7));
}

#[test]
fn the_upload_switch_reports_what_is_really_saved() {
    let dir = std::env::temp_dir().join(format!("peerdesk-ios-upload-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let text = CString::new(dir.to_str().unwrap()).unwrap();
    // SAFETY: Every string outlives its call.
    unsafe {
        assert_eq!(
            pd_log_upload_enabled(text.as_ptr()),
            peerdesk_net::sessionlog::DEFAULT_ON
        );
        assert!(!pd_set_log_upload(text.as_ptr(), false));
        assert!(!pd_log_upload_enabled(text.as_ptr()));
        assert!(dir.join("log-upload-off").exists());
        assert!(pd_set_log_upload(text.as_ptr(), true));
        assert!(!pd_log_upload_enabled(ptr::null()));
        assert!(!pd_set_log_upload(ptr::null(), true));
        // 缺了说明也不影响开始访问
        pd_describe(ptr::null(), ptr::null(), ptr::null(), ptr::null());
    }
    let _ = std::fs::remove_dir_all(dir);
}
