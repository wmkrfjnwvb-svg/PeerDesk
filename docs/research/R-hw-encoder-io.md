# 硬件视频编码器的输入和参数：各家要什么、怎么零拷贝喂、远程桌面怎么配（以及我们的差距）

> 2026-12-05。读原文：NVENC 头文件和编程指南、AMF 头文件和文档、oneVPL 头文件和 Intel 功能表、libva 头文件、苹果 VideoToolbox 文档页、
> 安卓 MediaCodec 文档、微软文档源文件，以及 Sunshine、OBS、Moonlight、WebRTC 的源码（GPL 的只读事实，没抄代码）。
> 标记：**[已核实]** 读过原文（给出文件和行，行号是 2026-12-05 取的上游 master）；**[未核实]** 没读到原文，只是推断或二手说法，落地前要测。
> Chromium 的 MF 编码器、厂商怪癖、黑名单、回退、测试由另一份报告管，这里只在回答问题时提到。
>
> **先说一个和任务描述不一致的事实**：这个工作区（`mf-texture-v1`）里 BGRA→NV12 **不是自己的着色器**，是 `ID3D11VideoProcessor`
> （`crates/platform/src/wingpu.rs:2-3` 头注释；`:139` `Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED`；`:292` `VideoProcessorBlt`）。
> 整个 `crates` 里没有 `CreatePixelShader` / `CreateComputeShader` / `D3DCompile`（grep 过）。下面按实际代码写。

## 1. 结论

1. **所有硬件编码器的“母语”输入都是 NV12（4:2:0 半平面）**。NVENC、AMF、QSV、VideoToolbox、VA-API、Vulkan Video、MediaCodec 都能直接吃，
   MF 的硬件 MFT 也以 NV12 为准。我们现在的 BGRA→NV12→编码器这条线方向对，不用改格式。
2. **NVENC、AMF、QSV 的原生接口都接受 RGB 输入并在内部转颜色**，但只有 AMF 把矩阵和范围做成了可设的属性（601/709/2020/JPEG、全范围）。
   NVENC 的 ARGB→YUV 用哪个矩阵、什么范围，官方文档没写，2024 年论坛有人问到现在没人答。**不要依赖编码器内部转换**，自己转、自己在码流里标。
3. **零拷贝的资源类型因 OS 而异**：Windows 上 NVENC/AMF/QSV 都收 D3D11 纹理；NVENC 的 OpenGL 纹理输入**只在 Linux**
   （编程指南 3.1.1.6）；QSV 的表面类型里**没有 GL**。所以 **Windows 上用 GL 喂编码器没有道理**，D3D11 是唯一一等公民。
   Linux 上 GL→EGL→dmabuf→VA-API 是业内（Sunshine）做法；Android 是 GL→MediaCodec 输入 Surface；macOS 是 IOSurface 的 CVPixelBuffer。
4. **转换最快的路径**：Windows 上 Sunshine 用自己的像素着色器直接渲染进 NVENC 输入纹理（Y 平面和 UV 平面各画一遍），没有 VideoProcessor、没有额外拷贝；
   macOS 让 ScreenCaptureKit 直接出 420v（我们已经这么做）；Linux 上用 GL 着色器或 VA-API VPP（VPP 可以显式指定色彩标准、范围、色度位置）。
   我们的 VideoProcessor 在 2240×1400 上 0.58 ms，已经接近内存带宽下限，**转换不是瓶颈，编码器 9.7 ms 才是**。
5. **远程桌面的低延迟配置，业内共识**：关 B 帧、无限 GOP、单帧 VBV（缓冲 = 码率/帧率）、不开前瞻、编码队列深度 1。
   NVENC 用 `ULTRA_LOW_LATENCY` 调优 + `zeroReorderDelay`；QSV 用 `LowDelayBRC` + `AsyncDepth=1`；VT 用 `EnableLowLatencyRateControl`。
   AMD 自己的用法表把“远程桌面”放在 `LOW_LATENCY`，不是 `ULTRA_LOW_LATENCY`（AMF 文档表 1）。
6. **只有原生 SDK 才有的**：NVENC 的 `NvEncReconfigureEncoder` 和迭代编码、帧内刷新、参考帧失效；AMF 的 LTR、帧内刷新、PreAnalysis；
   QSV 的 `MaxFrameSize`、`LowDelayBRC`、`ScenarioInfo=DISPLAY_REMOTING`、AV1 屏幕内容工具；VA-API 的 `MaxFrameSize`、HRD、质量等级。
   MF 的 `ICodecAPI` 只有一个公共子集，帧内刷新和最大帧大小**没有对应属性** [未核实：微软文档属性列表里没有，厂商 MFT 是否私有支持不知道]。
7. **我们代码的最大差距**（第 5 节有全表）：
   - MF 输出档次写死 Baseline（`mf.rs:833-837`），没有 CABAC 和 8×8 变换，同样 QP 下比 High 档费码；业内（Sunshine QSV、Moonlight）都是 High。
   - Quick Sync 的“画质/速度”档只在测量环境变量里设（`mf.rs:767-776`），产品不设，用的是默认 50；编码 9.7 ms 的大头在这里，还没有扫描结果写进文档。
   - 没有给码流或 MF 类型标颜色（`mf.rs:521-545` 没有矩阵、范围、原色属性），我们的 BT.601 有限范围只靠“全链路约定”。
   - VideoProcessor 用的是 `OPTIMAL_SPEED`（微软文档：“可以接受画质下降”），色度下采样和缩放用什么滤波由驱动定。文字是产品第一要素，要量。
   - VA-API 是 CPU 拷 NV12 进显卡帧（`vaapi.rs:98-128`），只有恒定码率（`:160,234`），没有逐帧 QP，也没有 dmabuf 零拷贝。
   - 没有 NVENC、AMF 的原生直连（只有 MF），没有对应机器时无法量，已列在第 5 节“待测”。
8. **未核实的大项**：Intel/NVIDIA/AMD 的 MFT 是否接受 BGRA 输入、MFT 是否把 `AVScenarioInfo` 接到 `ScenarioInfo`、
   各家硬件 MFT 是否写 VUI、Vulkan Video 编码在各家驱动上的现状。

## 2. 编码器 × 输入格式 × 内部转换 × 零拷贝资源

行号：NVENC 头文件 `nvEncodeAPI.h`（FFmpeg `nv-codec-headers`，版本 2010-2026 版权头）；AMF 取 GPUOpen `AMF` master；oneVPL 取 `intel/libvpl` main；VA 取 `intel/libva` master。

