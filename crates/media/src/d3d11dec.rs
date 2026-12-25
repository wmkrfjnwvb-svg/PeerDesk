// Copyright 2016 The Chromium Authors（media/gpu/windows/d3d_h264_accelerator.cc，每帧的调用顺序）
// Copyright 2023 The Chromium Authors（media/gpu/windows/d3d11_video_decoder_wrapper.cc，选配置、取放缓冲、`DecoderBeginFrame` 重试）
// Copyright 2021 The Chromium Authors（media/gpu/windows/d3d_decoder_configurator.cc、d3d_picture_buffer.cc，输出纹理和视图）
// Use of this source code is governed by a BSD-style license that can be found in the LICENSE file
// （原文见仓库根的 THIRD_PARTY_NOTICES.md“Chromium（Windows 硬件解码的 DXVA 数据结构）”一节）。
//
//! Windows D3D11 视频解码后端（系统接口胶水）：自己建 `ID3D11VideoDecoder`，用 [`crate::h264_dec::H264Decoder`]
//! 的状态机和 [`crate::dxva_h264`] 算好的 DXVA 结构，直接把一帧交给显卡解。
//!
//! 步骤 3（见 `docs/research/P-win-d3d11-decoder.md` 第 5 节）。和系统自带的 `MfDecoder` 比：解完马上输出（没有 MFT 内部攒帧），
//! 码流有缺口时我们自己知道、自己请求关键帧，出错有原因。默认打开，`PEERDESK_D3D11_DECODE=0` 关掉（失败时回到 `MfDecoder`）。
//!
//! # 一帧的流程（对应 Chromium 的 `SubmitSlice` → `SubmitDecode`）
//!
//! 1. [`H264Backend::new_picture`]：从池里占一个输出缓冲（没有空闲的就返回 `NoSurface`，调用方还帧后重试）；
//! 2. `start_picture`：算图像参数、缩放矩阵（参考帧表里的下标就是各参考帧占的缓冲下标），先存着；
//! 3. `decode_slice`：存下每个 slice 的 NAL；
//! 4. `submit_picture`：`DecoderBeginFrame`（显卡忙就让出时间片重试，有时限）→ 取码流缓冲看多大 → 把 slice 装进缓冲（放不下就切开，
//!    见 [`BitstreamAssembler`]）→ 每个缓冲一轮：第一轮交图像参数、缩放矩阵、slice 控制、码流四块，之后只交 slice 控制和码流
//!    （和 Chromium 一样，图像参数只在第一轮提交）→ `DecoderEndFrame`。出错也要 `DecoderEndFrame`，否则显卡的这一帧一直开着。
//!
//! `DecoderBeginFrame` 放在 `submit_picture` 里而不是 `start_picture`：这样中途出错（丢 slice、解析失败）时没有开着的帧要收拾，
//! `abandon_picture` 只要放掉缓冲占用。
//!
//! # 输出缓冲
//!
//! 显卡配置的 `ConfigDecoderSpecific` 第 14 位决定一张带 N 个切片的纹理数组，还是 N 张单独纹理（[`single_texture_wanted`]）；
//! `PEERDESK_D3D11_SINGLE_TEXTURE=1` 强制单张（排查某些驱动数组纹理出花时用，见 Chromium 驱动问题表 id 450）。
//! 个数 = 参考帧 + 1（正在解的）+ 1（调用方手里的，读回后马上还），显卡要求更多就取它（[`pool_size`]）。
//! 缓冲被 DPB、调用方、正在解的图各拿一份 [`Slot`]，最后一份放掉才回到空闲。
//!
//! 只在一个线程上用（里面有 `Rc`）。

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::rc::Rc;
use std::time::{Duration, Instant};

use cros_codecs::codec::h264::dpb::Dpb;
use cros_codecs::codec::h264::dpb::DpbEntry;
use cros_codecs::codec::h264::parser::{Pps, SliceHeader, Sps};
use cros_codecs::codec::h264::picture::PictureData;
use peerdesk_core::frame::Nv12;
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDecoder,
    ID3D11VideoDecoderOutputView, ID3D11VideoDevice, D3D11_BIND_DECODER,
    D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_DECODER_PROFILE_H264_VLD_NOFGT, D3D11_SDK_VERSION,
    D3D11_TEX2D_VDOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VDOV_DIMENSION_TEXTURE2D,
    D3D11_VIDEO_DECODER_BUFFER_BITSTREAM, D3D11_VIDEO_DECODER_BUFFER_DESC,
    D3D11_VIDEO_DECODER_BUFFER_INVERSE_QUANTIZATION_MATRIX,
    D3D11_VIDEO_DECODER_BUFFER_PICTURE_PARAMETERS, D3D11_VIDEO_DECODER_BUFFER_SLICE_CONTROL,
    D3D11_VIDEO_DECODER_BUFFER_TYPE, D3D11_VIDEO_DECODER_CONFIG, D3D11_VIDEO_DECODER_DESC,
    D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};

