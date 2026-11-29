# 编解码层逐项对照：Chrome / WebRTC 和 PeerDesk（2026-11-29）

> 只读分析：没有编译、没有跑测试。源码：Chromium b620a43、WebRTC 75c5724（稀疏检出，BSD-3）；cargo 缓存里的
> cros-codecs 0.0.6、openh264 0.9.10 / openh264-sys2 0.9.10（我们 `Cargo.lock` 用的版本）。我们这边是 `queue-head`（f56c377，代码和 1bc8940 相同）。
>
> 标注：**已核实** = 读过这段源码，文件:行写在旁边；**推断** = 从源码、数字或经验推出来，没在源码或实机上证实。
> 按 CLAUDE.md，**推断不拿来当改代码的理由**：凡是依赖推断的建议，都写成“先量什么”。
>
> 不重复已有文档，只引用：
> - Media Foundation 编码配置细节：`chrome-windows.md`；VideoToolbox 解码、显示、零拷贝方案：`chrome-mac.md`；VA-API 入口点、码控、GBM：`chrome-linux.md`；
> - 码控（`H264RateController`、HRD、QP 上限 35）：`webrtc-send-audit.md` G1、G5；
> - 解码前后的队列、上屏计时、零拷贝上屏：`chrome-capture-render-audit.md` 缺口 1、6、7，`webrtc-recv-audit.md` 2.0、2.5。
>
> 简称：`MFVEA` = Chromium `media/gpu/windows/media_foundation_video_encode_accelerator_win.cc`；`mfutil` = 同目录 `mf_video_encoder_util.{h,cc}`；
> `VTVEA` = `media/gpu/mac/vt_video_encode_accelerator_mac.mm`；`h264dec` = `media/gpu/h264_decoder.cc`；
> `rvda` = Blink `third_party/blink/renderer/platform/peerconnection/rtc_video_decoder_adapter.cc`；`rve` = 同目录 `rtc_video_encoder.cc`；
> `bugs.json` / `sw.json` = `gpu/config/gpu_driver_bug_list.json` / `software_rendering_list.json`；
> `cros/` = `cros-codecs-0.0.6/src/`；`oh264/` = `openh264-0.9.10/src/`；`oh264c/` = `openh264-sys2-0.9.10/upstream/codec/encoder/core/src/`。

---

## 1. 全链路导读（编解码）

给产品负责人：一帧画面在 Chrome 里怎么被编码、怎么被解码，我们哪里不一样。细节和出处在后面几节。

### 1.1 Chrome 编码一帧（WebRTC 屏幕共享）

1. **挑编码器**（GPU 进程里，`gpu_video_encode_accelerator_factory.cc:229-233`）：
   - Windows：先试 D3D12 视频编码（Win11 24H2 起、不是 AMD、不是老 Intel），不行再用 Media Foundation（MF）；
   - Mac：VideoToolbox（VT）；
   - 桌面 Linux：**默认不用硬件编码**，直接用 OpenH264 软件编码（`:83-87`）。**已核实**
2. **打开前过三道关**：驱动问题表（某厂商、某驱动版本有已知毛病就不用或换做法）；分辨率、帧率上限（编码器自己报的，或者 Chrome 写死的保守值）；
   低于 360p 改用软件（硬件在小画面上画质差）。**已核实**（第 4、5 节）
3. **怎么编**：Windows 上桌面内容的 H.264 由 Chrome 自己逐帧算 QP（上限 35），AMD 例外用编码器自己的恒定码率；Mac 用 VT 的低延迟码控。
   输入大多是 CPU 内存里的画面，Chrome 先转成 NV12、拷进一张显卡纹理再交给 MF。**已核实**
4. **出错**：硬件编码器报一次错，这一路就换成 OpenH264；分辨率变了重建编码器时再试一次硬件。Chrome 没有“卡住”看门狗。**已核实**
5. **出码流之前**：WebRTC 改写关键帧里的 SPS（接收端再改一次），原注释说是为了“avoid excessive decoder latency”。**已核实**（差距 1；具体改成什么值没读到）

### 1.2 Chrome 解码一帧

1. 收齐的一帧交给 `RTCVideoDecoderAdapter`，再投到 GPU 进程。最多排 8 帧，排满了就全部丢掉、要关键帧；连续超过 5 次排满就换软件解码。**已核实**
2. **Chrome 自己解析 H.264**（自己的 `H264Decoder`：参数集、参考帧、输出顺序），只把“解这个片”交给 D3D11 视频 / VT / VA-API。
   一帧的数据读完就提交解码，不等下一帧；SPS 里写明不重排时，解完马上输出。**已核实**
3. 解出的画面**留在显存里**（D3D11 纹理、IOSurface、dmabuf），直接交给合成器或系统叠加层，CPU 不碰像素。每帧按时间戳对回是哪一帧。**已核实**
4. 出错一次就换软件解码，这一路不再回硬件。**已核实**（软件解码器是 WebRTC 的 FFmpeg 解码器，这条接线是**推断**）

### 1.3 我们一帧的路

| 环节 | Windows 被控端 | Mac 被控端 | Linux 被控端 | 控制端解码（Win / Mac / Linux） |
|---|---|---|---|---|
| 编码器 | MF 硬件 MFT（没有 D3D12） | VT（必须硬件、低延迟码控） | VA-API（cros-codecs），**Chrome 桌面 Linux 默认不开**；没上过真机 | MS H.264 解码 MFT + DXVA / VT / cros-codecs + VA-API；出错一律换 OpenH264 |
| 输入 | 显卡上转好 NV12 → **读回内存（约 5 ms）** → MF 再传回显卡；`mf-texture` 分支改成显卡上拷 | ScreenCaptureKit 的 IOSurface 直接交，零拷贝 | 每帧新分配 GBM 缓冲、CPU 拷进去 | — |
| 码控 | 质量模式 + 我们逐帧给 QP（和 Chrome 同思路） | VT 自己的码控 | 驱动的恒定码率 | — |
| 软件兜底 | OpenH264，**只用一个线程** | 同左 | 同左（NVIDIA 显卡的 Linux 一定走这里） | OpenH264，不攒帧 |
| 出码流 | **不改写 SPS** | 同左 | 同左；SPS 还缺“受约束 Baseline”的标志 | — |
| 解码输出 | — | — | — | 拷进内存，界面线程再上传到 GL 纹理；**不按时间戳对号**；Linux 的 cros-codecs **晚一帧以上才交出** |

11-29 的实测数（产品负责人，Mac 控 Windows，Intel Quick Sync，2240×1400）：QSV 编一帧约 10.5 ms、当次就出、不晚帧；读回内存约 5 ms；
Mac VT 解码出 NV12 每帧 7–11 ms（BGRA 时 22–40 ms）；解码到上屏没量。

**和 Chrome 最大的三处不同**（第 6 节排序）：
1. 解码器什么时候交出画面，我们没有保证，也量不出来（Chrome 靠 SPS 改写 + 自己的解码器 + 按时间戳对号）；
2. 编码尺寸不看编码器上限（5K 屏上硬件、软件都可能打不开）；
3. 软件编码单线程（Linux、NVIDIA、虚拟机主机都靠它）。

---

## 2. 组件对照表

状态：一致 / 有但不同 / 缺 / 我们不需要。影响：清晰、延迟、稳定三项里受影响的写出来；带“推断”的没量过。