| 编码器 | 原生 SDK 接受的输入 | 内部 RGB→YUV | 零拷贝输入资源类型 | 经 MF 时 |
|---|---|---|---|---|
| **NVENC** | `NV_ENC_BUFFER_FORMAT_`：NV12、YV12、IYUV、YUV444、YUV420_10BIT、YUV444_10BIT、ARGB、ARGB10、AYUV、ABGR、ABGR10（`nvEncodeAPI.h:385-418`；新版还有 NV16、P210）。运行时用 `NvEncGetInputFormats` 问（编程指南 3.5）。D3D11 帮助类只认 ARGB 和 NV12 [未核实，论坛二手]。 | **有，但矩阵和范围没文档**。头文件只在 VUI 里有可写的标记（`:1743-1752` `videoFullRangeFlag`、`colourMatrix`、`chromaSampleLocationFlag`），转换用哪个矩阵不写。2024-08 论坛问“ARGB 纹理喂 NVENC 默认颜色矩阵是什么”，没有官方回答。代价没有公开数字 [未核实]。 | `NV_ENC_INPUT_RESOURCE_TYPE_`：`DIRECTX`（D3D9/10/11，D3D12 另有结构）、`CUDADEVICEPTR`、`CUDAARRAY`、`OPENGL_TEX`（`:788-793`，登记结构 `:2845-2860`）。**OpenGL 只在 Linux**：“Use of the OpenGL device type for encoding is supported only on Linux”（编程指南 3.1.1.6）。 | 硬件 MFT 吃 NV12 [未核实：BGRA 是否收]。 |
| **AMF**（AMD） | 表面格式 `AMF_SURFACE_`：NV12、YV12、BGRA、ARGB、RGBA、YUV420P、P010、AYUV、Y410…（`Surface.h:50-81`）。 | **有，而且可控**：编码器自带转换器，属性 `INPUT_COLOR_PROFILE`（601、709、2020、JPEG=全范围 601，`ColorSpace.h:43-55`）、`InputFullRangeColor`、输入传递函数和原色（`VideoEncoderVCE.h:198,219-223`）；`AMF_VIDEO_ENCODER_CAP_COLOR_CONVERSION` 报告谁在做（文档 Table 14）。代价没有公开数字 [未核实]。 | `AMF_MEMORY_`：HOST、DX9、DX11、OPENCL、**OPENGL**、VULKAN、DX12（`Data.h:53-68`）。`CreateSurfaceFromDX11Native`、`CreateSurfaceFromOpenGLNative`（格式+GL 纹理号）、`CreateSurfaceFromVulkanNative`、`CreateSurfaceFromDX12Native`（`Context.h:119-121,156,182`）。 | 同上 [未核实]。 |
| **QSV / oneVPL**（Intel） | `MFX_FOURCC_`：NV12 原生（“Native format for 4:2:0/8b Gen hardware”，`mfxstructures.h:162`）、P010、RGB4（= BGRA）、AYUV、Y410 等（`:162-216`）。Intel 功能表（11–13 代酷睿、Arc、Xe MAX 同样）：AVC 编码 NV12，“Additional inputs (color conversion): YUY2、ARGB”。 | **有（ARGB、YUY2 走颜色转换）**，是“固定功能+着色器”的混合实现（功能表 AVC 一行写 “fixed-function hardware + shader-based”）。矩阵和范围怎么定没读到 [未核实]。OBS 只喂 NV12/P010，不用它（`QSV_Encoder_Internal.cpp:229-236`）。老论坛：RGB4 编码“Skylake 起才支持”（二手）。 | `MFX_SURFACE_TYPE_`：D3D11_TEX2D、VAAPI、OPENCL_IMG2D、D3D12_TEX2D、VULKAN_IMG2D（`mfxstructures.h:490-496`）。**没有 GL**。`IOPattern` 选显存输入（OBS `:441`）。 | **我们现在用的**：NV12 共享纹理 + `MFCreateDXGISurfaceBuffer`。BGRA 是否收 [未核实]。Intel 没有公开 MFT 属性清单 [未核实]；真机读到：逐帧 QP 可用，MinQP/MaxQP/ContentType 不支持（H-hw-encoder-quality.md §12）。 |
| **VideoToolbox** | `CVPixelBuffer`，我们用 `420v`（NV12 视频范围）。WebRTC 要 `420YpCbCr8BiPlanarFullRange`（`RTCVideoEncoderH264.mm:64`）。BGRA 是否直接收 [未核实]。 | 不适用（我们给 YUV）。BGRA 内部转换 [未核实]。 | IOSurface 底的像素缓冲。苹果文档：“Using pixel buffers not allocated by VideoToolbox increases the chance that you’ll have to copy image data”（`VTCompressionSessionCreate` 页）——所以要从会话的缓冲池取（`VTCompressionSessionGetPixelBufferPool`，我们 `vt.rs:880-900` 已这样）。Metal 纹理→IOSurface 缓冲 [未核实：没读到苹果原文]。ScreenCaptureKit 直接出 420v（`macos.rs:481-488`）= 采集到编码零拷贝。 | 不适用。 |
| **VA-API**（Intel iHD、AMD Mesa） | `VA_RT_FORMAT_YUV420`、`RGB32` 等（`va.h:1084-1100`）；`VA_FOURCC_NV12`、`VA_FOURCC_BGRA`（`:4426,4452`）。编码入口 `VAEntrypointEncSlice`、`EncSliceLP`（低功耗，`:569`）。编码器收不收 RGB32 看驱动 [未核实]。 | 用 VPP：`va_vpp.h` 有显式的色彩标准（BT601、BT709、SRGB…，`:306-416`）、范围（`VA_SOURCE_RANGE_FULL/REDUCED`，`:553-559`）、色度位置（`VA_CHROMA_SITING_*`，`:538-548`）。**这是所有 API 里最显式的**。 | dmabuf：`VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2`（`va_drmcommon.h:89`）导入，`vaExportSurfaceHandle` 导出（`va.h:4191`）。Sunshine 把 VA 帧导出成 dmabuf、做成 EGL 图像、用 GL 着色器直接画进去（`sun_vaapi.cpp` 约 `:420-470`，`sws.convert_nv12`）。 | 不适用。 |
| **Vulkan Video 编码** | `VK_IMAGE_USAGE_VIDEO_ENCODE_SRC_BIT_KHR`（`vulkan_core.h:2831`）；NV12 = `VK_FORMAT_G8_B8R8_2PLANE_420_UNORM`（`:2055`）。能收什么要 `vkGetPhysicalDeviceVideoFormatPropertiesKHR` 问 [未核实：没读到规范正文]。 | 无（YCbCr 图像）[未核实]。 | VkImage（AMF 的 `CreateSurfaceFromVulkanNative`、QSV 的 `VULKAN_IMG2D` 都能接）。有 `TUNING_MODE_ULTRA_LOW_LATENCY`、`CONTENT_DESKTOP` 标记（`:12156-12219`）。各家驱动现状 [未核实]。 | 不适用。 |
| **Android MediaCodec** | 输入缓冲或 **输入 Surface**：`createInputSurface()` “must be rendered with a hardware-accelerated API, such as OpenGL ES”（MediaCodec 文档）。 | 编码器内部转。`KEY_COLOR_STANDARD`、`KEY_COLOR_RANGE` 可标（MediaFormat 文档）；默认矩阵各厂商不同 [未核实]。 | EGL/GLES→输入 Surface，零拷贝。 | 不适用。 |

小结：**NV12 是通用语；RGB 输入各家都有但矩阵/范围的可控性差别大（AMF 可设、VA VPP 可设、NVENC 不可知、QSV 未读到）**。

## 3. 转换：各 OS 最快路径

### 3.1 Windows

