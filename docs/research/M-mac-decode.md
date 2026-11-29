# M-mac-decode：Intel Mac 控制端每帧“解码”20–48 ms 的原因和修法（2026-11-29）

产品负责人的 Intel Mac（15 英寸 Retina，2880×1800，x86_64）远程公司的 Windows（2240×1400，Intel QSV 编码），
控制端日志里每帧“解码”20–48 ms、关键帧 56–240 ms，帧率被压在 20–25 帧，操作延迟跟着变大。硬件解码一帧应当只要几毫秒。

数据：`data/real-logs/real-logs-2026-11.tar.xz` 里的 `21a7f491-peerdesk.log`、`27a2cc49-peerdesk-2.log`（Mac 控制端，
后者是前者的超集），`c58348ac-records-mac/*-controller.pdsr`（逐帧解码耗时），`5b579a6a-records-win/*-host.pdsr`
（同一批会话被控端的逐帧尺寸、字节、帧类型，按帧号对上）。分析脚本没进仓库（一次性），做法写在第 2 节。

## 0. 结论

1. **“解码 ms”大部分不是解码。** 它量的是解码线程里整个 `decode_picture`（`net/src/controller.rs:295–297`）：
   VideoToolbox 同步解码（含系统把 NV12 转成 BGRA）、回调里逐像素打包成 RGB、裁边复制一份、掩码一遍、再整幅复制一份。
   硬件解码码流本身和码流大小无关地便宜：135 KB 的增量帧和 1 KB 的一样慢（相关系数约 0），耗时只跟像素数走。
2. **macOS 并没有做到“解码后 CPU 不碰像素”。** 5a60aff 的说明写“硬件解码、OpenH264 都直接交 NV12”，但 macOS 的
   `VtDecoder` 要的是 BGRA（dev 上 `media/src/vt.rs:1145–1147`），`gives_nv12()` 为假，画面走 `Picture::Rgb`：
   2240×1400 每帧在 CPU 上整幅（12.5 MB）过 7 遍，新分配 5 块 12.5 MB 的内存，其中 4 遍在解码线程、3 遍在界面线程。
   界面线程那几遍（复制、转 egui 图片、每帧重新分配并上传 RGBA 纹理）不在任何日志里。
3. **耗时减半的那一刻是进程重启，不是窗口、内容或温度。** 00:45:23 程序重新启动，之前 15 分钟每帧 p50 39 ms，
   之后 10 分钟 p50 20 ms，两边都是 2240×1400、画面区域 2592×1524。00:35→00:41 空闲 6 分钟也没恢复，排除降温。
   前一个进程从 00:12 开着、中间当过两次被控端（00:15、00:38，2880×1800 采集加硬件编码），后一个进程没当过。
   现有日志没有能分清原因的数据（进程 CPU、缺页、内存、界面用哪块显卡、是不是硬件解码），这次补上了（第 6 节）。
4. **后果**：解码线程饱和（解码耗时 = 帧间隔），帧率封顶约 25 帧；任务在无界队列里排队，
   “收到→解码完”前一个进程 p50 87 ms、p90 242 ms，后一个进程 p50 23 ms。
5. **关键帧 56–240 ms 全是重建解码会话**：所有关键帧的原因都是“第一帧或尺寸变了”或“控制端窗口大小变了”，SPS 变了，
   `VtDecoder::open` 重建会话（建会话 + 新会话第一帧的缓冲分配）。每次会话开头 1120×700 → 2240×1400 要重建两次。
6. **修法**：要解码器原样的 NV12（`420v`）加 IOSurface，回调只拷两个平面（4.7 MB，一遍），交给已有的
   `Nv12Renderer` 在显卡上转颜色——Chromium、WebRTC、FFmpeg 都这么要。已实现，先用 `PEERDESK_VT_NV12=1` 打开，
   macOS CI 和实机对比过再改默认（第 5 节）。

## 1. 每帧从码流到屏幕（dev 上的代码，2240×1400）

