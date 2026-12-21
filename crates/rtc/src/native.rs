//! Locks protect the thread-affine codec calls only. Events are delivered without
//! the codec lock, including during teardown. See native/peerdesk_rtc.h.
use super::*;
#[cfg(feature = "simulation")]
pub mod simulation;
use std::{
    ffi::{c_char, c_void, CStr, CString},
    panic::{catch_unwind, AssertUnwindSafe},
    ptr::{self, NonNull},
    sync::Mutex,
};

const ABI: u32 = 5;
type Handle = *mut c_void;
type Borrowed = *const c_void;

#[repr(C)]
struct Grant {
    ip: [u8; 16],
    ip_len: u8,
    port: u16,
    session: [u8; 16],
    side: u8,
    ticket: [u8; 65],
}
#[repr(C)]
struct Options {
    abi: u32,
    sender: u32,
    fps: u32,
    start_bps: u32,
    max_bps: u32,
    stun_uri: *const c_char,
    relay: *const Grant,
}
#[repr(C)]
struct Packet {
    owner: Handle,
    data: *const u8,
    len: usize,
    capture_us: i64,
    rtp_timestamp: u32,
    width: u16,
    height: u16,
    key: i32,
    qp: i32,
}
#[repr(C)]
struct Image {
    owner: Handle,
    rtp_timestamp: u32,
    width: u16,
    height: u16,
    attributed: i32,
}
#[repr(C)]
struct Callbacks {
    ctx: Handle,
    event: unsafe extern "C" fn(Handle, u32, *const u8, usize),
    encode:
        unsafe extern "C" fn(Handle, Borrowed, u32, i64, i32, u32, f64, u32, *mut Packet) -> i32,
    decode:
        unsafe extern "C" fn(Handle, *const u8, usize, u16, u16, u32, i32, i64, *mut Image) -> i32,
    present: unsafe extern "C" fn(Handle, Borrowed),
    free_sample: unsafe extern "C" fn(Handle),
    free_encoded: unsafe extern "C" fn(Handle),
    free_picture: unsafe extern "C" fn(Handle),
}

extern "C" {
    fn pdr_build_id() -> *const c_char;
    fn pdr_create(config: *const Options, callbacks: *const Callbacks) -> Handle;
    fn pdr_signal(peer: Handle, ty: u32, data: *const u8, len: usize) -> i32;
    fn pdr_push(peer: Handle, sample: Handle, width: u16, height: u16, text_demand: u32) -> i32;
    fn pdr_stats(peer: Handle);
    fn pdr_close(peer: Handle);
}

struct Context {
    codec: Mutex<Codec>,
    events: Box<dyn Events>,
}

unsafe extern "C" fn event(ctx: Handle, ty: u32, data: *const u8, len: usize) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Context is pinned from create to the last callback joined by close.
        let ctx = unsafe { &*ctx.cast::<Context>() };
        if len > 65_536 || (len != 0 && data.is_null()) {
            ctx.events.on_event(Event::Failed("event-length"));
            return;
        }
        // SAFETY: C++ owns the bytes for the entire callback. Empty spans can be null.
        let bytes = if len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(data, len) }
        };
        let text = || std::str::from_utf8(bytes).unwrap_or("invalid-utf8");
        ctx.events.on_event(match ty {
            1 => Event::Local(Signal::Offer, bytes),
            2 => Event::Local(Signal::Answer, bytes),
            3 => Event::Local(Signal::Candidate, bytes),
            4 => Event::State(text()),
            5 => Event::Stats(text()),
            6 => Event::Failed(text()),
            7 => Event::Refresh,
            8 => {
                if let Ok(timestamp) = <[u8; 4]>::try_from(bytes) {
                    if let Ok(mut codec) = ctx.codec.lock() {
                        if let Codec::Send(encoder) = &mut *codec {
                            encoder.accepted(u32::from_be_bytes(timestamp));
                            return;
                        }
                    }
                }
                Event::Failed("invalid-encoder-ack")
            }
            _ => Event::Failed("event-type"),
        });
    }));
}

