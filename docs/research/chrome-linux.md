# Chrome 的 Linux 采集和 VA-API 硬件编解码：和 PeerDesk 对照

> 2026-11-29。只读代码，没有编译、没有在真机上跑。
> - Chromium b620a43，WebRTC 75c5724（只检出了部分目录），cros-codecs 0.0.6（cargo 缓存里的源码，我们在 `crates/media/Cargo.toml` 里固定的就是这个版本）。
> - Chrome 文件写成 `chromium/…`、`webrtc/…`，cros-codecs 写成 `cros-codecs/…`（即 `cros-codecs-0.0.6/src/…`），我们的写仓库里的相对路径。
> - 标注：**[核实]** 读过原文，文件和行号写在旁边；**[推断]** 没读到原文，凭对驱动、内核的了解或从代码推出来的效果，落地前要拿真机数据核对。
> - 许可证：Chromium、WebRTC、cros-codecs 都是 BSD-3，以后借代码要在 `THIRD_PARTY_NOTICES.md` 里注明。这一步只分析。

**最重要的背景**：我们的 VA-API 编解码只验证到编译和打包，没在任何 Intel、AMD 真机上跑过（`docs/research/README.md:162`："只验证到编译和打包：CI 和容器没有显卡"）[核实]。下面所有"影响"都是推断，第 0 节第 1 条先补数据。

## 0. 先做的 5 件事（按优先级）

| # | 做什么 | 为什么（证据） | 代价 | 时机 |
|---|---|---|---|---|
| 1 | **先拿真机数据**：Intel、AMD 各一台 Linux（Intel 最好老、新各一台：Gen9–11 和 Gen12 以后）跑 `hw_quality`（Linux 上走 `open_system_hardware`，就是 VA-API，`crates/e2e/tests/hw_quality.rs:403-418`）和一次真实会话。打开编码器时把驱动的 vendor string、每个入口点支持的码控模式、打包头、最大参考帧数写进日志（Chrome 启动时就是这样逐项查询的，第 2、3 节）。 | VA-API 只验证到编译 [核实]。下面 2–5 条的效果全是推断。CLAUDE.md：先量再改。 | 半天写日志，加借机器的时间 | 现在 |
| 2 | **VA-API 改成"逐帧 QP 由我们给"（CQP），和 Windows 第 2a 步共用 `qp` 控制器**；CBR 留作兜底。cros-codecs 要 vendor 进来打补丁：现在它的 CQP 只在 IDR 换 QP。 | Windows 上逐帧 QP 修好了画质（`H-hw-encoder-quality.md` 第 12 节）。我们的 VA-API 现在用驱动的 CBR [核实]：每帧预算按帧率上限 60 算、码控窗口 1.5 s、允许填充数据 [核实，第 4 节]，和 Windows 上 R2、R6 是同一类问题。AMD 上 Chrome 不走这条路（crbug.com/365106092）[核实]，所以要从码流读片 QP 核对，对不上就退回 CBR（已有 `HW_QP_MISS_LIMIT` 机制）。 | 2–3 天（vendor 加补丁，接 `qp_floor`/`set_qp`） | 现在（细节等第 1 条的数据） |
| 3 | **几处确定的小毛病一起修**：① 解码选卡用了 `gpus.first()`，没用 `pick()`；② 低功耗入口只看有没有，不看支不支持要用的码控（Chrome 要求 LP 支持 CBR 才用 LP）；③ 照 Chrome 的黑名单屏蔽 AMD 0x1506、0x1586；④ 编码输出缓冲按分辨率给（Chrome 给 2/4/8 MB），不按"码率×2 字节"。 | 第 2、3、5、7 节，都是 [核实] 的代码差别。① 在核显加 NVIDIA 的机器上可能打开 NVIDIA 失败，退回软件解码 [推断]；② 在不加载 HuC 的 Intel 上可能直接打不开硬件编码 [推断]。 | 1 天 | 现在 |
| 4 | **Linux 控制端的 VA-API 解码改成交 NV12**（实现 `decode_nv12`），用已有的显卡转颜色路径。 | 现在解码后在 CPU 上 NV12→RGB（`crates/media/src/vaapi.rs:516-517`）[核实]。Windows 已经交 NV12，macOS 可以设成交 NV12（`crates/media/src/lib.rs:281-303`）[核实]。`gl.rs` 的注释记过 CPU 转色在 1872×1170 上每帧 30–50 ms [核实，是注释里记的数据]。Chrome 桌面 Linux 走 DMA-BUF 零拷贝（第 6 节）。 | 半天（交 NV12）；零拷贝以后再做 | 现在 |
| 5 | **X11 采集照 WebRTC 改**：DAMAGE 取变化区域，只读变化的矩形，把区域交给下游；同时给"DAMAGE 不报"加兜底（定时整屏比对一次，发现漏报就写日志、改按帧率轮询）。 | 现在每次读整屏（`crates/platform/src/x11.rs:437-456`）[核实]。没有漏报兜底，漏报就是画面冻结 [核实，`x11.rs:409-414`]。WebRTC 默认根本不开 DAMAGE，代码里写着它在一些驱动上不可靠 [核实，第 8 节]。在 glamor 上整屏读是一次显卡回读，屏越大越贵 [推断]。 | 兜底半天；按区域读 2 天 | 兜底现在做；按区域读等第 1 条量出采集耗时再定 |

排在这 5 件之后的第一件是 **Wayland（PipeWire 门户）**，见第 9 节。它和 Intel、AMD 无关，但新装的 Ubuntu、Fedora 默认就是 Wayland 会话 [推断]，我们现在直接报错（`crates/platform/src/session.rs:1-4, 33-41`）[核实]。这是覆盖面上最大的缺口，工作量按周计，要单独立项。

## 1. 先说清楚：Chrome 在桌面 Linux 上默认不用硬件编码

| | 桌面 Linux | ChromeOS | 证据 |
|---|---|---|---|
| VA-API 编码 | **默认关**，要 `--enable-features=AcceleratedVideoEncoder` | 开 | `chromium/media/base/media_switches.cc:1488-1490` `BASE_FEATURE(kAcceleratedVideoEncodeLinux, "AcceleratedVideoEncoder", base::FEATURE_DISABLED_BY_DEFAULT);`；`chromium/media/gpu/gpu_video_encode_accelerator_factory.cc:83-87` `if (!base::FeatureList::IsEnabled(kAcceleratedVideoEncodeLinux)) { return nullptr; }` [核实] |
| VA-API 解码 | 默认开（GL 下；Vulkan 下只允许 Intel） | 开 | `media_switches.cc:1478-1484`；`chromium/media/mojo/services/gpu_mojo_media_client_linux.cc:133-147` [核实] |
| H.264 自己的码控（CQP + 逐帧 QP） | 不用 | 有开关，默认关 | `chromium/media/gpu/vaapi/h264_vaapi_video_encoder_delegate.cc:553-558`；`media_switches.cc:1789` `kVaapiH264SWBitrateController, base::FEATURE_DISABLED_BY_DEFAULT` [核实] |
| VP8/VP9/AV1 自己的码控 | 编码本来就关着 | 总是用 CQP，加 Chrome 的软件码控 | `chromium/media/gpu/vaapi/vaapi_video_encode_accelerator.cc:338-343` [核实] |
| VBR | 有开关（x86 默认开） | 同左 | `media_switches.cc:1716-1725` [核实] |
| 解码帧的内存 | libva 自己分配，再导出成 DMA-BUF | minigbm 分配，再导入 libva | `chromium/media/gpu/vaapi/vaapi_video_decoder.cc:814-844, 913-958` [核实] |

