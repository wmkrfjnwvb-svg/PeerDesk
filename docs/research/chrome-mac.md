# Chrome 在 macOS 上怎么解码、显示、采集、编码，和 PeerDesk 对照（2026-11-29）

要解决的问题：产品负责人的 Intel Mac 控制 Windows（2240×1400 H.264），VideoToolbox 硬件解码加交给界面每帧 38–55 ms，
帧率封顶约 25 帧，每个操作多 40–70 ms。手机（高通 MediaCodec 直接解到 Surface）快得多。前因见 [M-mac-decode.md](M-mac-decode.md)。

读的源码（BSD-3，以后借用要在 `THIRD_PARTY_NOTICES.md` 注明；这次只分析，没拷代码）：

- Chromium `b620a43`：`media/gpu/mac/`、`ui/accelerated_widget_mac/`、`ui/gfx/mac/`、
  `gpu/command_buffer/service/shared_image/`、`components/viz/service/display/`、`content/browser/media/capture/`
- WebRTC `75c5724`：`sdk/objc/components/{video_codec,renderer/metal}/`、`modules/desktop_capture/mac/`
- 我们：分支 `capture-awake` 的 `0f2461e`；eframe/egui_glow 0.32.3、glutin 0.32.3 的源码（cargo 缓存里）

标记：**【核实】** = 这次读到了原文，给了 file:line；**【推断】** = 凭推理、记忆或没读到的代码，要实测或回原文核对。
估计的耗时一律是【推断】，以 Mac 实机日志为准。

注意：M-mac-decode 引的 `media/gpu/mac/vt_video_decode_accelerator_mac.cc` 在 b620a43 已经没有了【核实：目录里没有这个文件】，
现在的实现是 `video_toolbox_video_decoder.cc` + `video_toolbox_decompression_session_manager.mm` + `video_toolbox_frame_converter.cc`。

## 0. 先做的五件事（按对 38–55 ms 的作用排）

| # | 做什么 | 依据 | 预期（解码 + 交界面，每帧） | 建议 |
|---|---|---|---|---|
| 1 | 实机跑一次已经写好的 `PEERDESK_VT_NV12=1`（`420v` + IOSurface，回调只拷两个平面，显卡转颜色），过门槛就改成默认 | Chrome、WebRTC 都要原生 4:2:0（第 2 节）；去掉系统转 BGRA、CPU 上 6 遍整幅处理和 5 次 12.5 MB 分配 | 38–55 → 约 7–12 ms【推断】 | **现在做**：代码已在，只差一次实机对比 |
| 2 | **零拷贝显示**：解码回调只 retain `CVPixelBuffer`；界面在 GL 线程用 `CGLTexImageIOSurface2D` 把两个平面绑成 `GL_TEXTURE_RECTANGLE`（R8 / RG8），现有 BT.601 着色器改用 `sampler2DRect`；GL 栅栏过了才放缓冲 | Chrome 把 IOSurface 按平面导入成纹理或直接当 CALayer 内容，全程不碰 CPU（第 6 节）；手机的 MediaCodec→Surface 是同一思路 | 再省锁缓冲（可能含读回）、4.7 MB 拷贝、4.7 MB 上传：约 3–6 ms，CPU 不碰像素【推断】 | **现在做**：设计见第 8 节，和第 1 步一起上 macOS CI，第 1 步的数据作对照 |
| 3 | 解码器说明显式写 `EnableHardwareAcceleratedVideoDecoder = YES`；Intel 上不 Require、Apple 芯片上 Require（Require 失败再退 OpenH264），和 Chrome 一模一样；会话上试 `kVTDecompressionPropertyKey_RealTime` | Chrome（第 3 节）；我们现在传空，交给系统选 | 用上硬件时没变化；如果实机日志显示“否（软件解码）”，这是 2240×1400 从几十毫秒回到几毫秒的那一步 | **现在做**：几行，零风险 |
| 4 | 解码积压要反压：在解（排队 + 正在解）设上限，超了告诉被控端降帧率，不在控制端无界排队 | Chrome 最多 4 个在解（第 4 节）；我们无界队列，饱和时“收到→解码完”p50 87 ms、p90 242 ms | 饱和时去掉 40–200 ms 排队；不饱和时没变化 | **1、2 之后做**：之后解码不该再饱和，这是兜底（M-mac-decode 第 5 节第 6 步） |
| 5 | 会话容错：`VTDecompressionSessionCanAcceptFormatDescription` 能沿用就不重建；`kVTInvalidSessionErr`/`kVTVideoDecoderMalfunctionErr`（睡眠唤醒、切显卡）先重建会话、要关键帧、重试一次，再退 OpenH264 | Chrome（第 4、7 节）、WebRTC iOS（第 7 节）；我们任何错误都永久退软解 | 平时没变化；出错后不再永久掉到软解（2240×1400 软解 + CPU 转色会回到几十毫秒） | **之后做** |

不进前五：CALayer / `AVSampleBufferDisplayLayer` 叠加层（第 6、8 节，**以后**：要动窗口层级，收益要先量）；换 Metal/wgpu（**暂不**）；
异步解码（第 4 节，**以后**）；编码端 `DataRateLimits` 和低延迟码控能不能一起用（第 9 节，**要查**，不影响控制端）；采集（第 10 节，已和 Chrome 对齐，**不改**）。