use crate::d3d_readback::StagingReader;
use crate::dec_surface::{
    choose_config, classify, is_busy_hresult, pool_size, single_texture_wanted, ConfigInfo,
    FaultCounter, ReadbackMode, Slot, SlotPool, Verdict,
};
use crate::dxva_h264::{
    build_pic_params, build_qmatrix, BitstreamAssembler, DxvaPicParamsH264, DxvaQmatrixH264,
    FrameRefs, SliceBatch,
};
use crate::h264_dec::{BackendError, H264Backend, H264Decoder};
use crate::HwError;

#[cfg(feature = "soft")]
pub(crate) mod display;

/// `DecoderBeginFrame` 一直说“忙”时最多等多久（Chromium 无限让出时间片，我们要有时限，到了就报错、回退）。
const BEGIN_FRAME_TIMEOUT: Duration = Duration::from_millis(500);
/// 调用方同时拿着的帧数（读回后马上还）。
const HELD_BY_CALLER: usize = 1;

fn err(what: &str, e: &windows::core::Error) -> String {
    format!("{what}：{e}（0x{:08x}）", e.code().0.cast_unsigned())
}

fn failed(what: &str, e: &windows::core::Error) -> BackendError {
    BackendError::Failed(err(what, e))
}

/// 解完的一帧：缓冲占用凭证加它在显存里的位置（读回、显示用）。全部克隆放掉后缓冲才回到空闲。
#[derive(Debug, Clone)]
pub struct Surface {
    slot: Rc<Slot>,
    texture: ID3D11Texture2D,
    /// 在 `texture` 里的子资源下标（纹理数组时是切片号，单张纹理时是 0）。
    subresource: u32,
}

/// 一个解码会话：解码器、输出纹理和视图、占用表。换序列（分辨率、参考帧数变了）时整个重建。
struct Session {
    decoder: ID3D11VideoDecoder,
    /// 纹理数组时只有一张；单张纹理时每个缓冲一张。
    textures: Vec<ID3D11Texture2D>,
    views: Vec<ID3D11VideoDecoderOutputView>,
    single: bool,
    pool: SlotPool,
}

/// 正在解的一帧。
#[derive(Debug)]
pub struct Picture {
    slot: Rc<Slot>,
    params: Option<DxvaPicParamsH264>,
    qmatrix: Option<DxvaQmatrixH264>,
    /// 每个 slice 的 NAL（从 NAL 头字节起，不带起始码）。
    slices: Vec<Vec<u8>>,
}

/// D3D11 视频解码后端。
pub struct D3d11Backend {
    device: ID3D11Device,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    session: Option<Session>,
    /// 第几代会话（每次重建加一）。
    generation: u64,
    /// `PEERDESK_D3D11_SINGLE_TEXTURE=1`：不管显卡怎么说，都用单张纹理。
    force_single: bool,
    /// `PEERDESK_D3D11_PAD128=1`：码流缓冲末尾补零到 128 字节的整数倍（FFmpeg 的做法，见 [`SliceBatch::pad_to_alignment`]）。
    pad128: bool,
}

impl std::fmt::Debug for D3d11Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("D3d11Backend")
            .field("generation", &self.generation)
            .field("has_session", &self.session.is_some())
            .finish_non_exhaustive()
    }
}

/// 一块取到手的解码缓冲（`GetDecoderBuffer` 的结果，用完要 `ReleaseDecoderBuffer`）。
struct Held {
    kind: D3D11_VIDEO_DECODER_BUFFER_TYPE,
    ptr: *mut u8,
    size: usize,
}