| 路径 | 事实 | 对我们 |
|---|---|---|
| `ID3D11VideoProcessor`（我们现在用） | 一次 `VideoProcessorBlt`，驱动自己选固定功能或着色器。色彩空间用 `VideoProcessorSetStreamColorSpace1` / `SetOutputColorSpace1` 设（我们设输入 `RGB_FULL_G22_NONE_P709`、输出 `YCBCR_STUDIO_G22_LEFT_P601`，`wingpu.rs:176-184`）。微软文档：`OPTIMAL_SPEED` “should expose a minimal set of capabilities that are optimized for performance … accept some reduction in video quality”；`OPTIMAL_QUALITY` “exposes its maximum set of capabilities” [已核实：sdk-api `ne-d3d11-d3d11_video_usage`]。 | 实测 2240×1400（含缩放）0.58 ms（任务给的数）。按内存算：读 12.5 MB（BGRA）、写 4.7 MB（NV12），再加前面的 `CopyResource`（采集纹理只在 `ReleaseFrame` 前有效，`wingpu.rs` 注释引 Sunshine）读写各 12.5 MB；按 50 GB/s 估算下限约 0.6 ms（**我的算术，带宽数是假设**）。所以已接近带宽下限，换路径也省不了几倍。 |
| 自己的像素着色器 | Sunshine：把 NV12 纹理的 Y 平面和 UV 平面各当渲染目标画一遍（`sunshine_display_vram.cpp:525-537,643-657`），输出纹理就是 NVENC 登记的纹理（`BIND_RENDER_TARGET`，`nvenc_d3d11_native.cpp:36-60`），没有 VideoProcessor、没有再拷。UV 着色器按色度位置分 `LEFT_SUBSAMPLING`（左对齐）和缩放版两种（`convert_yuv420_packed_uv_type0*_ps.hlsl`）。矩阵从 `color_vectors_from_colorspace` 取，支持全范围和有限范围、601/709/2020（`:571-582`）。 | 好处：**滤波可控**（文字边缘、色度下采样用 2×2 盒式还是点采样、1:1 不缩放时完全不碰缩放器）；矩阵和范围在我们手里。代价：写着色器，一次渲染两遍，需要在多种驱动上验证平面渲染目标视图。没有公开的 VP 对着色器的耗时对照 **[未核实]**，要在我们的机器上量。 |
| 计算着色器 | NV12 能不能直接当 UAV 写：D3D11 的平面格式通常只支持渲染目标视图，UAV **[未核实]**。Sunshine 没用。 | 先不考虑。 |
| 不转，直接喂 RGB | NVENC、AMF、QSV 原生接口都收，但矩阵可控性见第 2 节。MFT 是否收 BGRA [未核实]。 | 不建议：NVENC 的矩阵不可知；`CopyResource` 之外没省什么（转换在编码器里同样要占显存带宽）。 |

**色度位置和矩阵**：微软文档：“the MPEG-2 scheme is preferred in Windows, and should be considered the default interpretation of 4:2:0 YUV formats”
（`recommended-8-bit-yuv-formats-for-video-rendering`）；DXGI 枚举里 `…_LEFT_P601` 的 LEFT 就是这个。我们的输出色彩空间是 `YCBCR_STUDIO_G22_LEFT_P601`（有限范围、BT.601、色度左对齐），**和微软约定一致**。
Moonlight 协议把色彩空间（601/709/2020）和范围（有限/全）作为串流配置字段显式传给客户端（`Limelight.h:24-30`）；
Sunshine 在 NVENC 的 VUI 里写 `videoFullRangeFlag`、原色、传递函数、`colourMatrix`、`chromaSampleLocationFlag=1` 且 `Top=0`（左对齐）（`nvenc_base.cpp:309-318`）。

**我们的缺口**：MF 路径只设了尺寸、帧率、宽高比、隔行、档次（`mf.rs:521-545`），**没有** `MF_MT_YUV_MATRIX`、`MF_MT_VIDEO_NOMINAL_RANGE`、`MF_MT_VIDEO_PRIMARIES`、`MF_MT_TRANSFER_FUNCTION`
（微软 Video Processor MFT 页明确说这几个属性可设在输入或输出类型上改变色彩空间）。硬件 MFT 会不会把它们写进 SPS 的 VUI **[未核实]**，
测法：取首个关键帧，用 `slice_qp.rs` 里已有的 SPS 解析器读 `video_signal_type_present_flag`。没写的话，第三方解码器（以及将来的网页端）按分辨率猜：高清默认 BT.709，会和我们的 601 对不上，颜色偏。我们自己的解码端全按 601，所以现在看不出来。

### 3.2 macOS

采集直接出 `420v`（`macos.rs:481-488`，依据 WWDC22 10155 和 Chromium），转换和缩放由系统采集引擎做，**这已经是最快路径**（没有我们自己的显卡通道）。
编码用 `encode_image`（`vt.rs:1054`）把采集的缓冲直接交给会话，零拷贝。`vt.rs:880-910` 的 `buffer()`+`fill()` 是 CPU 来的 NV12（读回/软件）路径才用。
Metal→IOSurface 只有“自己用 Metal 渲染再编码”时才需要，现在没有这个需求。

### 3.3 Linux

- GL 着色器转（Sunshine 做法）：KMS 抓屏→EGL 导入 dmabuf→着色器画进由 VA 帧导出的 EGL 图像→`vaapi` 编码，全程不下内存（`sun_vaapi.cpp`）。NVIDIA 上则是 GL 纹理→`cuGraphicsGLRegisterImage`→`cuMemcpy2DAsync` 进 CUDA 帧→NVENC（`sun_cuda.cpp:1147,1125`）。
- VA-API VPP：RGB→NV12 一步，色彩标准、范围、色度位置都能显式给（第 2 节）。**对我们最省事**（不需要 GL 上下文）。速度没有公开数字 [未核实]。
- 我们现状：`vaapi.rs:98-128` `upload()`：CPU 里的 NV12 按行拷进 GBM 映射的显卡帧，每帧全量 CPU 拷贝，没有 dmabuf 零拷贝，采集端也没有显卡帧。

### 3.4 Windows 上用 GL 好不好：**不好**

1. NVENC：OpenGL 输入“supported only on Linux”（编程指南 3.1.1.6、3.9）。Windows 上 NVENC 只认 DirectX、CUDA。
2. QSV：表面类型表里没有 GL（`mfxstructures.h:490-496`）。AMF 有 `CreateSurfaceFromOpenGLNative`（`Context.h:121`），但这只是个互操作入口，D3D11 才是 AMF 的默认引擎（文档 `ENGINE` 默认 DX11）。
3. GL 和 D3D 之间要走 `WGL_NV_DX_interop(2)`：D3D11 设备“XXX Must be multithreaded”；资源要显式 `wglDXLockObjectsNV/UnlockObjectsNV` 做同步点；
   “Concurrent rendering by OpenGL and DirectX to the same DirectX resource is not supported”；两个 GL 上下文共用纹理时仍要加锁，且同一时刻只有一个上下文能持锁（规范 Issues 2、3）。
   规范里列的资源类型是 D3D 的纹理、表面、缓冲，**没有 NV12 这类平面格式** [规范未列出，各家驱动 [未核实]]；Intel 和 AMD 驱动的支持程度 [未核实]。这是一层只会增加延迟和故障面的垫片。