**结论**：
- 编码方面，Chrome 在桌面 Linux 上没有经过大量用户检验的 VA-API 编码路径；经过检验的是 ChromeOS（Intel、AMD Chromebook）上的那一套 [核实，见上表]。
- 驱动是同一类（Intel iHD/i965、AMD Mesa radeonsi），所以 ChromeOS 上的驱动规避措施对我们有参考价值。但 ChromeOS 的内核和固件配置是谷歌定的，比如 Intel 机器上会加载 HuC。桌面发行版不一定这样，在 ChromeOS 上没问题的组合，在桌面上可能打不开（第 3 节）[推断]。
- 解码方面，桌面 Linux 的路径是默认开的，可以直接对照。

## 2. 驱动识别、选显卡、线程

### 2.1 Chrome
- **按 vendor string 区分驱动** [核实] `chromium/media/gpu/vaapi/vaapi_wrapper.cc:398-410`：
  ```
  if (va_vendor_string.starts_with("Mesa Gallium driver")) { return media::VAImplementation::kMesaGallium;
  } else if (va_vendor_string.starts_with("Intel i965 driver")) { return media::VAImplementation::kIntelI965;
  } else if (va_vendor_string.starts_with("Intel iHD driver")) { return media::VAImplementation::kIntelIHD;
  ```
  后面和驱动有关的规避措施大多按这个类型分支（`vaapi_wrapper.cc:1804-1805` 初始化时算一次）[核实]。个别的另有判断方法：AMD Stoney 看 vendor string 里有没有 "stoney"（913、1875），Intel 的代数看 CPU 型号（655-737）[核实]。
- **线程安全** [核实] `vaapi_wrapper.cc:412-421`："Only iHD and Mesa Gallium are known to be thread safe at the moment."。i965 和其他驱动的每次调用都要拿一把全进程共用的锁（`AutoLockOnlyIfNeeded`，`vaapi_wrapper.cc:833-840`）。
- **选渲染节点** [核实] `vaapi_wrapper.cc:1614-1700`：
  - 用 `drmGetDevices2` 列设备，跳过不是 PCI 的、没有渲染节点的；
  - 有 GPU 信息时只用"当前在用的那块"：`// If active gpu is specified, only check that device.`（1673）；
  - 用 `drmGetVersion` 跳过 `vgem`，**默认跳过 `nvidia-drm`**（`vaapi_wrapper.cc:125-136`，原因："the driver landscape on x64 linux tends to be shaky and can sometimes cause crashes: crbug.com/1492880"）；
  - 另有命令行开关 `--render-node-override` 强制指定（1638-1647）。
- **libva 版本**：运行时的 libva 不能比编译时的旧（`vaapi_wrapper.cc:1806-1818`）[核实]。

### 2.2 我们
- 读 `/sys/class/drm/renderD*/device` 的厂商号和内核驱动名；**编码**选第一块 Intel 或 AMD（`crates/media/src/gpu.rs:87-91` `gpus.iter().find(|g| matches!(g.vendor, 0x8086 | 0x1002))`）[核实]。
- **解码**用的是第一块显卡，不管厂商：`let chosen = gpus.first()…`（`crates/media/src/vaapi.rs:420-421`）[核实]。
- 不读 vendor string，不区分 iHD 和 i965，也不区分 Mesa 的版本（`vaapi.rs:74-95`）[核实]。
- 编码、解码各在自己的线程上，各开一个 `Display`（`vaapi.rs:80, 422`）[核实]。

### 2.3 差别和影响
- **解码选卡**：核显加 NVIDIA 独显的机器上，如果 NVIDIA 排在前面（比如 renderD128），解码器打开 NVIDIA 会失败，退回软件解码 [推断：节点顺序取决于内核探测顺序]。编码不受影响，因为编码用的是 `pick()`。
- **不区分 iHD 和 i965**：
  - 两者能力不同：i965 不支持 Gen11 以后的核显，没有 VDEnc 码控 [推断]；
  - Chrome 的几处规避措施只对其中一个做（低功耗时的画质档、vaSyncSurface、DRM_PRIME_2，见下文）[核实]。
  - 我们现在没有用到这些规避措施，所以暂时不出错。但日志里不写 vendor string，出了问题分不清是哪个驱动 [核实：日志里只有 `gpu::describe`，是 PCI 号和内核驱动名]。
- **线程**：我们每个线程各开一个 `VADisplay`，不像 Chrome 那样多个线程共用一个，所以 i965 不线程安全的问题碰不到 [推断]。

### 2.4 建议
- **现在**：解码也用 `gpu::pick`（和编码同一块卡；以后做零拷贝显示时，要改成"界面在用的那块"，和 Chrome 的 active GPU 一样）。
- **现在**：打开时写日志：vendor string（`vaQueryVendorString`）、libva 版本。这是第 0 节第 1 条的一部分。
- **不做**：全局锁（我们不跨线程共用 Display）。

## 3. 入口点（Intel 的低功耗 VDEnc）和 profile

### 3.1 Chrome
- **默认入口点**：能用低功耗（LP）就用 LP [核实] `vaapi_wrapper.cc:2276-2278`：
  ```
  if (IsLowPowerEncSupported(profile)) return VAEntrypointEncSliceLP;
  return VAEntrypointEncSlice;
  ```
- **"能用 LP"的定义：LP 入口点要支持 CBR**，不是只要列出来就行 [核实] `vaapi_wrapper.cc:1572-1576`：
  ```
  if (VASupportedProfiles::Get().IsProfileSupported(
          VaapiWrapper::kEncodeConstantBitrate, va_profile, VAEntrypointEncSliceLP)) { return true; }
  ```
  `IsProfileSupported` 背后，每个模式、每个入口点都用 `vaGetConfigAttributes` 查过 `VAConfigAttribRateControl` 和打包头，真的 `vaCreateConfig` 了一次（`vaapi_wrapper.cc:1003-1112, 1241-1265, 1285-1290`）[核实]。
- Gen9/Gen9.5 上 LP 有单独的开关，默认开（`media_switches.cc:1040`，`vaapi_wrapper.cc:1567-1570`）[核实]。
- 硬件编码的最小分辨率是 QVGA+1（`vaapi_wrapper.cc:1368-1376`）[核实]。这条对桌面不重要。
- **低功耗 CPU 上用最快的画质档** [核实] `vaapi_wrapper.cc:3770-3807`：Pentium、Celeron、Core Y 系列上，把 `VAEncMiscParameterTypeQualityLevel` 设成驱动报的最大值（最低画质、最省电）。
- 最大参考帧数按驱动报的 `VAConfigAttribEncMaxRefFrames` 取，最多 2 个（`vaapi_wrapper.cc:3187-3201`，`h264_vaapi_video_encoder_delegate.cc:60-61, 447-452`）[核实]。