## 1. 我们现在每帧走的路（摘要，细节见 M-mac-decode 第 1 节）

| 段 | 默认（BGRA） | `PEERDESK_VT_NV12=1` | 位置【核实】 |
|---|---|---|---|
| 建会话 | 解码器说明为空；输出属性只有 `BGRA` | 输出属性 `420v` + `kCVPixelBufferIOSurfacePropertiesKey: {}` | `crates/media/src/vt.rs:1563–1597` |
| 解一帧 | `VTDecompressionSessionDecodeFrame` flags 0（同步） | 同 | `vt.rs:1703–1713` |
| 回调 | 只读锁，逐像素 BGRA→`0x00RRGGBB`，新 `Vec`（12.5 MB） | 只读锁，两个平面按行拷进新 `Nv12`（4.7 MB） | `vt.rs:1209–1253`、`:1133–1163`、`:1185–1205` |
| 解码线程上 | 裁边复制、掩码、整幅 `clone` 进 `Picture::Rgb` | 需要裁边时再拷一次，否则 `Arc` 交出 | `media/src/lib.rs:378–406`、`:410–447` |
| 交界面 | `FrameSlot` 只留最新一幅，请求重绘 | 同 | `client/src/gui/session.rs:518–549`、`:587–593` |
| 界面线程 | `to_screen` 整幅复制、`to_color_image` 转 `Color32`、egui 每帧 `glTexImage2D` 整幅重分配上传 | `YuvView::set`，绘制回调里 `glTexSubImage2D` 上传两张纹理，着色器转 BT.601 | `gui/viewer.rs:254–286`、`gui/yuv.rs:54–101`、`media/src/gl.rs:130–171` |

界面栈：eframe 0.32，`Renderer::Glow`（`client/src/gui/app.rs:116–120`、`client/Cargo.toml:27`），macOS 上 glutin 走 CGL，
要的是 OpenGL 4.1 core（glutin `src/api/cgl/config.rs:96–110`），egui_glow 给 `#version 140`（`shader_version.rs:59–66`）【核实】。
**不是 wgpu、不是 Metal**，所以零拷贝要走 CGL 的 IOSurface 绑定（第 8 节）。

## 2. 解码会话：要什么像素格式、什么属性

**Chrome**【核实】`media/gpu/mac/video_toolbox_decompression_session_manager.mm`

- `:244–258` 按位深和色度采样选格式，8 位 4:2:0 是 `kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange`（`420v`）；
  `:263–282` 码流是全范围时换成 `420f`（`video_toolbox_video_decoder.cc:378–382`：“Match the output pixel format range to the resolved color space so VideoToolbox does not rescale code values”）。
- `:310–311` 输出属性**只有像素格式一项**：
  ```objc
  NSDictionary* image_config =
      @{CFToNSPtrCast(kCVPixelBufferPixelFormatTypeKey) : @(pixel_format)};
  ```
  没给 IOSurface 键、没给 Metal/OpenGL 兼容键。但下游一定要 IOSurface：`video_toolbox_frame_converter.cc:142–147`
  直接 `CVPixelBufferGetIOSurface(image)` 包成显存句柄、`IOSurfaceGetPixelFormat` 取格式。
  【推断】要的是解码器原生格式时，VideoToolbox 交出的就是硬件解码器自己的 IOSurface 缓冲；只有要转格式时才分配到别处（这和 WWDC14 513 一致，见 M-mac-decode 第 3 节）。
- `:284–308` 有个默认关闭的开关，改要压缩像素格式（`kCVPixelFormatType_Lossless_420YpCbCr8BiPlanarVideoRange`），省显存带宽；CPU 读不了，对我们没用。

**WebRTC**【核实】`sdk/objc/components/video_codec/RTCVideoDecoderH264.mm:241–262`

```objc
#elif defined(WEBRTC_MAC) && !defined(WEBRTC_ARCH_ARM64)
    (NSString *)kCVPixelBufferOpenGLCompatibilityKey : @(YES),
#endif
    (NSString *)kCVPixelBufferIOSurfacePropertiesKey : @{},
    (NSString *)kCVPixelBufferPixelFormatTypeKey :
        @(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange),
```

注释：“The intent here is to pass the pixel buffers directly so we avoid a texture upload later during rendering.”
Intel Mac 上额外要 OpenGL 兼容；要全范围 `420f`（它的编码端是全范围）。

**我们**【核实】：默认 `BGRA`、无 IOSurface（`vt.rs:1574–1578` 的 else 分支）；NV12 选项 `420v` + IOSurface 空字典（`vt.rs:1563–1577`），没有 OpenGL 兼容键。

**差别**：默认路径要的是解码器不原生输出的 BGRA，系统得多转一遍、写进普通内存；Chrome 和 WebRTC 都要原生 4:2:0。
我们的编码端是 BT.601 有限范围（被控端），所以选 `420v` 对（WebRTC 的 `420f` 是因为它自己按全范围编）。