| Chrome / WebRTC 组件（文件） | 做什么 | 我们（文件） | 状态 | 对清晰、延迟、稳定的影响 |
|---|---|---|---|---|
| 编码器工厂 `gpu_video_encode_accelerator_factory.cc:83-87, 229-233` | 按平台挑硬件编码器；桌面 Linux 默认关 | `media/src/lib.rs:621-655` `open_system_hardware` | 有但不同 | Linux 我们开、Chrome 不开（理由见第 7 节）；Windows 少 D3D12 |
| MF 编码 `MFVEA` | MF 硬件编码的全部设置、厂商特殊处理 | `media/src/mf.rs:312-640` | 有但不同（不认厂商） | 稳定：AMD、NVIDIA 上推断（差距 6） |
| 软件码控 `h264_rate_controller.cc`（MF、D3D12 用） | 逐帧 QP、HRD、桌面 QP ≤ 35 | `media/src/qp.rs` + `mf.rs` 质量模式 | 有但不同 | 清晰：见 `webrtc-send-audit.md` G1 |
| D3D12 编码 `d3d12_video_encode_*` | Win11 24H2 起首选；CQP + 软件码控 | 无 | 缺 | 以后（差距 9） |
| MF 输入：`PerformD3DCopy`（`MFVEA:2508-2530`；键控互斥锁最多等 100 ms，`:3057-3058`） | 别的设备上的纹理拷一份私有纹理再交 MFT | `mf-texture` 分支 `mf.rs` `copy_shared`；`queue-head` 读回（`platform/src/wingpu.rs:316-360`） | 有（分支上，未合） | 延迟约 −5 ms/帧（实测，差距 4） |
| MF 视频处理器缩放、转色（`MFVEA:2978-2988` 等） | 显卡上缩放；关掉自动处理 | `wingpu.rs:56-250` 采集端转好 NV12 | 一致（位置在采集端）；**没关自动处理** | 清晰：自动处理对文字的作用推断 |
| VT 编码 `VTVEA` | VT 的全部设置 | `media/src/vt.rs:605-835` | 基本一致；`DataRateLimits` 不同 | 清晰：推断（差距 8） |
| VA-API 编码 `vaapi_video_encode_accelerator.cc`、`h264_vaapi_video_encoder_delegate.cc` | ChromeOS 用；桌面 Linux 默认关 | `media/src/vaapi.rs:72-310`（cros-codecs） | 有但不同 | 见 `chrome-linux.md`；SPS 标志缺（差距 1） |
| WebRTC OpenH264 `codecs/h264/h264_encoder_impl.cc` | 软件编码：屏幕内容、单线程、单片、自带码控 | `media/src/soft.rs:91-113` | 有但不同：码控我们自己管；单线程相同 | 延迟：软件路径（差距 3） |
| Chrome OpenH264 `media/video/openh264_video_encoder.cc` | WebCodecs 的软件编码：按面积 1–16 线程、片数 = 线程数 | 无 | 缺 | 延迟：推断，要量（差距 3） |
| 能力上限：`mfutil.cc:407-518`、`MFVEA:1148-1179, 578-586`；`VTVEA:246-268`；解码 `windows/supported_profile_helpers.cc:205-260`、`mac/video_toolbox_video_decoder.cc:466-490` | 最大分辨率、帧率；超了不交给硬件 | 无（打开后试编一帧 `mf.rs:435-454`） | 缺 | 稳定：5K 屏推断会断（差距 2） |
| 驱动问题表 `bugs.json`、`sw.json` | 按厂商、设备、驱动版本禁用或改做法 | `media/src/gpu.rs`（只认虚拟机） | 缺 | 稳定：命中的机器推断会崩或花屏（差距 6） |
| 认厂商 `mfutil.cc:99-121`；按显卡枚举、LUID 按 blob（`mfutil.cc:340-391`） | 厂商分支；编码器跟显卡对上 | 无；LUID 用 `GetUINT64` 读（`mf.rs:139`） | 缺 / 有但不同 | 双显卡上推断会选错卡 |
| 渲染进程等 GPU 报能力 `gpu_codec_support_waiter.cc:23` | 进程间等待，有超时 | 同进程，第一帧时打开 | 我们不需要 | — |
| 编码软件回退 `video_encoder_software_fallback_wrapper.cc:321-430`；`rve:2005-2028`、`rve:681-711` | 出错换软件；重建时再试硬件；< 360p 用软件 | `lib.rs:945-969`（30 s 后再试，最多 3 次）、`:971-1019`、`:1611-1700` | 有但不同（我们更积极、检查更多） | 稳定（第 5 节） |
| 解码软件回退 `video_decoder_software_fallback_wrapper.cc:183-217`；`rvda:81-93, 395-430, 806-858` | 出错换软件；排 8 帧上限；小分辨率多实例换软件 | `lib.rs:376-455` `AutoH264Decoder` | 有但不同（无积压上限） | 延迟：积压见 capture-render 缺口 7 |
| 编码器看门狗 | 无（MFVEA 只有键控互斥锁的等待） | `media/src/stall.rs`（交活后 2 s 无动静） | 我们多 | 稳定：有数据支持（第 7 节） |
| 自己的 H.264 解析和输出 `h264dec`（VT、D3D11、VA-API 共用） | 一帧读完就提交；不重排时解完就输出 | 交给系统解码器；Linux 用 cros-codecs 的解析 | 有但不同 | 延迟、清晰：Linux 晚帧（差距 1） |
| SPS 改写 `SpsVuiRewriter`（`video/frame_encode_metadata_writer.cc:277-293`、`modules/rtp_rtcp/source/video_rtp_depacketizer_h264.cc:113-129`） | 收发两头保证“不重排、不攒帧” | 无 | 缺 | 延迟：潜在（差距 1） |
| 输出按时间戳对号 `rvda:521-548`；`MFVEA:2590-2613` | 解码、编码输出都对回是哪一帧 | 解码：按任务帧号（`net/src/controller.rs:296-309`）；编码：先进先出（`mf-texture` 分支加了样本时间） | 缺 / 部分 | 量尺：晚帧量不出来（差距 1） |
| D3D11 解码 `windows/d3d_video_decoder.cc:743-747`、`d3d11_texture_selector.cc:180-206` | 4 个在途；绑定纹理零拷贝 | `mf.rs:1170-1451` MS MFT + DXVA + 读回 | 有但不同 | 延迟：几毫秒推断（差距 5） |
| VT 解码 `mac/video_toolbox_*` | 异步、4 个在途、IOSurface 交合成器 | `vt.rs:1440-1766`：NV12（已对齐）、同步、回调里拷出 | 有但不同 | 延迟：见 `chrome-mac.md` §8 |
| VA-API 解码 `vaapi/vaapi_video_decoder.cc:814-958` | libva 分配、导出 dmabuf、EGL 导入 | `vaapi.rs:414-523`：GBM、读回、CPU 转 RGB | 有但不同 | 延迟：见 `chrome-linux.md` §6 |
| WebRTC 软解 `codecs/h264/h264_decoder_impl.cc:290-345` | FFmpeg，1 个切片线程，一进一出 | `lib.rs:1893-1983` OpenH264 `DecodeFrameNoDelay` | 一致 | — |
| 从码流读 QP `utility/qp_parser.cc`、`video/video_stream_encoder.cc:2338-2344` | 编码器不报 QP 时读片头 | `media/src/slice_qp.rs` | 一致（我们取各片平均，它取最后一片） | — |
| `EncoderInfo`（`rve:3088-3160`；`MFVEA:583-630`；`VTVEA:640-660`） | 是不是硬件、码控可不可信、QP 可不可信、对齐、分辨率码率上限 | `HardwareEncoder` 的方法（`lib.rs:467-561`）+ `BackendTraits`（`backend.rs`） | 有但不同 | 第 5.4 节 |
| 编码器里最多攒 15 帧 `rve:835-838, 1222-1236` | 超了丢输入帧 | 会话一次只派一帧（`host.rs` 的 `encoding` 标志） | 一致（更严） | — |
| `StatsCollectingEncoder/Decoder`（`stats_collector.cc:21-27`） | 每 15 s 记 P99 处理时间，按配置、是否硬件入库 | 每秒日志；`hw-check` 只测编码（`client/src/hwcheck.rs:1-8`） | 缺 | 低（差距 10） |
| 回退原因计数 `rtc_video_decoder_fallback_recorder.h:14-24` | 记为什么换了软件 | `soft_reason`、日志 | 有但不同 | — |
| `ResolutionMonitor` | 从码流读分辨率，决定要不要换软件 | 帧头自带尺寸（`core/src/video.rs:56-100`） | 我们不需要 | — |
| 块编码（无对应；CRD 用 VP8/VP9/AV1 软件） | — | `core/src/codec.rs` | 我们不需要（只做对照） | — |