### 3.2 我们
- LP 只要列出来就用（`crates/media/src/vaapi.rs:82-88`）[核实]：
  ```
  let low_power = entrypoints.contains(&VAEntrypoint::VAEntrypointEncSliceLP);
  ```
- 然后 cros-codecs 用"这个入口点 + CBR"去 `vaCreateConfig`（`cros-codecs/encoder/stateless/h264/vaapi.rs:450-456`，`cros-codecs/backend/vaapi/encoder.rs:189-202`）[核实]。失败就整个报错，退回软件编码（`vaapi.rs:165-173`）[核实]，不会改用 `EncSlice` 再试一次。
- 受约束的 Baseline（CAVLC），一个参考帧（`vaapi.rs:155`，`cros-codecs/encoder/stateless/h264/predictor.rs:92`）[核实]。

### 3.3 差别和对 Intel、AMD 的影响
- **Intel**：
  - VDEnc（LP）的 CBR、VBR 要 HuC 固件 [推断]。
  - Gen9–Gen11（Skylake 到 Ice Lake）上 i915 默认不加载 HuC（`enable_guc=0`）[推断]。这时 iHD 照样列出 LP，但 LP 只支持 CQP [推断]。
  - 我们会拿 LP + CBR 去打开，失败后退回软件编码。其实同一块卡上的 `EncSlice`（VME）+ CBR 是能用的 [推断]。
  - Chrome 不会掉进这个坑：它先确认 LP 支持 CBR [核实，见上文]。
  - Gen12 以后（Tiger Lake 及更新），很多型号的 H.264 编码只剩 LP [推断]。HuC 是否默认加载取决于内核版本和型号 [推断]。
- **AMD**：radeonsi 只有 `EncSlice`，没有 LP [推断]，所以不受这条影响。
- **CQP 不需要 HuC** [推断]：如果第 0 节第 2 条改成 CQP，LP 在没有 HuC 的 Intel 上也能用。

### 3.4 建议
- **现在**：按要用的码控模式选入口点。先查 `VAConfigAttribRateControl`，LP 支持就用 LP，不支持就用 `EncSlice`，两个都不行再说明原因，退回软件编码。日志里写清楚选了哪个、为什么。
- **以后**：Main/High（CABAC）比受约束的 Baseline 省码率 [推断，常见说法是一成上下]。前提是对端解码器认，要按对端能力协商。
- **不做**：低功耗时用最快画质档。远程桌面看的是文字，画质最后让步（CLAUDE.md）。

## 4. 码控：CBR、VBR、CQP，逐帧 QP，运行中改码率

### 4.1 Chrome（H.264）
- **模式**（`vaapi_video_encode_accelerator.cc:329-343`）[核实]：
  - H.264：开了软件码控就用 CQP，否则 CBR 或 VBR；
  - VP8、VP9、AV1：总是 CQP，QP 由 Chrome 自己的码控（libvpx、libaom 的实时码控）每帧算。
- **软件码控在 AMD 上不用** [核实] `h264_vaapi_video_encoder_delegate.cc:543-546`：
  ```
  // Software bitrate controller is not supported on AMD backend, crbug.com/365106092.
  const bool is_sw_bitrate_controller_supported =
      VaapiWrapper::GetImplementationType() != VAImplementation::kMesaGallium;
  ```
- **CBR 时每帧都发码控参数** [核实] `h264_vaapi_video_encoder_delegate.cc:99-131, 1158-1173`：
  - `VAEncMiscParameterRateControl`：码率、窗口 1500 ms、`min_qp`、`max_qp`、`disable_frame_skip = true`；
  - `FrameRate`；
  - `VAEncMiscParameterHRD`：`buffer_size = 码率 × 1.5 s`，`initial_buffer_fullness = buffer_size / 2`。
- **QP 范围** [核实] `h264_vaapi_video_encoder_delegate.cc:46-54, 431-434`：最小 1；屏幕内容最小 10（"to mitigate the bitrate overshoot due to a scene"）；最大 42（"to pass the CTS test"）。
- **运行中改码率不出关键帧**，下一帧的参数里就带上了 [核实] `h264_vaapi_video_encoder_delegate.cc:743-750`："we do not generate IDR frame if only bitrate and framerate parameters are updated … UpdateSPS()+SubmitFrameParameters() shall apply them to an encoder properly"。
  - Chrome 的帧率是 WebRTC 按实际输入改的（`UpdateRates(bitrate, framerate)`，703-761）[核实：接口带帧率；按实际输入改是 WebRTC 那边的行为，推断]。
- **CQP 时逐帧给 QP**：写进片头 `slice_qp_delta = qp - 26`，不发码控参数 [核实] `h264_vaapi_video_encoder_delegate.cc:1144-1146, 1158-1159`。
- **软件码控的缓冲**：屏幕内容 3 s，摄像头 1 s（`h264_vaapi_video_encoder_delegate.cc:233-235, 263-269`）[核实]。
- **Intel 在非 CQP 模式下片头里的 QP 不是平均 QP** [核实] `vaapi_video_encode_accelerator.cc:383-391`：
  ```
  // HW encoders on Intel GPUs will not put average QP in slice/tile header when it is not working at CQP mode.
  encoder_info_.reports_average_qp = false;  encoder_info_.has_trusted_rate_controller = false;
  ```
- **VBR**：AMD Stoney Ridge（grunt）上屏蔽，"The rate controller on grunt is not good enough to support VBR encoding"（`vaapi_wrapper.cc:910-917`）[核实]。

### 4.2 我们（cros-codecs 0.0.6）
- **CBR，按打开时的帧率** [核实]：
  - 码率 `RateControl::ConstantBitrate(bps)`，帧率 `fps`（`crates/media/src/vaapi.rs:159-163`）；
  - `fps` 是会话的帧率上限（`crates/net/src/host.rs:395` `H264Encoder::with_max_bps(opts.fps, …)`，`crates/media/src/lib.rs:1047`），实际一般是 60。
- **运行中改码率**：变化超过一成才调 `tune`（`vaapi.rs:230-238`）[核实]。cros-codecs 把新码率排进队列，之后每一帧都发码控参数（`cros-codecs/encoder/stateless/predictor.rs:161-188`，`cros-codecs/encoder/stateless/h264/vaapi.rs:398-410`）[核实]。
- **cros-codecs 每帧发的码控参数**（`cros-codecs/backend/vaapi/encoder.rs:52-137`）[核实]：
  - 目标 100%，窗口 1500 ms，`RESET = 0`，`DISABLE_FRAME_SKIP = 1`，**`DISABLE_BIT_STUFFING = 0`**（"Allow bit stuffing"）；
  - QP 范围按 `Tunings` 的 `min_quality`/`max_quality` 截到 1–51，默认就是 1–51（`cros-codecs/encoder.rs:69-77`）；
  - 起始 QP 取 (最小+最大)/2 = 26；
  - **没有 HRD 参数**（cros-codecs 的 H.264 代码里没有 `VAEncMiscParameterHRD`，grep 过）。