unsafe extern "C" fn encode(
    ctx: Handle,
    sample: Borrowed,
    ts: u32,
    captured: i64,
    key: i32,
    bps: u32,
    fps: f64,
    bandwidth: u32,
    out: *mut Packet,
) -> i32 {
    if sample.is_null() || out.is_null() || !fps.is_finite() {
        return -1;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Both the context and the ref-counted sample owner remain alive
        // on the caller's stack. The native buffer only provides shared access.
        let context = unsafe { &*ctx.cast::<Context>() };
        let sample = unsafe { &*sample.cast::<Sample>() };
        let Ok(mut codec) = context.codec.lock() else {
            return -1;
        };
        let Codec::Send(encoder) = &mut *codec else {
            return -1;
        };
        let packet = match encoder.encode(sample, ts, captured, key != 0, bps, fps, bandwidth) {
            Ok(Some(frame)) if !frame.annex_b.is_empty() => Box::new(frame),
            Ok(None) => return 0,
            _ => return -1,
        };
        let result = Packet {
            data: packet.annex_b.as_ptr(),
            len: packet.annex_b.len(),
            capture_us: packet.capture_us,
            rtp_timestamp: packet.rtp_timestamp,
            width: packet.width,
            height: packet.height,
            key: i32::from(packet.key),
            qp: packet.qp.map(i32::from).unwrap_or(-1),
            owner: Box::into_raw(packet).cast(),
        };
        // SAFETY: Caller supplies unique output storage. free_encoded consumes owner.
        unsafe { out.write(result) };
        1
    }))
    .unwrap_or(-1)
}

unsafe extern "C" fn decode(
    ctx: Handle,
    data: *const u8,
    len: usize,
    width: u16,
    height: u16,
    timestamp: u32,
    key: i32,
    render_ms: i64,
    out: *mut Image,
) -> i32 {
    if out.is_null() || data.is_null() || len == 0 || len > 32 * 1024 * 1024 {
        return -1;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: WebRTC holds the complete encoded buffer until Decode returns.
        let bytes = unsafe { std::slice::from_raw_parts(data, len) };
        let context = unsafe { &*ctx.cast::<Context>() };
        let Ok(mut codec) = context.codec.lock() else {
            return -1;
        };
        let Codec::Receive(decoder) = &mut *codec else {
            return -1;
        };
        let decoded = match decoder.decode(bytes, width, height, timestamp, key != 0, render_ms) {
            Ok(Some(frame)) => Box::new(frame),
            Ok(None) => return 0,
            Err(_) => return -1,
        };
        let (width, height) = decoded.picture.size();
        let result = Image {
            rtp_timestamp: decoded.rtp_timestamp,
            attributed: i32::from(decoded.attributed),
            width,
            height,
            owner: Box::into_raw(decoded).cast(),
        };
        // SAFETY: As for encode, the buffer destructor releases the owned box.
        unsafe { out.write(result) };
        1
    }))
    .unwrap_or(-1)
}

unsafe extern "C" fn present(ctx: Handle, picture: Borrowed) {
    if !picture.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: native sink holds the buffer for the entire call.
            let context = unsafe { &*ctx.cast::<Context>() };
            let picture = unsafe { &*picture.cast::<Decoded>() };
            context.events.on_event(Event::Presented(picture));
        }));
    }
}
unsafe extern "C" fn release<T>(ptr: Handle) {
    if !ptr.is_null() {
        // SAFETY: Each callback is paired with the matching Box::into_raw above
        // or in submit. Native owners transfer it exactly once.
        let _ = catch_unwind(AssertUnwindSafe(|| {
            drop(unsafe { Box::from_raw(ptr.cast::<T>()) })
        }));
    }
}

/// The peer's network and signalling threads belong to the native library.
pub struct Peer {
    handle: NonNull<c_void>,
    context: NonNull<Context>,
}

// SAFETY: the C ABI dispatches peer operations to its threads, and the caller
// always has exclusive access. No Sync impl, and no callbacks can access Peer.
unsafe impl Send for Peer {}

/// 只核对已加载的运行库并返回匹配的构建标识，不创建会话或启动网络线程。
pub fn check_identity() -> Result<&'static str, &'static str> {
    let expected = env!("PDR_BUILD_ID");
    // SAFETY: pdr_build_id returns a process-lifetime NUL-terminated string.
    let actual = unsafe { pdr_build_id() };
    if actual.is_null() || unsafe { CStr::from_ptr(actual) }.to_bytes() != expected.as_bytes() {
        return Err("加载的 WebRTC 动态库与此客户端版本不匹配");
    }
    Ok(expected)
}