**对 38–55 ms 的作用**：NV12 路径去掉第 4 步的转格式 + 12.5 MB 写、第 5–8 步和 10–12 步（M-mac-decode 第 1 节），
估计解码 + 交界面降到 7–12 ms【推断】。

**建议**：**现在做**——实机对比后把 NV12 改成默认；零拷贝（第 8 节）要再加 `kCVPixelBufferOpenGLCompatibilityKey: YES`（照 WebRTC 的 Intel Mac 做法），
保证缓冲能绑成 GL 纹理。

## 3. 硬件解码怎么要：Intel 和 Apple 芯片不一样

**Chrome**【核实】

- 解码器说明（`video_toolbox_decompression_session_manager.mm:206–218`）：
  ```objc
  kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder : @YES,
  kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder :
      !session_metadata.allow_software_decoding ? @YES : @NO
  ```
- H.264 在 Intel 上允许系统软解，Apple 芯片上必须硬解（`video_toolbox_h264_accelerator.cc:174–181`）：
  ```cpp
  #if defined(ARCH_CPU_X86_FAMILY)
      // Allow software decoding on Intel hardware where the cutoff is around
      // 480p and breaks tests.
      /*allow_software_decoding=*/true,
  #else
      /*allow_software_decoding=*/false,
  ```
- 能力声明前先问系统 `VTIsHardwareDecodeSupported(kCMVideoCodecType_H264)`（`video_toolbox_video_decoder.cc:44–46`），
  H.264 声明的尺寸上限 4096×4096，x86 下限 16×16（`:470–490`）。

**我们**【核实】：`VTDecompressionSessionCreate` 的解码器说明传空（`vt.rs:1588–1595` 第三个参数），由系统选；
建会话后查 `UsingHardwareAcceleratedVideoDecoder` 写日志（`vt.rs:1517–1541`，和 Chrome 的统计一样）。

**差别**：Chrome 显式允许硬件；Apple 芯片上不许悄悄落到软解。我们没写，【推断】macOS 新版本空说明时也会用硬件，但没有文档保证，
2240×1400 落到系统软解就是几十毫秒。

**对 38–55 ms 的作用**：如果实机日志是“是”，没作用；如果是“否”，这一项就是大头。

**建议**：**现在做**。照 Chrome 写：`Enable = YES`；`cfg(target_arch = "aarch64")` 时再加 `Require = YES`，建不了会话按现在的逻辑退 OpenH264 并写明原因
（不静默降级）。另外【推断】`kVTDecompressionPropertyKey_RealTime = YES`（WebRTC 只在 iOS 上设，`RTCVideoDecoderH264.mm:286–292`）
可能让系统给解码线程实时优先级，设上并看分段日志有没有变化，不变就留着（无害）。

## 4. 同步还是异步、输出队列、最多几个在解

**Chrome**【核实】

- 异步解码（`video_toolbox_decompression_session.cc:116–121`）：
  ```cpp
  VTDecodeFrameFlags decode_flags =
      kVTDecodeFrame_EnableAsynchronousDecompression;
  ```
  回调可能在任意线程，它只 retain 图像然后投递回自己的序列（`:131–141`、`:24–27`）。
- 最多 4 个在解（`video_toolbox_video_decoder.cc:106–110`，“This is kMaxVideoFrames”），解码完成、转换完成才放回调（`:328–338`）。
- 输出队列只为了按显示顺序交帧（`video_toolbox_output_queue.cc:68–84`，B 帧重排）。
- 格式变了先问会话能不能接着用（`video_toolbox_decompression_session_manager.mm:157–170`）：
  ```objc
  if (decompression_session_->CanAcceptFormat(format)) {
      active_format_.reset(format, base::scoped_policy::RETAIN);
  } else { ... draining_ = true; ... DestroySession(); }
  ```
  `CanAcceptFormat` 就是 `VTDecompressionSessionCanAcceptFormatDescription`（`video_toolbox_decompression_session.cc:101–108`）；
  只有 SPS 变了、或关键帧上 PPS 变了才新建格式描述，非 IDR 帧只改 PPS 的放在码流里（`video_toolbox_h264_accelerator.cc:140–150`）。

**WebRTC**【核实】：也是 `kVTDecodeFrame_EnableAsynchronousDecompression`（`RTCVideoDecoderH264.mm:178–188`）；
格式描述不相等就整个重建会话（`:144–157`）。

**我们**【核实】：flags 0，同步，回调在返回前跑完（`vt.rs:1703–1713`）；SPS 或 PPS 字节变了就重建（`vt.rs:1643–1652`）；
解码线程前面是无界 `std::sync::mpsc::channel`（`net/src/controller.rs:290–292`），没有在解上限。

**差别和作用**：

- 同步 vs 异步：我们没有 B 帧、一次一帧，异步只是让解码线程在硬件解码时去准备下一个样本。修完第 1、2 步、硬件解码只剩几毫秒时，
  对延迟几乎没作用【推断】。**以后**：只有日志显示解码线程大部分时间在等硬件（分段日志里 b ≪ a）且帧率上不去时才做。
- 在解上限：现在解码一慢，任务在无界队列里排，操作延迟跟着涨（M-mac-decode 第 2 节）。**1、2 之后做**：队列满了不再入队，
  改为请求关键帧、告诉被控端降帧率（P 帧不能跳）。