- **CQP 换不了逐帧 QP** [核实]：
  - QP 只写在 PPS 的 `pic_init_qp` 里，PPS 只在新序列（IDR）时重建（`cros-codecs/encoder/stateless/h264/predictor.rs:103-125, 139-142`）；
  - 片头用 `SliceHeaderBuilder::new(&pps)`，从来不设 `slice_qp_delta`（153-157, 217-221），所以恒为 0；
  - 结论：`tune(ConstantQuality(qp))` 改的 QP 要到下一个关键帧才生效。
- 硬件路径补清晰按 12 帧停（`own_rate_control_needs_help` 对 VA-API 是 `false`，`crates/media/src/lib.rs:547-560`）[核实]。

### 4.3 差别和影响
- **每帧预算按 60 帧算**：驱动的 CBR 按 `码率 ÷ 60` 给每帧分预算 [推断：CBR 码控的常规做法]。Windows 上实测有动静时每秒只有 14–31 帧，结果就是那里的 R2(b) 和 R6（`H-hw-encoder-quality.md` 第 5、10.1 节）。Intel、AMD 都一样 [推断]。
- **填充数据**：
  - CBR 允许填充，静止或简单画面时驱动会用填充字节补足码率 [推断]。
  - 后果一：补清晰时帧不会小于 64 字节，`REFINE_DONE_BYTES` 这个出口不起作用；
  - 后果二：填充字节照样走网络，中继时就是成本。
  - 我们每秒的日志里已经有"填充数据 N B"（`H-hw-encoder-quality.md` 8.1、8.6 节："8.1 的诊断三种后端都有"）[核实]，第 0 节第 1 条的真机数据能直接证实或否定。
- **1.5 s 的码控窗口**：我们的大帧规则按 100 ms 的链路量设计（`M-bigframe.md`）。驱动按 1.5 s 的窗口分码率，关键帧和突变帧可以比设计大很多 [推断]。Windows 上缓冲单位错（800 ms）是同一类问题（R4）。
- **运行中改码率听不听**：
  - iHD 看到码率变了会重置码控 [推断：没读 iHD 源码]；radeonsi 每帧读码控参数 [推断]。
  - Windows 上的教训是"自己管码控的硬件编码器不一定照办"。两家都要用真机数据证实，不能假设。
- **片 QP 在 Intel CBR 下不可信** [核实 Chrome 的注释；推断对我们的影响]：如果给 VA-API 打开 `converge.rs` 那套"按码流里的 QP 判断收敛"，Intel 在 CBR 下读到的 QP 可能不代表实际画质。这是又一个改 CQP 的理由：QP 是我们给的，就是已知的。
- **AMD 上逐帧 QP 能不能用不知道**：
  - Chrome 在 Mesa 上明确不走软件码控 [核实]，原因只写了 bug 号，没写现象；
  - 可能是 radeonsi 的 CQP 不认逐帧变化的 `slice_qp_delta`，也可能是别的原因 [推断]。

### 4.4 建议
- **现在（第 0 节第 2 条）**：
  - VA-API 改成 CQP，逐帧 QP 由 `qp::QpControl` 给，和 Media Foundation 的 `qp_floor`/`set_qp` 走同一套。
  - 把 cros-codecs vendor 进来，打两个补丁：① 每帧按要的 QP 写 `slice_qp_delta`（或者每帧带 `pic_init_qp`，参考 Chrome 1144-1146）；② 编码输出缓冲按分辨率给（第 5 节）。
  - 码流里读回片 QP 核对：差 3 以上连续 5 帧就放弃 CQP、重开成 CBR，写日志。这套已有（`HW_QP_TOLERANCE`、`HW_QP_MISS_LIMIT`，`crates/media/src/lib.rs:55-58`）。
  - Intel、AMD 分别出结论，写进 `docs/research/`。
- **CBR 兜底时也要修**：帧率给实际出帧率（按最近 1 s 的帧数，变化超过两成才 `tune`），不给上限 60；关掉填充（要改 cros-codecs 的 `DISABLE_BIT_STUFFING`）；HRD 缓冲给 100 ms 的量（cros-codecs 要加 HRD 参数）；`own_rate_control_needs_help` 设成 `true`，用上 `RateFollow` 和 `RefineBoost`。
- **不做**：照抄 Chrome 的 QP 上限 42、屏幕内容下限 10。我们的 `qp` 模块有自己的上下限（Windows 实测最小 16），保持一套规则。

## 5. 打包头、输出缓冲、输入表面

### 5.1 Chrome
- **打包头**：驱动同时支持 SPS、PPS、片头打包时，Chrome 自己写这三种头；否则交给驱动写（`vaapi_wrapper.cc:1056-1075`，`h264_vaapi_video_encoder_delegate.cc:454-473`）[核实]：
  ```
  // Submit packed headers only if packed SPS, PPS and slice header all are supported.
  submit_packed_headers_ = submit_packed_sps && submit_packed_pps && submit_packed_slice;
  ```
- **输出缓冲按分辨率给** [核实] `chromium/media/gpu/gpu_video_encode_accelerator_helpers.cc:26-28, 57-63`：1080p 及以下 2 MB，1440p 及以下 4 MB，更大 8 MB。每帧 `CreateVABuffer(VAEncCodedBufferType, output_buffer_byte_size_)`（`vaapi_video_encode_accelerator.cc:902-907`）。
- **输入表面（共享内存输入）**：
  - 输入表面按尺寸复用（`GetOrCreateInputSurface`，`vaapi_video_encode_accelerator.cc:761-785`）；重建表面最多 `in flight + 1` 个（791）[核实]。
  - 上传优先 `vaDeriveImage`，失败（`VA_STATUS_ERROR_OPERATION_FAILED`）才 `vaCreateImage` + `vaPutImage`（`vaapi_wrapper.cc:2986-3001`）[核实]。
  - 上传后把对齐多出来的边填 0（`FillNV12Padding`，3059）[核实]。
- **同步**：Intel 上不调 `vaSyncSurface`，直接 `vaMapBuffer`（更细粒度）；**Mesa 上要先 `vaSyncSurface`**（`vaapi_wrapper.cc:3098-3107`）[核实]。

### 5.2 我们（cros-codecs）
- **头**：
  - SPS、PPS 由 cros-codecs 自己合成，拼在驱动输出的前面（`cros-codecs/encoder/stateless/h264/predictor.rs:159-164`）[核实]；
  - 建配置时**不设** `VAConfigAttribEncPackedHeaders`（`cros-codecs/backend/vaapi/encoder.rs:189-202` 只有 RTFormat 和 RateControl 两个属性）[核实]；
  - 片头由驱动写，代码里有个 HACK 把起始码补成 4 字节（`cros-codecs/encoder/stateless/h264/vaapi.rs:417-421`："TODO: Use packed headers to supply slice header"）[核实]。