4. 我们的采集（桌面复制）本来就是 D3D11，编码器吃 D3D11，GL 在中间只是多一次互操作。**结论：Windows 全程 D3D11，不引入 GL。**

## 4. 低延迟屏幕内容的参数表

### 4.1 码控模式（CBR、VBR、CQP、ICQ/QVBR，前瞻关）

| | NVENC | AMF | QSV | VT | VA-API | MF `ICodecAPI` |
|---|---|---|---|---|---|---|
| 模式 | `NV_ENC_PARAMS_RC_CONSTQP/VBR/CBR`（`:270-275`）；“目标质量”= VBR + `targetQuality`（0–51，编程指南 3.8.3） | CQP、CBR、PCVBR、LCVBR（延迟受限 VBR）、QVBR、HQVBR、HQCBR；QVBR/HQ 系**必须开 PreAnalysis**（AMF 文档表 6 说明） | CBR、VBR、CQP、AVBR、LA、ICQ、VCM、LA_ICQ、LA_HRD、QVBR（`mfxstructures.h:1412-1461`） | `ConstantBitRate`、`AverageBitRate`、`DataRateLimits`；低延迟码控由编码器规格打开 | `VA_RC_CBR/VBR/CQP/ICQ/QVBR/VCM/AVBR/TCBRC`（`va.h:1109-1165`） | `AVEncCommonRateControlMode`：CBR、PeakConstrainedVBR、UnconstrainedVBR、Quality、LowDelayVBR、GlobalVBR、GlobalLowDelayVBR（H-hw-encoder-quality.md §1） |
| 前瞻 | `enableLookahead=0`，`zeroReorderDelay=1`（`:1584,1588`） | 不开 PreAnalysis | 不设 `LookAheadDepth`；`LowDelayBRC` | `EnableLowLatencyRateControl` 本身规定“No frame reordering (B frame) or looking ahead” | 不开 | 没有对应属性，靠不设 |
| 逐帧 QP | CONSTQP + `NvEncReconfigureEncoder` 每帧改；或 CBR 上给 `qpDeltaMap`（`NV_ENC_QP_MAP_DELTA`，每宏块）；SDK 12.1+ 迭代编码：同一帧用不同 QP 重编再选一个（编程指南 8.17，Turing 起） | CQP 下 `QPI/QPP/QPB`，“Only available for CQP”；动态属性在下次 `Submit()` 前生效（文档 2.2.2） | CQP 下 `mfxEncodeCtrl::QP` “overwrites the global QP value for the current frame in the constant QP mode”（`:2880`） | `MaxAllowedFrameQP`、`MinAllowedFrameQP`（我们 `vt.rs:845-872` 已用）；WebRTC 屏幕共享模式设 `MaxAllowedFrameQP=39`（`RTCVideoEncoderH264.mm:757-760`） | CQP 下切片参数的 QP | `AVEncVideoEncodeQP`（16–51；质量模式；64 位里 4 个 16 位字段）、`AVEncVideoEncodeFrameTypeQP`（I、P、B 各一个，0–51，动态）；**Quick Sync 真机：可用且可运行中改**（H-hw-encoder-quality.md §12） |
| QP 上下限 | `enableMinQP/MaxQP`、`minQP/maxQP`（`:1580,1599`）；`NV_ENC_PIC_FLAG_PREQPDELTAMINQP/MAXQP` | `MIN_QP`、`MAX_QP`（0–51，默认看用法，`VideoEncoderVCE.h:252-253`） | 无单独项（CQP 直接给 QP） | 同上 | `VAEncMiscParameterRateControl.min_qp` | `AVEncVideoMinQP`（所有模式）、`AVEncVideoMaxQP`（**静态**）；Quick Sync 真机：**MinQP/MaxQP 不支持** |
| 最大帧大小 | 无直接项；单帧 VBV 代替 | `MAX_AU_SIZE`（比特，`:250`） | `MaxFrameSize`（VBR 类模式；建议 I 帧 5–10 倍、P 帧 2–4 倍目标帧大小，运行时可改，`:1646`）、`MaxFrameSizeI/P`、`AdaptiveMaxFrameSize`（`:1945-2014`） | `DataRateLimits`（和低延迟码控不兼容，见 `vt.rs:785` 引 Chrome） | `VAEncMiscParameterTypeMaxFrameSize`（比特，`va.h:2754-2763`） | **没有对应属性** [未核实] |

### 4.2 VBV/HRD 缓冲（一帧缓冲）和单位

**注意单位不一样，换后端最容易错**：

| | 单位 | 低延迟取值 |
|---|---|---|
| NVENC `vbvBufferSize` | 比特（`:1577` “in bits”） | 码率÷帧率，Sunshine 就是这样（`nvenc_base.cpp:277`；要先查 `NV_ENC_CAPS_SUPPORT_CUSTOM_VBV_BUF_SIZE`） |
| AMF `VBV_BUFFER_SIZE` | 比特 | OBS 的 LCVBR 用 `(码率/帧率)×1.1`（`obs_amf.cpp:1409-1411`）；CBR 用 1 秒的码率（`:1400`） |
| QSV `BufferSizeInKB` | **千字节** | OBS CBR：`码率/8 × 1`（有“优化码控”的平台，1 秒）或 ×2（`QSV_Encoder_Internal.cpp:262-270`），**不是**单帧 |
| VA-API HRD `buffer_size` | 比特（`va.h:2734`） | — |
| MF `AVEncCommonBufferSize` | **字节**（微软文档） | 我们已改成 100 ms（`mf.rs:513`）；Quick Sync 读不回来（E_NOTIMPL，H §12） |

NVENC 编程指南的用例表：“Ultra-low latency or low latency Tuning Info, Rate control mode = CBR, … Very low VBV buffer size (e.g. single frame = bitrate/framerate), … Infinite GOP length”；“Adaptive quantization (AQ) enabled”；
“Long term reference pictures / Intra refresh / Non-reference P frames / Force IDR”被标为“对跨有噪声介质的错误恢复有用”。

### 4.3 预设和调优