| # | 步骤 | 位置（dev） | 线程 | 随像素数变 | 数据量 |
|---|---|---|---|---|---|
| 1 | 收齐的帧交给解码线程（无界 `mpsc`，P 帧不能跳） | `net/src/controller.rs:292–310`、`:653` | 会话循环 → 解码线程 | 否 | 码流 |
| 2 | `DecodeWorker::decode` → `AutoH264Decoder::decode_picture`：硬件不出 NV12，走 `decode` | `media/src/lib.rs:396–431` | 解码 | 否 | |
| 3 | Annex B → AVCC（拷一遍码流）、`CMBlockBuffer`、`CMSampleBuffer` | `vt.rs:1175–1228` | 解码 | 否 | 1–150 KB |
| 4 | `VTDecompressionSessionDecodeFrame`，flags 0（同步，回调在返回前跑完）。会话建时解码器说明为空（`vt.rs:1158`），输出属性只有像素格式 BGRA，没有 IOSurface | `vt.rs:1232–1242`、`:1145–1147` | 解码（VT 内部可能另有线程） | **是**：解码器原生出 NV12，系统再转 BGRA、写进按我们的属性分配的缓冲 | 读 4.7 MB、写 12.5 MB |
| 5 | 回调：只读锁缓冲，逐像素 BGRA → `0x00RRGGBB`，写进新的 `Vec<u32>` | `vt.rs:1048–1096` | 回调 | **是**，新分配 | 读写各 12.5 MB |
| 6 | 裁掉对齐多出的边：再新建一个 `Vec`，逐行复制（不需要裁时也复制） | `lib.rs:371–379` | 解码 | **是**，新分配 | 12.5 MB |
| 7 | `Screen::from_pixels` 每个像素再与一遍 `0x00ffffff` | `core/src/screen.rs:38–40` | 解码 | **是** | 12.5 MB |
| 8 | `decode_picture` 把 `Screen` 整幅 `clone` 进 `Picture::Rgb` | `lib.rs:428–430` | 解码 | **是**，新分配 | 12.5 MB |
| — | **“解码 ms”到这里为止**（第 2–8 步） | `controller.rs:295–297` | | | |
| 9 | `sink.present`：放进 `FrameSlot`（只留最新一幅）、请求重绘。“交给界面显示”约 0 ms | `client/src/gui/session.rs:584–588`、`:541` | 会话循环 | 否 | |
| 10 | 界面取走最新一幅，`picture.to_screen()` 又整幅 `clone` | `gui/viewer.rs:175–188`、`core/src/frame.rs:323` | 界面 | **是**，新分配 | 12.5 MB |
| 11 | `to_color_image`：`0x00RRGGBB` → `Color32`，新的 `Vec` | `gui/session.rs:554–567` | 界面 | **是**，新分配 | 12.5 MB |
| 12 | egui 绘制时 `glTexImage2D`（SRGB8_ALPHA8，整幅重新分配纹理并上传） | egui_glow 0.32.3 `painter.rs:506–624` | 界面 | **是** | 12.5 MB 上传 |
| 13 | 放大画到 2592×1524 的视口 | `gui/viewer.rs:461–464` | 界面（显卡） | 显卡 | |

“解码 ms”里真正的硬件解码只是第 4 步的一部分。第 10–12 步在界面线程上，没有任何日志。

## 2. 数据（What）

**逐帧解码耗时**（控制端 `.pdsr` 的 ViewFrame 记录；被控端 `.pdsr` 的帧记录按帧号对上尺寸和字节）：

| 会话 | 进程 | 帧数 | p10 / p50 / p90 ms | 最长 |
|---|---|---|---|---|
| 00:27:17 | 前一个（00:12 启动） | 1877 | 36.0 / 39.4 / 51.8 | 239.5（第一帧） |
| 00:32:21 | 前一个 | 396 | 36.6 / 39.6 / 42.7 | 124.0 |
| 00:32:54 | 前一个 | 171 | 36.0 / 39.9 / 54.2 | 156.1 |
| 00:33:29 | 前一个 | 1184 | 35.5 / 38.8 / 47.0 | 111.1 |
| 00:41:25 | 前一个 | 522 | 35.8 / 39.1 / 46.8 | 80.1 |
| 00:45:34 | 后一个（00:45:23 启动） | 745 | 18.2 / 20.2 / 28.8 | 220.8（第一帧） |
| 00:48:30 | 后一个 | 398 | 17.8 / 19.6 / 24.1 | 201.6 |
| 00:51:04 | 后一个 | 994 | 18.3 / 20.7 / 28.4 | 131.1 |
| 00:55:05 | 后一个 | 719 | 18.1 / 20.7 / 32.5 | 153.4 |

- **按 20 秒分段的中位数**：00:27–00:42 一直 38–43 ms（包括 00:35:43–00:41:25 空闲 6 分钟之后），00:45:34 起一直 19–22 ms。
  台阶正好落在进程重启上，之后不随使用时间回升。