impl D3d11Backend {
    /// 在默认显卡上建 D3D11 设备，检查它列出 H.264 解码、NV12 输出。会话到第一个 IDR 才建（要知道尺寸）。
    ///
    /// # Errors
    /// 建不出设备；设备不支持视频解码；显卡没有 H.264 解码或不能输出 NV12。每种都写明原因。
    pub fn open(force_single: bool, pad128: bool) -> Result<Self, String> {
        let mut device: Option<ID3D11Device> = None;
        // SAFETY: 输出参数指向局部变量；默认显卡、硬件驱动。
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
        }
        .map_err(|e| err("建 D3D11 设备", &e))?;
        let device = device.ok_or("D3D11CreateDevice 没有返回设备")?;
        // 解码在自己的线程上用设备（读回也在那个线程），但设备可能同时被别处用：打开多线程保护
        if let Ok(mt) = device.cast::<ID3D10Multithread>() {
            // SAFETY: 设备有效，只是打开开关。
            let _ = unsafe { mt.SetMultithreadProtected(true) };
        }
        let video_device: ID3D11VideoDevice = device
            .cast()
            .map_err(|e| err("设备不支持视频解码（取不到 ID3D11VideoDevice）", &e))?;
        // SAFETY: 取立即上下文，再取它的视频接口。
        let video_context: ID3D11VideoContext = unsafe {
            device
                .GetImmediateContext()
                .map_err(|e| err("取设备上下文", &e))?
        }
        .cast()
        .map_err(|e| err("设备上下文不支持视频解码（取不到 ID3D11VideoContext）", &e))?;
        let backend = Self {
            device,
            video_device,
            video_context,
            session: None,
            generation: 0,
            force_single,
            pad128,
        };
        backend.check_h264_listed()?;
        Ok(backend)
    }

    /// 显卡列出 H.264 解码，并且能输出 NV12。
    fn check_h264_listed(&self) -> Result<(), String> {
        // SAFETY: 都是查询；输出参数指向局部变量。
        unsafe {
            let count = self.video_device.GetVideoDecoderProfileCount();
            let listed = (0..count).any(|i| {
                self.video_device.GetVideoDecoderProfile(i).ok()
                    == Some(D3D11_DECODER_PROFILE_H264_VLD_NOFGT)
            });
            if !listed {
                return Err(format!(
                    "显卡驱动没有列出 H.264 解码（它列了 {count} 种解码档次，没有 D3D11_DECODER_PROFILE_H264_VLD_NOFGT）；\
                     可能是没装显卡驱动、用了软件渲染（WARP）或这块显卡不支持"
                ));
            }
            let nv12 = self
                .video_device
                .CheckVideoDecoderFormat(&D3D11_DECODER_PROFILE_H264_VLD_NOFGT, DXGI_FORMAT_NV12)
                .map_err(|e| err("问显卡能不能输出 NV12", &e))?;
            if !nv12.as_bool() {
                return Err("显卡的 H.264 解码不能输出 NV12；改用系统解码器".to_owned());
            }
        }
        Ok(())
    }

    /// 按 SPS 建解码器、输出纹理和视图。
    fn create_session(&mut self, sps: &Sps) -> Result<Session, BackendError> {
        let coded = (sps.width(), sps.height());
        let desc = D3D11_VIDEO_DECODER_DESC {
            Guid: D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
            SampleWidth: coded.0,
            SampleHeight: coded.1,
            OutputFormat: DXGI_FORMAT_NV12,
        };
        // SAFETY: `desc` 在调用期间有效。
        let count = unsafe { self.video_device.GetVideoDecoderConfigCount(&desc) }
            .map_err(|e| failed(&format!("问 {}×{} 的解码配置个数", coded.0, coded.1), &e))?;
        let mut configs = Vec::new();
        for i in 0..count {
            let mut config = D3D11_VIDEO_DECODER_CONFIG::default();
            // SAFETY: 输出参数指向局部变量。
            unsafe {
                self.video_device
                    .GetVideoDecoderConfig(&desc, i, &mut config)
            }
            .map_err(|e| failed(&format!("取第 {i} 个解码配置"), &e))?;
            configs.push(config);
        }
        let infos: Vec<ConfigInfo> = configs
            .iter()
            .map(|c| ConfigInfo {
                bitstream_raw: c.ConfigBitstreamRaw,
                decoder_specific: c.ConfigDecoderSpecific,
                min_render_targets: c.ConfigMinRenderTargetBuffCount,
            })
            .collect();
        let chosen = choose_config(&infos).map_err(BackendError::Failed)?;
        let (config, info) = configs
            .get(chosen)
            .zip(infos.get(chosen))
            .ok_or_else(|| BackendError::Failed("选中的解码配置不见了".to_owned()))?;
        // SAFETY: 描述和配置在调用期间有效。
        let decoder = unsafe { self.video_device.CreateVideoDecoder(&desc, config) }
            .map_err(|e| failed(&format!("建 {}×{} 的 H.264 解码器", coded.0, coded.1), &e))?;

        let dpb = usize::from(sps.max_num_ref_frames).max(1);
        let n = pool_size(dpb, HELD_BY_CALLER, usize::from(info.min_render_targets))
            .map_err(BackendError::Failed)?;
        let single = self.force_single || single_texture_wanted(info.decoder_specific);
        let bind = u32::try_from(D3D11_BIND_DECODER.0 | D3D11_BIND_SHADER_RESOURCE.0)
            .map_err(|_| BackendError::Failed("绑定标志放不进 u32".to_owned()))?;
        let make = |array: usize| -> Result<ID3D11Texture2D, BackendError> {
            let tex_desc = D3D11_TEXTURE2D_DESC {
                Width: coded.0,
                Height: coded.1,
                MipLevels: 1,
                ArraySize: u32::try_from(array).unwrap_or(1),
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: bind,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut tex: Option<ID3D11Texture2D> = None;
            // SAFETY: 描述完整填写，输出参数指向局部变量。
            unsafe { self.device.CreateTexture2D(&tex_desc, None, Some(&mut tex)) }.map_err(
                |e| {
                    failed(
                        &format!(
                            "建 {}×{} 的解码输出纹理（{array} 个切片）",
                            coded.0, coded.1
                        ),
                        &e,
                    )
                },
            )?;
            tex.ok_or_else(|| BackendError::Failed("CreateTexture2D 没有返回纹理".to_owned()))
        };
        let textures: Vec<ID3D11Texture2D> = if single {
            (0..n).map(|_| make(1)).collect::<Result<_, _>>()?
        } else {
            vec![make(n)?]
        };
        let mut views = Vec::with_capacity(n);
        for i in 0..n {
            let (texture, slice) = if single {
                (textures.get(i), 0)
            } else {
                (textures.first(), u32::try_from(i).unwrap_or(0))
            };
            let texture =
                texture.ok_or_else(|| BackendError::Failed("输出纹理不见了".to_owned()))?;
            let mut view_desc = D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC {
                DecodeProfile: D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
                ViewDimension: D3D11_VDOV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            view_desc.Anonymous.Texture2D = D3D11_TEX2D_VDOV { ArraySlice: slice };
            let mut view: Option<ID3D11VideoDecoderOutputView> = None;
            // SAFETY: 纹理是刚建的解码输出纹理；描述完整；输出参数指向局部变量。
            unsafe {
                self.video_device
                    .CreateVideoDecoderOutputView(texture, &view_desc, Some(&mut view))
            }
            .map_err(|e| failed(&format!("建第 {i} 个解码输出视图"), &e))?;
            views
                .push(view.ok_or_else(|| BackendError::Failed("没有返回解码输出视图".to_owned()))?);
        }
        self.generation += 1;
        log::info!(
            "D3D11 解码会话：{}×{}，{n} 个输出缓冲（{}），参考帧 {dpb}，显卡要求至少 {} 个，ConfigDecoderSpecific = 0x{:04x}",
            coded.0,
            coded.1,
            if single { "单张纹理" } else { "纹理数组" },
            info.min_render_targets,
            info.decoder_specific
        );
        Ok(Session {
            decoder,
            textures,
            views,
            single,
            pool: SlotPool::new(n, self.generation),
        })
    }

    /// 这一帧没解成：设备丢了（`GetDeviceRemovedReason` 报错）是显卡的问题，只能换解码器（`Failed`）；
    /// 否则只是这一帧没成（显卡忙超时、提交失败），请求关键帧、留着解码器（`Transient`），连续出得多了由 [`classify`] 升级。
    fn frame_failure(&self, why: String) -> BackendError {
        // SAFETY: 只是查询设备状态。
        match unsafe { self.device.GetDeviceRemovedReason() } {
            Err(e) => BackendError::Failed(format!(
                "显卡设备丢失（{}）：{why}",
                err("GetDeviceRemovedReason", &e)
            )),
            Ok(()) => BackendError::Transient(why),
        }
    }

    /// 显卡忙时重试 `DecoderBeginFrame`，有时限。
    fn begin_frame(
        &self,
        decoder: &ID3D11VideoDecoder,
        view: &ID3D11VideoDecoderOutputView,
    ) -> Result<(), String> {
        let started = Instant::now();
        let mut tries = 0u32;
        loop {
            // SAFETY: 解码器和视图属于同一个会话；没有内容保护。
            match unsafe { self.video_context.DecoderBeginFrame(decoder, view, 0, None) } {
                Ok(()) => return Ok(()),
                Err(e)
                    if is_busy_hresult(e.code().0) && started.elapsed() < BEGIN_FRAME_TIMEOUT =>
                {
                    // 先让出时间片，一阵之后每次睡 1 ms，免得空转占满一个核
                    tries += 1;
                    if tries < 32 {
                        std::thread::yield_now();
                    } else {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                Err(e) if is_busy_hresult(e.code().0) => {
                    return Err(format!(
                        "显卡一直忙，{} ms 内 DecoderBeginFrame 没有成功（试了 {tries} 次）",
                        BEGIN_FRAME_TIMEOUT.as_millis()
                    ));
                }
                Err(e) => return Err(err("DecoderBeginFrame", &e)),
            }
        }
    }

    /// 取一块解码缓冲。
    fn get_buffer(
        &self,
        decoder: &ID3D11VideoDecoder,
        kind: D3D11_VIDEO_DECODER_BUFFER_TYPE,
    ) -> Result<Held, String> {
        let mut size = 0u32;
        let mut ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: 输出参数指向局部变量；成功后 `ptr` 指向 `size` 个可写字节，到 `ReleaseDecoderBuffer` 之前有效。
        unsafe {
            self.video_context
                .GetDecoderBuffer(decoder, kind, &mut size, &mut ptr)
        }
        .map_err(|e| err(&format!("取解码缓冲（类型 {}）", kind.0), &e))?;
        if ptr.is_null() {
            return Err(format!("显卡给的解码缓冲（类型 {}）是空指针", kind.0));
        }
        Ok(Held {
            kind,
            ptr: ptr.cast::<u8>(),
            size: usize::try_from(size).unwrap_or(0),
        })
    }

    /// 放回一块缓冲。
    fn release_buffer(&self, decoder: &ID3D11VideoDecoder, held: &Held) -> Result<(), String> {
        // SAFETY: 和 `get_buffer` 配对，之后不再碰 `held.ptr`。
        unsafe { self.video_context.ReleaseDecoderBuffer(decoder, held.kind) }
            .map_err(|e| err(&format!("放回解码缓冲（类型 {}）", held.kind.0), &e))
    }

    /// 把 `bytes` 拷进已取到的缓冲、放回，记一条提交描述。放不下时只放回、不拷。
    fn fill_and_release(
        &self,
        decoder: &ID3D11VideoDecoder,
        held: &Held,
        bytes: &[u8],
        descs: &mut Vec<D3D11_VIDEO_DECODER_BUFFER_DESC>,
    ) -> Result<(), String> {
        if bytes.len() > held.size {
            let _ = self.release_buffer(decoder, held);
            return Err(format!(
                "解码缓冲（类型 {}）只有 {} 字节，要放 {} 字节",
                held.kind.0,
                held.size,
                bytes.len()
            ));
        }
        // SAFETY: `held.ptr` 指向 `held.size` 个可写字节（`get_buffer` 保证，到下面放回之前有效），`bytes.len()` 不超过它；
        // 两块内存不重叠（显卡的映射内存和我们的 Vec）。
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), held.ptr, bytes.len()) };
        self.release_buffer(decoder, held)?;
        descs.push(D3D11_VIDEO_DECODER_BUFFER_DESC {
            BufferType: held.kind,
            DataOffset: 0,
            DataSize: u32::try_from(bytes.len()).map_err(|_| "缓冲数据超过 4 GB".to_owned())?,
            ..Default::default()
        });
        Ok(())
    }

    /// 取一块缓冲、拷、放回、记描述。
    fn put(
        &self,
        decoder: &ID3D11VideoDecoder,
        kind: D3D11_VIDEO_DECODER_BUFFER_TYPE,
        bytes: &[u8],
        descs: &mut Vec<D3D11_VIDEO_DECODER_BUFFER_DESC>,
    ) -> Result<(), String> {
        let held = self.get_buffer(decoder, kind)?;
        self.fill_and_release(decoder, &held, bytes, descs)
    }

    /// `DecoderBeginFrame` 之后到 `DecoderEndFrame` 之前：装缓冲、提交。
    fn submit_buffers(
        &self,
        decoder: &ID3D11VideoDecoder,
        picture: &Picture,
    ) -> Result<(), String> {
        let params = picture
            .params
            .as_ref()
            .ok_or("这一帧没有图像参数（start_picture 没调用）")?;
        let qmatrix = picture
            .qmatrix
            .as_ref()
            .ok_or("这一帧没有缩放矩阵（start_picture 没调用）")?;
        // 先取码流缓冲，看多大（一般一帧放得下；放不下就切开分几轮）
        let first = self.get_buffer(decoder, D3D11_VIDEO_DECODER_BUFFER_BITSTREAM)?;
        let capacity = first.size;
        let mut assembler = match BitstreamAssembler::new(capacity) {
            Ok(a) => a,
            Err(e) => {
                let _ = self.release_buffer(decoder, &first);
                return Err(e.to_string());
            }
        };
        for nal in &picture.slices {
            if let Err(e) = assembler.append_slice(nal) {
                let _ = self.release_buffer(decoder, &first);
                return Err(e.to_string());
            }
        }
        let batches = assembler.finish();
        if batches.is_empty() {
            let _ = self.release_buffer(decoder, &first);
            return Err("这一帧一个 slice 都没有".to_owned());
        }
        let mut first = Some(first);
        for (i, batch) in batches.iter().enumerate() {
            let mut padded = SliceBatch::default();
            let batch = if self.pad128 {
                padded.clone_from(batch);
                padded.pad_to_alignment(128, capacity);
                &padded
            } else {
                batch
            };
            let mut descs = Vec::with_capacity(4);
            let round = (|| {
                if i == 0 {
                    self.put(
                        decoder,
                        D3D11_VIDEO_DECODER_BUFFER_PICTURE_PARAMETERS,
                        &params.to_bytes(),
                        &mut descs,
                    )?;
                    self.put(
                        decoder,
                        D3D11_VIDEO_DECODER_BUFFER_INVERSE_QUANTIZATION_MATRIX,
                        &qmatrix.to_bytes(),
                        &mut descs,
                    )?;
                }
                self.put(
                    decoder,
                    D3D11_VIDEO_DECODER_BUFFER_SLICE_CONTROL,
                    &batch.slice_control_bytes(),
                    &mut descs,
                )?;
                let held = match first.take() {
                    Some(h) => h,
                    None => self.get_buffer(decoder, D3D11_VIDEO_DECODER_BUFFER_BITSTREAM)?,
                };
                self.fill_and_release(decoder, &held, &batch.bitstream, &mut descs)?;
                // SAFETY: 缓冲描述数组在调用期间有效；对应的缓冲都已放回。
                unsafe { self.video_context.SubmitDecoderBuffers(decoder, &descs) }
                    .map_err(|e| err("SubmitDecoderBuffers", &e))
            })();
            if let Err(why) = round {
                // 第一块码流缓冲还拿着（前面的步骤失败了）：放回，免得下一帧取不到
                if let Some(held) = first.take() {
                    let _ = self.release_buffer(decoder, &held);
                }
                return Err(why);
            }
        }
        Ok(())
    }
}