- **输出缓冲按码率给，而且每帧新建** [核实] `cros-codecs/backend/vaapi/encoder.rs:235-251`（`bitrate_target() × 2`，单位字节），`cros-codecs/encoder/stateless/h264/vaapi.rs:359`：
  - 30 Mbps 时每帧要一块 60 MB 的缓冲；
  - 64 kbps 时只有 128 KB；
  - CQP 时固定 1.5 MB。
  - 段的标志位不看（"TODO: Handle flags?"，`backend/vaapi/encoder.rs:358-364`），缓冲溢出了也不知道 [核实]。
- **输入：每帧新分配一块 GBM 缓冲，映射、拷贝，再导入成 VA 表面** [核实]：
  - `crates/media/src/vaapi.rs:102-136, 240-246` 每帧调 `upload` → `new_frame`；
  - `cros-codecs/video_frame/gbm_video_frame.rs:397-434` 每帧 `create_surfaces` 导入，用途写的是 `USAGE_HINT_DECODER`；
  - 编码线程收帧前还有一次 `nv12.to_vec()`（`vaapi.rs:333-339`）。
  - 对齐多出来的边不填。
- **GBM 用途标志是 minigbm（ChromeOS）专有的** [核实] `cros-codecs/video_frame/gbm_video_frame.rs:525-545`：
  ```
  // These flags are not present in every system's GBM headers.
  const GBM_BO_USE_HW_VIDEO_DECODER: u32 = 1 << 13;
  const GBM_BO_USE_HW_VIDEO_ENCODER: u32 = 1 << 14;
  ```

### 5.3 差别和影响
- **头**：驱动有可能自己再写一份 SPS/PPS，和 cros-codecs 拼的那份重复，而且两份内容（VUI、时间信息）不一定一样 [推断]。解码器以最后一份为准，一般能解。但我们的 `slice_qp`、`annexb::has_idr` 解析读到的是哪一份要核对 [推断]。真机上看关键帧的 NAL 序列就能确定（第 0 节第 1 条）。
- **输出缓冲**：
  - 高码率时每帧分配几十 MB 的显存缓冲，浪费，也可能慢 [推断：iHD 按请求大小分配线性缓冲]；
  - 低码率时 128 KB 装不下画质好的关键帧，会被截断 [推断]；
  - 改成 CQP 后固定 1.5 MB，4K 文字屏的高画质关键帧也可能装不下 [推断]。
  - Chrome 的分辨率表是实测再加一倍余量得来的（`gpu_video_encode_accelerator_helpers.cc:43-45`："decided by measuring the biggest buffer size, and then double the size as margin"）[核实]。
- **GBM 输入**：
  - 桌面 Mesa 的 GBM 不认 1<<13、1<<14，这两位会被忽略，驱动按默认的平铺方式分配 NV12 [推断]；
  - `map` 时 Mesa 可能先拷到一块线性的临时缓冲再拷回去 [推断]；
  - 有的驱动可能根本分配不了 NV12 的 GBM 缓冲 [推断]。
  - 这条路是给 ChromeOS 写的 [核实注释]。Chrome 自己在桌面 Linux 上不走 GBM，用 libva 的表面加 `vaDeriveImage`/`vaPutImage` [核实]。
  - 对 Intel、AMD 的具体影响只能真机上看（第 0 节第 1 条）。最坏情况是 AMD 或某一代 Intel 上打开就失败，静默退回软件编码。不过会写原因：`vaapi.rs:111` 的"分配显卡帧"[核实]。
- **每帧分配加导入**：多了每帧的分配和导入开销，再加一次 `to_vec` [核实]，具体多少毫秒没有量 [推断]。

### 5.4 建议
- **现在**：输出缓冲照 Chrome 按分辨率给（2/4/8 MB），读段标志，溢出时写日志。和 4.4 一起打补丁。
- **以后（等真机数据）**：输入改成 libva 表面池加 `vaDeriveImage`（不行再 `vaPutImage`），去掉 GBM 依赖，填对齐的边。第 0 节第 1 条如果显示 GBM 路径在某家显卡上不通或者慢，提到现在做。
- **以后**：打包头（自己写 SPS/PPS/片头）。等改了 profile、要自己控制 VUI 时再做。

## 6. 解码：表面分配、DMA-BUF、怎么送到显示

### 6.1 Chrome（桌面 Linux）
- **解码表面由 libva 自己分配**（`CreateVASurfaceWithUsageHints`，用途是解码加 VPP 写），再用 `vaExportSurfaceHandle` 导出成 DMA-BUF，包成 NativePixmap [核实] `chromium/media/gpu/vaapi/vaapi_video_decoder.cc:814-823, 913-958`：
  ```
  #if BUILDFLAG(IS_LINUX)
    std::optional<DmabufVideoFramePool::CreateFrameCB> allocator =
        base::BindRepeating(&AllocateCustomFrameProxy, weak_this_);
  ```
  ChromeOS 走另一条：minigbm 分配，再导入 libva（824-842）[核实]。
- **导出参数** [核实] `vaapi_wrapper.cc:2747-2750`：`VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2`，`VA_EXPORT_SURFACE_READ_ONLY | VA_EXPORT_SURFACE_SEPARATE_LAYERS`，各平面的修饰符必须一致（2761-2764）。
- **导入**：iHD 和 Mesa 用 DRM_PRIME_2（带修饰符），i965 用旧的 DRM_PRIME [核实] `vaapi_wrapper.cc:2598-2608`："TODO(b/233929647): use the DRM_PRIME_2 API with the i965 driver."。同一处还留着一句"TODO(b/233894465): use the DRM_PRIME_2 API with the Mesa Gallium driver when AMD supports it."，但条件里已经包含 Mesa。注释和代码不一致，以代码为准 [核实]。
- **送到显示**（`chromium/media/mojo/services/gpu_mojo_media_client_linux.cc:43-84`）[核实]：
  - GL 下有 `EGL_EXT_image_dma_buf_import` 时 NV12 零拷贝；
  - 否则用 VPP 转成 AR24，拷一次。注释："GLX can only import native pixmap of format AR24"（58）。
  - Vulkan 下只放行 Intel（驱动版本 ≥ 21.1.5），"NVIDIA drivers have a broken implementation of most va_* methods, ARM & AMD aren't tested yet"（133-147）。
- 新分配的表面先用 VPP 清零（`ClearVASurfaceWithVpp`，958）[核实]。

### 6.2 我们
- **解码输出也用 GBM 缓冲**（同样是 minigbm 的用途标志，`GbmUsage::Decode`），`map` 后在 **CPU 上 NV12→RGB**（`crates/media/src/vaapi.rs:470-480, 502-517`）[核实]：
  ```
  crate::color::nv12_to_rgb(y, uv, *pitch, w, h, &mut rgb);
  ```