impl Peer {
    pub fn open(
        config: Config,
        codec: Codec,
        events: Box<dyn Events>,
    ) -> Result<Self, &'static str> {
        Self::create(config, codec, events, |options, callbacks| {
            // SAFETY: the call borrows both arguments and copies the callbacks.
            unsafe { pdr_create(options, callbacks) }
        })
    }

    fn create(
        config: Config,
        codec: Codec,
        events: Box<dyn Events>,
        open: impl FnOnce(&Options, &Callbacks) -> Handle,
    ) -> Result<Self, &'static str> {
        check_identity()?;
        if !(1..=60).contains(&config.fps)
            || !(1..=config.max_bps).contains(&config.start_bps)
            || config.max_bps > i32::MAX as u32
        {
            return Err("WebRTC 帧率或码率范围无效");
        }
        let (uri, grant) = match config.route {
            Route::Relay(relay) => {
                if relay.side > 1
                    || relay.addr.port() == 0
                    || relay.addr.ip().is_unspecified()
                    || relay.addr.ip().is_multicast()
                {
                    return Err("无效的中继端点");
                }
                let mut ip = [0; 16];
                let len = match relay.addr.ip() {
                    std::net::IpAddr::V4(addr) => {
                        ip[..4].copy_from_slice(&addr.octets());
                        4
                    }
                    std::net::IpAddr::V6(addr) => {
                        ip = addr.octets();
                        16
                    }
                };
                (
                    None,
                    Some(Grant {
                        ip,
                        ip_len: len,
                        port: relay.addr.port(),
                        session: relay.session,
                        side: relay.side,
                        ticket: relay.ticket,
                    }),
                )
            }
            Route::Direct { stun } => (
                stun.map(CString::new)
                    .transpose()
                    .map_err(|_| "STUN 地址含零字符")?,
                None,
            ),
        };
        let options = Options {
            abi: ABI,
            sender: u32::from(matches!(codec, Codec::Send(_))),
            fps: config.fps,
            start_bps: config.start_bps,
            max_bps: config.max_bps,
            stun_uri: uri.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
            relay: grant.as_ref().map_or(ptr::null(), ptr::from_ref),
        };
        let context = NonNull::from(Box::leak(Box::new(Context {
            codec: Mutex::new(codec),
            events,
        })));
        let callbacks = Callbacks {
            ctx: context.as_ptr().cast(),
            event,
            encode,
            decode,
            present,
            free_sample: release::<Sample>,
            free_encoded: release::<Encoded>,
            free_picture: release::<Decoded>,
        };
        // SAFETY: config and callbacks are copied before return. On failure the
        // native side also joins any threads it started before returning null.
        let Some(handle) = NonNull::new(open(&options, &callbacks)) else {
            drop(unsafe { Box::from_raw(context.as_ptr()) });
            return Err("无法创建原生 WebRTC 连接");
        };
        Ok(Self { handle, context })
    }

    pub fn signal(&mut self, kind: Signal, payload: &[u8]) -> bool {
        let limit = if kind == Signal::Candidate {
            2048
        } else {
            65_536
        };
        if payload.is_empty() || payload.len() > limit || payload.contains(&0) {
            return false;
        }
        let ty = match kind {
            Signal::Offer => 1,
            Signal::Answer => 2,
            Signal::Candidate => 3,
        };
        // SAFETY: native copies the borrowed slice before posting to its signalling thread.
        unsafe { pdr_signal(self.handle.as_ptr(), ty, payload.as_ptr(), payload.len()) == 1 }
    }

    pub fn submit(&mut self, sample: Sample) -> bool {
        let (width, height) = sample.size();
        let demand = u32::from(sample.text_demand);
        // SAFETY: a live peer always takes ownership, even when it rejects this sample.
        unsafe {
            pdr_push(
                self.handle.as_ptr(),
                Box::into_raw(Box::new(sample)).cast(),
                width,
                height,
                demand,
            ) == 1
        }
    }

    pub fn request_stats(&mut self) {
        // SAFETY: &mut self guarantees the handle is live and exclusively owned.
        unsafe { pdr_stats(self.handle.as_ptr()) };
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        // SAFETY: close drains callbacks and joins worker threads before we reclaim context.
        unsafe {
            pdr_close(self.handle.as_ptr());
            drop(Box::from_raw(self.context.as_ptr()));
        }
    }
}
