//! 系统投屏与用户选择的独立工具。Java 持有会话编号，不持有 Rust 对象指针。
//! 结束时先移除编号，已经排队的回调只会得到空结果。
#![allow(unsafe_code)]

use crate::share::Host;
use jni::objects::{JByteBuffer, JClass, JObject, JString};
use jni::sys::{jboolean, jbyteArray, jint, jlong, jstring, JNI_TRUE};
use jni::JNIEnv;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, PoisonError};

static NEXT: AtomicI64 = AtomicI64::new(1);
static HOSTS: Mutex<BTreeMap<i64, Host>> = Mutex::new(BTreeMap::new());

fn read(env: &mut JNIEnv<'_>, s: &JString<'_>) -> Option<String> {
    env.get_string(s).ok().map(Into::into)
}
fn reply(env: &JNIEnv<'_>, s: Option<String>) -> jstring {
    s.and_then(|v| env.new_string(v).ok())
        .map_or(std::ptr::null_mut(), JString::into_raw)
}

// Called once per request by the Android account worker. No JNI reference
// escapes this invocation and network errors are returned as a null array.
#[no_mangle]
extern "system" fn Java_ai_peerdesk_app_Native_accountRequest<'a>(
    mut env: JNIEnv<'a>,
    _: JObject<'a>,
    custom: jboolean,
    method: JString<'a>,
    url: JString<'a>,
    bearer: JString<'a>,
    body: JString<'a>,
) -> jbyteArray {
    let result = (|| {
        let method = read(&mut env, &method)?;
        let url = read(&mut env, &url)?;
        let bearer = read(&mut env, &bearer)?;
        let body = read(&mut env, &body)?;
        let bytes =
            crate::account_http::request(custom == JNI_TRUE, &method, &url, &bearer, &body)?;
        env.byte_array_from_slice(&bytes).ok()
    })();
    result.map_or(std::ptr::null_mut(), jni::objects::JByteArray::into_raw)
}

#[no_mangle]
extern "system" fn Java_ai_peerdesk_app_HostNative_start<'a>(
    mut env: JNIEnv<'a>,
    _: JClass<'a>,
    dir: JString<'a>,
    server: JString<'a>,
    w: jint,
    h: jint,
    input: jboolean,
) -> jlong {
    let (Some(dir), Some(server), Ok(w), Ok(h)) = (
        read(&mut env, &dir),
        read(&mut env, &server),
        u16::try_from(w),
        u16::try_from(h),
    ) else {
        return 0;
    };
    let mut sessions = HOSTS.lock().unwrap_or_else(PoisonError::into_inner);
    if !sessions.is_empty() {
        return 0;
    }
    let Some(host) = Host::start(PathBuf::from(dir), server, w, h, input == JNI_TRUE) else {
        return 0;
    };
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    sessions.insert(id, host);
    id
}
#[no_mangle]
extern "system" fn Java_ai_peerdesk_app_HostNative_grant<'a>(
    mut env: JNIEnv<'a>,
    _: JClass<'a>,
    id: jlong,
    current: JString<'a>,
    next: JString<'a>,
    remaining: jint,
) {
    let current = read(&mut env, &current).unwrap_or_default();
    let next = read(&mut env, &next).unwrap_or_default();
    if let Some(host) = HOSTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&id)
    {
        host.set_lease(current, next, u64::try_from(remaining).unwrap_or_default());
    }
}