impl H264Backend for D3d11Backend {
    type Frame = Surface;
    type Picture = Picture;

    fn new_sequence(&mut self, sps: &Sps) -> Result<(), BackendError> {
        // 旧会话先放掉（DPB 里旧帧手里还有旧的纹理，它们自己放）
        self.session = None;
        self.session = Some(self.create_session(sps)?);
        Ok(())
    }

    fn new_picture(&mut self, _timestamp: u64) -> Result<Picture, BackendError> {
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| BackendError::Failed("还没有解码会话（没有收到序列参数）".to_owned()))?;
        let slot = session.pool.acquire().ok_or(BackendError::NoSurface)?;
        Ok(Picture {
            slot,
            params: None,
            qmatrix: None,
            slices: Vec::new(),
        })
    }

    fn start_picture(
        &mut self,
        picture: &mut Picture,
        pic: &PictureData,
        sps: &Sps,
        pps: &Pps,
        dpb: &Dpb<Surface>,
        hdr: &SliceHeader,
    ) -> Result<(), BackendError> {
        let refs = FrameRefs::from_dpb(dpb, |e: &DpbEntry<Surface>| {
            e.reference.as_ref().map(|s| s.slot.index())
        })
        .map_err(|e| BackendError::Failed(e.to_string()))?;
        picture.params = Some(
            build_pic_params(sps, pps, hdr, pic, picture.slot.index(), &refs)
                .map_err(|e| BackendError::Failed(e.to_string()))?,
        );
        picture.qmatrix = Some(build_qmatrix(sps, pps));
        Ok(())
    }

    fn decode_slice(
        &mut self,
        picture: &mut Picture,
        nal: &[u8],
        _hdr: &SliceHeader,
        _sps: &Sps,
        _pps: &Pps,
        _ref_pic_list0: &[&DpbEntry<Surface>],
    ) -> Result<(), BackendError> {
        // 短格式：驱动自己读片头建参考表，我们只存 NAL 原字节
        picture.slices.push(nal.to_vec());
        Ok(())
    }

    fn submit_picture(&mut self, picture: Picture) -> Result<Surface, BackendError> {
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| BackendError::Failed("解码会话已经没有了".to_owned()))?;
        let index = usize::from(picture.slot.index());
        let view = session
            .views
            .get(index)
            .ok_or_else(|| BackendError::Failed(format!("没有第 {index} 个输出视图")))?;
        self.begin_frame(&session.decoder, view)
            .map_err(|why| self.frame_failure(why))?;
        let submitted = self.submit_buffers(&session.decoder, &picture);
        // 无论成败都要结束这一帧，否则显卡上的这一帧一直开着
        // SAFETY: 和上面成功的 DecoderBeginFrame 配对。
        let ended = unsafe { self.video_context.DecoderEndFrame(&session.decoder) };
        submitted.map_err(|why| self.frame_failure(why))?;
        ended.map_err(|e| self.frame_failure(err("DecoderEndFrame", &e)))?;
        let (texture, subresource) = if session.single {
            (session.textures.get(index), 0)
        } else {
            (session.textures.first(), u32::from(picture.slot.index()))
        };
        let texture = texture
            .ok_or_else(|| BackendError::Failed(format!("没有第 {index} 个输出纹理")))?
            .clone();
        Ok(Surface {
            slot: picture.slot,
            texture,
            subresource,
        })
    }
}