- 少重建：每次连接开头 1120×700 → 2240×1400 是真换尺寸，【推断】`CanAccept` 多半返回否，省不了这两次；省的是同尺寸 SPS 字节变化
  （例如被控端重开编码器）的重建，每次省一个 50–100 ms 的慢关键帧。**之后做**。

## 5. 帧怎么不拷贝地交下去，缓冲留多久

**Chrome**【核实】`media/gpu/mac/video_toolbox_frame_converter.cc`

- `:142–147` 把 `CVPixelBuffer` 的 IOSurface 包成 `GpuMemoryBufferHandle`，`:186–189` 建 SharedImage；用途 `:42–46`
  含 `SHARED_IMAGE_USAGE_SCANOUT`（可以直接当叠加层）和 `DISPLAY_READ`（可以被合成器当纹理读）。
- 缓冲留到显卡读完（`:197–201`、`:217–219`、`:245–247`）：
  ```cpp
  // |image| must be retained until after the release sync token passes.
  ...
  // Releasing |image| must happen after command buffer commands are complete
  // (not just submitted).
  frame->metadata().read_lock_fences_enabled = true;
  ```
- 颜色：VT 缓冲上读不出色彩空间时，去掉 SCANOUT，强制自己合成（`:176–184`，“Chrome and macOS do not agree on the color space”）；
  码流和配置都没有色彩信息时默认 BT.709 有限范围（`video_toolbox_video_decoder.cc:360–369`）。
- `IOSurfaceIsInUse()` 对包在 `CVPixelBuffer` 里的 IOSurface 永远为真，Chrome 不拿它判断能不能复用（`iosurface_image_backing.mm:672–683`）。

**我们**【核实】：回调里锁住、拷出、解锁，回调返回后缓冲就还给 VT（`vt.rs:1233–1252`）；`Picture` 只有内存里的 `Rgb`/`Nv12`
（`core/src/frame.rs:274–290`）。采集端已经有“持有 `CVPixelBuffer` 的显卡画面”这个类型（`GpuFrame` + `GpuHandle::CvPixelBuffer`，
`frame.rs:76–89`、`:138–152`；macOS 实现 `platform/src/macos.rs:657–741`），解码端还没用上。

**差别**：Chrome 把解码器的缓冲本身一路交到合成器，按显卡栅栏放；我们在回调里就拷走。

**对 38–55 ms 的作用**：拷贝本身在 NV12 路径里只剩一遍 4.7 MB，但锁 IOSurface 可能要等显卡、【推断】在 Intel 核显的分块（tiled）表面上
还可能触发一次去分块的读回——新加的分段日志里“锁缓冲 c ms”会量出来。零拷贝把锁、拷、上传三样一起去掉。

**建议**：**现在做**（第 8 节）。缓冲的保留规则照 Chrome：画过它的那一帧的 GL 栅栏过了才放；不要用 `IOSurfaceIsInUse`。

## 6. 显示：Chrome 怎么把 IOSurface 画上屏，CPU 零拷贝

Chrome 有三条路，都不经过 CPU【核实】：

1. **CALayer 叠加层**（首选）：`ui/accelerated_widget_mac/ca_renderer_layer_tree.mm:1433`
   ```objc
   case CALayerType::kDefault:
     if (io_surface_) {
       ca_layer_.contents = (__bridge id)io_surface_.get();
   ```
   视频帧在 viz 里作为叠加层候选（`components/viz/service/display/ca_layer_overlay.cc:413–443` `FromTextureQuad`，
   先问 `IsOverlayCandidate`；【推断】解码出的 SharedImage 带 SCANOUT 用途，所以是候选），整棵 CALayer 树交给系统窗口服务器合成：YUV→RGB、缩放都在窗口服务器里做，Chrome 自己的 GL/Metal 帧里根本不画这个视频。
   【推断】NV12 的 IOSurface 可以直接当 `CALayer.contents`（Chrome 依赖这一点）；全屏时窗口服务器可能直接扫描输出。
   例外：页面在被录屏时关掉这条路（`ca_layer_overlay.cc:674–681`，“The CARenderer is disabled when video capture is enabled”）。
2. **`AVSampleBufferDisplayLayer`**（全屏低功耗）：`ca_renderer_layer_tree.mm:220–296` 把 `CVPixelBuffer` 包成 `CMSampleBuffer`、
   打上 `kCMSampleAttachmentKey_DisplayImmediately`（`:264–267`）入队；非全屏时降回普通 CALayer，因为它“is not updated with the CATransaction”，
   视频会和页面其他部分错位（`:1118–1127`）。
3. **当纹理合成**（不能做叠加层时）：IOSurface **按平面**各绑一张纹理（`gpu/command_buffer/service/shared_image/iosurface_image_backing.mm:1745–1790`，
   每个平面一个 `ScopedEGLSurfaceIOSurface`，`BindTexImage()`）。【推断】ANGLE 内部 GL 后端用 `CGLTexImageIOSurface2D`、Metal 后端用
   `newTextureWithDescriptor:iosurface:plane:`（`third_party/angle` 没检出，没读到）。

