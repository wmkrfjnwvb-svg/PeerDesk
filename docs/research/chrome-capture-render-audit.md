# 采集和上屏：逐项对照 Chrome / WebRTC（2026-11-29）

> 只读审查：没有编译，没有跑测试。我们这边是 `queue-head`（bdebf15）。
> 源码（BSD-3，稀疏检出，只当数据读）：Chromium `chromium/`、WebRTC `webrtc/`，在会话草稿目录的 `chromium-src/` 下。
> eframe 0.32.3 的源码读的是 cargo 缓存里的现成文件，没有跑 cargo。
>
> 标记：**已核实** = 这次读到了原文（给文件和行号）；**推断** = 从源码或经验推出，源码和实机上都没证实。
> 按 CLAUDE.md 的规则：**推断的条目不作为改代码的理由**，只作为“先量什么”。
>
> 简称（Chromium 路径从源码根算）：
> - `dcd.cc` = `content/browser/media/capture/desktop_capture_device.cc`
> - `oracle.cc` = `media/capture/content/video_capture_oracle.cc`
> - `llvra.cc` = `third_party/blink/renderer/modules/mediastream/low_latency_video_renderer_algorithm.cc`
> - `wmpms.cc` = `third_party/blink/renderer/modules/mediastream/web_media_player_ms_compositor.cc`
> - `adapter.cc` = `remoting/protocol/webrtc_video_renderer_adapter.cc`
> - `win/`、`mac/`、`linux/` = WebRTC `modules/desktop_capture/` 下的同名目录
>
> 已有文档，这份在它们的基础上补：`chrome-remote-desktop.md`、`chrome-windows.md`、`chrome-mac.md`、`chrome-linux.md`、`W-win-capture.md`。
> 解码前的抖动缓冲、解码调度、NACK 由 `webrtc-recv-audit.md` 管，这里从解码器吐出一帧之后开始。

---

## 全链路导读（采集和上屏）

给产品负责人的白话版。先说 Chrome 怎么做，再说我们哪里不一样。

### 一、Chrome 怎么采一块屏幕

1. **采集器按系统分**：Windows 用 DXGI 桌面复制（Win11 24H2 以后整屏改用 WGC），失败退到 GDI；Mac 用 ScreenCaptureKit；Linux 用 X11（有 XDamage），Wayland 走 PipeWire。
   （`dcd.cc:1421-1465`，`win/screen_capturer_win.cc:44-62`，`linux/screen_capturer_linux.cc:25-47`。）**已核实**
2. **采的节奏很朴素**：浏览器里“共享屏幕”用的 `DesktopCaptureDevice` 是一个**定时器**：按网页要的帧率定时去采，上一帧没采完不排下一帧，
   采集耗时不超过一个核的一半。画面没变就不往下送（“零赫兹”）。（`dcd.cc:87`、`:697-707`、`:1374-1382`。）**已核实**
   它**没有**用 `VideoCaptureOracle`（下面的“选帧大脑”）：在这次检出的代码里，Oracle 没有任何调用者
   （只有它自己和单元测试）；它的调用者按文件头注释看是 viz 的标签页、窗口抓取，那部分源码不在检出里。**已核实（没有调用者）／推断（调用者是谁）**
3. **变了哪里**：Windows 的 DXGI 直接告诉你“脏矩形”和“移动矩形”（`win/dxgi_output_duplicator.cc:342-353`）；Mac 的 SCK 给 dirty rects；
   X11 靠 XDamage；系统不告诉的（GDI、窗口采集）由 `DesktopCapturerDifferWrapper` 把新旧两帧按 32×32 的块比一遍（`desktop_capturer_differ_wrapper.cc:202-237`，`differ_block.h:20`）。**已核实**
4. **鼠标光标**：浏览器共享屏幕时，`DesktopAndCursorComposer` 把光标**画进**画面里（`dcd.cc:1507`、`:1525`）；
   Chrome 远程桌面（CRD）反过来：光标不进画面，另开一条路只发光标**形状**（变了才发），客户端自己在本地鼠标位置上画，所以光标跟手没有延迟。
   （`remoting/host/mouse_shape_pump.cc`，形状 10–100 ms 轮询一次：`webrtc_mouse_cursor_monitor_adaptor.cc:21-24`。）**已核实**
5. **黑屏兜底**：Windows 的 DXGI 采集外面套两层：先查是不是全黑（每隔 105 个像素抽一个，全是 0 就算黑），黑了就报临时错误；再外面一层，
   主采集器一出错就**当场**用 GDI 采这一帧。（`blank_detector_desktop_capturer_wrapper.cc:120-136`、`fallback_desktop_capturer_wrapper.cc:343-352`。）**已核实**

### 二、Chrome 怎么决定“要不要采这一帧”（选帧大脑）

`VideoCaptureOracle`（`oracle.cc`）是给“抓别人画出来的东西”用的：它被告知每一次画面更新（带着变化的矩形），决定采不采：
- **平时**：用一个“令牌桶”把输出摊匀（`smooth_event_sampler.cc:19-44`）。
- **发现动画**（比如窗口里在放视频）：看最近 1–2 秒里**同一个矩形**反复变，且这个矩形占变化像素的 2/3 以上、周期不慢于 12 帧/秒，
  就**锁定这个周期**，按它的节拍采，并且**把帧时间戳改写成均匀的**（`animated_content_sampler.cc:26-42`、`:51`、`:99-110`）。**已核实**
- **刷新请求**（静止时每秒 1–5 帧保活）和**刷新要求**（比如鼠标动了，优先级和画面更新一样）的区别：`oracle.cc:158-190`。动画刚停 250 ms 内不接受刷新请求。**已核实**
- **分辨率**：目标面积按“缓冲池用了多少”和“下游说自己忙到几成”（`VideoCaptureFeedback.resource_utilization`）来升降，
  高度只落在 90 像素一档的整数上，相邻两档面积至少差 15%（`capture_resolution_chooser.cc:21`、`:28`；`oracle.cc:36-47`、`:497-512`）；
  两次改尺寸至少隔 3 秒（`oracle.h:170`）；动画时要连续闲 30 秒才允许放大（`oracle.cc:57`）。**已核实**

### 三、Chrome 怎么采摄像头

和屏幕共用同一套“缓冲池”和“反馈”：采集卡出的是 NV12（Windows 用 D3D11 纹理、Mac 用 IOSurface、Linux 用 V4L2 的 DMA-BUF），
放进一个固定大小的缓冲池（默认 4 个，Windows 零拷贝 10 个，Mac 15 个），**池子用光了就丢新来的帧**；
消费者通过 `VideoCaptureFeedback` 回报利用率、最大帧率、最大像素。像素格式按偏好表协商（V4L2 把 MJPEG 放在大分辨率时优先）。
（`video_capture_buffer_pool_util.cc:12-47`、`video_capture_buffer_pool_impl.cc:237-300`、`video_capture_feedback.h:30-120`、
`v4l2_capture_delegate.cc:63-98`、`video_capture_device_mf_win.cc:438-448`、`apple/video_capture_device_avfoundation.mm:475`。）**已核实**
我们要学的是三条：**缓冲复用并统计占用、下游忙了回报给采集、池满了丢哪一帧有明确规矩**。