/// 我们自己的 D3D11 H.264 解码器：状态机加 D3D11 后端，读回成 NV12。接口和 `MfDecoder` 一样（交一帧、拿一帧）。
pub struct D3d11Decoder {
    inner: H264Decoder<D3d11Backend>,
    staging: StagingReader,
    #[cfg(feature = "soft")]
    snapshots: Option<display::Pool>,
    next_timestamp: u64,
    /// 连续没解成的帧数（到 [`crate::dec_surface::HARDWARE_FAULT_LIMIT`] 算硬件故障）。
    faults: FaultCounter,
    /// 测量用：读回累计用的时间。
    read_time: Duration,
}

impl std::fmt::Debug for D3d11Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("D3d11Decoder")
            .field("inner", &self.inner)
            .finish_non_exhaustive()
    }
}

// SAFETY: 里面的 `Rc`（缓冲占用表、DPB 里的帧）都只在这个结构里，没有克隆交给别的线程：`decode_nv12` 里解出的帧读回后就放掉，
// 不出这个结构；COM 对象按多线程套间创建、设备开了多线程保护。整个解码器一起移到解码线程，之后只在那一个线程上用（和 `MfDecoder` 一样）。
unsafe impl Send for D3d11Decoder {}

impl D3d11Decoder {
    /// 打开。
    ///
    /// # Errors
    /// 建不出设备，或显卡没有 H.264 解码（原因里写明）。
    pub fn open() -> Result<Self, String> {
        let on = |name: &str| std::env::var(name).is_ok_and(|v| v.trim() == "1");
        Ok(Self {
            inner: H264Decoder::new(D3d11Backend::open(
                on("PEERDESK_D3D11_SINGLE_TEXTURE"),
                on("PEERDESK_D3D11_PAD128"),
            )?),
            staging: StagingReader::new(ReadbackMode::Staging),
            #[cfg(feature = "soft")]
            snapshots: None,
            next_timestamp: 0,
            faults: FaultCounter::default(),
            read_time: Duration::ZERO,
        })
    }