| | 取值 | 远程桌面用什么 |
|---|---|---|
| NVENC | 预设 P1（最快）–P7（最慢）× 调优 `HIGH_QUALITY/LOW_LATENCY/ULTRA_LOW_LATENCY/LOSSLESS`（`:2222-2231`）。`lowDelayKeyFrameScale`（单帧 VBV+CBR 下 I 帧和 P 帧的比特比，LL 默认 2，ULL 默认 1，`:1609`） | Sunshine：P1（默认）、ULL、CBR、`zeroReorderDelay=1`、`enableLookahead=0`、两遍 quarter-res（默认）、空间 AQ 默认关、`lowDelayKeyFrameScale=1`、`gopLength=idrPeriod=INFINITE`、`frameIntervalP=1`（`nvenc_base.cpp:258-279,642`；`sun_conf.md`）。屏幕内容要不要开 AQ **[未核实]**，要量 |
| AMF | `USAGE`：TRANSCODING、ULTRA_LOW_LATENCY、LOW_LATENCY、WEBCAM、HIGH_QUALITY、LOW_LATENCY_HIGH_QUALITY；`QUALITY_PRESET`：SPEED、BALANCED、QUALITY、HIGH_QUALITY。AMD 用法表：ULTRA_LOW_LATENCY=“Video game streaming … cap the number of bits per frame”；**LOW_LATENCY=“Video collaboration, remote desktop … allow occasional bitrate overshoots to preserve quality”**（AMF 文档表 1）。默认预设：ULL、LL 都是 SPEED | Sunshine：`ultralowlatency` + `balanced` + `vbr_latency` + HRD 关 + PreAnalysis 关 + VBAQ 开（`sun_conf.md`），并有一条绕 AMF 问题 #410 的 H.264 注释（`sunshine_video.cpp:1215`）。**OBS 反而用 `TRANSCODING` 用法**再逐项覆盖（`obs_amf.cpp:1694`），QUALITY 预设；所以“远程桌面该用哪个用法”没有定论，要量 |
| QSV | `TargetUsage` 1（最佳质量）–7（最快）（`mfxstructures.h:1396-1407`）；`LowPower`（VDEnc 固定功能）；`AsyncDepth` | Sunshine：`preset=medium`（默认）、`async_depth=1`、`low_delay_brc=1`、`forced_idr=1`、`vcm=1`、`max_dec_frame_buffering=1`、H.264 `profile=high`（`sunshine_video.cpp:1057-1070`）；OBS：DG2 及以后 `LowPower=ON`，AV1 一律 ON（`QSV_Encoder_Internal.cpp:247-255`）。**MF 对应：`AVEncCommonQualityVsSpeed`**（0–33 低复杂度、34–66 中、67–100 高，微软文档）；它映射到哪个 TargetUsage [未核实]；Quick Sync 默认读出 50 |
| VT | `RealTime`、`PrioritizeEncodingSpeedOverQuality`（macOS 11+，“maximize its speed … sacrificing quality”）、`MaxFrameDelayCount`（“before the call to encode frame N returns, frame N-M must have been emitted”）、`EnableLowLatencyRateControl` | WebRTC：`RealTime=true`、`PrioritizeEncodingSpeedOverQuality=true`、`AllowFrameReordering=false`、`MaxKeyFrameInterval=7200`、低延迟码控按需、`MaxFrameDelayCount` 没设（源码里“Currently this call just fails”，`RTCVideoEncoderH264.mm:745-781`）；我们设了 `RealTime`、`AllowFrameReordering=false`、`MaxFrameDelayCount`、`MaxKeyFrameInterval`；**没设 `PrioritizeEncodingSpeedOverQuality`**（`vt.rs:177-192` 的声明里没有它） |
| VA-API | `VAConfigAttribEncQualityRange` / `VAEncMiscParameterTypeQualityLevel`（`va.h:782,2389`）；`EncSliceLP` | Sunshine 优先选 `EncSliceLP`，质量等级按 `VAConfigAttribEncQualityRange` 取（`sun_vaapi.cpp:285-300`）；我们 `vaapi.rs:83-92` 也探测 LP |
| MF | `AVEncCommonQualityVsSpeed`、`AVScenarioInfo=DisplayRemoting`（我们已设，`mf.rs:817-821`）、`AVLowLatencyMode`（微软文档里讲的是软件编码器的多线程模式，硬件 MFT 是否同义 [未核实]）、`MF_LOW_LATENCY` 属性（我们已设，`mf.rs:729`） | oneVPL 里有 `MFX_SCENARIO_DISPLAY_REMOTING`（`mfxstructures.h:1795`，`ExtCodingOption3.ScenarioInfo`，`:1929`），Intel MFT 是否把 `AVScenarioInfo` 接过去 [未核实] |

### 4.4 B 帧、GOP、帧内刷新、LTR、切片

| | NVENC | AMF | QSV | VT | VA-API | MF |
|---|---|---|---|---|---|---|
| 无 B 帧 | `frameIntervalP=1`（Sunshine） | `B_PIC_PATTERN=0` | `GopRefDist=1`（OBS：`nbFrames+1`） | `AllowFrameReordering=false` | LowDelay 结构（cros-codecs `PredictionStructure::LowDelay`，我们 `vaapi.rs:159`） | `AVEncMPVDefaultBPictureCount=0`（我们已设） |
| 无限 GOP | `gopLength=idrPeriod=NVENC_INFINITE_GOPLENGTH`（0xffffffff，`:129`） | `IDR_PERIOD=0` 并用 `FORCE_PICTURE_TYPE` 强制（文档） | `IdrInterval`、`GopPicSize`（OBS 默认关键帧 240 帧，我们要自己强制） | 低延迟码控自带“Infinite GOP”；或 `MaxKeyFrameInterval` 取大 | LowDelay `limit=u16::MAX`（我们） | `AVEncMPVGOPSize=u32::MAX`（我们已设） |
| 强制关键帧 | `NV_ENC_PIC_FLAG_FORCEIDR`、`resetEncoder+forceIDR` | `FORCE_PICTURE_TYPE=IDR`（表面属性） | `mfxEncodeCtrl::FrameType` | `kVTEncodeFrameOptionKey_ForceKeyFrame`（“it may not be possible for the encoder to accommodate all requests”） | 请求 IDR | `AVEncVideoForceKeyFrame`（我们 `mf.rs:1417`） |
| **帧内刷新** | `enableIntraRefresh`、`intraRefreshPeriod`、`intraRefreshCnt`（`:1832,1882-1884`）；默认按片，不足 3 片会强制 3 片；`singleSliceIntraRefresh` 可选（编程指南 8.x） | `INTRA_REFRESH_NUM_MBS_PER_SLOT`（`:268`） | `IntRefType`、`IntRefCycleSize`、`IntRefQPDelta`（`:1633-1641`）；功能表：“Dynamic intra refresh” | 无 | `VAConfigAttribEncIntraRefresh`（`va.h:797`） | **没有对应属性** [未核实] |
| LTR | `enableLTR`、`ltrNumFrames`、`ltrTrustMode`（`:1839,1899-1902`） | `MAX_LTR_FRAMES`、`LTR_MODE`、`MARK_CURRENT_WITH_LTR_INDEX`（`:191-192,296-297`）；LTR 和 B 帧不能同用 | 有（CO2 系） | 无 | 无 | `AVEncVideoLTRBufferControl`（静态）、`MarkLTRFrame`、`UseLTRFrame`（我们声明了，未在设置里用） |
| 参考帧失效 | `NvEncInvalidateRefFrames`（Sunshine 的 RFI 用它，`nvenc_base.cpp:800-822`） | 靠 LTR | 靠 LTR | 无 | 无 | 无 |
| 切片 | `sliceMode=3, sliceModeData=N`（Sunshine 用来降延迟） | `SLICES_PER_FRAME` | `NumSlice` | `MaxH264SliceBytes`（WebRTC 注释里提到，`:440`） | `VAConfigAttribEncMaxSlices`（`:722`） | `AVEncSliceControlMode/Size` |

### 4.5 帧率、可变帧率、运行中改码率