### 四、Chrome 怎么把解码出的一帧放上屏幕

1. **浏览器里的 WebRTC 视频**：解码器的输出进一个队列，由合成器在每个垂直同步（vsync）的时间点来取。
   远程桌面这类“低延迟”流用 `LowLatencyVideoRendererAlgorithm`：每次 vsync 按“距离上次过了几个帧时长”决定出几帧，
   队列里多了就**排空模式**（一次出两倍的帧）、持续排着还不空就多丢一帧、超过 7 帧直接只留最后一帧；
   合成器 50 ms 没来取就把队列清掉（`llvra.cc:15-23`、`:84-100`、`:161-205`；`wmpms.cc:220-221`、`:633-636`）。**已核实**
   这个算法只有在发送端告诉“最多容忍几帧合成延迟”（`maximum_composition_delay_in_frames`）时才打开（`video_renderer_algorithm_wrapper.cc:30-43`，
   值由 WebRTC 的 `VCMTiming` 给：`generic_decoder.cc:154-158`）。**已核实**
2. **上屏方式**：解码出的缓冲留在显存里，不经过 CPU。Mac 把 IOSurface 直接当 `CALayer.contents` 交给系统窗口服务器合成；
   Windows 用 DirectComposition 把 NV12 视频当叠加层（带 YUV 转换的视频处理器）；其他情况当纹理合成。
   （`ui/accelerated_widget_mac/ca_renderer_layer_tree.mm:1433`、`components/viz/service/display/dc_layer_overlay.cc:69-220`、`ca_layer_overlay.cc:668-690`；
   Mac 部分 `chrome-mac.md` §6 已详细写过。）**已核实**
3. **CRD 自己的客户端**：Chromium 里的 `remoting/client` **只是 ChromeOS 的原生客户端**（`client/GEMINI.md`），网页版、手机版的客户端不在 Chromium 里。**已核实**
   这个原生客户端收到解码帧后：post 到主线程 → 在线程池里用 libyuv 把 YUV 转成 RGB → `DrawFrame(frame, done)`，`done` 回调里才记“渲染完成”时刻
   （`adapter.cc:59-110`、`:227-262`）。主机把播放延迟设成 0，客户端“收到就画”（`adapter.cc:163-165`）。**已核实**
   所以：**CRD 的原生客户端不是“快”的参照**（CPU 转颜色），它值得学的是**逐帧的计时**（收到、解完、渲染完，和主机侧的计时配对，`frame_stats.h:29-61`）。
   网页版 CRD 走浏览器 `<video>`，用的就是上面第 1、2 条（**推断**，源码不在检出里）。

### 五、我们哪里不一样（一句话版）

| 环节 | Chrome | 我们 |
|---|---|---|
| 采集唤醒 | 定时器（默认 30 帧，有输入时加速） | **系统出新画面就唤醒编码**（DXGI 每 2 ms 问一次、SCK 回调），上限 60 帧；比 CRD 快 |
| 选帧 | 屏幕采集：定时器 + 零赫兹；标签页：Oracle（动画锁定、改时间戳） | 来一帧采一帧，编码忙就跳过、编完取最新；**没有动画检测，没有改时间戳** |
| 变化区域 | 系统给的脏矩形 + 块比较兜底 | 系统给的**丢掉**；Windows/Mac 靠“系统交来了新画面”判断变了，X11 整屏比较；`core/changes.rs` 有结构但真采集不喂 |
| 光标 | CRD：形状另发、本地画；浏览器：画进画面 | **光标既不进画面也不另发**，控制端看到的永远是本地的箭头；通道留着没用 |
| 缓冲 | 固定池 + 占用统计 + 下游反馈 | CPU 画面有简单复用；**Windows 显卡画面每帧新建纹理和视图**；没有占用统计、没有反馈 |
| 采集→编码零拷贝 | 桌面采集本身多数是 CPU 路径（DXGI 读回 → libyuv）；摄像头走 GPU 缓冲 | **Mac 全程零拷贝**；Windows 转颜色在显卡上，但 MF 编码器不收显卡纹理，要读回 |
| 解码后队列 | 低延迟算法：排空、缩队、7 帧上限、50 ms 超时清 | **只留最新一帧**（比 Chrome 更激进）；但**解码前**的队列无上限 |
| 上屏 | 显存里的缓冲直接合成/叠加 | NV12 每帧 CPU→显存上传（`glTexSubImage2D`），egui 的 OpenGL 里画；vsync 开着 |
| 上屏计时 | CRD 有“渲染完成”时刻 | **只量到“交给界面”**，不量真正画出来 |

---

## 组件对照表

状态：一致 / 有但不同 / 缺 / 我们不需要。影响一栏的“延迟、流畅、清晰”：+ 表示有，空表示基本无；带 **推断** 的是没量过的。

### 采集