    #[cfg(feature = "soft")]
    pub(crate) fn with_direct(mut self, status: crate::DirectStatus) -> Self {
        if matches!(
            status.state(),
            crate::DirectState::Trying | crate::DirectState::Active
        ) {
            crate::gl::dx::prepare();
            self.snapshots = Some(display::Pool::new(status));
        }
        self
    }

    /// 名称（日志、详情面板用）。
    #[must_use]
    pub fn name(&self) -> &'static str {
        #[cfg(feature = "soft")]
        if self.snapshots.is_some() {
            return "D3D11 硬件解码（尝试显卡直显，支持读回）";
        }
        "D3D11 硬件解码（自己的状态机，暂存纹理读回）"
    }

    /// 解一帧（Annex B，一整帧），交出 NV12。还没有画面时（等关键帧期间）`Ok(None)`。
    ///
    /// 出错分两类（归类规则和状态表见 `docs/research/P-win-d3d11-decoder.md`，代码在 [`classify`]）：
    /// [`HwError::Stream`]（丢帧、帧号缺口、这一帧没解成）：解码器留着，丢掉参考帧，调用方请求关键帧；
    /// [`HwError::Hardware`]（设备丢了、连续多帧解不出、B 帧等不支持的码流、读回失败）：换解码器。
    ///
    /// # Errors
    /// 见上。
    pub fn decode_classified(&mut self, data: &[u8]) -> Result<Option<Nv12>, HwError> {
        self.decode_with(data, Self::read_surface)
    }

    fn read_surface(&mut self, frame: &Surface, shown: (usize, usize)) -> Result<Nv12, HwError> {
        let started = Instant::now();
        let pixels = self
            .staging
            .read(&frame.texture, frame.subresource, shown)
            .map_err(|why| HwError::Hardware(format!("读回解出的画面失败：{why}")))?;
        self.read_time += started.elapsed();
        Ok(pixels)
    }

    #[cfg(feature = "soft")]
    pub(crate) fn display_picture(
        &mut self,
        data: &[u8],
        size: (u16, u16),
    ) -> Result<Option<peerdesk_core::frame::Picture>, HwError> {
        use peerdesk_core::frame::Picture as Output;
        let started = Instant::now();
        self.decode_with(data, |this, frame, shown| {
            if let Some(pool) = &mut this.snapshots {
                if !crate::gl::dx::prepared() {
                    // 延用原读回路径，不能等编译或丢掉首图，下帧再试。
                    return this
                        .read_surface(frame, shown)
                        .map(|p| Output::Nv12(p.into()));
                }
                if let Some(image) =
                    pool.snapshot(&frame.texture, frame.subresource, shown, size, started)
                {
                    return Ok(Output::Gpu(image));
                }
                // 三张快照仍被界面占用时，本帧直接读回，下一帧重新检查。
                // 只在永久回退后释放整个池，不等待界面，不复用未归还的纹理。
                if pool.disabled() {
                    this.snapshots = None;
                }
            }
            this.read_surface(frame, shown)
                .map(|p| Output::Nv12(p.into()))
        })
    }

    fn decode_with<T>(
        &mut self,
        data: &[u8],
        mut output: impl FnMut(&mut Self, &Surface, (usize, usize)) -> Result<T, HwError>,
    ) -> Result<Option<T>, HwError> {
        let timestamp = self.next_timestamp;
        self.next_timestamp += 1;
        let mut rest = data;
        let mut latest = None;
        // 输出缓冲暂时用完时：读回、还帧之后用没处理的那部分再试一次
        for attempt in 0..2 {
            let outcome = self.inner.decode(timestamp, rest);
            for decoded in outcome.frames {
                let shown = (
                    usize::try_from(decoded.display.0).unwrap_or(0),
                    usize::try_from(decoded.display.1).unwrap_or(0),
                );
                latest = Some(output(self, &decoded.frame, shown)?);
                self.faults.frame_ok();
            }
            let Some(error) = outcome.error else {
                return Ok(latest);
            };
            match classify(&error, &mut self.faults) {
                Verdict::Retry if attempt == 0 => {
                    rest = rest.get(outcome.consumed..).unwrap_or_default();
                }
                Verdict::Retry | Verdict::Wait => return Ok(latest),
                Verdict::AskKeyframe(why) => {
                    log::warn!("D3D11 解码：{why}；请求关键帧，等关键帧期间解码器留着");
                    return Err(HwError::Stream(why));
                }
                Verdict::FallBack(why) => return Err(HwError::Hardware(why)),
            }
        }
        Ok(latest)
    }

    /// 解一帧，交出 NV12（出错不分类，一律是字符串；测量用，产品走 [`Self::decode_classified`]）。
    ///
    /// # Errors
    /// 解码出错，或读回失败。
    pub fn decode_nv12(&mut self, data: &[u8]) -> Result<Option<Nv12>, String> {
        self.decode_classified(data).map_err(|e| e.to_string())
    }

    /// 解一帧，交出 RGB（`0x00RRGGBB`）；颜色在 CPU 上转（体检、测试用）。
    ///
    /// # Errors
    /// 同 [`Self::decode_nv12`]。
    pub fn decode(&mut self, data: &[u8]) -> Result<Option<(usize, usize, Vec<u32>)>, String> {
        Ok(self.decode_nv12(data)?.map(|nv12| {
            let (w, h) = (usize::from(nv12.width()), usize::from(nv12.height()));
            let (y, uv) = nv12.planes();
            let mut rgb = Vec::new();
            crate::color::nv12_to_rgb(y, uv, w, w, h, &mut rgb);
            (w, h, rgb)
        }))
    }

    /// 测量用：解码器不攒帧，没有“只问不送”的画面。
    ///
    /// # Errors
    /// 不会出错（和 `MfDecoder` 的接口对齐）。
    pub fn poll_nv12(&mut self) -> Result<Option<Nv12>, String> {
        Ok(None)
    }

    /// 测量用：不攒帧，没有要排空的。
    ///
    /// # Errors
    /// 不会出错（和 `MfDecoder` 的接口对齐）。
    pub fn drain(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// 测量用：取走读回累计用的时间。
    pub fn take_read_time(&mut self) -> Duration {
        std::mem::take(&mut self.read_time)
    }

    /// 测量用：取走读回里（等显卡拷完，CPU 拷出）两段各自累计的时间。
    pub fn take_read_split(&mut self) -> (Duration, Duration) {
        self.staging.take_split()
    }
}