- **帧率信号**：NVENC `frameRateNum/Den` 在初始化里；`enableVFR=1` “currently only sets the fixed_frame_rate_flag=0 in the VUI but otherwise …”（`:1837`），**不改编码行为**。
  VT 的平均码率、数据率限制“只在源帧带时间信息时才起作用”（Apple 文档 `AverageBitRate`、`DataRateLimits`）。
  **我们**：`mf.rs:1186-1190` 给样本的时间戳是 `帧号 × (1/fps)`，是合成的恒定节奏，不是真实到达时间。
  静止后一帧都不送、再突然来一帧时，编码器看到的仍是“紧接着的下一帧”。质量模式（逐帧 QP）下无所谓；恒定码率回退路径下，码控的漏桶按时间戳补水，会少补 [未核实：硬件 MFT 是否按时间戳补水]。
  VT 路径（`vt.rs` `pts_us`）要确认用的是真实时间。
- **运行中改码率不出关键帧**：
  - NVENC：`NvEncReconfigureEncoder` 改码率、帧率、分辨率；**不能改** GOP 结构、同步/异步、`maxEncodeWidth/Height`、位深、色度格式；改分辨率建议 `forceIDR`，要重置码控状态才设 `resetEncoder`（编程指南 8.4）。
  - AMF：动态属性“flushed to encoder only before the next Submit() call”（文档 2.2.2）；表 6 的码控参数多数是动态的，静态的是档次、级别、用法。
  - oneVPL：`MFXVideoENCODE_Reset`；不需要新分配内存才行，否则 `MFX_ERR_INCOMPATIBLE_VIDEO_PARAM`，要关了重开（`mfxvideo.h:359-366`）。`MaxFrameSize` 运行时有效（`:1646`）。
  - VT：`AverageBitRate` 随时设（WebRTC 每次更新都设，`RTCVideoEncoderH264.mm:827`）；我们同。
  - Android：`PARAMETER_KEY_VIDEO_BITRATE`（`setParameters`，MediaCodec 文档）。
  - MF：微软文档说平均码率 Windows 8 起运行中可改；**Quick Sync 真机不照办**（H-hw-encoder-quality.md §11）；所以我们改走“质量模式+逐帧 QP”，逐帧 QP 真机验证可用。

### 4.6 只有原生 SDK 才有的选项（MF `ICodecAPI` 没有）

- NVENC：`zeroReorderDelay`、`lowDelayKeyFrameScale`、`multiPass` 两遍、`enableAQ/TemporalAQ`、`aqStrength`、帧内刷新、参考帧失效、迭代编码、`qpDeltaMap` 和强调图、`outputStatsPtr`（逐块统计）、`NvEncReconfigureEncoder` 的 `resetEncoder`。
- AMF：`USAGE` 的隐藏参数（“there are hidden parameters set in usage profiles that cannot be overridden elsewhere”，Sunshine `sun_conf.md`）、LTR、帧内刷新、PreAnalysis、VBAQ、`ENFORCE_HRD`、`MAX_AU_SIZE`、ROI、`INPUT_COLOR_PROFILE`；**AV1**：`SCREEN_CONTENT_TOOLS`（默认开）、`PALETTE_MODE`（默认开）、`FORCE_INTEGER_MV`（`VideoEncoderAV1.h:211,251-252`）。
- QSV：`MaxFrameSize`、`LowDelayBRC`、`ScenarioInfo`、`WinBRCMaxAvgKbps/WinBRCSize`（滑动窗口码率上限，`:1842-1847`）、`VCM` 模式（“tuned for IPPP GOP pattern”）、`MBBRC`、DirtyROI（功能表）、帧内刷新；**AV1**：`MFX_EXTBUFF_AV1_SCREEN_CONTENT_TOOLS`（OBS 把 `Palette` 设 ON，VPL ≥ 2.11，`QSV_Encoder_Internal.cpp:370-377`）。
- NVENC 的 AV1 在头文件里 **没有** 调色板或屏幕内容工具字段（对 `Palette|screenContent|IntraBC` 做过 grep，无命中）[只读了头文件]，以后做 AV1 屏幕内容，AMD 和 Intel 有、NVIDIA 没有。
- VA-API：`MaxFrameSize`、HRD、质量等级、帧内刷新、DirtyRect（`va.h:849`）。

### 4.7 各家实际选了什么（只读事实）

| | 选择 |
|---|---|
| **Sunshine** NVENC | P1、ULL、CBR、单帧 VBV、无限 GOP、`frameIntervalP=1`、两遍 quarter-res、`zeroReorderDelay`、`repeatSPSPPS=1`、`sliceMode=3`、参考帧失效、VUI 全写、输入 NV12/AYUV/YUV444 的 D3D11 纹理（自己着色器渲染进去） |
| **Sunshine** QSV / AMF / VAAPI | QSV：medium、`async_depth=1`、`low_delay_brc=1`、`vcm=1`、High 档、`rc_buffer_size=码率/帧率`；AMF：`ultralowlatency`、balanced、`vbr_latency`、HRD 关、`skip_frame=0`；VAAPI：优先 `EncSliceLP`、质量等级、DRM PRIME 2 + EGL |
| **OBS** | NVENC：NV12/P010 的 D3D11 纹理，`RESOURCE_TYPE_DIRECTX`（`obs_nvenc_d3d11.c:103-122`），预设 P1–P7 + 调优 LL/ULL/HQ + 多遍；QSV：CBR 缓冲 1 秒、`AsyncDepth=1`（低延迟档）；AMF：TRANSCODING 用法逐项覆盖，`FILLER_DATA=true`（CBR）。OBS 是录制/推流，不是远程桌面 |
| **Moonlight**（客户端） | 只决定码流格式和串流参数：fps、码率、色彩空间和范围、支持的格式 `H264 (High)`、`H264_HIGH8_444`、HEVC、AV1 的 444 档（`Limelight.h:24-30,225-234`）。编码器设置全在 Sunshine。我没读 Moonlight 的文档站 [未核实] |
| **WebRTC**（iOS/macOS 硬件） | VT：`RealTime`、`PrioritizeEncodingSpeedOverQuality`、屏幕共享 `MaxAllowedFrameQP=39`、`AllowFrameReordering=false`、关键帧间隔 7200 帧、`AverageBitRate` + `DataRateLimits`（每秒窗口）、NV12 全范围缓冲池 |
| **Parsec**（官方支持页） | 只有用户项：“Prefer 4:4:4 Color”、“Constant FPS”、H.265 开关、实验性 10-bit；没有公开编码器参数 |

## 5. 和我们代码的差距

对象：`crates/media/src/mf.rs`、`crates/platform/src/wingpu.rs`、`vt.rs`、`vaapi.rs`、`gl.rs`、`qp.rs`、`lib.rs`（都在 `mf-texture-v1` 工作区）。
`gl.rs` 是**解码显示侧**（NV12 两个平面纹理 + 着色器，`gl.rs:35-36` 用 BT.601 有限范围的系数），不是编码输入，和本文无关。
`qp.rs` 是和后端无关的逐帧 QP 控制器（注释写明依据：openh264、Chromium），这里只看它能不能被各后端用上：MF 逐帧 QP 已接（`mf.rs:1068-1090` `set_qp`），VT 只接了 `MaxAllowedFrameQP`（`lib.rs:229-230`），VA-API 没接（`lib.rs:542`、`:623` 空实现）。

优先级：P0 = 清晰度或延迟的主要杠杆，且已有机器能量；P1 = 正确性或明显收益；P2 = 优化；P3 = 以后。