- `VaapiDecoder` 没实现 `decode_nv12`，用的是 `HardwareDecoder` 的默认实现（返回"这个解码器不出 NV12"，`crates/media/src/lib.rs:263-270`）。界面的 NV12 显卡转色（`crates/media/src/gl.rs`）在 Linux 上用不上 [核实]。

### 6.3 差别和影响
- **每帧在 CPU 上转色**：`gl.rs:4-6` 记过 CPU 转 RGB 再转界面格式在 1872×1170 上每帧 30–50 ms [核实是注释里的数据，平台没写]。2240×1400 或 4K 的屏更慢 [推断]。Intel、AMD 都一样，控制端的帧率和延迟会被这一步卡住 [推断]。
- **解码缓冲的映射**：在平铺的缓冲上 `map`，Mesa 会在显卡上做一次拷贝 [推断]。Chrome 零拷贝，没有这一步 [核实]。

### 6.4 建议
- **现在（第 0 节第 4 条）**：给 `VaapiDecoder` 实现 `decode_nv12`，`gives_nv12` 返回 `true`，按行距拷出 Y、UV 两个平面。显示走和 Windows 一样的 `gl.rs`。改完量"解码到显示"每帧的耗时，前后对比。
- **以后**：零拷贝显示。解码表面用 libva 自己分配，导出成 DMA-BUF，再用 `EGL_EXT_image_dma_buf_import` 导入成 GL 纹理（照 Chrome）。前提是界面跑在 EGL 上（GLX 导入不了 NV12，见上）。要先查我们的界面在 X11 上是 EGL 还是 GLX。

## 7. Chrome 的 GPU 黑名单里和 Linux 视频有关的条目

`chromium/gpu/config/gpu_driver_bug_list.json` 和 `software_rendering_list.json` 里，和 Linux 视频编解码有关的只有这几条（用脚本按 `os.type`、`features` 筛过，脚本不进仓库）[核实]：

| 文件:行 | id | 条件 | 做什么 | 原文 |
|---|---|---|---|---|
| `gpu_driver_bug_list.json:2893-2905` | 473 | Linux，AMD `0x1002` / `0x1506`（Radeon 610M） | `disable_vaapi` | "The AMD Radeon 610M Integrated Graphics chip seems to reliably crash when attempting to initialize VAAPI" |
| `gpu_driver_bug_list.json:2918-2930` | 475 | Linux，AMD `0x1002` / `0x1586`（Strix Halo） | `disable_vaapi` | "Disable accelerated video decoding on AMD Strix Halo to prevent kernel hanging" |
| `gpu_driver_bug_list.json:3235-3249` | 500 | Linux，Intel，驱动版本 < 23.2.4 | `disable_accelerated_av1_decode` | "Older intel iHD drivers allocate too few tiles for AV1 decode" |
| `software_rendering_list.json:1363-1377` | 178 | ChromeOS，Intel 第 5 代（IronLake），Mesa | 关硬件解码 | "Intel IronLake only shows black in hardware decoded H264" |
| `software_rendering_list.json:1351-1362` | 176 | Linux，VMware `0x15ad` | 全部关 | "VMware is buggy on Linux" |
| `software_rendering_list.json:290-305` | 56 | Linux，NVIDIA 驱动 < 331.38 | 关硬件解码 | 老驱动，不相关 |
| `gpu_driver_bug_list.json:2464-2476` | 441 | ChromeOS，AMD `0x98e4`（Stoney） | 硬件解码最多 10 路 | 另见 `vaapi_wrapper.cc:1871-1877` |

另外两处写在代码里的规避措施：VBR 在 Stoney 上屏蔽（第 4 节）；YUV444 在 Mesa 上不用（`vaapi_wrapper.cc:1426-1430`）[核实]。

**我们**：`gpu.rs` 没有黑名单 [核实]。VMware 和 virtio 会说明原因、改用软件编码（`gpu.rs:31-32, 122-125`）[核实]，这和 176 号一致。

**建议**：
- **现在**：把 473、475 两条（AMD 0x1506、0x1586）照搬进 `gpu.rs`。命中就说明原因（"这块显卡的 VA-API 在 Chrome 里已知会崩溃或卡死内核，用软件编码"）、改用软件编码，同时给一个环境变量让用户强制试。
  - 理由：这两块是新的 AMD 核显（Mendocino、Strix Halo），正好是 AI Agent 用户会买的迷你主机 [推断]；
  - 卡死内核比画质差严重得多，而 Chrome 是用崩溃数据定的 [推断]。
- **不做**：AV1 那条（我们不解 AV1）、IronLake（太老）。

## 8. X11 采集：XDamage、XShm、帧率

### 8.1 WebRTC / Chrome
- **DAMAGE 默认关**：X11 下 `use_update_notifications_` 默认是 `false`（`webrtc/modules/desktop_capture/desktop_capture_options.h:332-336`）[核实]。Chrome 的 `CreateDesktopCaptureOptions` 也没打开它（`chromium/content/public/browser/desktop_capture.cc:52-79`；`chromium/content/browser/media/capture/desktop_capture_device.cc` 里也没有）[核实：这两个文件里没有]。所以 Chrome 在 X11 上的默认做法是**按帧率整屏读**。
- WebRTC 自己写着 DAMAGE 不总是可靠 [核实] `webrtc/modules/desktop_capture/linux/x11/screen_capturer_x11.cc:131-134`：
  ```
  // TODO(lambroslambrou): Disable DAMAGE in situations where it is known
  // to fail, such as when Desktop Effects are enabled, with graphics
  // drivers (nVidia, ATI) that fail to report DAMAGE notifications properly.
  ```
- **打开 DAMAGE 时**（`screen_capturer_x11.cc:137-138, 410-447`）[核实]：
  - 用 `XDamageReportNonEmpty`：从"没有变化"变成"有变化"时只来一个事件；
  - 每帧 `XDamageSubtract(display(), damage_handle_, None, damage_region_)` 把变化区域原子地取出来、清空；
  - `XFixesFetchRegionAndBounds` 拿到矩形列表，按网格对齐（`helper_.SetLogGridSize(4)`，50），只读这些矩形；
  - 没变的部分从上一帧拷过来（`SynchronizeFrame`，484-503）；
  - 变化区域随帧交给下游（`updated_region`）。
- **XShm**（`webrtc/modules/desktop_capture/linux/x11/x_server_pixel_buffer.cc:212-309, 323-370`）[核实]：
  - 优先用共享内存 pixmap，每个变化的矩形 `XCopyArea` 一次（343-347，GC 用 `IncludeInferiors`）；
  - 没有共享内存 pixmap 才用 `XShmGetImage` 读整个窗口（323-330）；
  - 都不行用 `XGetImage`；
  - 读出来再转成 ARGB（`FastBlit`、`SlowBlit`）。
- **帧率**：Chrome 按请求的帧率定时采集，但**最多用一个核的 50%** [核实] `desktop_capture_device.cc:82-87, 1374-1376`：
  ```
  const int kDefaultMaximumCpuConsumptionPercentage = 50;
  capture_period = std::max((last_capture_duration * 100) / max_cpu_consumption_percentage_, requested_frame_duration_);
  ```