- **和码流大小无关**：2240×1400 增量帧耗时和字节数的相关系数 −0.06 到 0.03（每个会话 170–1874 帧）；
  最大的增量帧（前一个进程 135 KB、后一个 106 KB）分别是 41.6 ms、19.5 ms，和 1 KB 的帧一样。
- **和像素数有关**：前一个进程里 1120×700 的增量帧（关键帧后第 4 帧起）p50 12.3 ms，2240×1400 是 39.2 ms：
  约 11 ns/像素、截距约 3 ms，几乎全部随像素数变。后一个进程 1120×700 的增量帧只有 7 帧、都在刚建会话之后（11–24 ms），定不了斜率。
- **关键帧**：9 个会话共 18 个关键帧，全部是换尺寸（会话开头 2240×1400 → 1120×700 → 2240×1400），每个都重建会话；
  会话第一帧 56–240 ms，之后的 40–97 ms。没有一个“同尺寸”的关键帧可以单独看解码本身。
- **排队**：操作响应里的“收到→解码完”中位数，前一个进程 66 次 p50 86.6 ms、p90 242.2 ms，后一个进程 5 次 p50 22.9 ms。
  前一个进程里解码耗时 ≈ 相邻两帧的间隔（解码线程一直忙），每秒最多解 26–27 帧。
- **窗口和画面**：两个进程每个会话都是“画面区域 2592×1524”（1296×762 点 × 2），被控端 2240×1400，内容一样是办公。

**CPU 拷贝链的量级**（在 Linux 虚拟机 Xeon 2.1 GHz 上复现第 5–8、10、11 步，源缓冲已在内存里，不含第 4 步和读 IOSurface）：

| 情形 | 解码线程（5–8 步） | 界面线程（10、11 步） |
|---|---|---|
| 大块内存被 malloc 复用 | 4.2 ms | 9.5 ms（这两块总是新内存） |
| 每块 12.5 MB 都是新内存（`MALLOC_MMAP_THRESHOLD_=1048576`） | 15.3 ms | 10.9 ms |

新内存每块要缺页约 3050 次（4 KB 页），在这台机器上每块多 3.5–4 ms。macOS 的 libmalloc 大块分配直接向内核要
（`mach_vm_map`），释放后能不能被下一帧复用、缺页多贵，取决于进程和系统的内存状态——这正是第 6 节要量的“缺页 次/帧”。
这个基准只说明量级：CPU 拷贝链本身就能占 15–25 ms，不需要硬件解码慢也解释得了 20 ms；它不是 Mac 上的实测。

## 3. 为什么（Why），按证据强弱排

1. **解码后在 CPU 上整幅处理（确定存在，估计 10–25 ms）。** 代码如第 1 节；耗时只随像素数变、和码流无关；
   基准显示这条链在服务器 CPU 上也要 4–15 ms，加上界面线程 10 ms。
2. **要 BGRA、不要 IOSurface，系统多转一遍、多拷一遍（很可能，量级待测）。** 苹果 WWDC14 513：
   要了解码器不原生输出的格式（例子正是 YUV → BGRA），“it will need to do an extra buffer copy”，并且建议不要过度指定。
   `kCVPixelBufferIOSurfacePropertiesKey` 的文档：给了这个键 Core Video 才用 IOSurface 分配缓冲——我们没给，
   系统只能把解码器的 IOSurface 转到普通内存里。这一步也随像素数变。
3. **进程级的状态让上面两项慢了一倍（39 → 20 ms），原因未定。** 能被数据排除的：窗口大小和 Retina 倍数（不变）、
   画面尺寸和内容（不变）、降温（空闲 6 分钟不恢复，重启立刻恢复）。剩下的候选：
   - a. 当过被控端之后留下的东西：采集、编码线程没停干净在抢 CPU 和内存带宽，或双显卡机器被切到独显后一直没切回
     （解码在核显，界面在独显，画面要跨卡）。前一个进程两次当过被控端，后一个没有——和台阶吻合，但没有直接证据。
   - b. 内存状态：每帧 5 块新的 12.5 MB，缺页成本随系统内存压力和进程的堆状态变。
   新日志里的进程 CPU 占用、缺页次数、内存占用、系统内存压力、界面的 `GL_RENDERER` 能分清 a、b。
4. **硬件解码本身不慢**：耗时和码流大小无关，软件解码会随码流变大而变慢。新日志直接写出
   `UsingHardwareAcceleratedVideoDecoder`。会话建时解码器说明为空，苹果文档说这时由系统选解码器。