**WebRTC**【核实】：macOS 的 `RTCMTLNSVideoView` 用 I420 渲染器，每帧 `[frame newI420VideoFrame]` 在 CPU 上转出来
（`sdk/objc/components/renderer/metal/RTCMTLNSVideoView.m:67`、`:120`）——**macOS 上 WebRTC 不是零拷贝，不能当参照**。
零拷贝的 `RTCMTLNV12Renderer` 只用在 iOS 的 `RTCMTLVideoView`（`UIView`，`RTCMTLVideoView.h:28`、`.m:166–186`）：
```objc
CVMetalTextureCacheCreateTextureFromImage(kCFAllocatorDefault, _textureCache, pixelBuffer, nil,
                                          MTLPixelFormatR8Unorm, lumaWidth, lumaHeight, 0, &outTexture);
... MTLPixelFormatRG8Unorm, lumaWidth / 2, lumaHeight / 2, 1, &outTexture);
```
（`RTCMTLNV12Renderer.mm:127–165`）。它拿到 `MTLTexture` 后马上 `CVBufferRelease(outTexture)`（`:147–148`、`:165`），
【推断】这在显卡还没读完时就放了纹理缓存项，有被复用的风险，我们别照抄。

**我们**【核实】：NV12 路径每帧 `glTexSubImage2D` 上传两个平面（`media/src/gl.rs:130–171`）；RGB 路径交 egui 纹理，egui_glow 每帧 `glTexImage2D`
（`egui_glow painter.rs:588–624`）。

**差别**：Chrome 的视频像素从解码器到屏幕不经过 CPU 内存；我们至少一次拷贝加一次上传（NV12）或七遍（BGRA）。

**对 38–55 ms 的作用**：第 2 种做法（纹理绑定）省掉的是锁 + 拷贝 + 上传，约 3–6 ms【推断】；第 1 种（叠加层）再省掉显卡上画视频那一遍，
主要省电和内存带宽，延迟上多半差不多【推断】。

**建议**：纹理绑定**现在做**（我们的栈是 GL，第 8 节方案 A）；CALayer 叠加层**以后**（方案 B，要先解决 egui 界面压在视频上的层级和同步）。

## 7. 出错和回退

**Chrome**【核实】：任何 `VTDecompressionSessionDecodeFrame`、输出回调出错都整体报错（`video_toolbox_decompression_session_manager.mm:351–356`、
`video_toolbox_video_decoder.cc:297–306`），由上层的解码器选择换别的解码器【推断：上层代码没读】。丢帧（`kVTDecodeInfo_FrameDropped`）不算错（`manager.mm:358–359`）。
不是 IDR 的第一帧打 `kCMSampleBufferAttachmentKey_ResetDecoderBeforeDecoding`（苹果建议，`video_toolbox_h264_accelerator.cc:164–171`）。

**WebRTC**【核实】（iOS）：`kVTInvalidSessionErr` 或 `kVTVideoDecoderMalfunctionErr` 时重建会话、同一帧重试一次（`RTCVideoDecoderH264.mm:190–205`）。

**我们**【核实】：任何硬件解码错误都写一条警告、永久改用 OpenH264（`media/src/lib.rs:396–400`、`:433–437`）。

**差别和作用**：Mac 睡眠唤醒、双显卡切换后，【推断】VT 会话会失效（`kVTInvalidSessionErr`），我们会从此在 CPU 上解 2240×1400，
再加 CPU 转颜色——又回到几十毫秒，而且直到重启都不恢复。

**建议**：**之后做**（前五第 5 项）。显式状态机：`失效 → 重建会话 → 等关键帧（向被控端要）→ 成功回到硬件 / 再失败才退软件`，每步写日志、有时限。

## 8. 零拷贝的解码 → 显示：在我们的栈上怎么做

三种做法：

| 方案 | 做法 | CPU 像素拷贝 | 改动 | 结论 |
|---|---|---|---|---|
| A. GL 绑定 IOSurface | 现在的 glow 绘制回调里，`CGLTexImageIOSurface2D` 把两个平面绑成矩形纹理，BT.601 着色器照旧 | 0 | 媒体层一个新的系统胶水文件 + `Picture` 加一种 + `YuvView` 加一个分支 | **现在做** |
| B. CALayer / `AVSampleBufferDisplayLayer` | 在 winit 的 `NSView` 上加子层，`contents = IOSurface`；egui 画在上面 | 0，显卡上也不画视频 | 要让 GL 表面透明并压在视频层上，工具条和视频要同步，颜色要打 BT.601 标签 | **以后**，A 有数据后看值不值 |
| C. Metal | 换 `eframe::Renderer::Wgpu`，`CVMetalTextureCacheCreateTextureFromImage`（R8Unorm/RG8Unorm，同 WebRTC iOS），经 `wgpu::hal` 导入 | 0 | 换整个界面渲染器，截图测试、字体都要重验；`client/Cargo.toml:18–26` 已写明暂不升级 egui | **暂不**，升级 egui 时再评估 |

### 方案 A 的设计

**1. 解码器（`crates/media/src/vt.rs`，已有的系统胶水文件）**