| # | 项 | 我们现在（file:line） | 推荐 | 差距和改法 | 优先 | 怎么量 |
|---|---|---|---|---|---|---|
| 1 | 编码器速度档 | 只有环境变量 `PEERDESK_MF_QUALITY_VS_SPEED`（`mf.rs:767-776`），产品不设；Quick Sync 默认 50 | Sunshine QSV：medium + 低延迟码控；NVENC：P1；VT：`PrioritizeEncodingSpeedOverQuality`；AMF：SPEED/BALANCED | 编码 9.7 ms 是单帧 10.3 ms 里的 94%，**这是最大的延迟杠杆**。扫描程序已在（commit daba31e），结果没写进文档。改法：按结果在产品里定一个默认；静止补清晰时（时间不敏感）可以抬高档位，变化时降低 | P0 | 办公室 Intel 机：`PEERDESK_MF_QUALITY_VS_SPEED=0/25/50/75/100`，记 编码毫秒（p50/p90）、固定 QP 下的字节数、边缘 PSNR；要同一画面同一 QP，否则不可比。再查 `IsModifiable`：运行中能否改档位 |
| 2 | H.264 档次 | 写死 Baseline（`mf.rs:833-837`） | High（Sunshine QSV `profile=high`，Moonlight `H264 (High)`，WebRTC 屏幕共享也选更高档，`RTCVideoEncoderH264.mm:764`）；AMF 默认 Main | Baseline 没有 CABAC 和 8×8 变换。同 QP 码流更大；收益大小 **[未核实，没有读到屏幕内容的公开数字]**。要查解码端：我们的 OpenH264、VT、MF 解码、VA-API 解码都认 High 吗；设档失败时回退并写日志（不静默） | P0 | Intel 机：同画面同 QP 下 Baseline / Main / High 的字节数和编码毫秒；先用 `SetOutputType` 试 `eAVEncH264VProfile_Main/High` 是否被硬件 MFT 接受；解码端：e2e 全链路对拍 |
| 3 | VideoProcessor 的画质档和滤波 | `OPTIMAL_SPEED`（`wingpu.rs:139`）；输入 `RGB_FULL_G22_NONE_P709`、输出 `YCBCR_STUDIO_G22_LEFT_P601`（`:176-184`） | 1:1 不缩放时不让缩放器介入；色度下采样用 2×2 平均；或自己的着色器（Sunshine） | 微软文档：`OPTIMAL_SPEED` 接受画质下降。文字边缘和彩色字的色度是“清晰第一”的核心。VP 的色度滤波和缩放滤波没有文档 **[未核实]**。步骤：①先量，②试 `OPTIMAL_QUALITY` 看耗时，③不行再写 2 遍着色器（Y 平面 R8、UV 平面 R8G8 的渲染目标视图） | P0 | 渲染一屏彩色小字 + 1 像素线，经 VP（`OPTIMAL_SPEED` / `OPTIMAL_QUALITY`）和参考实现（CPU 逐像素 2×2）各转一遍，比较 Y 和 UV 的逐像素误差、边缘 PSNR、耗时（目前 0.58 ms）。不用编码器就能量 |
| 4 | 颜色标记 | MF 输入/输出类型没有矩阵、范围、原色、传递函数（`mf.rs:521-545`） | 显式标（Sunshine 写 VUI；Moonlight 传 601/709 与范围；AMF 有 `INPUT_COLOR_PROFILE`） | 在 `media_type` 里加 `MF_MT_YUV_MATRIX`（601）、`MF_MT_VIDEO_NOMINAL_RANGE`（16–235）、`MF_MT_VIDEO_PRIMARIES`、`MF_MT_TRANSFER_FUNCTION`。硬件 MFT 是否写 VUI [未核实]，量完再决定要不要自己改写 SPS | P1 | 取首个关键帧，用 `slice_qp.rs` 的 SPS 解析读 VUI 的 `video_signal_type_present_flag`、`matrix_coefficients`、`video_full_range_flag`；改前改后各一次 |
| 5 | 采集到编码多一跳 | 采集设备转 NV12 到共享纹理 + 键控互斥锁，编码线程在**编码器自己的设备**上 `OpenSharedResource1` 再 `CopySubresourceRegion`（`mf.rs:240-290`、`wingpu.rs:330-398`） | 采集、转换、编码同一个 D3D11 设备（Sunshine 的 NVENC 路径是同一设备，直接登记渲染目标纹理） | 去掉一次显存拷贝和键控锁等待（`input_timing` 已记，`mf.rs:1166-1170`）。风险：Chrome 的注释说硬件编码器 `ProcessInput` 返回时不一定用完输入，直接交要在整个编码期间持锁；同设备下用纹理池轮换即可避免。收益大小未知 | P2 | `take_input_timing`（已有）：拷贝耗时和等锁耗时的 p50/p99，改前改后 |
| 6 | 时间戳 | 样本时间戳 = 帧号 × (1/fps)，时长固定（`mf.rs:1180-1190`） | 用真实采集时间（VT 文档：码率设置只在有时间信息时起作用；WebRTC 传真实时间戳） | 恒定码率回退路径下，漏桶补水按时间戳走 [未核实]；静止后突发帧会被当成“紧接着” | P2 | CBR 回退路径（`PEERDESK_HW_QP=0`）：静止 2 秒后来一帧，看首帧大小，真实时间戳 vs 合成时间戳 |
| 7 | 逐帧 QP 下限 | `QUALITY_MIN_QP = 16`（`mf.rs:103`，微软文档的范围） | NVENC、AMF、QSV 的原生 QP 下限都是 0；`AVEncVideoEncodeFrameTypeQP` 是 0–51 | 实测 QP 16 时边缘 PSNR 45.2 dB（H §12）已足够；无需改。以后原生直连再放开 | P3 | — |
| 8 | 4:4:4 | 无 | Moonlight 协议有 `H264_HIGH8_444`；Parsec 有“Prefer 4:4:4”；NVENC 收 YUV444/AYUV；AMD 是否支持 4:4:4 [未核实，论坛说法矛盾]；MFT 一般不开放 | 彩色文字在 4:2:0 下有色边。只有原生 NVENC 路径（以后）能做；解码端也要 4:4:4（VT 等 [未核实]） | P3 | 有 NVIDIA 机时：同画面 4:2:0 vs 4:4:4 的彩色字边缘误差和码率 |
| 9 | NVENC 原生直连 | 无（只有 MF，`lib.rs:741-745`） | `ULTRA_LOW_LATENCY`、P1、CBR 单帧 VBV、`NvEncReconfigureEncoder`、参考帧失效、帧内刷新、迭代编码（一帧多 QP 重编，正好对应 `qp.rs` 的“超限重编”）、D3D11 NV12 纹理登记 | 能拿到 MF 拿不到的：帧大小上限、迭代编码、参考帧失效。MF 在 NVIDIA 上的实际行为 **[未核实]**（我们没有 NVIDIA 机） | P2 | 以后：NVIDIA 机上 MF 与原生各量编码毫秒、帧大小分布、改码率响应；先读 `NV_ENC_CAPS_*` |
| 10 | AMF 原生直连 | 无 | 用法试 `LOW_LATENCY`（AMD 表写的远程桌面）和 `ULTRA_LOW_LATENCY` 对比；CQP + 逐帧 `QPP`；`CreateSurfaceFromDX11Native` | 同上 [未核实] | P2 | 以后：AMD 机上两种用法的延迟和帧大小对比 |
| 11 | VA-API 输入和码控 | CPU 拷 NV12 进 GBM 帧（`vaapi.rs:98-128`）；恒定码率（`:160,234`）；Baseline（`:157`）；每帧都拷 | VPP 或 GL 转换 + dmabuf 导入；CQP + 逐帧 QP；`QualityLevel`；`MaxFrameSize` | 每帧全量 CPU 拷贝；没有逐帧 QP，补清晰只能走旧规则（`lib.rs:54` 注释）。`cros-codecs` 暴露了什么 [未核实] | P1 | Linux Intel 机：`upload()` 耗时占比；CQP 能否设；对拍 |
| 12 | VT | `RealTime`、无重排、`MaxFrameDelayCount`、`ExpectedFrameRate`、低延迟码控按选项、Baseline 可选（`vt.rs:696-760`）；颜色标记已写（`:739-754`） | 加 `PrioritizeEncodingSpeedOverQuality`；屏幕内容 `MaxAllowedFrameQP`（WebRTC 取 39） | `MaxAllowedFrameQP` 已有接口（`vt.rs:845`）；大帧规则和“网络差宁可慢”冲突，不照搬 39 | P2 | Mac：同画面 `PrioritizeEncodingSpeedOverQuality` 开/关的编码毫秒和字节 |
| 13 | AV1（以后） | 无 | AMF/Intel 的屏幕内容工具（调色板、整数 MV）默认或可开；NVENC AV1 头文件里没有 | 选编码器时把“有没有屏幕内容工具”列为硬件矩阵的一列 | P3 | 以后 |

