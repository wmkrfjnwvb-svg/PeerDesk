//! 无须物理显卡。只量 D3D11 复制到 staging 并 Map 的时间，像素校验放在计时外。
#![allow(unsafe_code)]
use super::{desktop_update::Update, dxgi_copy::copy_regions, pixel};
use std::time::Instant;
use windows::Win32::{
    Foundation::HMODULE,
    Graphics::{
        Direct3D::D3D_DRIVER_TYPE_WARP,
        Direct3D11::{
            D3D11CreateDevice, ID3D11Device, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
            D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
            D3D11_USAGE_STAGING,
        },
        Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
    },
};
const W: usize = 2240;
const H: usize = 1400;

fn texture(device: &ID3D11Device, pixels: Option<&[u32]>) -> ID3D11Texture2D {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: W as u32,
        Height: H as u32,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: if pixels.is_some() {
            D3D11_USAGE_DEFAULT
        } else {
            D3D11_USAGE_STAGING
        },
        CPUAccessFlags: if pixels.is_some() {
            0
        } else {
            D3D11_CPU_ACCESS_READ.0 as u32
        },
        ..Default::default()
    };
    let initial = pixels.map(|p| {
        assert_eq!(p.len(), W * H);
        D3D11_SUBRESOURCE_DATA {
            pSysMem: p.as_ptr().cast(),
            SysMemPitch: (W * 4) as u32,
            SysMemSlicePitch: 0,
        }
    });
    let mut tex = None;
    // SAFETY: 初始数据为 W×H 个 BGRA 像素，创建纹理期间一直有效。
    unsafe {
        device.CreateTexture2D(
            &desc,
            initial.as_ref().map(std::ptr::from_ref),
            Some(&mut tex),
        )
    }
    .unwrap();
    tex.unwrap()
}

fn warp_device() -> (
    ID3D11Device,
    windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
) {
    let (mut device, mut ctx) = (None, None);
    // SAFETY: WARP 不传硬件适配器，输出写进局部变量。
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )
    }
    .unwrap();
    (device.unwrap(), ctx.unwrap())
}

#[test]
#[ignore = "需要 Windows D3D11 WARP"]
fn dxgi_regions_match_whole_frame() {
    let (device, ctx) = warp_device();
    let prev: Vec<u32> = (0..W * H).map(|i| i as u32).collect();
    let old = peerdesk_core::screen::Screen::from_pixels(W as u16, H as u16, prev.clone()).unwrap();
    let stage = texture(&device, None);
    let cache = texture(&device, Some(&prev));
    let original = texture(&device, Some(&prev));
    for (name, moves, dirty) in [
        ("key", vec![], [80, 120, 98, 144]),
        (
            "drag",
            vec![((20, 30), [100, 90, 700, 450])],
            [20, 30, 100, 390],
        ),
        (
            "scroll",
            vec![((80, 120), [80, 80, 1960, 1120])],
            [80, 1120, 1960, 1160],
        ),
        (
            "full",
            vec![],
            [0, 0, i32::try_from(W).unwrap(), i32::try_from(H).unwrap()],
        ),
    ] {
        let index = |x: i32, y: i32| usize::try_from(y).unwrap() * W + usize::try_from(x).unwrap();
        let mut pixels = prev.clone();
        for &((sx, sy), [x, y, r, b]) in &moves {
            for j in 0..b - y {
                for i in 0..r - x {
                    pixels[index(x + i, y + j)] = prev[index(sx + i, sy + j)];
                }
            }
        }
        let [x, y, r, b] = dirty;
        for j in y..b {
            pixels[index(x, j)..index(r, j)].fill(0xfa1278);
        }
        let plan = Update::plan((W as u16, H as u16), moves.into_iter(), [dirty].into_iter());
        assert_eq!(plan.is_some(), name != "full");
        let src = texture(&device, Some(&pixels));
        for mode in ["gpu_full", "gpu_partial", "full", "partial"] {
            let mut times = Vec::new();
            for n in 0..28 {
                let gpu = mode.starts_with("gpu");
                let patch = plan
                    .as_ref()
                    .filter(|p| mode.ends_with("partial") && (!gpu || p.gpu_partial()));
                let dst = if gpu { &cache } else { &stage };
                // SAFETY: 同一设备、相同尺寸格式的独立资源。每次完整还原缓存。
                if gpu || n == 0 {
                    unsafe { ctx.CopyResource(dst, &original) };
                }
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                let start = Instant::now();
                if let Some(update) = patch {
                    copy_regions(&ctx, dst, &src, update, !gpu);
                } else {
                    // SAFETY: 源和目标不同，格式与尺寸都相同。
                    unsafe { ctx.CopyResource(dst, &src) };
                }
                // SAFETY: staging 纹理允许 READ。映射的行数据只在 Unmap 前访问。
                unsafe {
                    if gpu {
                        ctx.CopyResource(&stage, &cache);
                    }
                    ctx.Map(&stage, 0, D3D11_MAP_READ, 0, Some(&mut map))
                        .unwrap();
                }
                let us = start.elapsed().as_micros();
                if n >= 4 {
                    times.push(us);
                }
                if n == 0 || n == 27 {
                    let pitch = map.RowPitch as usize;
                    assert!(pitch >= 4 * W);
                    // SAFETY: 指针来自成功的 Map，最后一行只读取像素。
                    let data = unsafe {
                        std::slice::from_raw_parts(map.pData.cast::<u8>(), pitch * (H - 1) + 4 * W)
                    };
                    let actual = if let Some(p) = patch.filter(|_| !gpu) {
                        p.rebuild(&old, None, data, pitch).unwrap()
                    } else {
                        pixel::bgra_to_screen(None, W, H, data, pitch).unwrap()
                    };
                    assert!(actual.pixels() == pixels, "{name} {mode} 像素不一致");
                }
                // SAFETY: 与本轮成功的 Map 配对。
                unsafe { ctx.Unmap(&stage, 0) };
            }
            times.sort_unstable();
            println!("WARP copy_map scene={name} mode={mode} p50_us={} p95_us={} max_us={} above_200ms={} diff=0",times[11],times[22],times[23],times.iter().filter(|&&x|x>200000).count());
        }
    }
}