5. **关键帧慢是重建会话**：见第 2 节。被控端每次会话开头先发 1120×700 再升回原尺寸，控制端因此多重建一次会话、多一个慢关键帧。

## 4. 业内怎么做（读原文）

| 来源 | 输出格式和缓冲 | 硬件 | 同步/异步 | 怎么显示 |
|---|---|---|---|---|
| 苹果 WWDC14 513 “Direct Access to Video Encoding and Decoding” | 不要过度指定；要 YUV 解码器出 BGRA 会多拷一遍、费电；画到 OpenGL ES 只要求“OpenGL ES 兼容” | — | 默认同步；可以要 `EnableAsynchronousDecompression`，仍可能被反压阻塞，别在界面线程上调 | — |
| 苹果文档 `kCVPixelBufferIOSurfacePropertiesKey` | 给这个键才用 IOSurface 分配，空字典是默认设置 | | | |
| 苹果文档 `kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder` | | 设为真允许硬件解码，“对实时解码的程序有用” | | |
| Chromium `media/gpu/mac/vt_video_decode_accelerator_mac.cc` | `420v`（注释：4:2:0 交给 Core Animation 合成更省电） | Enable 为真；只有 VP9 要 Require；建会话后查 `UsingHardwareAcceleratedVideoDecoder` 记统计 | `kVTDecodeFrame_EnableAsynchronousDecompression` | IOSurface 直接包成 GL 图像 / SharedImage，不拷贝 |
| WebRTC `sdk/objc/components/video_codec/RTCVideoDecoderH264.mm` | NV12（全范围）+ IOSurface + OpenGL 兼容；注释：为了直接交缓冲、省掉之后的纹理上传 | 解码器说明为空 | 异步 | 交 `CVPixelBuffer` |
| FFmpeg `libavcodec/videotoolbox.c` | 默认 NV12 + IOSurface + `IOSurfaceOpenGLTextureCompatibility` | H.264 用 Require，HEVC/ProRes 用 Enable | flags 0 后 `WaitForAsynchronousFrames` | 硬件帧交给播放器 |
| Moonlight-qt `app/streaming/video/ffmpeg-renderers/vt_metal.mm` | FFmpeg 给的 NV12 | | | `CVMetalTextureCacheCreateTextureFromImage` 每个平面一张纹理（R8/RG8），着色器转颜色；双显卡时优先选低功耗（Intel）那块 |

共同点：都要 NV12、都带 IOSurface、颜色在显卡上转，没有一家要 BGRA 再在 CPU 上整理。

## 5. 修法计划（How）

| 步 | 做什么 | 预期 | 状态 |
|---|---|---|---|
| 0 | 量：VideoToolbox 每会话一行（建会话耗时、是不是硬件、输出缓冲格式/IOSurface/行宽）、每 5 秒一行分段；界面每 5 秒一行；启动和开 NV12 显示时写 `GL_RENDERER` | 下一份真机日志能分清解码、转格式、读回、拷贝、界面转换、上传 | 本次提交 |
| 1 | `420v` + IOSurface，回调只按行拷两个平面（4.7 MB，一遍），`gives_nv12` 为真，走已有的 `Nv12Renderer`（和 Windows 同一条路） | 去掉第 5–8、10–11 步，第 4 步不再转格式，第 12 步从每帧重分配 12.5 MB 变成更新 4.7 MB。估计解码 ms 降到 5–8 ms（硬件解码加一遍 4.7 MB 拷贝），界面线程每帧省约 10 ms。以实测为准 | **已改成默认**（2026-11-29 实机：Intel Mac 硬件解码，解码每帧 22–40 → 6.8 ms，收到→解码完 31–58 → 10 ms，操作响应中位 213–393 → 131 ms，颜色正常）；`PEERDESK_VT_NV12=0` 退回 BGRA |
| 2 | 零拷贝：IOSurface 直接当纹理（OpenGL 的 `CGLTexImageIOSurface2D` 矩形纹理，或界面换 Metal 用 `CVMetalTextureCache`），`Picture` 加一种持有 `CVPixelBuffer` 的画面 | 再省一遍拷贝和上传（估计 2–4 ms 和对应的内存带宽） | 第 1 步有数据后再定 |
| 3 | 解码器说明显式写 `EnableHardwareAcceleratedVideoDecoder = true`（不用 Require：系统没硬件时还能软解，再不行才退 OpenH264） | 和苹果建议、Chromium 一致；如果日志显示没用上硬件，这是第一个要改的 | 看第 0 步日志 |
| 4 | 异步解码（`kVTDecodeFrame_EnableAsynchronousDecompression`），解码和拷贝、显示重叠 | 第 1 步后如果硬件解码本身仍占几毫秒才值得 | 待定 |
| 5 | 少重建会话：会话开头不要先发半尺寸再升回（被控端的策略），或用 `VTDecompressionSessionCanAcceptFormatDescription` 判断能不能沿用 | 每次连接少一个 50–100 ms 的慢关键帧 | 待定 |
| 6 | 解码跟不上时告诉被控端降帧率，而不是在控制端排队 | 避免“收到→解码完”几百毫秒 | 待定 |