| Chrome 组件（文件） | 做什么 | 我们（文件） | 状态 | 影响 |
|---|---|---|---|---|
| `DesktopCaptureDevice`（`dcd.cc`） | 定时采；CPU 占用上限 50%；零赫兹；刷新请求 | `capture.rs` 采集线程 + `host.rs:802` 的 `tick_or_wake` | 有但不同：我们事件驱动，更快 | 延迟 +（我们好） |
| 高精度定时器、显示器不睡（`dcd.cc:147-170`、`:1386-1401`） | 采集期间提高定时器精度、不让显示器睡 | `windows.rs:278-321`（`FineTimer`、`DisplayAwake`） | 一致（`chrome-windows.md` §0.2 说“没有”，已过时，见末尾订正） | 流畅 |
| DXGI 桌面复制（`win/dxgi_output_duplicator.cc:48`、`:207`、`:221`） | 超时 0 地问；`AccumulatedFrames>0` 才算新画面 | `windows.rs:673-745` | 一致（我们另加 2 ms 睡眠轮询，`capture.rs:42-63`，理由见该处注释） | 延迟 |
| DXGI 脏矩形/移动矩形（`win/dxgi_output_duplicator.cc:342-353`） | 只拷变了的区域，填 `updated_region` | 没读 `GetFrameDirtyRects` | **缺** | 清晰、省带宽 **推断** |
| WGC（`win/wgc_capture_session.cc`；`dcd.cc:1433-1446`） | Win11 24H2 起整屏用；窗口一直用 | 无 | 缺，**我们暂时不需要**（Chrome 也只在 24H2 起用，见 `chrome-windows.md` §10） | |
| GDI 兜底（`fallback_desktop_capturer_wrapper.cc:343-352`） | 主采集器**每次**失败都当场用 GDI 采这一帧 | `windows.rs:708`、`:745`、`:771`（`Pending::Gdi`）、`:605-670`（`read_gdi`）：只有**第一帧**超时才用 GDI | 有但不同 | 出错期间画面停住 |
| 黑屏检测（`blank_detector_desktop_capturer_wrapper.cc:120-136`） | 每 105 个像素抽一个，全 0 报临时错误 | 运行中无；`pixel.rs:66` 的 `mean_luma` 只给体检用（`screen_check.rs:78`） | **缺**（运行中） | 失败原因看不见 |
| 差异检测（`desktop_capturer_differ_wrapper.cc`、`differ_block.cc`） | 32×32 块比较，只比系统给的提示区域 | `capture.rs:246-275` 整屏 `==`（仅 CPU 画面）；GPU 画面“系统交来就算变” | 有但不同 | CPU 省不省 **推断** |
| `ScreenCapturerX11`（`linux/x11/screen_capturer_x11.cc:118-156`、`:404-413`） | XDamage 事件 + 只同步受损区域 | `x11.rs:386-414`：收 DamageNotify 但只用“有没有”，整屏 `ShmGetImage` | 有但不同 | 4K 上 CPU 开销 **推断** |
| PipeWire / Wayland（`linux/wayland/`） | 门户授权 + DMA-BUF | 无；`guide.rs:202-212` 明确告诉用户换 Xorg | **缺**（有诚实提示） | 覆盖面 |
| SCK（`mac/screen_capturer_sck.mm:644-700`；Chrome `screen_capture_kit_device_mac.mm`） | 420v、IOSurface、脏矩形 | `macos.rs:481-500`、`:597-646` | 一致（脏矩形缺，见表下一项）；`chrome-mac.md` §10 已对过 | |
| SCK 脏矩形（`mac/screen_capturer_sck.mm:644`、`:676-700`） | 用 `SCStreamFrameInfoDirtyRects` 填更新区域 | 不读 | **缺** | 同上 |
| 鼠标光标监视（`mouse_cursor_monitor_win.cc:97-140`、`_mac.mm:127`、`linux/x11/mouse_cursor_monitor_x11.cc:120`） | Windows `GetCursorInfo`、Mac `NSCursor.currentSystemCursor`、X11 `XFixesCursorNotify` | 只有位置查询（`windows.rs:201`、`macos.rs:315`、`x11.rs:213`），给输入换算用 | **缺**（形状） | 体验（见缺口 2） |
| 光标画进画面（`desktop_and_cursor_composer.cc:68-150`） | 把光标画到帧里再还原 | Mac `setShowsCursor(false)`（`macos.rs:495`）；DXGI 画面本来不含光标 | 我们不需要（光标走另一条路，但那条路没做） | |
| `FullScreenWindowDetector`（`full_screen_window_detector.cc`） | 演示文稿全屏时自动切到那个窗口 | 无 | 我们不需要（整屏采集） | |
| 采集进程隔离（`remoting/host/desktop_session_agent.cc`、`ipc_video_frame_capturer.cc:84-122`） | 采集在桌面会话里的代理进程，帧经共享内存回主进程 | `winservice.rs`、`winsession.rs`（`follow_input_desktop`） | 有但不同（细节归 `G-unattended.md`） | 锁屏/UAC |
| 主机分辨率跟随（`remoting/host/resizing_host_observer.cc:29`、`desktop_resizer_*.cc`） | 按客户端窗口改**主机真实分辨率**，限 1 次/秒 | 无；我们只在采集/编码上缩放（`viewsize.rs`、`host.rs:841-851`） | **缺**（无显示器设备相关） | 清晰（无屏设备上）见缺口 9 |

### 选帧、节奏

| Chrome 组件 | 做什么 | 我们 | 状态 | 影响 |
|---|---|---|---|---|
| `VideoCaptureOracle`（`oracle.cc:141-232`） | 决定采不采；刷新请求/要求 | `host.rs:853-862` 的 `frame_gate`、`wants_frame` | 有但不同（职责分散在发送端，另一份审查在管） | |
| `SmoothEventSampler`（令牌桶，容量 1.5 个周期，`smooth_event_sampler.cc:19-44`） | 把事件摊匀到目标帧率 | 无：每个新画面都往下送，由 `frame_gate`/`governor` 限 | 有但不同 | 流畅（视频内容）**推断** |
| `AnimatedContentSampler`（`animated_content_sampler.cc:26-42`、`:51`、`:99-110`） | 锁定窗口里动画的周期，按它采，改时间戳 | 无 | **缺** | 窗口播视频时的均匀度 **推断** |
| `CaptureResolutionChooser`（`capture_resolution_chooser.cc:21`、`:28`） | 目标尺寸吸附到 90 像素一档、相邻档面积差≥15% | `scale.rs` 的 `encode_size`（另一份审查）+ `viewsize.rs`（窗口 500 ms 防抖、变化 <10% 不发） | 有但不同 | 清晰/稳定 |
| 下游利用率反馈（`video_capture_feedback.h:30-120`；`oracle.cc:339-402`） | 下游报“用了容量几成”，采集据此升降尺寸 | 只有 `set_target_size`（`capture.rs` `ScreenSource`）；采集不知道编码器忙 | **缺** | 主机 GPU/CPU 浪费 **推断**（见缺口 3） |
| 刷新请求（`dcd.cc:599-621`） | 要一帧新的，绕过零赫兹 | `host.rs:855` `wants_frame`，直接拿槽里最新一帧，不用重采 | 一致（更省） | |
| CRD 帧调度（`webrtc_frame_scheduler_constant_rate.cc`） | 固定帧率轮询，有输入加速到 5 ms | 事件唤醒 | 有但不同 | 延迟 +（我们好） |

### 缓冲、零拷贝（含摄像头）