- 显示器变化：收 `RRScreenChangeNotify` 和 `ConfigureNotify`，即时更新（`screen_capturer_x11.cc:374-393, 461-482`）[核实]。

### 8.2 我们
- DAMAGE 用的是 `ReportLevel::DELTA_RECTANGLES`，每个变化的矩形来一个事件（`crates/platform/src/x11.rs:352-357`）[核实]。事件只用来置一个"脏"标志：和本显示器相交就算脏（384-393）[核实]。
- 有脏标志时 `damage_subtract(d, NONE, NONE)` 清掉，然后**整个显示器 `ShmGetImage`**（424-446），转成 RGB 画面；变化区域不交下游，下游自己比内容（`crates/platform/src/capture.rs:4-6`）[核实]。
- 没有 DAMAGE 扩展时每次都整屏读（`x11.rs:405-408`）[核实]。**有 DAMAGE 但它不报时没有兜底**：不脏就一直等（409-414）[核实]。
- 帧率：两次读之间至少隔 `1 / max_fps`（`capture.rs:7, 340, 385`），没有 CPU 上限 [核实]。显示器布局每 2 s 查一次，变了就重开（`x11.rs:39-40, 398-404`）[核实]。

### 8.3 差别和对 Intel、AMD 的影响
- **整屏读的代价**：
  - Intel（modesetting 驱动）和 AMD（amdgpu 驱动）的 Xorg 一般用 glamor，屏幕内容在显存里；`GetImage` 要从显卡读回，代价和面积成正比 [推断]。
  - 打字、光标这种小变化，我们也每帧读整屏、比整屏、转整屏颜色 [核实]；WebRTC 只读变化的矩形 [核实]。
  - 屏越大差得越多。具体是多少毫秒，要看我们每帧采集耗时的日志 [推断]；采集线程已经记了每次读取的耗时（`capture.rs:340-341`，`publish(frame, started.elapsed())`）[核实]。
  - 老的 `xf86-video-intel`（SNA）驱动行为不同 [推断]。
- **DELTA_RECTANGLES 的事件量**：大面积重画（视频、滚动）时每秒可能有成千上万个事件，都要在采集线程里逐个读掉 [推断]。用 NonEmpty 加取区域，只有一个事件 [核实 WebRTC 的做法]。
- **DAMAGE 漏报 = 画面冻结**：
  - WebRTC 说某些驱动、桌面特效下 DAMAGE 不可靠 [核实注释]；
  - 我们完全依赖它，没有"一段时间没报就主动看一眼"的出口 [核实]。这违反 CLAUDE.md 的"每个状态都有出口和时限"。
  - Intel、AMD 上用开源驱动时一般可靠 [推断]，但合成器（GNOME/KDE 的 Xorg 会话）、全屏游戏翻页这类情况没有验证 [推断]。
- **CPU 上限**：Chrome 采集慢时自动降帧，我们不降 [核实]。这和"帧率很重要"的结论并不冲突：读一次要 20 ms 时，60 帧本来就到不了 [推断]。我们更需要的是先把读一次的成本降下来（只读变化的区域）。

### 8.4 建议
- **现在**：DAMAGE 兜底。每 1 s（或者每 N 次等待超时）不管脏不脏，整屏读一次、比一次内容。内容变了但没收到 DAMAGE，就写一行"DAMAGE 漏报（第几次）"；连续两次漏报，这次会话改按帧率轮询，写日志。状态机：信任 → 怀疑 → 轮询，每一步都有结论。
- **等第 1 条的采集耗时数据**：如果整屏读在 2–4K 屏上超过 5–8 ms，就照 WebRTC 改：
  - `ReportLevel::NON_EMPTY`；
  - `damage_subtract` 到一个 XFixes 区域，`fetch_region` 取矩形；
  - 共享内存 pixmap 加 `CopyArea`，只读变化的矩形；
  - 把变化区域随帧交下游，省掉整屏比较，编码器以后也能用（ROI、跳过块）。
- **以后**：采集时直接给 NV12 或者交显卡缓冲（DRI3 / KMS 抓帧，零拷贝喂 VA-API）[推断：Sunshine 之类用 KMS 抓帧，这里没读原文]。这比 Chrome 做得更多，等 Wayland 一起考虑。

## 9. Wayland：PipeWire 门户、DMA-BUF、修饰符、光标元数据

### 9.1 Chrome 什么时候用哪个
- `webrtc/modules/desktop_capture/screen_capturer_linux.cc:31-43` [核实]：
  - 允许 PipeWire 且 `BaseCapturerPipeWire::IsSupported()` 时用 PipeWire；
  - 否则只要不在 Wayland 下就用 X11。
- 判断 Wayland：`XDG_SESSION_TYPE` 以 `wayland` 开头，**并且**有 `WAYLAND_DISPLAY`（`webrtc/modules/desktop_capture/desktop_capturer.cc:184-192`）[核实]。`IsSupported` 是 Wayland 加 PipeWire 能初始化（`linux/wayland/base_capturer_pipewire.cc:46-55`）[核实]。
- Chrome 总是允许 PipeWire（`chromium/content/public/browser/desktop_capture.cc:77-79` `options.set_allow_pipewire(true);`）[核实]。
- 结论：**X11 会话用 X11 采集，Wayland 会话用 PipeWire；Wayland 会话里不走 XWayland 采集** [核实]。

### 9.2 PipeWire 流的协商（`webrtc/modules/desktop_capture/linux/wayland/`）[核实]
- **格式**：BGRA、RGBA、BGRx、RGBx（`screencast_stream_utils.cc:156-158`）。帧率给范围 `[0, 请求值]`，`maxFramerate` 也一样（186-197）：画面不动时合成器可以不发帧。
- **DMA-BUF 和修饰符**：
  - 每种格式先列"带修饰符"的一组，修饰符来自 EGL（`eglQueryDmaBufModifiersEXT`），再列一组不带修饰符的作后备（`screencast_stream_utils.cc:219-240`，`egl_dmabuf.cc:490-552`）；
  - 修饰符列表最后总加上 `DRM_FORMAT_MOD_INVALID`："Support modifier-less buffers"（546-547）。
  - 服务器选了修饰符才接受 DMA-BUF，否则只接受 MemFd（`shared_screencast_stream.cc:407-413, 449-451`）。
- **导入失败就重新协商**：
  - 把这个修饰符标成失败，重新协商（`shared_screencast_stream.cc:1211-1239`）；
  - PipeWire ≥ 0.3.40 只去掉这一个修饰符，更老的版本整个格式都不用修饰符（81-83, 1222-1229）。