- 输出属性：`kCVPixelBufferPixelFormatTypeKey: '420v'`、`kCVPixelBufferIOSurfacePropertiesKey: {}`、
  `kCVPixelBufferOpenGLCompatibilityKey: true`（WebRTC Intel Mac 的做法）。解码器说明见第 3 节。
- 回调不锁、不拷：`CFRetain(image)` 放进槽里（`Output::Surface(VtImage)`）。`VtImage` 持有 `CVPixelBufferRef`，`Drop` 里 `CFRelease`；
  `Send + Sync` 的理由和 `MacFrame`（`platform/src/macos.rs:671–675`）一样：CF 引用计数线程安全，解码器交出后不再写它。
- `VtImage` 实现已有的 `GpuFrame`：`size()`、`handle() -> GpuHandle::CvPixelBuffer`、`read_nv12()`（锁住按行拷，给软件路径、截图检查、测试用，
  代码可以和 `MacFrame::read_nv12` 合成一份）。
- `HardwareDecoder` 加 `decode_surface()` / `gives_surface()`；`AutoH264Decoder::decode_picture` 优先走它。**裁边不拷贝**：交出缓冲尺寸 W×H
  和帧头的可见尺寸 w×h，着色器只采前 w×h。

**2. 画面类型（`crates/core/src/frame.rs`）**

- `Picture` 加 `Gpu { frame: Arc<dyn GpuFrame>, width: u16, height: u16 }`（可见尺寸）；`to_screen()` 走 `read_nv12` + `nv12_to_rgb`，只给测试和截图检查。
- 会话、`FrameSlot`、统计照旧（只多一个 `Arc`）。`FrameSlot` 只留最新一幅，被替换掉的缓冲马上还给 VT。

**3. 显示（新文件 `crates/media/src/gl_iosurface.rs`，`#[cfg(target_os = "macos")]`，系统胶水，`unsafe` 每处写 `// SAFETY:`，加进 `scripts/coverage.sh` 的排除并写理由）**

- 接口（【推断：签名凭记忆，写代码时对 SDK 头文件 `OpenGL/CGLIOSurface.h` 核对】）：
  ```rust
  #[link(name = "OpenGL", kind = "framework")]
  extern "C" {
      fn CGLGetCurrentContext() -> *mut c_void;
      fn CGLTexImageIOSurface2D(ctx: *mut c_void, target: u32, internal_format: u32,
          width: i32, height: i32, format: u32, ty: u32, surface: *const c_void, plane: u32) -> i32; // kCGLNoError = 0
  }
  // CoreVideo：CVPixelBufferGetIOSurface（vt.rs:167 已声明）、CVPixelBufferGetWidthOfPlane / GetHeightOfPlane
  ```
- 每来一帧（在 egui_glow 绘制回调里，GL 上下文是当前的）：
  ```text
  ctx  = CGLGetCurrentContext()
  surf = CVPixelBufferGetIOSurface(pb)                  // 空 → 这帧走 read_nv12 + Nv12Renderer，日志写一次原因
  bind TEXTURE_RECTANGLE y;  CGLTexImageIOSurface2D(ctx, TEXTURE_RECTANGLE, R8,  W,   H,   RED, UNSIGNED_BYTE, surf, 0)
  bind TEXTURE_RECTANGLE uv; CGLTexImageIOSurface2D(ctx, TEXTURE_RECTANGLE, RG8, W/2, H/2, RG,  UNSIGNED_BYTE, surf, 1)
  ```
  这只是“绑定”，不拷贝；纹理参数 `LINEAR`、`CLAMP_TO_EDGE`（矩形纹理不能 `REPEAT`、没有 mipmap）。常量 glow 都有（`glow::TEXTURE_RECTANGLE` 等）。
- 着色器：和 `gl.rs:26–42` 同一套 BT.601 有限范围系数，只换采样器（GLSL 1.40 自带 `sampler2DRect`，坐标是像素）：
  ```glsl
  uniform sampler2DRect u_y;
  uniform sampler2DRect u_uv;
  uniform vec2 u_visible;            // 可见宽高（像素），裁掉对齐多出的边
  in vec2 v_uv;
  out vec4 out_color;
  void main() {
      vec2 p = v_uv * u_visible;
      float y = 1.1640625 * (texture(u_y, p).r - 0.0627451);
      vec2 c = texture(u_uv, p * 0.5).rg - vec2(0.5019608);
      out_color = vec4(y + 1.59765625 * c.y, y - 0.390625 * c.x - 0.8125 * c.y, y + 2.015625 * c.x, 1.0);
  }
  ```
- **缓冲保留**（照 Chrome 第 5 节）：画完插 `glFenceSync(SYNC_GPU_COMMANDS_COMPLETE)`，把（栅栏, 缓冲）放进队列；每次绘制先
  `glClientWaitSync(fence, 0, 0)`（不等）把已过的放掉。队列超过 3 个说明显卡卡住了，写日志。这段簿记写成不依赖系统的纯 Rust 状态机放在可测的模块里，
  覆盖率照常算，系统调用只留在胶水文件。
- 回退链（每一级写明原因，不静默）：绑定失败 → `read_nv12` + 现有 `Nv12Renderer`（一次拷贝）→ GL 太老 → CPU 转颜色（现有）。