---

## 3. 各平台、各厂商：Chrome 选什么、怎么设；我们选什么、怎么设

### 3.1 Windows 编码（H.264、桌面内容）

| 设置 | Chrome · Intel | Chrome · AMD | Chrome · NVIDIA | 我们（所有厂商） |
|---|---|---|---|---|
| 编码器 | D3D12（Win11 24H2 起、Gen ≥ 11、驱动 ≥ 30.0.100.9955，`bugs.json` 468/469/470），否则 MF | MF（D3D12 被 461 关：“artifacts on AMD GPUs”） | D3D12（24H2 起），否则 MF；**编受约束 Baseline 时跳过 NVIDIA 的 MFT**（`MFVEA:1460-1470`，crbug 1088650） | MF（`mf.rs:312-354`），按 `SORTANDFILTER` 顺序第一个能用的 |
| 档次 | 按协商（`MFVEA:1600-1612`） | 同 | 同 | Baseline（`eAVEncH264VProfile_Base`，`mf.rs:586-589`） |
| 低延迟 | 能改时才设，值 = `require_low_delay`（`MFVEA:1863-1869`） | 同 | 同 | `MF_LOW_LATENCY` 和 `AVLowLatencyMode` 都无条件设（`mf.rs:491, 528`） |
| 码控 | 质量模式 + Chrome 逐帧 QP（`MFVEA:1675-1700`） | **编码器自己的 CBR**（449） | 质量模式 + 逐帧 QP | 认 `AVEncVideoEncodeQP` 就质量模式 + 我们逐帧 QP，否则 CBR + 100 ms 缓冲（`mf.rs:530-581`） |
| QP 范围 | 16–35（桌面，`mfutil.h:111-119`、`MFVEA:173-177`） | 编码器定 | 16–35 | 16–51（`mf.rs:92-93, 793`） |
| 关键帧间隔 | 3000 帧（`MFVEA:1858-1861`） | 同 | 同 | `u32::MAX`（`mf.rs:562-567`） |
| B 帧 | 不设（只给高通设 0） | 同 | 同 | 0（`mf.rs:556-561`） |
| 长期参考帧、片数 | 不设 | 同 | 同 | 不设 |
| 场景 | `DisplayRemoting`，只给 Intel（`MFVEA:1878-1885`） | 不设 | 不设 | `DisplayRemoting`，所有厂商（`mf.rs:568-573`） |
| 内容类型 | 不设 | 同 | 同 | 不设 |
| 时间层数 | 显式设 1（“Intel drivers want the layer count to be set explicitly”，`MFVEA:1792-1803`） | 不设 | 不设 | 不设 |
| 自适应 | `AVEncAdaptiveMode = Resolution`（能改时，`MFVEA:1851-1856`） | 同 | 同 | 不设；改尺寸重开编码器 |
| 改尺寸 | Intel、高通先 `COMMAND_FLUSH`（`MFVEA:1214-1231`：否则 Intel 第一帧报 0x80004005） | 不 flush | 不 flush | 重开 + 试编一帧 |
| 输入 | CPU 帧：libyuv 转 NV12 → 内存缓冲 → 建 `BIND_VIDEO_ENCODER` 纹理（`MFVEA:2183-2260`）；显卡帧：拷一份私有纹理（`:2508-2530`） | 同 | 同；建纹理后 `Flush` | 读回内存 → `MFCreateMemoryBuffer`（`mf.rs:845-874`）；`mf-texture` 分支照 Chrome 拷纹理 |
| 异步 | 事件回调 | 同 | 同 | 不等待地取事件、睡 1 ms 轮询，等输出 ≤ 20 ms（`mf.rs:1010-1068`） |

**已核实**。CRD 的主机端 H.264（`remoting/codec/webrtc_video_encoder_gpu.cc`）：Main 档次、NV12、CBR、`kDisplay`，**传的是空的驱动问题表**
（`:60-63` `gpu::GpuDriverBugWorkarounds gpu_workarounds; return gpu_workarounds;`，用在 `:375`），所以 CRD 在 AMD 上也走 Chrome 的软件码控；
注释说 CRD 的 H.264 还没有全面放开（`:362-363` “if we decide to make H.264 generally available”）。**已核实**

### 3.2 Mac 编码（Apple 芯片、Intel 走同一套代码）

| 设置 | Chrome `VTVEA` | 我们 `vt.rs` |
|---|---|---|
| 硬件 | 要求硬件时 `Require = YES` | `Require = YES`（`:635-639`），没有就 OpenH264 |
| 低延迟码控 | H.264 且要低延迟时开（`:523-529`；软件编码器不开） | 开，打不开退普通模式（`:605-622`、`:640-646`） |
| `RealTime` | = 要低延迟（`:1794-1800`） | `true`（`:683`） |
| 档次 | 按协商：Baseline / Main / High AutoLevel（`:306-310`） | Baseline AutoLevel（`:686-693`） |
| 重排 | 关（`:1801-1806`） | 关（`:695-699`） |
| 关键帧间隔 | 7200 帧、240 s（`:1833-1851`） | 同（`:710-722`） |
| 最多攒几帧 | `MaxFrameDelayCount = 3`（`:96`、`:1857-1871`） | 不设 |
| 码率 | 只设 `AverageBitRate`；**故意不设 `DataRateLimits`**（`:1492-1497`） | `AverageBitRate` + 两对 `DataRateLimits`（`:756-794`） |
| 逐帧 QP | 外部码控模式下 `BaseFrameQP`，只在低延迟会话可用（`:290-299`、`:1357-1365`） | 不用（`set_min_frame_qp` 只在测试里用，`lib.rs:3882-3901`） |
| 最大尺寸 | H.264 4096×2304（`:246-254`） | 不查 |
| 输入 | 显存帧直接交 | SCK 的 IOSurface 直接交（`:1002-1011`） |

**已核实**。除 `DataRateLimits` 和最大尺寸外和 Chrome 一致（差距 2、8）。

### 3.3 Linux 编码（Intel、AMD）

- **Chrome 桌面 Linux：不用硬件编码**（`kAcceleratedVideoEncodeLinux` 默认关，`gpu_video_encode_accelerator_factory.cc:83-87`），走 OpenH264。**已核实**
  ChromeOS 上的 VA-API 做法（LP 入口要支持 CBR、HRD 1.5 s、QP 10–42、AMD 不用软件码控）见 `chrome-linux.md` §3–§5。
- **我们**：VA-API（cros-codecs）。LP 入口只要列出来就用（`vaapi.rs:82-88`）；Baseline、Level 5.1、只按需出关键帧（`:152-163`）；驱动 CBR，帧率按上限；
  每帧新分配 GBM 缓冲、CPU 拷入（`:102-136`）。**没上过真机**（`docs/research/README.md:162`）。**已核实**
- 新发现（**已核实**，`chrome-linux.md` 没写）：cros-codecs 写的 SPS **不带受约束 Baseline 的标志**：`SpsBuilder::profile_idc` 只写 `profile_idc`（`cros/codec/h264/parser.rs:1013-1016`），
  编码端没有设 `constraint_set0/1` 的地方（`cros/encoder/stateless/h264/predictor.rs:76-101`）；VUI 有（宽高比、时间信息），但 `bitstream_restriction_flag = false`（`parser.rs:1101-1113`）。
  影响见差距 1。

### 3.4 软件编码