| Chrome 组件 | 做什么 | 我们 | 状态 | 影响 |
|---|---|---|---|---|
| `VideoCaptureBufferPool`（`video_capture_buffer_pool_impl.cc:237-300`、`_util.cc:12-47`） | 固定池（默认 4/Win 零拷贝 10/Mac 15）、复用、占用率 | CPU 画面 `spare`/`returned` 复用（`capture.rs:246-282`）；**Windows 显卡画面每帧新建纹理**（`wingpu.rs:170-175` 注释“新的一张纹理”，`:252-275`） | 有但不同 | Windows 每帧分配 **推断** |
| 池满丢哪帧（`video_capture_device.cc:186`） | 丢**新来的**，返回 `kMaxBufferCountExceeded` | 槽位替换：丢**旧的**留新的（`capture.rs:263`） | 有但不同，**有意**（延迟优先） | |
| MF 摄像头 D3D11 NV12 零拷贝（`win/video_capture_device_mf_win.cc:438-448`、`:2253-2300`） | 采集卡出 NV12 纹理，共享给 GPU 进程；Win 上同时最多持 10 个 | 桌面：`wingpu.rs` NV12 纹理，但 MF 编码器不收（`media/lib.rs:222-236` 只有 VT 认句柄） | 有但不同 | Windows 每帧读回 **已核实机制**，成本 **推断** |
| AVFoundation IOSurface（`apple/video_capture_device_avfoundation.mm:475`、`:957-1004`） | 迟到的帧直接丢；NV12 IOSurface 零拷贝 | SCK→IOSurface→VT（`macos.rs:608-646`） | 一致 | |
| V4L2（`linux/v4l2_capture_delegate.cc:63-98`） | 4 个 mmap 缓冲、格式偏好表、大分辨率优先 MJPEG | X11 `ShmGetImage` 到共享内存段（`x11.rs:238-300`） | 我们不需要（不采摄像头） | |
| 像素格式协商 | 偏好表 + 转换表 | Windows 只认 BGRA8（`windows.rs` `stage` 里报“不受支持”）；Mac 只认 420v（`macos.rs:612-623` 报错不降级）；X11 24/32 位 TrueColor | 有但不同，**有意**（不静默降级） | |

### 显示

| Chrome 组件 | 做什么 | 我们 | 状态 | 影响 |
|---|---|---|---|---|
| 低延迟渲染算法（`llvra.cc:15-23`、`:161-205`） | 排空、缩队、7 帧上限 | `FrameSlot` 单槽，新的覆盖旧的（`gui/session.rs:526-552`） | 有但不同：解码后只留 1 帧，更激进 | 延迟 + |
| 合成器超时清队（`wmpms.cc:220-221`） | 50 ms 没来取就清 | 无需：单槽 | 我们不需要 | |
| 解码前队列 | 硬解有输出上限，超了丢 | `std::sync::mpsc::channel` 无上限（`controller.rs:290`），结果通道也无上限（`:291`） | **缺** | 解码慢时堆积（`chrome-mac.md` §0 第 4 条同一问题） |
| vsync 对齐（`platform/peerconnection/vsync_tick_provider.h`、`vsync_provider.cc`） | 帧在合成器的 BeginFrame 里取；vsync 停了回退定时器 | eframe `vsync: true`（`epi.rs:432`）、`SwapInterval::Wait(1)`（`glow_integration.rs:923-924`）；`request_repaint` 触发重绘 | 一致（原理同） | 平均多等半个 vsync |
| CALayer / IOSurface（`ca_renderer_layer_tree.mm:1433`） | 缓冲直接交窗口服务器 | 无；`media/gl.rs:130-170` 每帧 `glTexSubImage2D` | **缺**（已有方案 `chrome-mac.md` §8） | 3–6 ms **推断** |
| DirectComposition 视频叠加（`dc_layer_overlay.cc:69-220`） | NV12 视频当叠加层，系统做 YUV→RGB | 无（Windows 控制端是 MF 解码读回 → GL） | 缺 | **推断** |
| 共享图像（`gpu/command_buffer/service/shared_image/`：`d3d_image_backing.cc`、`iosurface_image_backing.mm`、`dcomp_*`） | 解码缓冲跨 API 共享，带栅栏 | 无 | 缺 | |
| 颜色转换位置 | GPU（合成器/叠加层） | GPU（`gl.rs:30-46` 着色器，BT.601）；Mac 默认 BGRA 路径仍在 CPU（`chrome-mac.md` §1） | 一致（NV12 路径）／有但不同（Mac 默认路径） | |
| 高 DPI | 像素比例由合成器处理 | `coords.rs:16-35` `fit` 用 `pixels_per_point`；`viewsize.rs:30-40` 按像素告诉主机 | 一致 | 清晰 |
| CRD 逐帧计时（`adapter.cc:262-276`、`frame_stats.h:29-61`） | 收到/解完/渲染完，和主机侧配对 | `controller.rs:534-538` 只量“交给界面”；`viewer.rs:104-132` 量换上间隔和上传 | **缺**（渲染完成时刻） | 看不见 |
| Android（`MediaCodecBridge.java:1042-1052`、`MediaCodecBridgeBuilder.java:81`） | `releaseOutputBuffer(i, true)` 画到 Surface；低延迟键 | `mobile/src/android/codec.rs:113-137`、`decoder_setup.rs` | 一致 | |

---

## 缺口（按预期影响排序）

排序依据：对产品负责人关心的三件事（延迟、流畅、清晰）的预期作用，加上对“常驻跑 Agent 的人”这个目标用户的价值。
**每条先说 Chrome 的原文，再说我们的，再说证据，最后是建议。** 建议里凡是依赖“推断”的，都写成“先量什么”，不直接改代码。

### 缺口 1：不知道解码之后到真正上屏花多久（量尺缺失）

- **Chrome**：CRD 给每一帧记“收到、解完、渲染完”三个时刻，渲染完是在 `DrawFrame` 的完成回调里记的，再和主机侧计时按帧号配对：
  `adapter.cc:262-276`（`FrameRendered` 里 `client_stats->time_rendered = base::TimeTicks::Now()`，`:276`）；
  `frame_stats.h:29-61`（字段列表，`chrome-remote-desktop.md` §1 已摘）。Blink 低延迟渲染算法另外统计队列长度、丢帧、排空次数（`llvra.cc:244-290`）。**已核实**
- **我们**：`controller.rs:534-538` 的 `present_us` 量的是 `sink.present()` 返回花的时间，也就是**把画面放进单槽**的时间（`gui/session.rs:593-595`）；
  界面线程什么时候取走、什么时候真画出来、等了几个 vsync，都没记。`viewer.rs:104-132` 的日志只有“换上帧数、相邻间隔、上传耗时”。
  `FrameSlot::put` 覆盖旧画面时不计数（`session.rs:548-555`），丢了几帧只能用“解码帧数 − 换上帧数”倒推。**已核实**
- **证据**：产品负责人的问题“解码到上屏还没量”本身就是证据：现在这段时间无法回答。CLAUDE.md 的 What → Why → How：这一步 What 都没有。
- **建议：改造**（照 CRD 的做法，几十行，只加计时不改行为）：
  1. 单槽里带“放入时刻”；绘制回调开始时记“取走时刻”，得到“槽里等了多久”（这是界面线程忙不忙的直接读数）；
  2. 被覆盖丢掉的帧计数；
  3. 绘制回调结束后记“提交完成”；真正的“上屏”时刻在 Mac 用 `CVDisplayLink`/`presentedHandler`、Windows 用 `DwmGetCompositionTimingInfo` 对 `cFrame` 的办法，先不做，第一步只要 1–3；
  4. 进 `ViewFrame` 记录，和 `window.decode` 并排，写进“界面显示”那行日志。
- **价值**：这是下面缺口 6、7 的前提。**不拿它回答“该不该上零拷贝”前，缺口 6 只是推断。**