**4. 双显卡**

- 【核实】glutin 要像素格式时带 `NSOpenGLPFAAllowOfflineRenderers`（`glutin src/api/cgl/config.rs:38–39`），`Info.plist` 有
  `NSSupportsAutomaticGraphicsSwitching = true`（`packaging/macos/Info.plist:31–32`），所以界面可以留在核显上。
- 【推断】VT 的 H.264 在 Intel 核显（Quick Sync）上解；界面要是在独显上，绑定照样能用，但驱动会在两块卡之间搬 IOSurface。
  启动和开显卡显示时已写 `GL_RENDERER`（`app.rs:125–127`、`yuv.rs:73–77`），零拷贝的日志里再写一次，看到独显就查是谁把整个进程切过去了
  （M-mac-decode 第 3 节候选 a：当过被控端以后）。

**5. 量什么、门槛**

- 每 5 秒一行：绑定次数和平均 µs、持有的缓冲数、栅栏最长等多久、回退次数和原因；“解码 ms”应当只剩 `DecodeFrame` 本身。
- 实机门槛（同一台 Windows、同样窗口，和第 1 步的 NV12 拷贝路径、默认 BGRA 路径各跑 2–3 分钟）：解码 + 交界面 p50 ≤ 8 ms、
  界面换上的帧数跟得上解码帧数、颜色和 OpenH264 路径一致（肉眼 + `macos_videotoolbox_hands_nv12` 那样逐字节比 `read_nv12`）。
- 预期【推断】：BGRA 38–55 ms → NV12 拷贝 7–12 ms → 零拷贝 3–6 ms（剩下的基本是硬件解码本身）。CPU 每帧少碰 30–60 MB 内存。

### 方案 B 以后要解决的（记下，不现在做）

- 层级：egui 的工具条、提示压在视频上面。`NSOpenGLContext` 的表面默认不透明，要么让 GL 表面透明并排在视频层之上，要么把视频层放在上面、
  工具条另做一层；两者的更新要同步（Chrome 正是因为 `AVSampleBufferDisplayLayer` 不跟 `CATransaction` 走才在非全屏时不用它，第 6 节）。
- 颜色：要给缓冲打 `kCVImageBufferYCbCrMatrixKey = ITU_R_601_4` 等标签，否则窗口服务器【推断】按 BT.709 转，偏色（Chrome 遇到色彩空间不明时干脆不走叠加层，第 5 节）。
- 好处：视频不经过我们的 GL 帧，全屏时可能直接扫描输出，省电；这是 Mac 上最接近“MediaCodec 解到 Surface”（`frame.rs:282–289` 的 `Picture::Presented`）的做法。

## 9. 编码（Mac 当被控端）：Chrome 和我们

| 项 | Chrome `vt_video_encode_accelerator_mac.mm`【核实】 | WebRTC `RTCVideoEncoderH264.mm`（macOS）【核实】 | 我们 `vt.rs`【核实】 |
|---|---|---|---|
| 硬件 | 要求硬件时 `Require = YES`，否则 `NO`（`:486–505`） | 只 `Enable = YES`（`:703–710`） | `Require = YES`（`:635–639`），没有就退 OpenH264 |
| 低延迟码控 | `EnableLowLatencyRateControl`，条件是要低延迟且 H.264（`:518–529`） | **不设** | 设，打不开退普通模式（`:640–646`、`:605–622`） |
| 实时 | `RealTime = require_low_delay`（`:1794–1800`） | `RealTime = true`（`:747–749`） | `true`（`:683`） |
| 不重排帧 | `AllowFrameReordering = false`（`:1801–1806`） | 同（`:753–755`） | 同（`:695–699`） |
| 关键帧间隔 | 7200 帧、240 秒（`:1833–1851`） | 同（`:766–771`） | 同（`:710–722`） |
| 最多攒几帧 | `MaxFrameDelayCount = 3`（`:97`、`:1857–1871`） | 注释掉了（`:757–763`） | 不设（低延迟模式下实测编完就交，`:700–709`、`:530–532`） |
| 码率 | `AverageBitRate`；**故意不设 `DataRateLimits`**（`:1484–1497`：“it is NOT compatible with EnableLowLatencyRateControl even though this fact is not documented”） | `AverageBitRate` + `DataRateLimits` 每秒 1.5 倍（`:806–821`） | `AverageBitRate`（变化 <10% 不改）+ `DataRateLimits` 两对：每秒 1.5 倍、100 ms 大帧规则（`:756–794`） |
| 每帧 QP | 外部码控模式下 `kVTEncodeFrameOptionKey_BaseFrameQP`（只在低延迟会话里可用，`:290–299`、`:1357–1365`） | — | `MinAllowedFrameQP`（macOS 13+，`:828–833`） |
| 强制关键帧 | `kVTEncodeFrameOptionKey_ForceKeyFrame`（`:1353–1355`） | 同（`:527`） | 同（`:924–929`） |
| 时间戳 | 按设定帧率造单调时间戳（`:1366–1377`） | 帧的真实时间（毫秒，`:524`） | `CMTimeMake(帧号, fps)`（`:931`），同 Chrome 的思路 |
| 输入 | 建会话时给源缓冲属性（格式、宽高，`:455–468`）；显存帧直接交 | 带 IOSurface/GL 兼容的源属性（`:690–700`） | 源属性传空；ScreenCaptureKit 的显存帧直接交（`encode_image`，`:1002–1011`） |