颜色：`Nv12Renderer` 按 BT.601 有限范围转（和被控端采集一致，`media/src/gl.rs`）。现在的 BGRA 路径由系统按码流里的
色彩信息转，Windows 编码器不写色彩信息，系统按什么矩阵转没核实，所以两条路的颜色可能略有不同，开 NV12 时要肉眼对比一下。

## 6. 新日志（本次提交）和要在 macOS 上验证的

新日志（Mac 控制端）：

- `VideoToolbox 解码会话：建会话 x ms，硬件解码：是/否（软件解码）/查不到，要的输出 BGRA（…）/NV12（…）`——每次建会话一行。
- `VideoToolbox 解码输出：BGRA 2240×1400，0 个平面，行宽 8960 字节，不是 IOSurface（普通内存）/IOSurface`——每个会话第一帧一行。
- 每 5 秒：`VideoToolbox 解码分段（近 5.0 s，N 帧，平均/最长 ms）：DecodeFrame 整个调用 a（解码线程 CPU b），其中回调里锁缓冲 c、
  拷出像素 d，余下（硬件解码、系统转格式、等待）平均 e；回调不在解码线程上 k 次；整个进程：缺页 f 次/帧、CPU g%、内存占用 h MB；系统内存压力 …`
  - “解码 ms”（每秒统计）减去 a，就是 `AutoH264Decoder` 里的裁边、掩码、整幅复制（第 6–8 步）。
  - b 远小于 a：解码线程在等（硬件、显卡、系统内部线程）；b ≈ a：在算或在缺页。
  - f 约 9000（三块 12.5 MB 新内存）说明每帧都在摸新内存；进程 CPU 远高于解码 + 界面两个线程说明有别的线程在跑（第 3 节候选 a）。
- 每 5 秒（界面）：`界面显示（近 5.0 s）：换上 N 帧（x 帧/秒），相邻间隔 …；CPU 路径（RGB）N 帧：整幅复制并转成界面图片 a ms、交给 egui b ms（RGBA 上传在绘制时，未计入）；显卡路径（NV12）上传纹理 N 次 c ms`。
  换上的帧数比解码出的少，说明界面线程跟不上（只取最新的一幅）。
- 启动时 `界面 OpenGL：厂商 / 显卡 / 版本`，开 NV12 显示时再写一次：看界面画在核显还是独显。

要验证的：

- **macOS CI（`[mac]`）**：编译（`vt.rs` 只在 Linux 上按两个 macOS 目标做过 clippy 检查，`lib.rs` 的 macOS 实现和测试没编过）；
  新测试 `macos_videotoolbox_hands_nv12`（出 NV12、仍是硬件、裁掉对齐的行、和 OpenH264 逐字节比，差不超过 2）；
  原有 `macos_videotoolbox_decode_and_encode` 不变（默认还是 BGRA）。
- **产品负责人的 Intel Mac**，同一台 Windows、同样的窗口，各连 2–3 分钟，发回日志和 records：
  1. 先退出菜单栏里的 PeerDesk，在终端运行 `/Applications/PeerDesk.app/Contents/MacOS/peerdesk`（默认 BGRA）；
  2. 再退出，运行 `PEERDESK_VT_NV12=1 /Applications/PeerDesk.app/Contents/MacOS/peerdesk`（NV12）。看画面颜色、文字是否正常；
  3. 在 1 的进程里先被连一次（当被控端），再去控制 Windows，看分段日志里哪一项变慢（第 3 节候选 a）。
- 改默认的门槛：NV12 路径实机“解码 ms”p50 明显低于 BGRA（预期 ≤ 8 ms），界面显示的帧数跟得上解码帧数，颜色无偏差。