### 缺口 2：光标的形状和主机上的位置都不传

- **Chrome**：CRD 主机把光标**形状**单独发（变了才发，`MouseShapePump::OnMouseCursor`，`mouse_shape_pump.cc:56-103`），
  形状来自三个平台各自的监视器：Windows `GetCursorInfo` 轮询（`mouse_cursor_monitor_win.cc:97-140`，连“光标被应用隐藏”也发一个空图）、
  Mac `[NSCursor currentSystemCursor]`（`mouse_cursor_monitor_mac.mm:127`）、X11 `XFixesCursorNotify` 事件（`linux/x11/mouse_cursor_monitor_x11.cc:120`）。
  轮询间隔 10–100 ms（`webrtc_mouse_cursor_monitor_adaptor.cc:21-24`）。
  **主机光标位置**也可以发（`SetSendCursorPositionToClient`，`mouse_shape_pump.cc:42-52`，关掉时“revert to tracking the cursor position locally”），
  用在主机上有别人（或程序）在动鼠标时，客户端看得到。**已核实**
- **我们**：画面里没有光标（Mac `setShowsCursor(false)`，`macos.rs:495`；DXGI 的桌面图像本来不含光标，
  `windows.rs:717` 注释“画面里不含光标”）；`Channel::Cursor` 在协议里留了位置（`proto.rs:50-51`、`:67`、`:80`），
  但两端收到都当坏包丢（`host.rs:555`、`controller.rs:681`），没有任何代码发它；观看窗口除了工具条拖动外从不设光标图标
  （`gui/viewer.rs:340-342` 是仅有的两处）。所以控制端永远是系统的箭头。**已核实**
- **证据**（延迟这一面）：控制端自己的光标在本地画，**零延迟**，这一点和 CRD 一致，是好的；坏的是**形状不对**
  （文字框里该是竖线、边缘该是拖拽箭头、忙的时候该是沙漏）和**主机上被别的东西移动的光标看不见**。**已核实**
- **为什么排第二**：CLAUDE.md 的目标用户是“在自己电脑上常驻跑 AI Agent 的人”。Agent 在主机上动鼠标（computer use），
  控制端上看着画面里的东西在变，却看不到光标去了哪、点的是哪，只能猜。CRD 有位置通道恰恰是为这个。
- **建议：移植设计**（不抄代码）：
  - 形状：主机侧监视器按平台各写一个（三个都是几十行系统调用），变了才发，用已留好的 `Channel::Cursor`（不可靠、优先级本来就排在画面前面：`proto.rs:105-109`）；
    控制端在本地鼠标位置上画，隐藏本地箭头。
  - 位置：默认关，Agent 模式或主机本地有输入时打开（照 CRD 的 `SetSendCursorPositionToClient`），用归一化坐标，控制端用 `coords.rs:denormalize`（现在没人调用）。
  - 先量：位置事件频率和字节数；形状大小（CRD 直接发 ARGB，按 32×32 约 4 KB，变一次发一次）。**推断**（字节量）→ 先做形状，位置等 Agent 场景接上再做。

### 缺口 3：采集不知道编码器忙；Windows 显卡画面每帧新建纹理，没有缓冲池

- **Chrome**：缓冲池有占用率（`video_capture_buffer_pool_impl.cc:237-248` `GetBufferPoolUtilization`），
  池子里的缓冲复用（`:262-282`），池满时丢新帧（`:296` `kMaxBufferCountExceeded`，`video_capture_device.cc:186`）；
  下游回报 `resource_utilization`/`max_framerate_fps`/`max_pixels`（`video_capture_feedback.h:60-100`），
  Oracle 用 200 ms 半衰期的占用率和 1 秒半衰期的下游利用率调采集尺寸（`oracle.cc:33-47`、`:497-512`）。**已核实**
- **我们**：
  - 采集线程只受 `max_fps` 约束（`capture.rs:302-355`，间隔 `interval` 来自 `start` 参数）；会话循环在编码器忙时 `continue` 掉（`host.rs:856-858`），
    但采集线程不知道，照样每来一个新画面就做一次桌面拷贝 + 视频处理器转 NV12 + 新建纹理（`windows.rs:710-745`、`wingpu.rs:164-232`）。**已核实（机制）**
  - 每帧新建一张 NV12 纹理、一个输入视图、一个输出视图：`wingpu.rs:170-175` 的注释写明“新的一张纹理：上一张可能还在编码器里”，
    `:177-211` 每帧建两个视图。没有池、没有复用。**已核实**
  - 日志里已有“采集 新画面 N 帧”和“编码任务”两个数（`capture.rs:484-520` 的 `stats_line`、`host.rs` 的编码统计），所以浪费的帧数**能直接读出来**。
- **证据缺口**：新建纹理和视图每帧花多少、编码忙时多出来的转换占 GPU 几成，**没量过**。11-29 的实测里 Windows 只有 18–25 帧/秒新画面，
  编码 11–12 ms，这个场景下浪费很小；浪费大的是 60 Hz 内容（视频、动画）而编码 25 帧时。**推断**
- **建议：先量，再改造**：
  1. 给 `convert()` 加计时（`texture()`+两个视图+`VideoProcessorBlt` 提交），写进采集那一行日志；再加一项“采集了但没编码的帧数”（采集帧数 − 编码任务数）。
  2. 若 60 Hz 内容上这两项可观，再做：纹理按编码尺寸建一个 3–4 张的小池（Chrome 默认 4，`video_capture_buffer_pool_util.h:12`），
     用完（编码线程放掉 `Arc<WinFrame>`）才还；采集线程在池空时**不转换**，直接等下一帧（等于 Chrome 的“池满丢新帧”，但我们丢的是还没转换的那帧，比丢已转换的更省）。
  3. **不要**照搬 Chrome“池满丢新的”到槽位替换上：我们的槽位替换丢旧的留新的，对延迟更好（见“有意不同”）。

### 缺口 4：Windows 采集到编码没有零拷贝，要读回再交 MF

- **Chrome**：桌面采集本身在 Chrome 里**也不是零拷贝**：DXGI 帧 `Map` 读回，再 `libyuv::ARGBToI420`（`dcd.cc:1024`）、必要时 `I420Scale`（`:1088`），全在 CPU。
  只有 WGC 的纹理模式（24H2 起，`allow_wgc_using_texture`，`dcd.cc:1453`）才交 GPU 纹理。**已核实**
  摄像头那一路才是 GPU 缓冲全程不落地（MF D3D11 NV12 → 共享纹理，`video_capture_device_mf_win.cc:2253-2300`），
  Chrome 的 MF 编码器收纹理时也要在自己的设备上先拷一份（`chrome-windows.md` §0.3，`MFVEA:2475-2547`）。**已核实（沿用已有文档）**