| 项 | WebRTC `h264_encoder_impl.cc`（Chrome 的 WebRTC 用它） | Chrome `openh264_video_encoder.cc`（WebCodecs） | 我们 `soft.rs` |
|---|---|---|---|
| 用途 | 屏幕共享 `SCREEN_CONTENT_REAL_TIME`（`:750-753`） | 内容提示为屏幕时同左（`:61-63`） | `ScreenContentRealTime`（`:95`） |
| 码控 | `RC_BITRATE_MODE`（`:763`） | 有码率时 `RC_BITRATE_MODE`，否则关（`:75-87`） | 关，QP 由 `qp.rs` 逐帧给（`:96`），理由见 `qp.rs:3-21` |
| 复杂度 | 默认 `LOW_COMPLEXITY`（`:470-480`） | `MEDIUM_COMPLEXITY`（`:60`） | `Low`（`:109`） |
| 线程 | 1（不开实验开关时，`:91-118`） | 按面积：≥1080p 8、≥4K 16，不超过核数（`media/base/video_encoder.cc:56-76`） | 实际 1（见差距 3） |
| 片 | 1 片（`SM_FIXEDSLCNUM_SLICE`、`uiSliceNum = 1`，`:818-826`；原注释“when we understand why the rate controller borks when uiSliceNum > 1”） | 片数 = 线程数（`:127-133`） | 1 片 |
| 自己跳帧 | 按配置 | WebCodecs 实时模式 | 关 |
| SPS 编号 | `SPS_LISTING`（“helps to avoid reset of chromium HW decoder on each key-frame”，`:772-777`） | 同 | crate 默认 `ConstantId`（`oh264/encoder.rs:671`）：同样不让解码器每个关键帧重建 |
| 降噪、自适应量化、背景检测 | 默认 | 降噪关 | 降噪关；自适应量化、背景检测关（屏幕内容不支持） |

**已核实**。软件解码见 3.5 节表后。

### 3.5 解码（控制端）

| 项 | Chrome Windows | Chrome Mac | Chrome Linux | 我们 Windows | 我们 Mac | 我们 Linux |
|---|---|---|---|---|---|---|
| 解码器 | D3D11 视频解码 + 自己的 `H264Decoder`（`d3d_video_decoder.cc:189`） | VT + 自己的 `H264Decoder`（`video_toolbox_video_decoder.cc:181`） | VA-API + 自己的 `H264Decoder`（`vaapi_video_decoder.cc:1222`） | 系统 MS H.264 解码 MFT + DXVA（`mf.rs:1178-1221`） | VT，系统解析（`vt.rs:1547-1625`） | cros-codecs + VA-API（`vaapi.rs:414-461`） |
| 要硬件 | — | `Enable`；Apple 芯片上 `Require`（`video_toolbox_h264_accelerator.cc:174-181`） | 跳过 `nvidia-drm`（`chrome-linux.md` §2） | D3D 感知时给设备（默认显卡，`mf.rs:1197`） | `Enable`（`vt.rs:1587-1595`），日志写是不是硬件 | `gpus.first()`（`vaapi.rs:421`） |
| 低延迟 | `low_delay = true`（`rvda:336`）；WebRTC 两头改写 SPS | 同 | 同 | `MF_LOW_LATENCY` + `AVLowLatencyMode`（`mf.rs:1187-1194`） | 同步一帧一帧解（`vt.rs:1714-1724`） | **无**（差距 1） |
| 同时在解 | 4（`d3d_video_decoder.cc:743-747`） | 4，异步（`video_toolbox_video_decoder.cc:106-110`） | — | 1，同步 | 1，同步 | 1，同步 |
| 输出 | 绑定纹理交合成器，驱动问题表要求时才拷（`d3d11_texture_selector.cc:180-206`） | IOSurface 交合成器 | dmabuf，EGL 导入 | `ConvertToContiguousBuffer` + `Lock2D` 拷进内存（`mf.rs:1408-1440`） | 回调里锁住、拷两个平面（`vt.rs:1233-1252`） | 映射 GBM、CPU 转 RGB（`vaapi.rs:503-518`） |
| 能力上限 | 逐档试分辨率（`supported_profile_helpers.cc:205-260`）；H.264 至少当 1920×1088 支持（`:366-371`） | H.264 4096×4096，Intel 最小 16×16（`video_toolbox_video_decoder.cc:466-490`） | VA surface 属性 | 不查 | 不查 | 不查 |

**已核实**。软件解码：WebRTC 的 FFmpeg 解码 1 个线程、只开切片线程（`h264_decoder_impl.cc:318-321`）；我们 OpenH264 `DecodeFrameNoDelay` 并在每次后冲刷
（`oh264/decoder.rs:195-212, 345-353`），不攒帧，不开错误隐藏。两者都是一进一出。**已核实**

---

## 4. 能力探测和驱动问题表

### 4.1 Chrome 怎么知道能不能用（**已核实**）

- **MF 编码**：`SetOutputType` 设 Level 5.2 后读 `MF_VIDEO_MAX_MB_PER_SEC`，换算出 2K 和 4K 下的最高帧率；2K 最多 172 帧、4K 最多 64 帧
  （“some NVIDIA GPUs may report ... 8K & 30fps is supported, and some Intel GPUs only support level 5.2”，`mfutil.h:44-53`）；
  读不到时只认 1920×1080@30（`mfutil.h:36-41`、`mfutil.cc:478-518`）。初始化时尺寸不在范围内就报错，换软件（`MFVEA:578-586`、`:1148-1179`）。
- **VT 编码**：H.264 上限 4096×2304，原注释“max supported resolution of H.264 is 4096 x 2304 if encode mode is real time”（`VTVEA:246-254`）。
- **D3D11 解码**：按 1080p、1440p、4K……逐档问驱动，取能过的最大一档（`supported_profile_helpers.cc:205-260`）。
- **VT 解码**：先问 `VTIsHardwareDecodeSupported`（`video_toolbox_video_decoder.cc:44-46`）。
- **VA-API**：每个码控模式、每个入口点都真的 `vaCreateConfig` 一次（`chrome-linux.md` §3.1）。
- **渲染进程**最多等 GPU 进程报能力一段时间（`gpu_codec_support_waiter.cc:23`），等不到当不支持。

### 4.2 `gpu/config` 里影响 H.264 编解码的条目（这三个平台、这几家）

用脚本按功能名筛（`disable_accelerated_h264_*`、`disable_d3d11_video_decoder*`、`disable_d3d12_video_encoder`、`disable_h264_accelerator_sw_brc`、
`disable_dxgi_zero_copy_video`、`disable_nv12_*`、`disable_vaapi`、`accelerated_video_decode/encode` 等），再逐条读。**已核实**
`chrome-windows.md` §7 只列了 `bugs.json`，这里补上 `sw.json` 和 D3D12 的几条。**Mac 上没有一条针对 H.264 编解码。**

| 平台 | 编码 | 解码 |
|---|---|---|
| Windows · Intel | `bugs.json` 468（Gen ≤ 10 关 D3D12 编码）、469（驱动 < 30.0.100.9955 关 D3D12 编码）、467（D3D11→D3D12 共享 NV12 花屏）、434（HEVC CBR，不影响 H.264）；`sw.json` 170–173（老驱动 10.x/13.x/14.x/15.x 段关 MF 硬件编码，“Disable hardware MFT video encoder on older Intel drivers”） | `bugs.json` 352（0x0166）、353（0x8a56，驱动 26–27）、465（0x9a49/0x9a78，驱动 27.20.100.8439）关 D3D11 解码；339、340（绑定解码纹理崩）；345（Gen9 及更老关 DecodeSwapChain）；`sw.json` 78、87、165（很老的驱动） |
| Windows · AMD | `bugs.json` 449（关 H.264 软件码控）、461（关 D3D12 编码：“produces video streams with artifacts on AMD GPUs”）、427（Vega M 老驱动不许改尺寸） | `bugs.json` 354（0x98e4，驱动 24–27）、507（共享句柄输出顶上几行花屏）、219、321（零拷贝卡死或偏色）；`sw.json` 92（“does not work with the discrete GPU on AMD switchables”）、167 |
| Windows · NVIDIA | `bugs.json` 337（驱动 ≤ 24.21.13.9858 关 MF H.264 编码）；`sw.json` 175（≤ 24.21.13.9826 关视频编码）；453、454（某两段 32.0.15.x 驱动传不进 NV12） | `bugs.json` 328（驱动 < 451.48 关 D3D11 解码）、185（老驱动零拷贝偏色）；`sw.json` 59、90、91 |
| Windows · 所有 | `bugs.json` 470（Win11 24H2 以前关 D3D12 编码） | — |
| Linux · AMD | — | `bugs.json` 473（0x1506 Radeon 610M，初始化 VA-API 崩）、475（0x1586 Strix Halo，解码卡死内核），都是 `disable_vaapi` |
| Linux · NVIDIA、虚拟机 | — | `sw.json` 56（NVIDIA < 331.38）；176（VMware 全关） |

