//! On a Mac with a window server, run the release test with --ignored --nocapture.
//! Reuse exactly the same elementary stream for the two runs. Finish the GPU work
//! for each measurement so a fast CPU submission cannot hide a stall on the GPU.
#![cfg(all(target_os = "macos", feature = "soft"))]
#![allow(unsafe_code, clippy::print_stderr)]

use glow::HasContext as _;
use peerdesk_core::{
    frame::Picture,
    screen::Screen,
    video::{FrameHeader, VideoDecoder, VideoEncoder},
};
use peerdesk_media::{gl::Nv12Renderer, AutoH264Decoder, H264Encoder};
use std::{
    ffi::{c_void, CString},
    ptr,
    time::Instant,
};

type Object = *mut c_void;

#[link(name = "OpenGL", kind = "framework")]
extern "C" {
    fn CGLChoosePixelFormat(attrs: *const u32, pixel_format: *mut Object, n: *mut i32) -> i32;
    fn CGLReleasePixelFormat(pixel_format: Object);
    fn CGLCreateContext(pixel_format: Object, share: Object, context: *mut Object) -> i32;
    fn CGLSetCurrentContext(context: Object) -> i32;
    fn CGLReleaseContext(context: Object);
}

struct Context(Object);
impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: the context was created on this test thread and is no longer in use.
        unsafe {
            CGLSetCurrentContext(ptr::null_mut());
            CGLReleaseContext(self.0);
        }
    }
}

fn offscreen() -> Result<(Context, glow::Context), String> {
    // kCGLPFAOpenGLProfile, kCGLOGLPVersion_3_2_Core, kCGLPFAAccelerated, terminator.
    let attrs = [99, 0x3200, 73, 0];
    let (mut fmt, mut ctx, mut count) = (ptr::null_mut(), ptr::null_mut(), 0);
    // SAFETY: terminated attributes, valid out parameters and paired releases.
    unsafe {
        if CGLChoosePixelFormat(attrs.as_ptr(), &mut fmt, &mut count) != 0 || fmt.is_null() {
            return Err("No accelerated CGL format".into());
        }
        let status = CGLCreateContext(fmt, ptr::null_mut(), &mut ctx);
        CGLReleasePixelFormat(fmt);
        if status != 0 || ctx.is_null() {
            return Err(format!("CGLCreateContext failed: {status}"));
        }
        let guard = Context(ctx);
        if CGLSetCurrentContext(ctx) != 0 {
            return Err("CGLSetCurrentContext failed".into());
        }
        let gl = glow::Context::from_loader_function(|name| {
            CString::new(name).map_or(ptr::null(), |symbol| {
                libc::dlsym(libc::RTLD_DEFAULT, symbol.as_ptr()).cast_const()
            })
        });
        Ok((guard, gl))
    }
}

const W: i32 = 2240;
const H: i32 = 1400;

fn office_stream() -> Result<Vec<Vec<u8>>, String> {
    let mut encoder =
        H264Encoder::new(60).with_hardware(|_, _, _, _| Err("software fixture".into()));
    let mut stream = Vec::new();
    for i in 0..144u16 {
        let mut screen = Screen::new(2240, 1400, 0x00ff_ffff);
        for line in 0..50u16 {
            let y = (line * 28 + i * 5) % 1400;
            screen.fill(20, y, 2160, 1, 0x0040_7090);
            for col in 0..20u16 {
                screen.fill(24 + col * 108, y + 2, 2 + col * 3, 13, 0x0010_2030);
            }
        }
        screen.fill(i * 9, 80, 500, 80, 0x00ee_2244);
        if let Some(frame) = encoder
            .encode(u32::from(i) + 1, &screen, true, 200_000)
            .map_err(|e| e.to_string())?
        {
            stream.push(frame.payload);
        }
    }
    assert!(
        stream.len() >= 120,
        "fixture did not produce a full motion sequence"
    );
    Ok(stream)
}

fn pixels(gl: &glow::Context) -> Vec<u8> {
    let mut bytes = vec![0; 2240 * 1400 * 4];
    // SAFETY: the test framebuffer is complete and exactly W * H pixels.
    unsafe {
        gl.read_pixels(
            0,
            0,
            W,
            H,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut bytes)),
        );
    }
    bytes
}