/// WARP 没有硬件视频处理器。用同一份池代码交替写两种 BGRA 画面，
/// 模拟下游延迟两帧才读，检查复用不会改写在读画面。只量申请或取回纹理的耗时。
fn delayed_reader(
    device: &ID3D11Device,
    ctx: &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    dark: &ID3D11Texture2D,
    light: &ID3D11Texture2D,
    reuse: bool,
) {
    use std::sync::Arc;
    let pool = super::output_pool::OutputPool::nv12((W as u16, H as u16));
    let mut held = std::collections::VecDeque::new();
    let mut times = Vec::new();
    let mut created = 0;
    for n in 0..36 {
        let start = Instant::now();
        let frame = pool.take_idle().unwrap_or_else(|| {
            created += 1;
            Arc::new(texture(device, None))
        });
        if reuse {
            pool.track(&frame);
        }
        if n >= 4 {
            times.push(start.elapsed().as_nanos());
        }
        let (src, expected) = if n % 4 < 2 {
            (dark, 0u32)
        } else {
            (light, u32::MAX)
        };
        // SAFETY: 独占的目标纹理，格式、尺寸与源一致。
        unsafe { ctx.CopyResource(frame.as_ref(), src) };
        held.push_back((frame, expected));
        if held.len() > 2 {
            let (read, value) = held.pop_front().unwrap();
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            // SAFETY: staging 允许读取，读完即解映射，每行只访问有效像素。
            unsafe {
                ctx.Map(read.as_ref(), 0, D3D11_MAP_READ, 0, Some(&mut map))
                    .unwrap();
                for row in 0..H {
                    let line = map.pData.cast::<u8>().add(row * map.RowPitch as usize);
                    let pixels = std::slice::from_raw_parts(line.cast::<u32>(), W);
                    assert!(pixels.iter().all(|&p| p == value));
                }
                ctx.Unmap(read.as_ref(), 0);
            }
        }
    }
    assert_eq!(created, if reuse { 3 } else { 36 });
    times.sort_unstable();
    println!(
        "WARP staging_acquire reuse={reuse} created={created}/36 p50_ns={} p95_ns={} diff=0",
        times[15], times[30]
    );
}

#[test]
#[ignore = "需要 Windows D3D11 WARP"]
fn retained_textures_survive_reuse() {
    let (device, ctx) = warp_device();
    let dark = texture(&device, Some(&vec![0; W * H]));
    let light = texture(&device, Some(&vec![u32::MAX; W * H]));
    for reuse in [false, true] {
        delayed_reader(&device, &ctx, &dark, &light, reuse);
    }
}