### 4.3 我们的做法（**已核实**）

- **没有静态上限，也没有黑名单**（Linux 只认出虚拟机说明原因，`gpu.rs:31-32, 89-125`）。
- **打开就试**：MF 先给 D3D11 设备开，不行再不给设备开，各试编一帧黑画面（`mf.rs:312-354, 435-454`）；VT 要求硬件，低延迟码控打不开退普通模式（`vt.rs:605-622`）；
  VA-API 只查入口点有没有（`vaapi.rs:72-95`）。解码器第一帧时才建；VT 建完查一次是不是硬件（`vt.rs:1519-1545`）。
- **运行中核对**（Chrome 没有的）：片 QP 和要的差 3 以上连续 5 帧就不用逐帧 QP（`lib.rs:55-57, 1611-1654`）；连续 5 帧没要求的关键帧就换软件（`:812, 971-1019`）；
  不跟码率就按现码率重开（`:1656-1680`）；交了活 2 s 没动静判卡住（`stall.rs`）。
- **`checkup.rs` 是“行为体检”，不是能力探测**：对任意 `EncoderBackend` 跑九条契约（每帧有下落、关键帧给不给、预算硬不硬……，`checkup.rs:1-37`）。
  现在只有 OpenH264 和仿真的假后端实现了 `EncoderBackend`（`soft.rs:116`、`fake.rs:815`），硬件编码器还在旧接口 `HardwareEncoder` 上，所以真机上没跑过；
  `hw-check` 命令测的是编码耗时和关键帧数，不测解码（`client/src/hwcheck.rs:1-8`）。

---

## 5. 回退、解码路径、编码输入、遥测

### 5.1 硬件 → 软件，什么时候换、换回来没有（**已核实**）

| | Chrome / WebRTC | 我们 |
|---|---|---|
| 编码器打不开 | 换 OpenH264（`video_encoder_software_fallback_wrapper.cc:342-366`） | 换 OpenH264，原因进详情面板（`lib.rs:1076-1081`） |
| 编码运行中出错 | 一次就换（`rve:2005-2028` → `FALLBACK_SOFTWARE`） | 一次就换（`lib.rs:945-969`） |
| 换回硬件 | 编码器重建时（分辨率等变了，`video_stream_encoder.cc:141-157, 1401-1410`）再试主编码器 | 30 s 后再试，一场会话最多 3 次（`lib.rs:60-66`） |
| 小分辨率 | 高 < 360p 用软件（`rve:681-711`，桌面默认开，`media_switches.cc:605-615`） | 不管 |
| 超出上限 | 不交给硬件（4.1） | 不查（差距 2） |
| 卡住 | 无看门狗 | 交活后 2 s 无动静 → 换软件（`mf.rs:73, 1010-1028`） |
| 编码器攒帧 | 攒到 15 帧就丢输入（`rve:835-838, 1222-1236`） | 一次只派一帧 |
| 解码出错 | 一次就换软件，这一路不回硬件（`rvda:499-517, 718-720`）；WebRTC 包装层另外数关键帧上的普通错误，连续 4 次换（`video_decoder_software_fallback_wrapper.cc:34, 183-217`） | 一次就换，整场会话不回（`lib.rs:396-400, 433-437`） |
| 解码积压 | 排 8 帧满就丢、要关键帧，连续超过 5 次换软件（`rvda:81-93, 415-427`） | 无上限（`controller.rs:290-291`） |
| 小分辨率解码 | < 320×240 且解码器超过 8 个时换软件（`rtc_video_decoder_adapter.h:51-62`） | 不需要（只有一路） |

### 5.2 解码路径：谁解析、攒几帧、延迟藏在哪

- **Chrome 自己解析**。`H264Decoder` 一帧数据读完就提交（`h264dec:1659-1662`：`kEOStream` 时 `FinishPrevFrameIfPresent()`），
  按 `max_num_reorder_frames` 输出（`:1118-1131`）；SPS 没写 `bitstream_restriction` 时，除了几种 High 类档次外，这个数推成整个参考帧缓冲的大小（`:1188-1205`），
  也就是**会攒满缓冲才出**。WebRTC 在发送和接收两头都改写 SPS（差距 1）。以上**已核实**；
  “改写之后 Chrome 的硬解一帧进一帧出”是**推断**（改写成什么值没读到，见第 9 节）。
- **我们交给系统**：VT 同步一帧一帧；MS MFT 开了低延迟（微软文档说解出就交，**推断**）；OpenH264 不攒帧（**已核实**）；cros-codecs 会攒（差距 1，**已核实**）。
- **延迟藏在哪**（按一帧走过的顺序）：
  1. 解码前排队：无上限（capture-render 缺口 7）；
  2. 解码器内部攒帧：Linux 已核实会攒；其他平台没量；
  3. 拷出解码器：Mac 锁 IOSurface + 拷 4.7 MB；Windows `ConvertToContiguousBuffer` 再 `Lock2D` 再拷（MF 内部那次拷贝是**推断**）；Linux 读回 + CPU 转 RGB；
  4. 解码线程 → 会话循环 → 单槽 → 界面线程（`webrtc-recv-audit.md` 2.5）；
  5. 界面线程同步上传纹理（`media/src/gl.rs:130-171`），vsync 交换（capture-render 缺口 6）。
  Chrome 在第 2、3、5 步都是零（显存直通、合成器叠加），第 1 步有 8 帧上限。我们只量到“交给界面”（capture-render 缺口 1）。

### 5.3 编码输入：零拷贝和显卡上转色

- Windows：我们在采集端用显卡视频处理器转 NV12、缩放（`wingpu.rs:56-250`），比 Chrome 桌面采集（CPU 上 libyuv）和 CRD（`remoting/codec/utils.cc:240-284`，CPU 上 `ARGBToNV12`）都省。
  缺的是最后一步：NV12 纹理交给 MF 要读回（`wingpu.rs:316-360`），`mf-texture` 分支照 Chrome `PerformD3DCopy` 改成显卡上拷（差距 4）。**已核实**
- Chrome 的视频处理器关掉驱动的“自动处理”（`MFVEA:2983-2985` “Auto stream processing (the default) can hurt power consumption”），我们两个分支都没关（`wingpu.rs` 全文没有这个调用）。**已核实**
- Mac：SCK 的 IOSurface 直接交 VT，和 Chrome 一致。Linux：GBM 每帧分配 + CPU 拷（`chrome-linux.md` §5）。**已核实**

### 5.4 编码器遥测（**已核实**）

- **码流读 QP**：WebRTC 在编码器不报 QP 时调 `QpParser`（`video_stream_encoder.cc:2338-2344`，H.264 取最后一片的 QP，`qp_parser.cc:56-62`）；
  Chrome 的 MF 优先读输出样本上的 `MFSampleExtension_VideoEncodeQP`，Intel 上读不出就宣布“QP 不可信”（`MFVEA:2618-2648`）。
  我们对硬件编码器总是读片头（`slice_qp.rs`，取各片平均），同时数填充字节。等价，而且多了填充数据。