#[no_mangle]
extern "system" fn Java_ai_peerdesk_app_HostNative_frame<'a>(
    env: JNIEnv<'a>,
    _: JClass<'a>,
    id: jlong,
    buffer: JByteBuffer<'a>,
    row: jint,
    pixel: jint,
) {
    let (Ok(row), Ok(pixel)) = (usize::try_from(row), usize::try_from(pixel)) else {
        return;
    };
    let (Ok(ptr), Ok(size)) = (
        env.get_direct_buffer_address(&buffer),
        env.get_direct_buffer_capacity(&buffer),
    ) else {
        return;
    };
    if ptr.is_null() || size > 64 * 1024 * 1024 {
        return;
    }
    let hosts = HOSTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(host) = hosts.get(&id) {
        // SAFETY: Kotlin 保持 Image 和 DirectByteBuffer 存活，直到本次同步调用返回。容量来自 JNI。
        // 图像仅在本调用中读取，frame 将可见像素复制到自有存储。
        let data = unsafe { std::slice::from_raw_parts(ptr.cast_const(), size) };
        host.frame(data, row, pixel);
    }
}
#[no_mangle]
extern "system" fn Java_ai_peerdesk_app_HostNative_poll(
    env: JNIEnv<'_>,
    _: JClass<'_>,
    id: jlong,
) -> jstring {
    let message = HOSTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_mut(&id)
        .and_then(Host::poll);
    reply(&env, message)
}
#[no_mangle]
extern "system" fn Java_ai_peerdesk_app_HostNative_stop(_: JNIEnv<'_>, _: JClass<'_>, id: jlong) {
    let _ = HOSTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&id);
}

use crate::tools::ToolSession;
static TOOLS: Mutex<BTreeMap<i64, ToolSession>> = Mutex::new(BTreeMap::new());

#[no_mangle]
extern "system" fn Java_ai_peerdesk_app_ToolNative_start<'a>(
    mut env: JNIEnv<'a>,
    _: JClass<'a>,
    dir: JString<'a>,
    server: JString<'a>,
    code: JString<'a>,
    password: JString<'a>,
    relay: JString<'a>,
    pin: JString<'a>,
    terminal: jboolean,
) -> jlong {
    let (Some(dir), Some(server), Some(code), Some(password), Some(relay), Some(pin)) = (
        read(&mut env, &dir),
        read(&mut env, &server),
        read(&mut env, &code),
        read(&mut env, &password),
        read(&mut env, &relay),
        read(&mut env, &pin),
    ) else {
        return 0;
    };
    if dir.is_empty() || password.is_empty() || peerdesk_core::signal::parse_code(&code).is_none() {
        return 0;
    }
    let tool = ToolSession::start(
        PathBuf::from(dir),
        server,
        code,
        password,
        relay,
        pin,
        terminal == JNI_TRUE,
    );
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    TOOLS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id, tool);
    id
}
#[no_mangle]
extern "system" fn Java_ai_peerdesk_app_ToolNative_send<'a>(
    mut env: JNIEnv<'a>,
    _: JClass<'a>,
    id: jlong,
    op: JString<'a>,
    a: JString<'a>,
    b: JString<'a>,
    c: JString<'a>,
) -> jboolean {
    let (Some(op), Some(a), Some(b), Some(c)) = (
        read(&mut env, &op),
        read(&mut env, &a),
        read(&mut env, &b),
        read(&mut env, &c),
    ) else {
        return 0;
    };
    u8::from(
        TOOLS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
            .is_some_and(|s| s.send(&op, &a, &b, &c)),
    )
}
/// 交回 `credential_needed` 事件要的新授权；空串表示没取到。
#[no_mangle]
extern "system" fn Java_ai_peerdesk_app_ToolNative_credential<'a>(
    mut env: JNIEnv<'a>,
    _: JClass<'a>,
    id: jlong,
    ticket: JString<'a>,
) {
    let ticket = read(&mut env, &ticket).filter(|t| !t.is_empty());
    if let Some(tool) = TOOLS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&id)
    {
        tool.credential(ticket);
    }
}
#[no_mangle]
extern "system" fn Java_ai_peerdesk_app_ToolNative_poll(
    env: JNIEnv<'_>,
    _: JClass<'_>,
    id: jlong,
) -> jstring {
    let message = TOOLS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&id)
        .and_then(ToolSession::poll);
    reply(&env, message)
}
#[no_mangle]
extern "system" fn Java_ai_peerdesk_app_ToolNative_stop(_: JNIEnv<'_>, _: JClass<'_>, id: jlong) {
    let _ = TOOLS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&id);
}