- **DMA-BUF 用 EGL（GBM 平台）导入，再 `glReadPixels` 读回 CPU**（`egl_dmabuf.cc:421-422, 744-745`）：**Chrome 不是零拷贝**，读回来的是普通内存帧。
- **元数据**：Header、VideoCrop、Cursor（光标位图最大 1024×1024）、VideoDamage（最多 16 个区域）（`shared_screencast_stream.cc:460-480`）。不发 VideoDamage 时按整帧变化算（825-857）。
- **光标**：`prefer_cursor_embedded` 为 false 时，光标模式请求"元数据"（`screencast_portal.cc:78-79, 262-274`）。Chrome 只在 Windows 上把它设成 true（`desktop_capture_device.cc:1431`）[核实]，所以 Linux 上光标是元数据，由 `DesktopAndCursorComposer` 画进帧里 [推断：没读这一段的组合代码]。
- **免重复授权**：门户版本 ≥ 4 时带 `persist_mode` 和 `restore_token`（`screencast_portal.cc:280-289`），Chrome 默认不持久（`screencast_portal.h:145` `kDoNotPersist`）。
- **显卡选择**：枚举所有渲染节点，延迟初始化（"Initializing a GPU in low-power state … may cause initialization delays"），默认用 GBM 平台的那个设备（`egl_dmabuf.cc:853-933`）。

### 9.3 我们
Wayland 会话直接报错，让用户去登录界面换 Xorg（`crates/platform/src/session.rs:1-4, 33-41`；`docs/research/README.md:213`）[核实]。

### 9.4 差别和对 Intel、AMD 的影响
- 覆盖面：新的 Ubuntu（22.04 起，GNOME）、Fedora、KDE Plasma 6 在 Intel、AMD 上默认都是 Wayland 会话 [推断]。用户装好就用不了，要先懂得换会话。
- DMA-BUF 修饰符和厂商有关：Intel 有 Y/4 平铺和 CCS 压缩，AMD 有 DCC [推断]。Chrome 的做法（问 EGL 要列表、失败了去掉再协商）对两家都适用 [核实机制]。
- 远程控制还要输入：ScreenCast 门户只管画面。输入要 RemoteDesktop 门户（或 libei），Chrome 的这段代码里没有 [核实：这个目录里没有输入]。无人值守要 `restore_token` 持久化，各家桌面支持程度不一 [推断]。

### 9.5 建议
- **以后，单独立项（排在 top-5 之后的第一件）**：
  - ScreenCast + RemoteDesktop 门户，用 `restore_token` 做无人值守，可以照搬 WebRTC 的 PipeWire 协商和修饰符重新协商；
  - 光标走元数据，和 Windows、macOS 一样"画面不含光标"；
  - 这是我们可以比 Chrome 做得更好的地方：DMA-BUF 直接导入 VA-API（RGB 表面 + VPP 在显卡上转 NV12），不 `glReadPixels` [推断]。
  - 先做一个只读的调研：GNOME、KDE 上 RemoteDesktop 门户的持久化现状，同类产品（RustDesk 等）怎么做。读原文。
- **现在**：Wayland 报错的文字里加一句"预计哪个版本支持"，或者引导到说明页。不静默，也不说死。

## 10. Intel 和 AMD 要分别处理的差别

| 方面 | Intel | AMD | 依据 |
|---|---|---|---|
| VA 驱动、vendor string | iHD（"Intel iHD driver"，Gen8 以后）或 i965（"Intel i965 driver"，到 Gen9.5） | Mesa radeonsi（"Mesa Gallium driver …"） | `vaapi_wrapper.cc:398-410` [核实]；各驱动覆盖哪几代 [推断] |
| 线程安全 | iHD 安全，i965 不安全 | 安全 | `vaapi_wrapper.cc:412-421` [核实] |
| 编码入口点 | LP（VDEnc）和 VME 都有；新几代只剩 LP | 只有 `EncSlice` | Chrome 选 LP 的条件 [核实]；两家各有什么 [推断] |
| LP 码控要不要固件 | CBR、VBR 要 HuC；不加载 HuC 时只有 CQP | 不适用 | [推断] |
| 自己管 QP（CQP + 逐帧 QP） | Chrome 用（ChromeOS） | Chrome 不用（crbug.com/365106092） | `h264_vaapi_video_encoder_delegate.cc:543-546` [核实] |
| 非 CQP 下片头的 QP | 不是平均 QP，不可信 | 没写 | `vaapi_video_encode_accelerator.cc:383-391` [核实] |
| 取编码结果前 `vaSyncSurface` | 不需要（`vaMapBuffer` 自带同步） | 需要 | `vaapi_wrapper.cc:3098-3107` [核实] |
| 导入/导出 DMA-BUF | iHD 用 DRM_PRIME_2（带修饰符）；i965 用旧接口 | DRM_PRIME_2（旁边的 TODO 说 AMD 还没完全支持） | `vaapi_wrapper.cc:2598-2608` [核实] |
| YUV444 | 可用 | 不用 | `vaapi_wrapper.cc:1426-1430` [核实] |
| 已知坏的型号 | 老 iHD 的 AV1 解码；IronLake H.264 解码黑屏（ChromeOS） | Radeon 610M（0x1506）初始化崩溃；Strix Halo（0x1586）解码卡死内核；Stoney 上 VBR 不行、最多 10 路解码 | 第 7 节 [核实] |
| 低功耗 CPU 上的画质档 | Pentium、Celeron、Core Y 上用最快档 | 不调 | `vaapi_wrapper.cc:3770-3807` [核实] |
| Vulkan 下的硬件解码 | 放行（驱动 ≥ 21.1.5） | 不放行（"aren't tested yet"） | `gpu_mojo_media_client_linux.cc:133-147` [核实] |
| 用来装驱动的包（我们的提示） | `intel-media-va-driver` 或 `i965-va-driver` | `mesa-va-drivers` | `crates/media/src/gpu.rs:107-117` [核实] |
| X 服务器读屏 | modesetting（glamor）或老的 SNA | amdgpu（glamor） | [推断] |

**对我们的含义**：
- 至少要在 Intel 新、老各一台（带 HuC 和不带 HuC），加 AMD 一台上分别验证三件事：入口点、逐帧 QP 听不听、GBM 输入能不能用。
- 结论按"驱动 × 代"写进文档和代码里的说明，不按"Intel/AMD"一刀切。

## 11. 还缺的数据（第 0 节第 1 条要量的）

1. 每台机器打开时的能力：
   - vendor string、libva 版本；
   - 每个入口点支持的码控模式（CBR/VBR/CQP）、打包头、最大参考帧；
   - LP + CBR 能不能 `vaCreateConfig`；
   - 内核和 HuC 状态（`/sys/kernel/debug/dri/*/gt/uc/huc_info` 要 root；不行就记内核版本和 `i915.enable_guc`）。
2. `hw_quality` 三个场景（静止、打字后停、滚动）的片 QP、边缘 PSNR、每帧字节、填充字节，和 OpenH264 对照比。
3. 关键帧的 NAL 序列：有没有两份 SPS/PPS（第 5.3 节）。
4. 真实会话：
   - 采集一帧多少毫秒（按分辨率）、每秒多少帧；
   - 编码一帧多少毫秒；
   - 控制端解码加显示一帧多少毫秒（改 NV12 前后各量一次）。
5. DAMAGE：GNOME/KDE 的 Xorg 会话里，有没有"内容变了但没收到 DAMAGE"（兜底做好以后，看日志里的计数）。