- **`EncoderInfo` 对应**：`is_hardware_accelerated` ↔ `EncodeTiming::hardware`；`has_trusted_rate_controller`（MF 是 false，`MFVEA:614`）↔ `own_rate_control_needs_help`；
  `is_qp_trusted` ↔ 片 QP 核对；`requested_resolution_alignment`（MF、D3D12 是 2，`MFVEA:612`）↔ 编码尺寸取偶数（`core/src/scale.rs:211-216`）；
  `resolution_bitrate_limits`：**Chrome 的硬件编码器只填分辨率、帧率，码率全是 0**（`MFVEA:588-602`、`VTVEA:643-655`，TODO crbug 382015342），
  我们的“放得下一帧”码率下限（`lib.rs:67-74, 1787-1796`）是自己的，不是照它；`scaling_settings`（OpenH264 的 QP 24/37 门限，`h264_encoder_impl.cc:81-82`）↔ 帧率调节里 QP ≥ 37 的前置条件（`webrtc-framework-audit.md`）。
- **计时**：我们把编码时间拆成缩放、转换、编码、等显卡（`core/src/video.rs:206-240`），比 WebRTC 细；“CPU 跟不上”只看计算时间。

---

## 6. 差距（按预期影响排序）

排序看三件事：对清晰、延迟、稳定的作用有多大；影响多少目标用户（常驻跑 Agent 的 Mac mini、Windows、Linux 主机，控制端多是 Mac、Windows）；有多确定。

### 差距 1：解码器什么时候交出画面，我们没有保证，也量不出来

**Chrome / WebRTC（已核实）**
- 发送端每个关键帧改写 SPS（`video/frame_encode_metadata_writer.cc:277-293`）：
  ```cpp
  Buffer modified_buffer = SpsVuiRewriter::ParseOutgoingBitstreamAndRewrite(
      buffer, encoded_image->ColorSpace());
  ```
- 接收端再改写一次（`modules/rtp_rtcp/source/video_rtp_depacketizer_h264.cc:113-129`）：
  “Check if VUI is present in SPS and if it needs to be modified to avoid excessive decoder latency.”
- Chrome 的解码器一帧读完就提交（`h264dec:1659-1662`），`max_num_reorder_frames` 为 0 时解完就输出（`:1118-1131`），没写时推成缓冲大小（`:1188-1205`）。
- 解码输出按时间戳对回是哪一帧，对不上的丢掉（`rvda:525-534`：`std::ranges::find(decode_timestamps_, timestamp, ...)`，找不到就 “Discarding frame”）。
- `SpsVuiRewriter` 的实现在 `common_video/`，不在检出里：它具体写什么值是**推断**（同类做法 Moonlight 写 `max_num_reorder_frames = 0`、`max_dec_frame_buffering = 1`，`Q-redesign/industry-codec-layer.md` 第 182 行）。

**我们（已核实）**
- 全仓库没有改写 SPS 的代码（搜 `vui`、`bitstream_restriction`、`reorder` 只有 `vt.rs:724` 一行注释）。
- 编码端 SPS：OpenH264 自己写 `bitstream_restriction_flag = 1`、`max_num_reorder_frames = 0`（`oh264c/au_set.cpp:236-246`）；
  cros-codecs（Linux VA-API）不写 `bitstream_restriction`，也不写 `constraint_set0/1`（3.3 节）；MF 各家、VT 的 SPS **没读过**。
- Linux 解码（cros-codecs）有两处会晚出：
  1. **当前这一帧要等下一帧的第一个片到了才提交解码**（`cros/decoder/stateless/h264.rs:1211-1229`：只有 `first_mb_in_slice == 0` 的新片才 `finish_picture`；
     提交在 `finish_picture` 里，`:885-889`；分隔符等别的 NAL 只写一行调试日志，`:1234-1236`）；
  2. 解完后按标准 C.4.5.3 “缓冲满了才出”（`cros/codec/h264/dpb.rs:346-348` `if self.has_empty_frame_buffer() { return false; }`、`:489-499`），
     缓冲大小有 VUI 时是 `max(1, max_dec_frame_buffering)`，没有时按级别算、最多 16（`cros/codec/h264/parser.rs:876-926`）。
  我们每帧只取这一次出来的最后一幅（`vaapi.rs:494`），不冲刷；也不能每帧冲刷，冲刷会清空参考帧、回到“等关键帧”（`h264.rs:1324-1328`、`dpb.rs:410-421`）。
- cros-codecs 解码端拒收不带 `constraint_set0` 的 Baseline：“Unsupported stream: profile_idc=66, but constraint_set0_flag is unset”（`cros/decoder/stateless/h264/vaapi.rs:53-60`）。
- 解码交回的画面一律算作这次任务的帧号（`controller.rs:296-309`），“操作到画面”的计时按它配（`:539-541`）。VT 的样本不带时间（`vt.rs:1692` 传空），MF 的样本时间不回读（`mf.rs:1342`）。

**证据和推断**
- Linux 控制端用 VA-API 解码时：每帧至少晚一帧才显示；**画面停下后，最后一帧（往往是补清晰出来的最清楚那一帧）要等下一次画面变化才显示**。
  机制已核实；实机上的毫秒数是**推断**（VA-API 没上过真机）。
- Linux 被控端（VA-API 编码）+ Linux 控制端（VA-API 解码）：解码器拒收，退到 OpenH264。其他解码器认不认这种 SPS 没核实（**推断**）。
- 别的平台：现在的解码器看起来一进一出，但如果哪家编码器的 SPS 没写 `bitstream_restriction`、哪个解码器按标准攒帧，我们的计时也看不出来（输出按任务帧号算）。

**建议**
1. **现在做，只加观测**：(a) 每个解码器带帧号进出（VT 的 pts、MF 的样本时间、cros-codecs 的 timestamp），交回时核对，晚几帧写日志、计数；照 `rvda:525-534`。
   (b) 每次编码器打开后的第一个关键帧，用 `slice_qp.rs` 已有的 SPS 解析写一行：档次、`constraint_set0–3`、POC 类型、有没有 `bitstream_restriction`、
   `max_num_reorder_frames`、`max_dec_frame_buffering`、`num_ref_frames`。两件都不改行为，Windows CI、Mac CI、QSV 真机各跑一次就有数。
2. **Linux（机制已核实，改法照 Chrome）**：本来就要 vendor cros-codecs（`chrome-linux.md` §0 第 2 条），一起打三个补丁：
   一帧数据交完就提交当前图（照 `h264dec:1659-1662`）；`max_num_reorder_frames` 为 0 时解完就输出、仍留作参考（照 `:1118-1131`）；编码端 SPS 补 `constraint_set0/1`。
   先用 cros-codecs 自带的假后端（`cros/decoder/stateless/h264/dummy.rs`，只在它自己的测试里能用，vendor 之后我们也能用）写测试，证实“晚一帧”和改后“当帧出”，不要显卡。
3. **等第 1 步的数据再定**：如果有编码器的 SPS 缺 `bitstream_restriction`，或者有解码器晚出，就照 WebRTC 在发送端改写 SPS（BSD，`THIRD_PARTY_NOTICES.md` 注明）。数据之前不做。

### 差距 2：编码尺寸不看编码器上限，5K 屏上硬件、软件可能都打不开，会话直接结束

**Chrome（已核实）**：VT 的 H.264 上限 4096×2304（`VTVEA:246-254`）；MF 按 `MF_VIDEO_MAX_MB_PER_SEC` 算，读不到只认 1920×1080（`mfutil.h:36-53`）；
初始化时尺寸超了就报错、换软件（`MFVEA:578-586` “Unsupported frame size”）；`RTCVideoEncoder` 初始化前也比一次上限（`rve:2866-2890`，有特性开关，默认值没读到）。