- **我们**：转颜色在显卡上（`wingpu.rs`），但 `GpuHandle::D3d11Texture` 只有 `read_nv12` 读回这一条路（`wingpu.rs:316-360`）：
  `media/lib.rs:222-236` 里认句柄的只有 VT（`CvPixelBuffer`）；Windows 的 MF 编码器没有实现 `accepts`/`encode_gpu`，所以 NV12 先读回内存再交 MFT。**已核实**
- **证据**：每帧 2240×1400 NV12 约 4.7 MB 读回，`Map` 要等显卡做完；与采集线程共用一个设备、开着多线程保护（`wingpu.rs:71-75`）。
  对 1.3 s 停顿有没有关系还是**推断**（`chrome-windows.md` §13）。
- **建议**：沿用 `chrome-windows.md` §0.3，**不重复**；这里只补一句：**Chrome 的桌面采集不是这条的参照**（它自己就读回），参照是 Sunshine 和 Chrome 的 MF 摄像头路径。
  先看 `W-win-capture.md` 要的新日志（“合成 N 帧”比“交来 N 次”多不多），再定排第几。

### 缺口 5：系统给的“哪里变了”全丢掉了

- **Chrome**：Windows 脏矩形/移动矩形（`win/dxgi_output_duplicator.cc:342-353`，之后只拷变了的区域 `:246-255`）；
  Mac `SCStreamFrameInfoDirtyRects`（`mac/screen_capturer_sck.mm:644`）；X11 XDamage 区域（`linux/x11/screen_capturer_x11.cc:404-413`）；
  系统不给的由 `DesktopCapturerDifferWrapper` 在提示区域内做 32×32 块比较（`desktop_capturer_differ_wrapper.cc:220-230`，块大小 `differ_block.h:20`）。
  `updated_region().is_empty()` 直接让 CRD/浏览器不送这一帧（`dcd.cc:697-707`）。**已核实**
- **我们**：`core/changes.rs` 已经有脏区域、移动区域和累计的数据结构（`changes.rs:1-12` 文档、`Accum`、`ChangeFeed`），
  文档自己写着“产品的真后端不用它…以后单独立项”。真采集端一个都不填：
  - Windows：`AccumulatedFrames` 和 `LastPresentTime` 只用来数“合成了几帧”和判断是不是只动鼠标（`windows.rs:717-733`），**没调 `GetFrameDirtyRects`**；
  - X11：`DamageNotify` 的 `e.area` 只做“和显示器相交吗”（`x11.rs:386-390`）后就丢；
  - Mac：不读。
  GPU 路径的画面 `same_content` 永远是“不同”（`frame.rs:49-54`），所以 Windows 上凡是 `LastPresentTime != 0` 的帧都算“变了”，
  哪怕只闪了一下光标插入符、变化只有几十个像素。**已核实**
- **证据**：量尺能直接给：给采集线程加一行统计“脏面积占比的分布”（DXGI 一次调用，几乎免费）。**现在没有数，影响大小是推断。**
  可能的用处（都是**推断**）：① 过滤“present 了但没变”的帧；② 给编码器当 ROI/跳过提示；③ 静止后按区域补清晰（CLAUDE.md“块编码以后给静止文字补无损”需要它）；
  ④ 缺口 8 里动画检测的前提（Oracle 的动画锁定靠“同一个矩形反复变”）。
- **建议：先量，再改造**：先只做“采集端读脏矩形、写日志”（三个系统各一次调用，不进编码路径），看分布，再决定喂 `ChangeFeed`。

### 缺口 6：显示这一段每一步都是同步的 CPU 拷贝，没有零拷贝

- **Chrome**：解码缓冲留在显存里，Mac 直接当 `CALayer.contents`（`ca_renderer_layer_tree.mm:1433`）或按平面绑纹理
  （`iosurface_image_backing.mm:1745-1790`）；Windows 当 DComp 叠加层（`dc_layer_overlay.cc`，多路视频时先等 5 帧再升叠加层 `:34-36`）；
  缓冲保留到显卡栅栏过了（`video_toolbox_frame_converter.cc:197-247`，`chrome-mac.md` §5）。**已核实**
- **我们**：解码线程把画面拷进 `Arc<Nv12>`（Mac 默认走 BGRA→CPU 转 RGB，`chrome-mac.md` §1），
  界面线程在绘制回调里 `glTexSubImage2D` 同步上传两个平面（`media/gl.rs:130-170`，`yuv.rs:62-90`），一份纹理、没有 PBO、没有双缓冲，
  所以上传时 GL 要等显卡上一帧读完这张纹理（**推断**，驱动行为）。上传耗时已经有日志：`viewer.rs:104-132` 的“显卡路径（NV12）上传纹理 N 次 X ms”。**已核实（机制）**
  `eframe` 默认开 vsync（`epi.rs:432`、`glow_integration.rs:923-924`，我们没改：`gui/app.rs:112-116`），一个窗口一次 `swap_buffers` 要等 vsync；
  观看窗口是 `show_viewport_immediate`（`viewer.rs:222`），和主窗口同在 UI 线程画。**多窗口时 swap 是不是互相等**：**推断**，没量。
- **证据**：缺口 1 的数据还没有。`chrome-mac.md` §0 的 3–6 ms 也是**推断**。
- **建议**：**先做缺口 1，再决定**。零拷贝本身的设计在 `chrome-mac.md` §8（方案 A，GL 绑 IOSurface），Windows 的对应做法（共享 NV12 纹理 → GL/D3D 互操作或 DComp 叠加）这里不展开，等数据。
  两个现在就能做的低风险小事（仍先量）：量“上传 vs 总绘制”；量观看窗口开着时主窗口是否也在 60 Hz 重绘（若是，swap 等待翻倍）。

### 缺口 7：解码之前没有积压上限；解码之后的策略和 Chrome 不同但不必照搬

- **Chrome**：解码后队列：`kMaxPostDecodeQueueSize = 7`，超过就只留最后一帧（`llvra.cc:17`、`:173-178`）；
  排空模式：队列比“允许的合成延迟”长时，每次 vsync 出两倍的帧（`:84-92`、`:182-197`）；
  稳态缩队：连续 10 次渲染时队里都还有更新的帧，就多丢一帧（`:20`、`:207-226`）；
  合成器 50 ms 不来取就清空队列（`wmpms.cc:220-221`、`:633-636`）。注释说原因：“we may run out of buffers in the HW decoder resulting in a fallback to SW decoder”（`llvra.cc:169-171`）。**已核实**
- **我们**：解码**后**只留 1 帧（`session.rs:526-555`），比 Chrome 的 7 帧上限更激进，延迟更低，不需要排空/缩队。
  解码**前**：`media.on_datagram_deferred` 每个完整帧都发给解码线程（`controller.rs:651-657`），任务通道和结果通道都无界（`:290-291`）；
  解码慢于到达时会一直积压，积压的每一帧还是要解的（H.264 依赖前帧）。`chrome-mac.md` §0 第 4 条已指出（饱和时“收到→解码完”p50 87 ms、p90 242 ms）。**已核实**