**差别**：

- `VtOptions::DEFAULT` 的注释写“和 WebRTC 一样的设置”（`vt.rs:394`），但 WebRTC 75c5724 在 macOS 上不开低延迟码控；一样的是 Chrome。下次改这个文件时顺手改注释。
- 我们在低延迟会话上设 `DataRateLimits`，Chrome 说两者不兼容（未写进苹果文档）。我们有 `limits_status` 日志（`vt.rs:786–793`）和测试
  `vt_keyframe_under_rate_limits`，但“设上了（返回 0）”不等于“生效了”。

**对 38–55 ms 的作用**：没有（这是被控端）。

**建议**：**要查**（不急）：翻 macOS CI 和 `hw-check` 的数据，看低延迟模式下关键帧大小是否真的受 100 ms 规则限制；不受的话，大帧规则改用
`MinAllowedFrameQP`/`BaseFrameQP` 管（后者 Chrome 已在用）。其余设置和 Chrome 一致，**不改**。

## 10. 采集（Mac 当被控端）：ScreenCaptureKit 配置

| 项 | Chrome `screen_capture_kit_device_mac.mm`【核实】 | WebRTC `screen_capturer_sck.mm`【核实】 | 我们 `platform/src/macos.rs`【核实】 |
|---|---|---|---|
| 像素格式 | `420v`（`:263`） | `kCVPixelFormatType_32BGRA`（`:531`，它后面是 CPU 路径） | `420v`（`:488`） |
| 色彩 | sRGB（`:268`），矩阵不设，帧标 REC709（`io_surface_capture_device_base_mac.cc:69`） | sRGB（`:532`） | sRGB + BT.601 矩阵（`:489–494`），和全链路一致 |
| 尺寸、缩放 | 偶数的目标尺寸、`destinationRect` 留黑边、`scalesToFit = NO`（`:261–266`、`io_surface_capture_device_base_mac.cc:75–117`） | 内容尺寸 × 点像素比（`:542–549`），`captureResolution = Nominal`（`:534`） | 编码尺寸（偶数），宽高比和屏幕一致（`:486–487`）；运行中 `updateConfiguration` 改（`:637–650`） |
| 帧率 | `minimumFrameInterval`（`:269–271`） | 同，没上限时为 0（`:535–537`） | `CMTime(1, fps)`（`:496`） |
| 队列深度 | 不设（默认 3） | 不设 | 6（`:71–74`，理由在注释：我们同时持有最新帧、会话中、编码中各一块） |
| 光标 | 画进画面（`:267`） | 可选（`:533`） | 不画（`:495`），光标另传 |
| 回调队列 | 主线程队列（`:444`） | — | 专用串行队列（`:538`），不和界面抢 |
| 帧状态 | 没有图像缓冲就跳过（`:211–213`），检查各平面地址（`:238–244`） | 收 `Complete` 和 `Started`（`:604–608`） | 只收 `Complete`（`:519–522`） |
| 交给编码 | `ScopedInUseIOSurface` 包成显存句柄，不拷贝（`:236–249`、`io_surface_capture_device_base_mac.cc:57–73`） | 锁 IOSurface 包成 CPU 帧 | `Frame::Gpu`，`encode_image` 直接交 VT（`:608–635`） |
| 脏区域 | 不用 | 用 `SCStreamFrameInfoDirtyRects` 判断要不要出帧（`:644`、`:676–700`） | 不读（macOS 上没有用到脏区域） |

另：Chromium `media/capture/video/mac/` 这一版只剩 DeckLink、UVC 和统计（目录【核实】），屏幕采集在 `content/browser/media/capture/`。

**差别和作用**：格式、零拷贝交编码器都和 Chrome 一致；对控制端 38–55 ms **没有作用**。

**建议**：**不改**。以后可以读 `SCStreamFrameInfoDirtyRects` 给编码器的变化面积用（省被控端 CPU，不影响延迟）；`Started` 状态的帧要不要收，
等有“开头第一帧来得晚”的数据再说。

## 11. 没核实、要再查的

- ANGLE、Dawn 里把 IOSurface 平面变成 GL/Metal 纹理的具体调用（`third_party/` 没检出）。
- `CGLTexImageIOSurface2D` 的签名和它对 `420v` 平面的支持：凭记忆，写代码前对 macOS SDK 头文件核对，并在 macOS CI 上先跑一个只绑定不显示的测试。
- 要 `420v` 不给 IOSurface 键时 VT 是否一定交 IOSurface（Chrome 依赖这一点，我们的 NV12 选项反正给了键）。
- Intel 核显上锁 IOSurface 是否触发去分块读回：看 NV12 实机日志里的“锁缓冲”。
- 空解码器说明在这台 Mac 上是不是硬件解码：看实机日志里的“硬件解码：是/否”。
- Moonlight-qt 的 `vt_metal.mm`（M-mac-decode 第 4 节引过）这次没重读。