**我们（已核实）**：
- 满比例时编码尺寸就是原生像素（`core/src/scale.rs:202-207`）；Mac 采集按显示器原生像素（`platform/src/macos.rs:503-514`）；打开硬件编码器前不查尺寸（`lib.rs:1022-1075`）。
- OpenH264（我们用的 crate）超过 3840×2160 直接拒绝：“Encoder max resolution 3840x2160 horizontal or 2160x3840 vertical”（`oh264/encoder.rs:950-962`）。
- 编码出错，被控端整场会话结束（`net/src/host.rs:680-685` `failed = true; break e.to_string();`）。

**推断**：5120×2880（Apple Studio Display、5K iMac，Mac mini / Mac Studio 用户常见）满比例时，VT 多半开不了（Chrome 实测的上限），OpenH264 一定开不了，会话以“创建 H.264 编码器失败”结束。
会话从半比例起步（`scale.rs:22`），推断是升到原尺寸时才断。Windows 上 5120×1440 的带鱼屏，硬件编码器不可用时同样。

**建议**：先量：macOS CI 加一个测试，VT 在 5120×2880、4096×2304、3840×2160 各开一次、编 3 帧，记结果（不要显示器）。证实后：每个后端报自己的最大尺寸
（VT 4096×2304、OpenH264 3840×2160、MF 按每秒宏块数算，照 Chrome），编码尺寸按宽高比缩进上限，日志写明“显示器 5120×2880 超过编码器上限，按 4096×2304 编”（不静默）。

### 差距 3：软件 OpenH264 只用一个线程

**Chrome / WebRTC（已核实）**：WebRTC 的 OpenH264 单线程、单片（3.4 节）；Chrome 自己的 OpenH264 编码器（WebCodecs）≥ 1080p 用 8 个线程、8 片（`media/base/video_encoder.cc:56-76`、`openh264_video_encoder.cc:127-133`）。

**我们（已核实）**：`soft.rs:91-113` 不设线程，crate 默认 `iMultipleThreadIdc = 0`（自动）但片模式固定单片（`oh264/encoder.rs:672, 976, 1023-1025`）；
OpenH264 把线程数定成 `min(核数, 最多片数)`（`oh264c/encoder_ext.cpp:2060`），所以实际一个线程。

**证据**：产品负责人的日志里软件路径 2240×1400 每帧 20–60 ms（`HANDOFF.md` §0.1）。NVIDIA 显卡的 Linux 主机一定走软件（VA-API 在 NVIDIA 上不能编码，`gpu.rs:118-121`），
Linux VA-API 没上过真机，所以 Linux 主机今天很可能都靠它。

**推断**：4–8 片加同数线程，编码时间降到 1/2–1/4；代价是片之间不能互相预测，片边界的去块滤波关掉（`oh264c/encoder_ext.cpp:2061-2064`），同 QP 下大几个百分点。
WebRTC 注释里“码控在多片时出毛病”说的是 OpenH264 自己的码控，我们关掉了它（**推断**不受影响）。

**建议**：先量：`crates/e2e/examples/measure.rs` 的真实桌面素材，2240×1400 和 1080p，1/2/4/8 片 × 同数线程，记每帧编码 ms、同 QP 字节数、整幅和片边界附近的 PSNR。
证实后照 Chrome 的面积表设，片数 = 线程数；多片码流 OpenH264、VT、MS MFT 都能解（**推断**，量的时候一并验）。

### 差距 4：Windows 编码输入还要读回内存（`mf-texture` 分支已经照 Chrome 改好）