fn report(label: &str, mut us: Vec<u128>) {
    us.sort_unstable();
    let q = |p| {
        us.get((us.len() - 1) * p / 100)
            .copied()
            .unwrap_or_default()
    };
    eprintln!(
        "{label} n={} p50_us={} p95_us={} p99_us={} max_us={} over_16ms={}",
        us.len(),
        q(50),
        q(95),
        q(99),
        q(100),
        us.iter().filter(|v| **v > 16_000).count()
    );
}

fn measure(gl: &glow::Context, stream: &[Vec<u8>], direct: bool) -> Result<(), String> {
    let mut decoder = (if direct {
        AutoH264Decoder::for_display()
    } else {
        AutoH264Decoder::new()
    })
    .map_err(|e| e.to_string())?;
    let mut renderer = Nv12Renderer::new(gl, "#version 140\n", true)?;
    let mut decode_us = Vec::new();
    let mut complete_us = Vec::new();
    for (i, payload) in stream.iter().enumerate() {
        let (header, data) = FrameHeader::parse(payload).map_err(|e| e.to_string())?;
        let start = Instant::now();
        let pic = decoder
            .decode_picture(&header, data)
            .map_err(|e| e.to_string())?
            .ok_or("missing decoded frame")?;
        let took = start.elapsed().as_micros();
        assert_eq!(pic.size(), (2240, 1400));
        match &pic {
            Picture::Nv12(n) if !direct => renderer.upload(gl, n),
            Picture::Gpu(image) if direct => {
                renderer
                    .upload_gpu(gl, image.clone())
                    .map_err(|e| e.to_string())?
                    .ok_or("IOSurface import fell back to CPU")?;
            }
            Picture::Rgb(_)
            | Picture::Nv12(_)
            | Picture::Gpu(_)
            | Picture::Described(_)
            | Picture::Presented { .. } => {
                return Err(format!("unexpected output path, direct={direct}"))
            }
        }
        renderer.paint(gl, (W, H));
        // SAFETY: the context is current. Force completion only in the benchmark.
        unsafe { gl.finish() };
        if i >= 12 {
            decode_us.push(took);
            complete_us.push(start.elapsed().as_micros());
        }
        if i == 5 {
            if let Picture::Gpu(image) = &pic {
                let native = pixels(gl);
                let reference = image.read_nv12().map_err(|e| e.to_string())?;
                renderer.upload(gl, &reference);
                renderer.paint(gl, (W, H));
                let cpu = pixels(gl);
                let error = native.iter().zip(cpu).map(|(a, b)| a.abs_diff(b)).max();
                assert!(error.is_some_and(|v| v <= 2), "channel error: {error:?}");
                eprintln!("same-frame channel difference {error:?}");
            }
        }
    }
    renderer.destroy(gl);
    assert!(
        decoder.backend().contains("VideoToolbox"),
        "unexpected software fallback"
    );
    report(&format!("direct={direct} decode"), decode_us);
    report(&format!("direct={direct} decode_to_gl_finish"), complete_us);
    Ok(())
}

#[test]
#[ignore = "requires macOS VideoToolbox, accelerated CGL and a window server"]
fn macos_nv12_decode_to_gpu_completion() -> Result<(), String> {
    let stream = office_stream()?;
    let (_ctx, gl) = offscreen()?;
    eprintln!("{}", peerdesk_media::gl::describe(&gl));
    // SAFETY: all GL objects stay in this context, destroyed at the end of the test.
    unsafe {
        let fb = gl.create_framebuffer()?;
        let rb = gl.create_renderbuffer()?;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fb));
        gl.bind_renderbuffer(glow::RENDERBUFFER, Some(rb));
        gl.renderbuffer_storage(glow::RENDERBUFFER, glow::RGBA8, W, H);
        gl.framebuffer_renderbuffer(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::RENDERBUFFER,
            Some(rb),
        );
        assert_eq!(
            gl.check_framebuffer_status(glow::FRAMEBUFFER),
            glow::FRAMEBUFFER_COMPLETE
        );
        gl.viewport(0, 0, W, H);
        for direct in [false, true, true, false] {
            measure(&gl, &stream, direct)?;
            assert_eq!(gl.get_error(), glow::NO_ERROR);
        }
        gl.delete_renderbuffer(rb);
        gl.delete_framebuffer(fb);
    }
    Ok(())
}