- **建议**：**留着解码后的单槽**（见“有意不同”）。解码前的上限属于 `webrtc-recv-audit.md` 的范围（抖动缓冲、解码调度），这里只登记，不重复建议。
  有一点要注意：Chrome 的硬解输出缓冲有限所以必须及时放，我们 Mac 上回调里就拷走了（`chrome-mac.md` §5），做零拷贝时这条会变成约束。

### 缺口 8：运行中没有“采到的是不是黑屏”的检测，也没有错误期间的后备采集

- **Chrome/WebRTC**：`BlankDetectorDesktopCapturerWrapper` 包在 DXGI 外面（`screen_capturer_win.cc:28-37`），
  第一批非黑帧到来之前，每帧抽 7489 个点（1024×768 时）比对全 0（`blank_detector_desktop_capturer_wrapper.cc:120-136`），全黑返回临时错误；
  `FallbackDesktopCapturerWrapper` 再在主采集器每次失败时立即用 GDI 采（`fallback_desktop_capturer_wrapper.cc:343-352`）。**已核实**
- **我们**：`capture.rs:302-355` 出错后关掉重开，间隔 100 ms 翻倍到 2 s（`:29-30`、`:296-300`），**这期间一帧都不出**；
  GDI 只在“重开后第一帧超 50 ms 没交”时用（`windows.rs:697-710`、`:745`）。`mean_luma` 只在体检（`screen_check.rs:78`）和实机测试（`tests/live.rs:96`）里用。
  DXGI 返回全黑但没报错（受保护内容、混合显卡输出在另一块卡上、RDP 断开）时，我们会把黑屏当正常画面一直发。**已核实（没有检测）／ 推断（这些场景会真的出全黑）**，后者见 `G-unattended.md` §RDP 断开（也标着“未核实”）。
- **建议：改造，但按 CLAUDE.md“诚实”原则**：
  - **不要**照搬“静默退 GDI”。要做的是：第一批 N 帧里抽样判断全黑（我们的 GPU 路径画面是 NV12，亮度平面抽样就行，不需要读回，可以在转换前对 BGRA 桌面纹理采样，或者对 NV12 读回一小块）；
    判定为黑就**报原因和办法**（“采集到的画面全黑：可能是受保护内容 / 主机显示器睡眠 / RDP 已断开……”），进 `PlatformError` 往上传到控制端界面。
  - 桌面中断期间（`ACCESS_LOST`）的退避上限先看 `W-win-capture.md` 新日志里“重开”计数，`chrome-windows.md` §9.3 的建议（上限 500 ms）保留。

### 缺口 9：主机分辨率不跟着窗口走（无显示器设备）

- **Chrome**：CRD 主机按客户端窗口尺寸**改主机真实分辨率**，在候选分辨率里按缩放比和宽高比打分，每秒最多一次
  （`resizing_host_observer.cc:29-60`，`desktop_resizer_win.cc`、`_mac.cc`）。视频布局消息里带 DPI（`control.proto:32-34`、`:147-171`）。**已核实**
- **我们**：只缩放，不改主机分辨率（`viewsize.rs` 发窗口像素，主机按它缩放编码，`host.rs:841-851`）；代码里没有 `ChangeDisplaySettings`、`CGDisplaySetDisplayMode` 之类调用。**已核实（grep）**
  对有显示器的机器合理（不打扰主机上的人）；对 Mac mini 没接屏幕时（CLAUDE.md 重点场景）：没接屏幕的 Mac 往往只有一个很小的默认分辨率，缩放到它只能“放大变糊”。
- **建议**：**不在这一层做**，归 `G-unattended.md` 和 `industry-privacy-virtual-display.md` 的虚拟显示器；这里登记缺口，附 Chrome 的参数（1 次/秒、按缩放比 + 宽高比选候选）。

### 缺口 10：Wayland 采集缺（Linux 主机）

- **Chrome**：Wayland 走门户 + PipeWire，帧可以是 DMA-BUF，并带光标元数据（`linux/wayland/`，`chrome-linux.md` §9 已详述）。**已核实**
- **我们**：只有 X11，Wayland 给出明确提示（`platform/src/session.rs:32-40`，`guide.rs:202-212`）。**已核实**
- **建议**：沿用 `chrome-linux.md` §9.5，不重复。要补的一点：Linux 常驻 Agent 主机里 Wayland 比例（Ubuntu 默认 Wayland）可能不低，**推断**，值得产品负责人看一眼目标用户的实际分布。

---

## 窗口里播视频、摄像头：我们的做法和该学什么

**窗口里播视频**（产品负责人特意问的）：
- Chrome 对“屏幕里一块在放视频”的专门处理（锁定周期、改时间戳）只在 Oracle 里，而 Oracle 在这次检出里**没有桌面采集的调用者**（`dcd.cc` 用的是定时器）。**已核实**
  CRD 的主机用固定帧率定时（默认 30）+ 播放延迟 0（`adapter.cc:163-165`）+ 零赫兹，**也没有动画锁定**。**已核实**
  所以“Chrome 对齐”在桌面采集上并不意味着要有动画检测。
- 我们的做法：DXGI 每个合成帧（≤ 刷新率）都交一次，我们按 ≤60 编，视频的每个新画面都送，不改时间戳。11-29 实测内容 60 Hz 时到 57 帧。**已核实（用户实测数）**
- 差别带来的东西：窗口里 24/30 帧的视频放在 60 Hz 屏上，帧间隔天然不均（3:2 下拉），我们把采到的时刻原样往下送、控制端“最新的一幅就画”，
  所以显示端的抖动 = 采集抖动 + 编码抖动 + 网络抖动 + vsync 量化。Chrome 的锁定周期会把前三项压成均匀。**这一段是推断**：我们没有一个“视频内容的显示间隔抖动”的指标。
- **建议：先量，不做**。端到端测试里已经有 `Video` 动作（`crates/e2e/src/content.rs:25`、`:644`）；缺一个指标“相邻两次换上新画面的间隔的标准差，按内容类型分”（`DisplayLog.interval` 已有 Stat，`viewer.rs:104-132`，可复用）。
  量出来视频内容明显比其他内容抖，再看 `AnimatedContentSampler` 的移植价值；而移植它需要缺口 5（脏矩形）先有。
  **“网络差宁可慢一点”原则**下，也要核对：锁周期会不会为了均匀而丢掉必要的新画面。

