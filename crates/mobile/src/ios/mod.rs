//! C ABI for Swift. Session handles belong to the main thread. The session and decoder run on Rust workers. No worker borrows
//! the Swift session handle. The renderer is separately retained until the last decoder exits.
#![allow(unsafe_code)]

mod decoder;
#[cfg(test)]
mod tests;

use crate::gesture::{Gestures, Phase, Touch, View};
use crate::timing::PhoneTimer;
use crate::{apply, session_target, DecoderFactory, ScreenSink, Session, SinkFactory};
#[cfg(test)]
use decoder::Packet;
use decoder::{AppleDecoder, Output, Present, Release};
use peerdesk_core::frame::Picture;
use peerdesk_core::input::{InputEvent, MAX_TEXT_LEN};
use std::cell::RefCell;
use std::ffi::{c_char, CStr, CString};
use std::path::PathBuf;
use std::ptr;
use std::sync::Arc;
use std::time::Duration;

struct Direct;
impl ScreenSink for Direct {
    fn present(&mut self, _: &Picture) {}
}

struct Handle {
    session: Session,
    gestures: RefCell<Gestures>,
}

// SAFETY contract for each entry point below: the caller owns all C strings through the call,
// passes live handles serially on the UI thread, and never reuses a pointer after pd_stop.
unsafe fn copy_string(s: *const c_char) -> Option<String> {
    if s.is_null() {
        return None;
    }
    // SAFETY: The caller supplies a NUL-terminated string that lives for this call.
    unsafe { CStr::from_ptr(s) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

fn response(value: Option<String>) -> *mut c_char {
    value
        .and_then(|v| CString::new(v).ok())
        .map_or(ptr::null_mut(), CString::into_raw)
}

// Isolated from session handles. Swift calls this on an HTTP worker with
// caller-owned output storage. No Rust allocation or reference crosses back.
#[no_mangle]
unsafe extern "C" fn pd_account_request(
    custom: bool,
    method: *const c_char,
    url: *const c_char,
    bearer: *const c_char,
    body: *const c_char,
    out: *mut u8,
    capacity: usize,
) -> usize {
    // Reject invalid arguments before consuming a single-use refresh token.
    if out.is_null() || capacity < crate::account_http::CAPACITY {
        return 0;
    }
    // SAFETY: Swift holds all four NUL-terminated UTF-8 strings for this call.
    let (Some(method), Some(url), Some(bearer), Some(body)) = (unsafe {
        (
            copy_string(method),
            copy_string(url),
            copy_string(bearer),
            copy_string(body),
        )
    }) else {
        return 0;
    };
    let Some(bytes) = crate::account_http::request(custom, &method, &url, &bearer, &body) else {
        return 0;
    };
    // SAFETY: The caller owns a distinct writable buffer with at least CAPACITY
    // bytes. account_http::request bounds each response to that size.
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
    bytes.len()
}

#[no_mangle]
unsafe extern "C" fn pd_start(
    directory: *const c_char,
    server: *const c_char,
    code: *const c_char,
    password: *const c_char,
    relay: *const c_char,
    pin: *const c_char,
    context: usize,
    show: Present,
    release: Release,
) -> *mut Handle {
    // Take ownership before validation, so every call balances the caller's retain exactly once.
    let output = Arc::new(Output {
        context,
        show,
        release,
    });
    // SAFETY: All six pointers have the call-scoped lifetime described above.
    let (Some(dir), Some(server), Some(code), Some(password), Some(relay), Some(pin)) = (unsafe {
        (
            copy_string(directory),
            copy_string(server),
            copy_string(code),
            copy_string(password),
            copy_string(relay),
            copy_string(pin),
        )
    }) else {
        return ptr::null_mut();
    };
    if dir.is_empty() || password.is_empty() || peerdesk_core::signal::parse_code(&code).is_none() {
        return ptr::null_mut();
    }
    let timer = PhoneTimer::new();
    let decoding = timer.clone();
    let decoder = DecoderFactory(Arc::new(move || {
        Ok(Box::new(AppleDecoder::new(
            Arc::clone(&output),
            decoding.clone(),
        )))
    }));
    let sink: SinkFactory = Arc::new(|| Box::new(Direct));
    let session = Session::start_with_account(
        PathBuf::from(dir),
        move || session_target(&server, &code, relay, &pin),
        &password,
        sink,
        Some(decoder),
        timer,
    );
    let view = View {
        left: 0.,
        top: 0.,
        width: 0.,
        height: 0.,
    };
    Box::into_raw(Box::new(Handle {
        session,
        gestures: RefCell::new(Gestures::new(view, 8., 36.)),
    }))
}

/// 手机的说明（应用版本、系统版本、机型类别、网络类型），写进诊断日志的开头。在 pd_start 之前调。
#[no_mangle]
unsafe extern "C" fn pd_describe(
    app: *const c_char,
    system: *const c_char,
    model: *const c_char,
    network: *const c_char,
) {
    // SAFETY: The caller holds all four strings for this call.
    let [app, api, model, network] =
        [app, system, model, network].map(|text| unsafe { copy_string(text) }.unwrap_or_default());
    crate::timing::describe(crate::timing::Phone {
        app,
        api,
        model,
        network,
    });
}

/// 会话结束后上传诊断日志是不是开着。`directory` 和 pd_start 的一样。
#[no_mangle]
unsafe extern "C" fn pd_log_upload_enabled(directory: *const c_char) -> bool {
    // SAFETY: The caller holds the string for this call.
    unsafe { copy_string(directory) }
        .is_some_and(|dir| crate::upload::enabled(PathBuf::from(dir).as_path()))
}

/// 打开或关掉上传。返回改完之后真实的状态，界面按它显示。
#[no_mangle]
unsafe extern "C" fn pd_set_log_upload(directory: *const c_char, enabled: bool) -> bool {
    // SAFETY: The caller holds the string for this call.
    let Some(dir) = (unsafe { copy_string(directory) }).map(PathBuf::from) else {
        return false;
    };
    let _ = crate::upload::set_enabled(&dir, enabled);
    crate::upload::enabled(&dir)
}

#[no_mangle]
unsafe extern "C" fn pd_poll(h: *const Handle) -> *mut c_char {
    // SAFETY: No other call mutates or frees this handle while polling.
    let Some(h) = (unsafe { h.as_ref() }) else {
        return ptr::null_mut();
    };
    let event = h.session.next_event(Duration::ZERO);
    if event.as_ref().is_some_and(crate::Event::resets_gestures) {
        let _ = h.gestures.borrow_mut().reset();
    }
    response(event.map(|event| event.to_json()))
}

/// 交回 `credential_needed` 事件要的新授权；空串表示没取到。
#[no_mangle]
unsafe extern "C" fn pd_credential(h: *const Handle, ticket: *const c_char) {
    // SAFETY: 句柄在 pd_stop 之前有效，字符串只在本次调用期间借用。
    if let (Some(h), ticket) = unsafe { (h.as_ref(), copy_string(ticket)) } {
        h.session.credential(ticket.filter(|t| !t.is_empty()));
    }
}

#[no_mangle]
unsafe extern "C" fn pd_free_string(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: Only pointers returned by response() are passed back, once per allocation.
        drop(unsafe { CString::from_raw(s) });
    }
}

#[no_mangle]
unsafe extern "C" fn pd_view(
    h: *mut Handle,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    pixels_w: u16,
    pixels_h: u16,
) {
    // SAFETY: The Swift view owns the call exclusively on the UI thread.
    let Some(h) = (unsafe { h.as_mut() }) else {
        return;
    };
    if [left, top, width, height].iter().all(|n| n.is_finite()) && width > 0. && height > 0. {
        h.gestures.get_mut().set_view(View {
            left,
            top,
            width,
            height,
        });
        h.session.set_view(pixels_w, pixels_h);
    }
}

#[repr(C)]
struct Finger {
    id: u32,
    x: f32,
    y: f32,
}

#[no_mangle]
unsafe extern "C" fn pd_touch(
    h: *mut Handle,
    phase: i32,
    fingers: *const Finger,
    count: usize,
    time_ms: u64,
) -> *mut c_char {
    // SAFETY: The main thread delivers touches serially to a live handle.
    let Some(h) = (unsafe { h.as_mut() }) else {
        return ptr::null_mut();
    };
    if count == 0 {
        return response(apply(&h.session, h.gestures.get_mut().tick(time_ms)));
    }
    let Some(phase) = Phase::from_code(phase) else {
        return ptr::null_mut();
    };
    if fingers.is_null() || count > 16 {
        return ptr::null_mut();
    }
    // SAFETY: The Swift array supplies exactly count initialized elements for the call.
    let points = unsafe { std::slice::from_raw_parts(fingers, count) };
    let touches: Vec<_> = points
        .iter()
        .filter(|p| p.x.is_finite() && p.y.is_finite())
        .map(|p| Touch {
            id: p.id,
            phase,
            x: p.x,
            y: p.y,
            t_ms: time_ms,
        })
        .collect();
    let actions = if phase == Phase::Move {
        h.gestures.get_mut().moves(&touches)
    } else {
        touches
            .iter()
            .flat_map(|t| h.gestures.get_mut().touch(t))
            .collect()
    };
    response(apply(&h.session, actions))
}

#[no_mangle]
unsafe extern "C" fn pd_text(h: *const Handle, text: *const c_char) -> bool {
    // SAFETY: Both arguments are valid until this call returns.
    let (Some(h), Some(text)) = (unsafe { (h.as_ref(), copy_string(text)) }) else {
        return false;
    };
    !text.is_empty() && text.len() <= MAX_TEXT_LEN && h.session.send(InputEvent::Text(text))
}

#[no_mangle]
unsafe extern "C" fn pd_key(h: *const Handle, code: u16, down: bool) -> bool {
    // SAFETY: The caller holds a live handle for this call.
    unsafe { h.as_ref() }.is_some_and(|h| h.session.send(InputEvent::Key { code, down }))
}

#[no_mangle]
unsafe extern "C" fn pd_stop(h: *mut Handle) {
    if !h.is_null() {
        // SAFETY: pd_start created this box. Swift invalidates the handle before this call.
        let h = unsafe { Box::from_raw(h) };
        let _ = h.session.send(InputEvent::ReleaseAll);
        h.session.stop();
    }
}

#[no_mangle]
unsafe extern "C" fn pd_view_only(h: *mut Handle, enabled: bool) -> bool {
    // SAFETY: The UI thread exclusively owns the live handle for this call.
    let Some(h) = (unsafe { h.as_mut() }) else {
        return false;
    };
    if !h.session.set_view_only(enabled) {
        return false;
    }
    let _ = h.gestures.get_mut().reset();
    true
}

#[no_mangle]
unsafe extern "C" fn pd_switch_route(h: *mut Handle, relay: bool) -> bool {
    // SAFETY: The UI thread owns the live handle for this call, as for pd_view_only.
    let Some(h) = (unsafe { h.as_ref() }) else {
        return false;
    };
    h.session.switch_route(relay)
}

use crate::tools::ToolSession;

// 工具句柄与画面没有共享所有权。Swift 在主线程串行调用并在 stop 后清空指针。
#[no_mangle]
unsafe extern "C" fn pd_tool_start(
    directory: *const c_char,
    server: *const c_char,
    code: *const c_char,
    password: *const c_char,
    relay: *const c_char,
    pin: *const c_char,
    terminal: bool,
) -> *mut ToolSession {
    // SAFETY: 调用者保证六个字符串在本次调用期间有效。工作线程只接收其副本。
    let (Some(dir), Some(server), Some(code), Some(password), Some(relay), Some(pin)) = (unsafe {
        (
            copy_string(directory),
            copy_string(server),
            copy_string(code),
            copy_string(password),
            copy_string(relay),
            copy_string(pin),
        )
    }) else {
        return ptr::null_mut();
    };
    if dir.is_empty() || password.is_empty() || peerdesk_core::signal::parse_code(&code).is_none() {
        return ptr::null_mut();
    }
    Box::into_raw(Box::new(ToolSession::start(
        dir.into(),
        server,
        code,
        password,
        relay,
        pin,
        terminal,
    )))
}
#[no_mangle]
unsafe extern "C" fn pd_tool_send(
    h: *mut ToolSession,
    op: *const c_char,
    a: *const c_char,
    b: *const c_char,
    c: *const c_char,
) -> bool {
    // SAFETY: 句柄只使用到 pd_tool_stop 为止。字符串在函数返回前转换为自有值。
    let (Some(session), Some(op), Some(a), Some(b), Some(c)) = (unsafe {
        (
            h.as_ref(),
            copy_string(op),
            copy_string(a),
            copy_string(b),
            copy_string(c),
        )
    }) else {
        return false;
    };
    session.send(&op, &a, &b, &c)
}
/// 交回 `credential_needed` 事件要的新授权；空串表示没取到。
#[no_mangle]
unsafe extern "C" fn pd_tool_credential(h: *const ToolSession, ticket: *const c_char) {
    // SAFETY: 句柄在 pd_tool_stop 之前有效，字符串只在本次调用期间借用。
    if let (Some(h), ticket) = unsafe { (h.as_ref(), copy_string(ticket)) } {
        h.credential(ticket.filter(|t| !t.is_empty()));
    }
}
#[no_mangle]
unsafe extern "C" fn pd_tool_poll(h: *mut ToolSession) -> *mut c_char {
    // SAFETY: 由 Swift 主线程在 stop 之前使用。返回值复用 pd_free_string。
    response(unsafe { h.as_ref() }.and_then(ToolSession::poll))
}
#[no_mangle]
unsafe extern "C" fn pd_tool_stop(h: *mut ToolSession) {
    if !h.is_null() {
        // SAFETY: 与 pd_tool_start 的 Box::into_raw 配对，调用者只释放一次。
        drop(unsafe { Box::from_raw(h) });
    }
}