**Chrome（已核实）**：别的设备上的纹理先在自己的设备上拷一份私有纹理再交 MFT：
“we still need to copy the texture to avoid concurrent usage causing glitches (https://crbug.com/1462315)... preferred over holding a keyed mutex for the duration of the encode”（`MFVEA:2519-2529`）。
CRD 的主机端是 CPU 路径（3.1 节），不是这条的参照。

**我们（已核实）**：`queue-head` 读回 4.7 MB 再 `MFCreateMemoryBuffer`（`wingpu.rs:316-360`、`mf.rs:845-874`）；`mf-texture` 分支（a67e4fb–2638eaf）用共享句柄 +
键控互斥锁 100 ms + `CopySubresourceRegion` 拷进编码器设备上的新纹理，再交 MFT，做法和 Chrome 一样；提交说明里实测读回每帧 4.0–4.9 ms。
区别：Chrome 复用一张拷贝目标（`copied_d3d11_texture_`），分支每帧新建一张（每帧新建纹理的问题见 capture-render 缺口 3）。

**建议**：在办公室 QSV 上跑完分支自带的耗时和 PSNR 对照、过门槛就合；同一提交加 `VideoProcessorSetStreamAutoProcessingMode(FALSE)`（照 `MFVEA:2983-2985`），
它对文字画质的作用是**推断**，用同一个 PSNR 对照量。

### 差距 5：控制端解码输出要拷出来再上传；解码前没有积压上限

**Chrome（已核实）**：D3D11 绑定纹理（`d3d11_texture_selector.cc:180-206`）、VT 的 IOSurface 包成共享图（`video_toolbox_frame_converter.cc:142-147`，`chrome-mac.md` §5）、
VA-API 导出 dmabuf（`vaapi_video_decoder.cc:814-844`）；排队 8 帧上限（`rvda:81-82, 415-427`）。

**我们（已核实）**：Windows `ConvertToContiguousBuffer` + `Lock2D` + `Nv12::from_planes`（`mf.rs:1408-1440`）；Mac 回调里拷两个平面（`vt.rs:1233-1252`）；
Linux CPU 转 RGB（`vaapi.rs:517`）；界面线程上传（`gl.rs:130-171`）；任务通道无界（`controller.rs:290-291`）。

**证据**：Mac VT 出 NV12 每帧 7–11 ms（含拷贝）；解码到上屏没量。Windows 控制端没有分段数据。

**建议**：不在本文重复：先做上屏计时（`X-align-plan.md` M1、capture-render 缺口 1），再按 `chrome-mac.md` §8 方案 A 做 Mac 零拷贝；Windows 控制端等分段数据。
编解码层能顺手做的一件小事（**推断**，要量）：Windows 上直接对 DXGI 缓冲 `Lock2D`，不先 `ConvertToContiguousBuffer`，推断能省一次 4.7 MB 拷贝。积压上限归 `webrtc-recv-audit.md`。

### 差距 6：Windows 编码器不认厂商、不查驱动问题表

**Chrome（已核实）**：读 `MFT_ENUM_HARDWARE_VENDOR_ID`（`mfutil.cc:99-121`）后按厂商分支（3.1 节表）；按显卡逐块枚举，LUID 以 blob 写进激活对象（`mfutil.cc:296-298, 347-349, 383-385`）；
4.2 节的条目在打开前生效。

**我们（已核实）**：`mf.rs` 里没有厂商；LUID 用 `GetUINT64` 读（`mf.rs:139`），Chrome 按 blob 写读，**推断**我们这一步读不出、退回默认显卡（单核显的办公室机器不受影响）。
逐帧 QP 对所有厂商开，靠片 QP 核对兜底（`lib.rs:1611-1654`）。

**推断**：AMD（Chrome 浏览器关软件码控的原因 crbug 417752242 没读到）、老 NVIDIA / Intel 驱动、双显卡笔记本上会有问题。CRD 自己在 AMD 上也开着软件码控（3.1 节），所以“AMD 不能逐帧 QP”不是定论。

**建议**：现在：读厂商写进打开日志；LUID 按 blob 读。这两条不改编码行为。Intel 显式设时间层数 1（几行，`chrome-windows.md` §0 第 4.b 条）。
AMD：保留逐帧 QP + 片 QP 核对，核对失败时日志写明厂商，有数据再定。驱动问题表先只搬编码的 337、`sw.json` 170–173、175（老驱动关 MF 硬件编码），命中写原因、走软件、留环境变量强开；
解码的那几条等做控制端零拷贝时再搬（`chrome-windows.md` §7）。

### 差距 7：硬件解码出错后整场会话不回硬件

**Chrome（已核实）**：和我们一样，一次错误就换软件，这一路不回（5.1 节）。WebRTC 在 iOS 上对 `kVTInvalidSessionErr` 重建会话、同帧重试一次（`chrome-mac.md` §7）。
**我们**：`lib.rs:396-400, 433-437`。**推断**：Mac 睡眠唤醒、切显卡后会话失效，之后整场在 CPU 上解 2240×1400。
**建议**：留着（和 Chrome 一致）；日志里出现“唤醒后解码失败”的数据再按 `chrome-mac.md` §0 第 5 条加重建会话。

### 差距 8：Mac 被控端在低延迟码控上设了 `DataRateLimits`

**Chrome（已核实）**：“it is NOT compatible with EnableLowLatencyRateControl even though this fact is not documented. Even in non low latency mode VTCompressionPropertyKey_DataRateLimits tends to make the encoder undershoot set bitrate.”（`VTVEA:1492-1497`）
**我们（已核实）**：设两对（`vt.rs:779-794`）；代码注释记的 CI 实测：300 kbps 时第一个关键帧 94786 字节，远超 100 ms 的 3750 字节（`vt.rs:772-777`），看起来没限住。
**推断**：它限不住关键帧，却可能让平时的帧偏小。产品负责人看 Mac 被控端是清楚的，所以排在后面。
**建议**：macOS CI 的 `hw_quality` 对照有、没有 `DataRateLimits` 的平均帧大小 / 预算和补清晰后的 QP；没差别就删，和 Chrome 一致。C1 码控移植后，Mac 改用 `BaseFrameQP` 逐帧给 QP（`VTVEA:1357-1365`）。

### 差距 9：Windows 没有 D3D12 编码

**Chrome（已核实）**：工厂先试 D3D12（`gpu_video_encode_accelerator_factory.cc:229-233`，默认开 `media_switches.cc:1610`）；H.264 用 CQP + Chrome 的软件码控，桌面 QP 上限 35
（`d3d12_video_encode_h264_delegate.cc:669-689`），Baseline 时不开 CABAC（`:752-758`）；限制见 4.2 节（470、461、468、469）。
**建议**：以后。先把 MF 和 C1 码控做完；做第二个 Windows 后端时先评估它（逐帧 QP 是接口本身，没有 MFT 的异步事件，`chrome-windows.md` §12）。

### 差距 10：每台机器的编解码表现不记下来

**Chrome（已核实）**：每 15 s 记一次 P99 处理时间，按编码格式、分辨率、是否硬件入本地库，给媒体能力查询用（`stats_collector.cc:21-27`、`stats_collecting_decoder.h` 文件头）。
**我们**：每秒日志；`hw-check` 只测编码；只有“这个进程里逐帧 QP 不认”一个记忆（`mf.rs:96-97`）。
**建议**：以后。先在 `hw-check` 里加解码（各解码器每帧 ms、是不是硬件）；持久化等设备管理页一起做（“这台机器的编解码能力”，正好是 CLAUDE.md 里目标用户要的设备状态）。

---

## 7. 我们有意不同、而且有道理的

1. **逐帧 QP 由我们给**（OpenH264 关码控、MF 质量模式）：MF 上 Chrome 也这么做；OpenH264 上 WebRTC 用它自带码控，我们不用，理由和数据在 `qp.rs:3-21`（屏幕内容模式第一帧 QP 查表、P 帧 QP 被夹住）。**已核实**
2. **硬件出错 30 s 后再试、最多 3 次**：Chrome 要等编码器重建（分辨率变）才试。远程桌面一场会话很长、分辨率很少变，等它就是一直软件编码。理由写在 `lib.rs:60-66`。**已核实**
3. **运行中核对硬件编码器**（片 QP、没要求的关键帧、不跟码率、卡住）：Chrome 没有。依据是 11-27、11-29 的 Windows 日志（`stall.rs` 文件头、`lib.rs:550-560`）。**已核实**
4. **采集端在显卡上转 NV12**（Windows 视频处理器、Mac SCK 出 420v）：Chrome 桌面采集和 CRD 都在 CPU 上转。**已核实**
5. **Baseline 档次**：保证任意编码器和任意解码器能搭配（`mf.rs` 文件头）。Main/High 省码率，以后按对端能力协商（`chrome-linux.md` §3.4）。**推断**省一成上下。
6. **Linux 开 VA-API 编码**（Chrome 桌面 Linux 默认关）：目标用户在 Linux 上常驻跑 Agent，硬件编码省 CPU；前提是回退完整（已有），并且先上真机（`chrome-linux.md` §0 第 1 条）。
7. **不做“< 360p 换软件”**：我们降分辨率是最后手段，很少低于 360p；换编码器还要多一个关键帧。
8. **Mac 解码只“要”硬件、不“必须”**：Chrome 在 Apple 芯片上“必须”。我们不静默：日志写实际是不是硬件（`vt.rs:1519-1545`、`:1617-1625`）。
9. **全链路固定 BT.601 有限范围**：VT 编码端标在 VUI 里（`vt.rs:724-741`），解码端着色器同一套系数（`gl.rs:25-42`）；Chrome 按码流的色彩信息走，没有时默认 BT.709。我们两头都是自己的，一致就行。

---

## 8. 对已有文档的订正

1. `chrome-capture-render-audit.md` 缺口 6 写“Mac 默认走 BGRA→CPU 转 RGB”：已过时。9fd5fb8 起 Mac 默认 NV12（`vt.rs:1442-1451` `wants_nv12`，`PEERDESK_VT_NV12=0` 才退 BGRA）。
2. `chrome-mac.md` §0 第 1、3 条已做完（NV12 默认、`EnableHardwareAcceleratedVideoDecoder = YES`，`vt.rs:1587-1595`），实测解码 22–40 → 7–11 ms。
3. `chrome-remote-desktop.md` §1 “Windows 上 kDisplay 的效果”一行：补“CRD 传空的驱动问题表（`webrtc_video_encoder_gpu.cc:60-63, 375`），AMD 的例外在 CRD 里不生效；CRD 的 H.264 还没全面放开（`:362-363`）”。
4. `chrome-windows.md` §1：漏了 `AVEncAdaptiveMode = Resolution`（`MFVEA:1851-1856`）；§7 只列了 `bugs.json`，`sw.json` 的 170–173、175、92 和 D3D12 的 461、468、469、470 见本文 4.2 节。
5. `chrome-linux.md` §5、§6：补本文 3.3 节和差距 1 的两条（cros-codecs 编码端 SPS 不带 `constraint_set` 标志、没有 `bitstream_restriction`；解码端要等下一帧才提交、缓冲满了才出）。

---

## 9. 没核实、动手前要量的

- `SpsVuiRewriter` 的具体改写值（`common_video/h264/sps_vui_rewriter.cc` 不在检出里）。
- Quick Sync、NVENC、AMF 的 MF 编码器和 VT 写的 SPS：有没有 `bitstream_restriction`、`constraint_set` 标志（差距 1 第 1 步量）。
- MS H.264 解码 MFT 在低延迟模式下是不是一进一出；`ConvertToContiguousBuffer` 对 DXGI 缓冲是不是多拷一次。
- VT 在 5120×2880 实时模式能不能开（差距 2）。
- OpenH264 多片的码率代价和片边界画质（差距 3）。
- `MFT_ENUM_ADAPTER_LUID` 的属性类型（Chrome 按 blob 用；微软文档没读）。
- Blink 特性 `kWebRtcUseMinMaxVEADimensions` 的默认值（定义不在检出里；`kVideoEncoderLimitsFramesInEncoder` 默认开，`rve:405-406`）。
- Chrome 渲染进程里 WebRTC 软件 H.264 解码器的接线（工厂代码没读），本文按 WebRTC 的 `H264DecoderImpl` 写。
- D3D12 解码路径（`d3d12_video_decoder_wrapper.cc` 在检出里，没读通）。