**还没有数据、要在新机器上先量的**：NVENC 的 ARGB 内部转换矩阵（用已知的色块喂进去、读回码流解码看实际 Y）；AMF 的 BGRA 输入转换耗时；VP 对着色器的耗时对照。

## 6. 许可证：哪些头文件能在 Apache-2.0 的 Rust 里链接

| 组件 | 许可证 | 怎么用 | 备注 |
|---|---|---|---|
| NVENC `nvEncodeAPI.h`（`nv-codec-headers`） | 文件头明文是 MIT 许可（“Permission is hereby granted, free of charge…”，版权 NVIDIA 2010-2026），“This copyright notice applies to this header file only” | 可以。运行时从驱动里的 `nvEncodeAPI64.dll` / `libnvidia-encode.so` 加载，我们不分发 | 仓库 LICENSE 文件我这次没取到（404），按文件头判断 [已核实头文件] |
| AMD AMF | 头文件和 LICENSE：MIT；**另有声明**：AMD 不授予任何编解码标准（H.264、HEVC 等）的知识产权许可，相关专利费由使用者承担（`LICENSE.txt` 开头，每个头文件前几行也有） | 可以。运行时加载 `amfrt64.dll`（`Factory.h:111`），入口 `AMFInit`（`:95`） | 专利成本要进商业模型：H.264 专利池的费用硬件编码这条路径上由谁付，没有查到 **[未核实]** |
| Intel oneVPL / libvpl | MIT（`LICENSE`；头文件 `SPDX-License-Identifier: MIT`） | 可以。只有分发器，需要 Intel GPU 运行时 | |
| libva（VA-API） | MIT 样式（`va.h` 文件头） | 可以，系统库动态链接 | |
| Vulkan 头文件 | `Apache-2.0 OR MIT`（`vulkan_core.h` 头） | 可以 | |
| VideoToolbox、MediaCodec、Media Foundation、D3D11 | 系统接口 | 链接系统库，不涉及再分发 | |
| **只读、不抄** | OBS（GPL-2）、Sunshine（GPL-3）、FFmpeg 选项表（LGPL/GPL） | 本文只记录它们**配置了什么值**，没抄代码。Moonlight 的 `Limelight.h` 是 GPL，同样只记事实 | 第三方通知里不需要列，但不要把它们的着色器文件拷进仓库 |

## 7. 来源清单（取于 2026-12-05）

- NVENC：`FFmpeg/nv-codec-headers` `include/ffnvcodec/nvEncodeAPI.h`；NVENC Video Encoder API Programming Guide 13.0（docs.nvidia.com）；NVIDIA 论坛 “Default colorspace conversion matrix for argb input in nvidia video codec”（2024-08）、“Does NVENC device internally converts all user input format to YUV420?”（2019）。
- AMF：`GPUOpen-LibrariesAndSDKs/AMF` 的 `amf/doc/AMF_Video_Encode_API.md`、`public/include/components/VideoEncoderVCE.h`、`VideoEncoderAV1.h`、`ColorSpace.h`、`core/Surface.h`、`Data.h`、`Context.h`、`Factory.h`、`LICENSE.txt`。
- Intel：`intel/libvpl` `api/vpl/mfxstructures.h`、`mfxvideo.h`、`LICENSE`；Intel oneVPL “Features and Formats”（intel.com，Media Intel Hardware 1.1）；`intel/libva` `va/va.h`、`va_vpp.h`、`va_drmcommon.h`。
- 苹果：`developer.apple.com` 的 `kVTCompressionPropertyKey_*`、`kVTVideoEncoderSpecification_EnableLowLatencyRateControl`、`VTCompressionSessionCreate` 文档数据。**没读到 `VTCompressionProperties.h` 原文**（SDK 镜像取不到）。
- 微软：`MicrosoftDocs/win32` 的 `h-264-video-encoder.md`、`video-processor-mft.md`、`recommended-8-bit-yuv-formats-for-video-rendering.md`；`MicrosoftDocs/sdk-api` 的 `ne-d3d11-d3d11_video_usage`、`ne-dxgicommon-dxgi_color_space_type`、`…videoprocessorsetstreamcolorspace1`。**没有找到 Intel 对自家 MFT 属性的公开文档**。
- Khronos：`WGL_NV_DX_interop`、`WGL_NV_DX_interop2` 规范文本；`Vulkan-Headers` 的 `vulkan_core.h`。
- 安卓：`developer.android.com` 的 `MediaCodec`、`MediaFormat`、`MediaCodecInfo.EncoderCapabilities`。
- 开源串流：Sunshine（`src/video.cpp`、`src/nvenc/nvenc_base.cpp`、`nvenc_d3d11_native.cpp`、`src/platform/windows/display_vram.cpp`、`src/platform/linux/vaapi.cpp`、`cuda.cpp`、`docs/configuration.md`）；OBS（`obs-nvenc`、`obs-qsv11/QSV_Encoder_Internal.cpp`、`obs-ffmpeg` 的 AMF 编码器）；Moonlight `moonlight-common-c` 的 `Limelight.h`；WebRTC 的 `RTCVideoEncoderH264.mm`；Parsec 支持页 “Improve Stream Quality and Color Accuracy”。
- 仓库内：`docs/research/H-hw-encoder-quality.md`（Quick Sync 真机结果，§11–12）、`docs/research/I-release.md`（许可证和路线）、`docs/research/K-pipeline.md` P15。