**摄像头**（只取对屏幕采集有用的三条）：
1. **缓冲池 + 占用率 + 下游反馈**：缺口 3。
2. **像素格式协商要有偏好表，转换放在 GPU**：我们 Mac/Windows 已经都是 GPU 转 NV12（一致）；Chrome 的 MF 摄像头路径把所有输入格式都统一转成 NV12 再往下（`video_capture_device_mf_win.cc:438-448`），我们的 BGRA/420v 单一格式在桌面采集上足够。
   HDR 桌面（`R16G16B16A16_FLOAT`）我们现在是 `DuplicateOutput`（v1）让系统转成 BGRA8（`windows.rs:438`）；若以后要支持 HDR 要换 `DuplicateOutput1` 并带格式表，**现在不做**。**已核实（调用），推断（HDR 行为）**
3. **丢帧规矩**：AVFoundation 设 `alwaysDiscardsLateVideoFrames = true`（`video_capture_device_avfoundation.mm:475`）：迟到的就丢，不排队。
   这和我们“槽位替换”同一思路（一致）。V4L2 固定 4 个 mmap 缓冲（`v4l2_capture_delegate.cc:63`），池满不再 `QBUF`，由驱动丢。

---

## 我们有意不一样，而且有道理的地方

1. **事件驱动采集，不用定时器**：系统出新画面立刻唤醒编码（`capture.rs` 的 `on_new_frame`，`host.rs:802`）。CRD 用 30 帧定时 + 有输入加速到 5 ms（`chrome-remote-desktop.md` §1）。
   我们更快：延迟上限是系统出画面 + 2 ms 轮询（Windows），不是一个定时周期。11-29 实测支持（被控端采集线程和编码器都不是瓶颈）。
2. **2 ms 睡眠轮询 DXGI，而不是 `AcquireNextFrame` 带超时**：`AcquireNextFrame` 等待期间拿着设备锁饿死编码线程，实测读回 200–390 ms（`capture.rs:32-41` 注释，`P-fps-bitrate.md` W2）。
   WebRTC 用超时 0（`win/dxgi_output_duplicator.cc:48`）同一思路；我们加了睡眠，发现新画面最多晚 2 ms。
3. **槽位替换，丢旧的留新的**：Chrome 池满丢新的（`video_capture_buffer_pool_impl.cc:296`）。我们延迟优先，丢旧的让最新的立刻走。**解码后同理，只留 1 帧**（比 Chrome 低延迟算法的 7 帧上限激进）。
   理由：远程桌面看的是现在，旧帧没价值；H.264 的依赖在解码器里已满足，丢的是“已解码、未显示”的帧。
4. **采集直接出编码尺寸的 NV12**（Mac SCK、Windows 视频处理器）：Chrome 桌面采集走 CPU 读回再转 I420，我们更省。
5. **不做静默降级**：像素格式不对、SCK 交来不是 420v、桌面格式不是 BGRA8 都报错说明原因，不悄悄换格式（CLAUDE.md“诚实”）。Chrome 的 WebRTC 在失败时静默退 GDI；我们保留不静默的原则，后备采集要有提示（缺口 8）。
6. **不把光标画进画面**：和 CRD 一致（光标另发，本地画），但我们**另发这部分还没做**（缺口 2）。
7. **不用 WGC**：连 Chrome 也只在 Win11 24H2 起整屏用；DXGI 在登录界面、UAC 上能用（我们代理模式靠它，`winsession.rs`）。**WGC 是否能在安全桌面用没核实。** 保持 DXGI，WGC 只作诊断对照（`W-win-capture.md` §4 第 3 条）。
8. **观看窗口按窗口像素告诉主机编码尺寸**（`viewsize.rs`，500 ms 防抖、变化 <10% 不发）：Chrome Oracle 是 3 秒最小间隔 + 90 像素一档；我们的“只在窗口稳定后发”对应同一个目的（别每次改尺寸都出关键帧），数值不同有理由（桌面看文字，要精确 1:1）。吸附到整档的做法 **未采用**，见“还没做、等数据的”。

## 还没做、等数据的（不要直接动手）

- 采集尺寸吸附到整档（Chrome 90 像素一档、相邻档面积差 ≥15%，`capture_resolution_chooser.cc:21`、`:28`）：对我们的作用是**减少改尺寸次数**（每次改要出关键帧）。我们已经有窗口 500 ms 防抖。**是否需要要看日志里的关键帧原因统计**，**推断**。
- 动画锁定和时间戳改写：见上。
- 零拷贝上屏：缺口 6，先缺口 1。

## 对已有文档的订正（读这次的源码和现在的代码后发现的）

1. `chrome-windows.md` §0 第 2 条、§9.1 说“仓库里没有调用 `timeBeginPeriod` 的地方”、采集节拍靠条件变量睡到下一帧：
   现在已经有了：`FineTimer` 打开采集时 `timeBeginPeriod(1)`（`windows.rs:278-301`），`open_grabber` 里持有（`:419-422`）；
   节拍由 `paced_by_system` 把读取间隔减半（`capture.rs:94`、`:287-293`）。第 2 条已完成，§9.1 的“我们”一段要更新。
2. `chrome-windows.md` §11 说 Chrome 在 Win11 24H2 前用 DXGI：这次读的 `dcd.cc:1433-1446` 一致；另外补一条：**Chrome 浏览器里的 DXGI 采集有零赫兹和 CPU 读回**（`dcd.cc:697-707`、`:1024`），不是零拷贝，不能当 Windows 零拷贝的参照。
3. `chrome-remote-desktop.md` §4 第三条“CRD 的客户端怎么解码、上屏：没读 `remoting/client`”：现在读了。结论：Chromium 里只有 ChromeOS 的原生客户端，YUV→RGB 在 CPU 上（`adapter.cc:59-110`），**不是**快路径的参照；值得借的是逐帧“渲染完成”计时（缺口 1）。
4. `chrome-mac.md` §10 表里“脏区域：不读”仍然成立（缺口 5 同源）。
5. `core/changes.rs:1-12` 的文档说“产品的真后端不用它”，和代码一致，但**文档里没写为什么**；缺口 5 给了“先量”的路径，建议在那里补一句指向这份文档。

## 没读到、待核实

- viz 里 `FrameSinkVideoCapturerImpl`（`VideoCaptureOracle` 的真正调用者）不在检出里：“标签页/窗口抓取用 Oracle”是**推断**。
- 网页版和手机版 CRD 客户端的显示路径（不在 Chromium 里）：**推断**它们走浏览器 `<video>`。
- `third_party/angle` 没检出：IOSurface→GL/Metal 纹理的具体调用没读（`chrome-mac.md` §11 同）。
- Windows 上 D3D11 解码输出到 DComp 叠加层的完整路径（`d3d11_video_decoder`、`dcomp_surface_image_backing.cc`）这次只读了入口，没读通。
- eframe 多视口时每个窗口的 `swap_buffers` 是否互相等 vsync：没量。
- `DwmGetCompositionTimingInfo` 能否给“这一帧是哪个 vsync 上屏”：凭记忆，写代码前对微软文档核对。
- 目标用户里 Wayland 主机的比例：产品负责人的数据，不是源码问题。
