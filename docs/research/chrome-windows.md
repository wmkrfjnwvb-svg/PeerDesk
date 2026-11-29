# Chrome 在 Windows 上的采集和硬件编码：和 PeerDesk 逐项对照（2026-11-29）

> 只读分析：没有编译，没有跑测试。源码是 Chromium b620a43 和 WebRTC 75c5724（稀疏检出，BSD-3 许可；以后借代码要在 `THIRD_PARTY_NOTICES.md` 注明）。
> 我们这边的代码是 `capture-awake` 分支（0f2461e）。
> 标注：**[已核实]** 表示读过这段源码，文件和行号写在后面。**[推断]** 表示从源码或经验推出来，源码和实机上都没证实，落地前要量。
> 实测问题见 `H-hw-encoder-quality.md` §8–12（编码器）和 `W-win-capture.md`（采集）。
>
> 简称（Chromium 路径从源码根算）：
> - `MFVEA` = `media/gpu/windows/media_foundation_video_encode_accelerator_win.cc`
> - `util.h/.cc` = `media/gpu/windows/mf_video_encoder_util.*`
> - `switches.cc` = `media/gpu/windows/mf_video_encoder_switches.cc`
> - `h264rc.cc` = `media/gpu/h264_rate_controller.cc`
> - `rcwrap.cc` = `media/gpu/windows/h264_video_rate_control_wrapper.cc`
> - `bugs.json` = `gpu/config/gpu_driver_bug_list.json`
> - `dcd.cc` = `content/browser/media/capture/desktop_capture_device.cc`
> - `win/` = WebRTC 的 `modules/desktop_capture/win/`

## 0. 先做的 5 件事（按对实测问题的预期收益排）

1. **按实际出帧节奏算每帧预算（R6），不再按 60 帧算。** 现在做，放在 2b，传输层。
   - Chrome：H.264 软件码控用最近 3 帧的时间戳算帧率，夹在 1 到目标帧率之间，每帧预算 = 码率 ÷ 8 ÷ 这个帧率。HRD 漏桶也按时间戳排空。**[已核实]**
     见 `h264rc.cc:68`（`kWindowFrameCount = 3`）、`:196-212`、`:643-647`、`:427-428`。
   - 我们：`MediaSender::frame_budget` 的除数是 `governor.fps()`，也就是上限 60（`crates/core/src/media.rs:1858`）。**[已核实]**
     实测有动静时每秒只出 14–24 帧，所以编码器只拿到链路的 19–24%（`H-hw-encoder-quality.md` §10.1）。
   - 预期：有动静时每帧预算放大 2.5–4 倍，滚动时 7.4 Mbps 下的 QP 41（§12）会明显下降。**[推断]**
   - 风险：端到端指纹会变，要过仿真门槛，还要跑 144 次的 `microsoft_traces` 测量。
2. **采集期间把系统定时器精度调高**，照 Chrome 的 `ScopedHighResolutionTimer` 做。现在做，几行代码。
   - Chrome：桌面采集一开始就调 `ActivateHighResolutionTimer(true)`。**[已核实]** 见 `dcd.cc:147-170`、`:568`。
   - 我们：仓库里没有调用 `timeBeginPeriod` 的地方。依赖里出现这个名字的只有 `windows`、`windows-sys`、`winapi` 这些绑定，它们只声明，不调用。**[已核实]**
     采集节拍靠条件变量的 `wait_timeout_while` 睡到下一帧的时间点（`crates/platform/src/capture.rs:223-229`、`:315-318`、`:340`）。**[已核实]**
   - Windows 上带超时的等待按系统时钟走，默认步长 15.625 ms。**[推断]**
     依据：微软 `timeBeginPeriod` 文档（凭记忆，没读原文），Rust 标准库的 Windows 实现在本机没核对。
   - 我们设了 `PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION`（`crates/platform/src/windows.rs:305-333`）。它只决定我们对定时器精度的请求算不算数，可我们从来没提过请求，所以这一项现在等于没起作用。**[推断]**
   - 推算：抓一帧要 2–5 ms，之后睡到 16.7 ms 的点。睡醒总落在时钟跳点上，于是一帧要 31.25 ms，上限约 32 帧/秒。**[推断]**
     它解释不了全部的 18–25 帧，但把上限压到了 Mac（24–41 帧）之下。
   - 怎么验证：看新日志。“两次问最长隔”稳定在 31 ms 以上，并且“合成 N 帧”（`AccumulatedFrames` 之和）明显多于“交来 N 次”，就证实了这一条。
   - 怎么改：打开采集时调 `timeBeginPeriod(1)`，关闭时调 `timeEndPeriod(1)`，各写一行日志，做法同 Chrome。
     节拍睡眠也可以改成 `std::thread::sleep`：Rust 在 Win10 1803 及以后用高精度可等待计时器。**[推断]**
3. **采集用自己的 D3D11 设备，画面经共享纹理交给编码器，去掉读回。** 下一步做，看完新日志再定排第几。
   - WebRTC：每块显卡给 DXGI 采集建一个独立设备，带 `D3D11_CREATE_DEVICE_SINGLETHREADED`，只有采集线程用（`win/d3d_device.cc:37-41`）。**[已核实]**
   - Chrome 的 MF 编码器：在它自己的设备上用 `OpenSharedResource1` 打开别人的纹理，先拷一份私有纹理，再交给 MFT（`MFVEA:2475-2547`）。**[已核实]**
     原注释是：“we still need to copy the texture to avoid concurrent usage causing glitches (https://crbug.com/1462315)”。
   - 我们：两个线程共用一个设备，开着多线程保护（`crates/platform/src/wingpu.rs:71-75`）。**[已核实]**
     - 采集线程：`AcquireNextFrame`、`CopyResource`、`VideoProcessorBlt`。
     - 编码线程：读回，也就是 `CopyResource` 之后用 `Map` 等显卡做完（`wingpu.rs:316-360`）。
   - `MfEncoder` 没实现 `accepts` 和 `encode_gpu`，所以 NV12 要绕一圈（`crates/media/src/lib.rs:1227-1240`、`mf.rs:845-874`、`mf.rs:137-184`）：**[已核实]**
     1. 从显卡读回内存；
     2. 再用 `MFCreateMemoryBuffer` 交给 MFT；
     3. MFT 再把它传回自己的设备。
   - 预期：每帧少两次 4.7 MB 的拷贝（2240×1400 NV12）。编码线程也不会再拿着采集设备的锁等显卡。**[推断]**
     它直接对应 W 文档里“合成了我们没拿到”那一种情况；对 1.3 s 的停顿有没有用，要看新日志。
     如果新日志里“交来”明显少于“合成”，把这一条提到第 2 位。
4. **Media Foundation 编码器的一组小改**：照 Chrome 做，每项几行，都写日志。现在做，放一个提交，在 Windows CI 和办公室那台机器上各跑一遍 `hw_quality`。
   - a. **认厂商，并写进日志。** Chrome 读 `MFT_ENUM_HARDWARE_VENDOR_ID_Attribute`（`util.cc:99-121`）。
     AMD 默认不用逐帧 QP，因为 Chrome 对所有 AMD 显卡都关掉了 H.264 软件码控（`bugs.json:2531-2544`，id 449；`MFVEA:1683-1697`）。
     关掉的原因在 crbug 417752242 里，我们没读到，所以先照做，等有 AMD 数据再说。
   - b. **Intel 上显式设 `AVEncVideoTemporalLayerCount = 1`。** Chrome 的注释：“Intel drivers want the layer count to be set explicitly for H.264/HEVC, even if it's one”（`MFVEA:1792-1803`）。
   - c. **逐帧 QP 同时写进输入样本的 `MFSampleExtension_VideoEncodeQP`**（`MFVEA:2041-2048`）。这样 QP 跟着这一帧走，不依赖“下一次输入”。
   - d. **样本时间用采集时间，时长按实际帧率**（`MFVEA:2150-2158`）。
     输出按样本时间对回输入，编码器内部丢了帧也能发现（`MFVEA:2592-2613`）。
     我们现在按先进先出对（`lib.rs:972-973`）。编码器丢一帧之后，QP 核对（`lib.rs:1634-1648`）会连着错位，误判成“不认逐帧 QP”。**[推断]**
   - e. **取事件时看 `GetStatus`，并处理 `MEError`**（`MFVEA:2793-2797`、`:2864-2867`）。出错当场报告，不用等 2 s 后才判定卡住。
   - f. **收到 `MF_E_NOTACCEPTING` 时留着这一帧**，下次 `METransformNeedInput` 再交（`MFVEA:2079-2085`，crbug 377749373）。我们现在把这一帧丢掉。
   - g. **显卡转换器关掉自动处理**：`VideoProcessorSetStreamAutoProcessingMode(FALSE)`（`MFVEA:2983-2985`）。
     Chrome 的注释是“Auto stream processing (the default) can hurt power consumption”。驱动的自动增强（降噪、勾边）对文字不一定是好事。**[推断]**
   - 预期：对实测数字没有大影响，作用是把已知的坑填上。其中 a 让我们在 AMD 上不走 Chrome 已经放弃的那条路。
5. **桌面内容的 QP 设上限，Chrome 用 35。** 以后做，和第 1 条一起在仿真里量，不单独上。
   - Chrome 的 MF 路径：`kH264DesktopSWBRCMaxQuantizer = 35`，注释是“keeps minimum video quality at the expense of motion”（`util.h:116-119`，用在 `MFVEA:173-177`）。**[已核实]**
   - Chrome 新的 D3D12 路径也一样：“Screen text becomes unreadable at high QP, so cap it for display content.”（`d3d12_video_encode_h264_delegate.cc:675-681`）。**[已核实]**
   - 我们：上限是 51（`crates/media/src/qp.rs:28`），QSV 在 7.4 Mbps 下滚动时 QP 到了 41（§12）。
     设上限符合 CLAUDE.md 里“清晰度最后让步”的原则。
   - 预期：滚动时字认得出。代价是窄带上帧更大、帧率更低。**[推断]**
   - 为什么不单独上：会改指纹，要跑微软轨迹的 144 次测量。

我们已经和 Chrome 一致、或者做得更多的地方，不用改：
- 质量模式加逐帧 QP，也就是 2a。
- `AVEncVideoEncodeQP` 用 64 位传值：Chrome 用 `VT_UI8`（`MFVEA:2041-2044`）。H 文档 §8.3 担心“FFmpeg 用 32 位”，这个疑问可以消掉。
- 采集期间让显示器保持亮着：Chrome 申请 `kPreventDisplaySleep`（`dcd.cc:1386-1401`）。
- 拿到帧后马上 `ReleaseFrame`：WebRTC 要等 `Map` 读完才释放。
- 我们按结果核对码率有没有生效（`RateFollow`），还有 2 s 的卡住判定。这两样 Chrome 都没有。

---

## 1. 编码器打开时怎么配

### 1.1 码控模式
- **Chrome [已核实]**：WebRTC 要恒定码率时，H.264 默认不交给 MFT 自己的码控。
  - 用的是软件码控 `H264RateControl`：编码器设成质量模式，Chrome 逐帧给 QP（`MFVEA:1647-1752`、`:1764-1773`）。
  - 三个开关默认都打开：
    - `kMediaFoundationUseSoftwareRateCtrl`（`media/base/media_switches.cc:1679-1680`）；
    - `kMediaFoundationUseSWBRCForH264Camera`（`switches.cc:26-27`）；
    - `kMediaFoundationUseSWBRCForH264Desktop`（`switches.cc:28-29`）。
  - 例外是 AMD 和高通：这两家有驱动问题标记 `disable_h264_accelerator_sw_brc`，留在 MFT 的恒定码率上（`MFVEA:1683-1697`）。
- **我们**：认 `AVEncVideoEncodeQP` 就用质量模式加逐帧 QP，不认就用恒定码率（`crates/media/src/mf.rs:530-555`）。
- **差别**：方向和 Chrome 一样，只是不分厂商。
- **影响**：Quick Sync 上就是 Chrome 的做法，2a 的数据（§12：停下 0.65–0.8 s 清晰）和它对得上。
- **建议**：加 AMD 判断，见 §0 第 4.a 条。现在做。

### 1.2 低延迟
- **Chrome [已核实]**：`IsModifiable(CODECAPI_AVLowLatencyMode) == S_OK` 时才设，值取 `config.require_low_delay`（`MFVEA:1863-1869`）。不设 `MF_LOW_LATENCY` 属性。
- **我们**：`MF_LOW_LATENCY` 和 `AVLowLatencyMode` 都无条件设（`mf.rs:491`、`:528`）。
- **影响**：没有。**建议**：不改。

### 1.3 码控缓冲
- **Chrome [已核实]**：走硬件码控时，不设 `AVEncCommonBufferSize`（整个 MFVEA 里搜不到）。
  软件码控的 HRD：桌面 3000 ms，摄像头 1000 ms；峰值和均值之比，桌面 2.0，摄像头 1.5（`rcwrap.cc:29-32`、`:47-51`、`:65-68`）。
  桌面的关键帧目标至少是 4 帧的预算（`h264rc.cc:593-605`）。
- **我们**：恒定码率时设 100 ms，单位是字节（`mf.rs:275-277`、`:574-581`）。质量模式下不设。
- **差别**：100 ms 是我们“大帧规则”有意的取舍（`M-bigframe.md`）。Chrome 后面有 WebRTC 的发送节拍器兜着，不追求单帧延迟。
- **影响**：质量模式下没有。
- **建议**：不改。要改也是在 R6 之后，拿宽带数据重新量（H 文档 §10.3 第 4 条）。

### 1.4 关键帧间隔
- **Chrome [已核实]**：默认 `kDefaultGOPLength = 3000`，或者用配置里给的值（`MFVEA:76`、`:480`），设进 `AVEncMPVGOPSize`（`:1858-1861`）。另外自己数帧，到时间强制关键帧（`:801-806`）。
- **我们**：`AVEncMPVGOPSize = u32::MAX`（`mf.rs:562-567`）。
- **影响**：Intel 怎么对待 `u32::MAX` 不知道。**[推断]** 打开编码器时那行设置日志会写“不定期出关键帧 设上了/没设上”。
- **建议**：先看日志。如果没设上，或者编码器自己定期出关键帧，就改成 3000 那样的有限值。优先级低。

### 1.5 B 帧和档次
- **Chrome [已核实]**：只在高通上把 B 帧设成 0（`MFVEA:1890-1901`）。档次用 Baseline 或 Constrained Baseline（`:1605-1608`、`util.cc:64-77`）。编 Constrained Baseline 时跳过 NVIDIA（crbug 1088650，`MFVEA:1463-1470`）。
- **我们**：Baseline，B 帧对所有厂商都设成 0（`mf.rs:556-561`、`:584-591`）。
- **建议**：不改。

### 1.6 场景和内容类型
- **Chrome [已核实]**：
  - `AVScenarioInfo = DisplayRemoting` 只给 Intel，并且只在编桌面、属性可改时设（`MFVEA:1878-1885`）；
  - 高通设成 `CameraRecord`（`:1890-1895`）；
  - 不设 `AVEncVideoContentType`。
- **我们**：所有厂商都设 `DisplayRemoting`（`mf.rs:568-573`）。QSV 不支持 `ContentType`（§12）。
- **影响**：Intel 上和 Chrome 一样。
- **建议**：只给 Intel 设，并入 §0 第 4.a 条的厂商判断。优先级低。

### 1.7 时间层，Intel 的前缀 NAL
- **Chrome [已核实]**：
  - Intel 上就算只有一层，也显式设层数（`MFVEA:1792-1803`）。
  - 注释写着：“The Intel H.264 MF encoder produces Prefix NALUs in Quality rate control mode”（`MFVEA:2758-2762`）。
- **我们**：没设层数。
  - 读片 QP 时只看 SPS、PPS、片和填充，其他 NAL 都跳过（`crates/media/src/slice_qp.rs:340-352`）。
  - 转成 AVCC 交给 VideoToolbox 时，前缀 NAL（类型 14）原样带过去（`crates/media/src/annexb.rs:57-71`）。
- **影响**：规范要求只解基本层的解码器忽略类型 14。VideoToolbox 和微软的解码器会不会照办，没核实。**[推断]**
- **建议**：现在做。设层数，见 §0 第 4.b 条；测量程序打印一次各 NAL 类型的个数。如果码流里有类型 14，发送前删掉，几字节的事。

### 1.8 打开的顺序
- **Chrome [已核实]**：设码控、属性 → 设输出、输入格式 → 交 D3D 设备管理器 → `MFT_MESSAGE_COMMAND_FLUSH` → `BEGIN_STREAMING` → `START_OF_STREAM`（`MFVEA:527-542`、`:683-764`）。
  它还检查 `MFT_SUPPORT_DYNAMIC_FORMAT_CHANGE` 和 `MF_TRANSFORM_ASYNC` 都必须为真（`:1515-1538`）。质量模式下不设 `MF_MT_AVG_BITRATE`（`:1583-1592`）。
- **我们**：先交 D3D 设备，再设属性、格式，最后 `BEGIN`、`START`，不发 `FLUSH`（`mf.rs:486-499`、`:528-612`）。质量模式下也设 `MF_MT_AVG_BITRATE`（`:584`）。
- **影响**：大概没有。**[推断]**
- **建议**：不改。哪天遇到打开时报错，先试 Chrome 的顺序。

## 2. 运行中改码率和帧率，怎么确认生效

- **Chrome [已核实]**：
  - 用软件码控时不动编码器，只更新软件码控的参数（`MFVEA:1097-1105`）。
  - 否则设 `AVEncCommonMeanBitRate`，峰值受限的可变码率模式再设 `MaxBitRate`。设失败就当致命错误（`:1106-1146`）。
  - 帧率从不改进编码器。注释说改帧率要重启流，会出关键帧，所以改成按比例改码率来模拟：`bitrate * configured_framerate / requested_framerate`（`:103-128`）。
  - 有没有生效不在编码器里核对：`has_trusted_rate_controller = false`（`:614`），只有 Intel 的 HEVC 例外（`:615-622`）。
    WebRTC 外面的丢帧器按实际字节兜着。**[推断]** WebRTC 那一侧没读。
- **驱动问题表 [已核实]**：id 434 写着“Intel HEVC HMFT will stop accepting inputs if you configure it to encode at CBR mode and later change the target bitrate during encoding”，32.0.101.5762 修好（`bugs.json:2370-2385`）。
  这条讲的是 HEVC 不是 H.264，但说明 Intel 运行中改恒定码率有过毛病，和我们的 R2 是一类事。**[推断]**
- **我们**：变化超过 10% 才改码率，头 8 次成功和第一次失败都记日志（`mf.rs:725-785`）；按结果核对，不跟码率就重开（`converge::RateFollow`）。
- **差别**：我们按结果核对，比 Chrome 多一层。Chrome 的帧率补偿我们没有。
- **影响**：只在恒定码率这条退路上有：现在每帧 = 码率 ÷ 60，实际 20 帧时只给了 1/3。
- **建议**：以后做。等哪种编码器真走恒定码率了，再加 `AdjustBitrateToFrameRate`；QSV 走的是质量模式。

## 3. 逐帧 QP、软件码控和时间戳

- **Chrome 的逐帧 QP [已核实]**：在 `ProcessInput` 里，也就是编码器要输入的那一刻，按顺序：
  1. 软件码控算出 QP；算出负数且允许丢帧时，丢掉这一帧；
  2. 设 `AVEncVideoSelectLayer`；
  3. 用 `VT_UI8` 设 `AVEncVideoEncodeQP`；
  4. 把同一个 QP 写进样本的 `MFSampleExtension_VideoEncodeQP`；
  5. 要关键帧时设 `AVEncVideoForceKeyFrame`，失败就报错（`MFVEA:1982-2058`）。
  QP 夹在 16 到 51 之间，桌面最大 35（`util.h:111-119`、`MFVEA:173-177`）。第一个 IDR 的 QP 不低于 34（`h264rc.cc:38`、`:327-332`）。
- **Chrome 的预算 [已核实]**：
  - 每帧预算按最近 3 帧算出的帧率，见 §0 第 1 条（`h264rc.cc:196-212`、`:643-647`）。
  - 漏桶按时间戳算水位（`:427-428`）。
  - 缓冲满了就用最大 QP（`:441-446`）。
- **Chrome 的时间戳 [已核实]**：
  - `SampleTime` 是帧的真实时间（微秒 × 10），`SampleDuration` 按当前帧率算（`MFVEA:2150-2158`）。
  - 输出按时间戳找回对应的输入；中间跳过的就当编码器内部丢了的帧处理（`:2592-2613`）。
  - Intel 输出样本上的 QP 不可信时，告诉 WebRTC 别再信编码器报的 QP（`:2636-2641`）。
- **我们**：
  - 用 `ICodecAPI` 设 QP，值是 64 位，没写进样本（`mf.rs:110-112`、`:792-815`）。
  - 关键帧在 `encode` 一开始就设，不看返回值（`:1040-1045`）。
  - 时间戳 = 帧序号 × 1/60 s（`:861-866`）。
  - 输出按先进先出对回输入（`lib.rs:972-973`）。
  - 预算除以上限帧率（`core/src/media.rs:1858`），QP 上限 51（`qp.rs:28`）。
- **影响**：最大的是预算（R6），其次是 QP 上限。时间戳在质量模式下不进码控，只影响能不能发现丢帧、能不能对回输入。
- **建议**：预算是 §0 第 1 条，QP 上限是第 5 条，时间戳、样本 QP、按时间对输出是第 4 条的 c、d。
  关键帧设失败要记日志，并进第 4 条的提交。

## 4. D3D11 输入、设备、显卡选择

- **Chrome [已核实]**：
  - **设备**：在首选显卡（按 LUID）上建 `DXGIDeviceManager`，也可以直接用 GPU 进程现成的设备（`MFVEA:686-719`，“Using shared d3d device”）。
    MFT 不在这块显卡上，或者不收设备管理器，就走“读回内存再交”这条路（`:518-525`、`:2309-2435`）。
  - **显卡上的画面**：
    - 先用 `OpenSharedResource1` 打开（`:2333-2343`、`:2475-2492`）；
    - 拷进私有纹理（`:2520-2528`）。纹理带键控互斥锁时，最多等 100 ms；等不到就丢这一帧。原因写在注释里：拿不到锁时运行时静默失败，会把没初始化的显存编出去（`:3047-3069`、`:3183-3200`）；
    - 用 `MFCreateDXGISurfaceBuffer` 包起来，`SetCurrentLength(GetMaxLength())`（`:2531-2547`）。
  - **内存里的画面**：也先建一张 `D3D11_BIND_VIDEO_ENCODER` 纹理再交，原因是“Encoder MFTs generally expect consistency”（`:2253-2301`）。在 NVIDIA 上建完要 `Flush`（`:2279-2285`）。
  - **枚举**：每块显卡用 `MFTEnum2` 枚举一次，LUID 按 blob 读写（`util.cc:306-391`、`MFVEA:518-521`）。
- **WebRTC 的 DXGI 采集 [已核实]**：设备独立，单线程（`win/d3d_device.cc:37-41`），和编码器不共用。
- **我们 [已核实]**：
  - 采集设备只带 `BGRA_SUPPORT`，没有 `VIDEO_SUPPORT`（`crates/platform/src/windows.rs:355-385`）。
    以后要把它交给 MF 设备管理器，就得加上 `VIDEO_SUPPORT`。**[推断]**
  - 采集线程和编码线程共用这个设备（`wingpu.rs:71-75`）。
  - 编码线程读回：`CopyResource` 到 staging，再 `Map(D3D11_MAP_READ, 0)`（`wingpu.rs:316-360`）。`Map` 会阻塞等显卡，期间拿着设备的锁。**[推断]**
  - MFT 用的是另一个设备（`mf.rs:137-184`）。
  - LUID 用 `GetUINT64` 读（`mf.rs:139`），Chrome 按 blob 读。我们这个调用很可能失败，然后退回默认显卡。**[推断]** 办公室那台只有核显，不受影响；双显卡笔记本上会错开显卡。
- **影响**：每帧来回各拷一次 4.7 MB；读回占着采集设备的锁。见 §0 第 3 条。
- **建议**：
  - §0 第 3 条：采集用自己的设备。NV12 输出纹理加 `D3D11_RESOURCE_MISC_SHARED_NTHANDLE | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX`，编码器那边 `OpenSharedResource1`，拷进私有纹理，再交给 MFT。
  - LUID 改成按 blob 读，放进 §0 第 4 条的提交。

## 5. 异步事件、卡死检测、回退

- **Chrome [已核实]**：
  - **事件**：用 `BeginGetEvent` 注册回调，在 `MFASYNC_CALLBACK_QUEUE_TIMER` 上、带 `FAST_IO`，再转到自己的线程（`MFVEA:246-299`、`:728-737`）。
  - **处理事件时**（`:2786-2878`）：
    - 先看状态，失败就报错；
    - `NeedInput` 计数，一次只交一帧（`:1920-1950`）；
    - 收到 `HaveOutput` 就取输出；
    - 收到 `DrainComplete` 发 `START_OF_STREAM`；
    - 收到 `MEError` 就报错。
  - **不收输入时**（`MF_E_NOTACCEPTING`）：留着这一帧下次再交（`:2079-2085`）。
  - 排空只在调用方要冲刷时做（`:1346-1378`）。改分辨率前，Intel 和高通先发 `COMMAND_FLUSH`，否则 Intel 换完尺寸的第一帧报 0x80004005（`:1214-1231`）。
  - MFVEA 里没有卡住计时器（搜不到 timer 或 timeout，只有键控互斥锁的等待）。报错之后由上层退回软件编码。**[推断]** 上层没读。
- **我们**：
  - 不等待地取事件，取不到就睡 1 ms。等输出最多 20 ms，等输入最多 2 s，第一帧最多 3 s；2 s 没动静判卡住，退回 OpenH264，之后定时再试（`mf.rs:70-77`、`:957-987`、`:1010-1030`）。
  - 不看事件状态，也不处理 `MEError`。
  - 编码器不收输入时丢掉这一帧（`:1063-1067`）。
  - 画面停下、还有帧没交出来时就排空（`lib.rs:1512-1520`、`mf.rs:1109-1125`）。
- **差别**：我们有卡住判定，Chrome 没有。Chrome 的事件处理更全。
- **影响**：QSV 低延迟模式下一帧进一帧出，现在没出问题。
  排空后下一帧标了不连续，Intel 会不会因此出关键帧不知道。**[推断]** 日志里“关键帧原因：编码器自己出的”如果跟在停顿后面，就是这个。
- **建议**：§0 第 4 条的 e、f。排空保留，只看日志。

## 6. 厂商判断

Chrome 读 `MFT_ENUM_HARDWARE_VENDOR_ID_Attribute`，比较 `VEN_10DE`、`VEN_1002`、`VEN_8086`、`VEN_QCOM`（`util.cc:99-121`）。**[已核实]** 以下都是 H.264 和通用的部分：

| 厂商 | Chrome 的特别处理 | 位置 |
|---|---|---|
| Intel | 层数必须显式设，就算是 1 | `MFVEA:1792-1803` |
| Intel | 只给 Intel 设 `DisplayRemoting` 场景 | `:1878-1885` |
| Intel | 改分辨率前先 `COMMAND_FLUSH` | `:1222-1231` |
| Intel | 质量模式出前缀 NAL | `:2758-2762` |
| Intel | 输出样本的 QP 无效时，不再信编码器报的 QP | `:2636-2641` |
| AMD | H.264 软件码控（逐帧 QP）整个关掉；有开关可以强开，默认关 | `:1683-1697`、`switches.cc:36-37`、`bugs.json` id 449 |
| NVIDIA | 编 Constrained Baseline 时跳过 | `MFVEA:1463-1470` |
| NVIDIA | 内存画面建成纹理后要 `Flush` | `:2279-2285` |
| 高通 | 场景设 `CameraRecord`，B 帧设 0，H.264 软件码控关掉 | `:1890-1901`、`bugs.json` id 448 |

**我们**：不认厂商（`mf.rs` 没有这个属性）。**建议**：§0 第 4.a 条。

## 7. `gpu_driver_bug_list.json` 里可能打到我们的条目（只列 Windows）

**[已核实]**：用脚本按功能名筛出来（`media_foundation`、`d3d11`、`hmft`、`sw_brc`、`h264`、`nv12`、`zero_copy`、`video_decoder`、`svc`），再逐条读。
**这一版里没有一条直接针对 Intel Quick Sync 的 MF H.264 编码。**

| id（行） | 厂商 | 内容 | 条件 | 对我们 |
|---|---|---|---|---|
| 449（2532） | AMD | 关掉 H.264 软件码控 | 所有驱动 | 我们在 AMD 上会走逐帧 QP，Chrome 不走：§0 第 4.a 条 |
| 448（2518） | 高通 | 同上 | 所有驱动 | ARM 版 Windows，以后 |
| 434（2371） | Intel | 关掉 HEVC 恒定码率：运行中改码率后不再收输入 | < 32.0.101.5762 | 只影响 HEVC，以后上 HEVC 时要记得；和 R2 同类 |
| 424（2201） | AMD | 关掉 SVC：SVC 模式下改不了码率 | < 31.0.21029.6002 | 我们不用 SVC |
| 427（2246） | AMD Vega M（0x694c） | 编码时不让改尺寸 | < 30.0.13025.1000 | 我们改尺寸是整个重开，不受影响 |
| 337（1290） | NVIDIA | 整个不用 MF H.264 编码 | ≤ 24.21.13.9858 | 老 NVIDIA 驱动上我们照样会用。以后照抄这个版本判断 |
| 453、454（2611、2628） | NVIDIA | 内存里的 NV12 建不成纹理 | 两段 32.0.15.x 版本 | 只在我们自己往纹理里传 NV12 时相关 |
| 303、324（1015、1232） | Intel 老驱动、AMD | 动态 NV12 纹理有问题 | — | 我们不用动态纹理 |
| 339、340（1326、1350） | Intel Skylake 的几个驱动 | 绑定解码纹理会崩 | 20.19.15.x、10.18.15.x | 以后控制端零拷贝解码时 |
| 352、353、465（1435、1448、2779） | Intel 0x0166 / 0x8a56 / 0x9a49、0x9a78 | 关掉 D3D11 解码 | 指定的驱动 | 我们控制端用 MFT 加 DXVA，底下是同一套驱动，可能一样出事 **[推断]** |
| 354（1466） | AMD 0x98e4 | 关掉 D3D11 解码 | 驱动 24–27 | 同上 |
| 507（3327） | AMD | 共享句柄的解码纹理顶上几行花屏 | 所有驱动 | 以后共享解码纹理时 |
| 219、321（575、1182） | AMD 老驱动 | 零拷贝视频卡死或颜色错 | < 23.20.826.5120 等 | 以后控制端零拷贝时 |
| 92、87（132、112） | Intel、AMD 很老的驱动 | 整个不用 D3D11 | Win11 以前，驱动 ≤ 9.18 / < 8.17.10.1070 | 不处理 |
| 459、463、467（2689、2749、2809） | Intel | D3D12 的 H.264 编码、D3D11 到 D3D12 共享 NV12 | 老驱动；Meteor Lake、Arrow Lake | 只在以后接 D3D12 编码时（§12） |

## 8. Windows 控制端解码（`d3d11_*`，只看和解我们码流相关的）

- **Chrome [已核实]**：不用微软的 H.264 解码 MFT，用自己的 `D3DVideoDecoder`：自己解析码流，直接调 D3D11 的视频解码接口。
  - 最多 4 个解码请求在途（`media/gpu/windows/d3d_video_decoder.cc:743-747`）；
  - `DecoderBeginFrame` 遇到 `E_PENDING` 或 `D3DERR_WASSTILLDRAWING` 就重试（`d3d11_video_decoder_wrapper.cc:103-109`）；
  - 输出纹理直接绑给合成器；只有驱动问题表要求时才拷贝（`d3d11_texture_selector.cc:37-38`、`:69`、`:192-203`）。
- **我们**：`MfDecoder` 用微软的解码 MFT 加 DXVA，设备建在默认显卡上，每帧用 `ConvertToContiguousBuffer` 和 `Lock2D` 读回内存（`mf.rs:1177-1249`、`:1404-1450`）。
- **影响**：每帧多拷一次 4.7 MB，读回要等显卡。这次的实测问题里控制端是 Intel Mac，不涉及 Windows 控制端。
- **建议**：以后做。等有 Windows 控制端的分段数据（同 `M-mac-decode.md`）再定。做零拷贝时照 §7 的解码条目设黑名单。

## 9. 采集：WebRTC 的 DXGI 桌面复制

### 9.1 怎么问、隔多久问
- **WebRTC [已核实]**：
  - `kAcquireTimeoutMs = 0`，注释说节拍由外部定，这里不主动等（`win/dxgi_output_duplicator.cc:44-48`）；
  - 有新画面的判断是 `S_OK && AccumulatedFrames > 0 && resource`（`:221`）；
  - 先用 `Map` 读完 staging，再 `ReleaseFrame`（`:224`、`:269`；`win/dxgi_texture_staging.cc:111-121`）；
  - 用脏矩形只拷变了的区域（`:309` 起）。
- **Chrome 的节拍 [已核实]**：
  - 按网页要的帧率定时采集，CPU 最多用一个核的 50%：`capture_period = max(last_capture_duration * 100 / 50, requested_frame_duration)`（`dcd.cc:83-87`、`:1365-1384`）；
  - 开着高精度定时器（`:147-170`、`:568`）；
  - 申请显示器不睡（`:1386-1401`）。
- **我们**：
  - `AcquireNextFrame(0)` 每 2 ms 问一次，用 `thread::sleep`（`crates/platform/src/windows.rs:676-720`、`capture.rs:42-63`）；
  - 抓完一帧后，用条件变量睡到下一帧的时间点（`capture.rs:223-229`、`:315-318`、`:340`）；
  - 判断条件里还多了 `LastPresentTime != 0`（`windows.rs:721`），按微软文档两者一致。**[推断]**
  - `CopyResource` 之后马上 `ReleaseFrame`（`windows.rs:526-545`、`:736-741`），对合成器比 WebRTC 友好；
  - 不用脏矩形。
- **影响**：定时器，见 §0 第 2 条。脏矩形以后可以给“按区域补清晰”（H 文档 §9）用。
- **建议**：§0 第 2 条现在做。脏矩形以后做。

### 9.2 设备
见 §4 和 §0 第 3 条。WebRTC 的 DXGI 采集设备单线程、不共用（`win/d3d_device.cc:37-41`）。**[已核实]**

### 9.3 `ACCESS_LOST` 和重新打开
- **WebRTC [已核实]**：
  - 复制失败就整个拆掉（`win/dxgi_duplicator_controller.cc:267-270`）；
  - 初始化失败之后，至少隔 500 ms 才再试（`:43-46`、`:238-242`）；
  - 用 `GetDC` 发现分辨率变了就先拆掉（`:214-229`）；
  - 初始化成功后要先拿到 1 帧才算好，最多等 500 ms，每 17 ms 问一次（`:547-621`）。
  - 不在控制台会话里时要拿到 5 帧，注释是：“When the session is not attached to the console … DXGI may produce up to 4 frames … before stopping … no errors are returned”（`:563-573`）。
  - 外面再套一层：先检测黑屏，再在失败时退回 GDI（`modules/desktop_capture/screen_capturer_win.cc:28-62`）。
- **我们**：
  - `ACCESS_LOST` 报中断，采集线程重新打开（`windows.rs:715-717`、`:742-744`）；
  - 连续失败的间隔从 100 ms 翻倍，最多到 2 s（`capture.rs:28-30`、`:283-287`、`:343-351`）；
  - 重开后第一帧让系统等 50 ms，等不到就用 GDI（`windows.rs:699-713`）。
- **差别**：我们的退避能到 2 s，WebRTC 固定 500 ms；不在控制台会话的情况我们没处理。
- **影响**：
  - 如果 1.3 s 停顿那一秒里有重开，连着失败四次就是 100 + 200 + 400 + 800 = 1.5 s，正好是这个量级。**[推断]** 日志里那一秒的“重开”计数能证实或排除。
  - 不在控制台会话：有人远程桌面（RDP）进这台主机再断开时会遇到，属于无人值守的场景（`G-unattended.md`）。**[推断]**
- **建议**：
  - 先看那一秒的重开计数。如果有重开，桌面中断（`Lost`）这一类的退避上限改成 500 ms，照 WebRTC。
  - 不在控制台会话的情况，以后在无人值守里处理。

## 10. Windows.Graphics.Capture（WGC）

- **Chrome 什么时候用 [已核实]**：
  - 整屏采集只在 Win11 24H2（26100）以后用 WGC，理由是从这一版起，内容不变时 WGC 返回空帧，0 Hz 才好做（`dcd.cc:286-292`、`:1433-1446`）；
  - 窗口采集一直用 WGC（`:1447-1452`）；
  - 把 GPU 进程所在显卡的 LUID 交给它（`:1459-1465`）。
- **WebRTC 怎么用 [已核实]**：
  - 帧池用 `CreateFreeThreaded`，不需要调度队列（`win/wgc_capture_session.cc:260-286`）；
  - 内存模式 2 个缓冲，纹理模式 5 个（`wgc_capture_session.h:75`、`:83`）；
  - 不要光标时关掉 `IsCursorCaptureEnabled`；`IsBorderRequired` 按选项设（`:294-317`）；
  - 第一帧最多等 5 s（`:56`、`:344-383`）；
  - 每次采集用 `TryGetNextFrame` 拉一帧，帧池空了就沿用上一帧（`:510-535`）；
  - 拷贝用 `CopySubresourceRegion` 加 `Map`（`:621-640`）；
  - 纹理模式只在 24H2 以后（`:273-276`）；
  - 设备用默认参数，按 LUID 选显卡，建不出来就用 WARP（`win/wgc_capturer_win.cc:287-326`）。
- **我们**：没有 WGC。
- **影响**：可以拿来对照 1.3 s 的停顿：同一台机器上 WGC 也停，就是系统或程序的问题。
- **建议**：以后做，按 `W-win-capture.md` §4 第 3 条，只数帧。
  - 不建议换成 WGC 做主采集。连 Chrome 都只在 24H2 以后才用它采整屏。
  - 登录界面、UAC 安全桌面这类无人值守场景，WGC 能不能用没核实，DXGI 能用（我们的代理模式就靠它）。**[推断]**

## 11. Chrome 屏幕共享在 Windows 上实际用哪个采集器

- **[已核实]** 按 `dcd.cc:1421-1465`、WebRTC 的 `modules/desktop_capture/desktop_capturer.cc:139-147`、`screen_capturer_win.cc:44-62`：
  - Win11 24H2 以后：WGC，开 0 Hz；
  - 其他版本：DXGI 桌面复制，失败退回 GDI。
  - WebRTC 默认不开 DXGI（`desktop_capture_options.h:318`，`allow_directx_capturer_ = false`），打开它的是 Chrome 的 `content/public/browser/desktop_capture.cc`。这个文件不在这次检出里。**[推断]**
- **帧率 [已核实]**：按网页的 `getDisplayMedia` 约束（`dcd.cc:570-573`），再受 50% CPU 的限制。默认值在 Blink 里，没读到。
- **对我们**：Chrome 的 DXGI 路径和我们一样是不等待地问，靠外部节拍。区别是它的节拍器开着高精度定时器，我们没开。

## 12. 另一个发现：Chrome 在 Windows 上先用 D3D12 视频编码，MF 只是退路

- **[已核实]**：
  - 工厂函数先试 D3D12、再试 Media Foundation（`media/gpu/gpu_video_encode_accelerator_factory.cc:229-233`）；
  - D3D12 视频编码默认打开（`media/base/media_switches.cc:1610`）；
  - 第一个打开成功的胜出（`gpu_video_encode_accelerator_factory.cc:309-341`）。
- **D3D12 的 H.264 [已核实]**：恒定 QP 加 Chrome 的软件码控，桌面最大 QP 35（`d3d12_video_encode_h264_delegate.cc:669-689`）。驱动问题表里有对应的 Intel 条目（§7，id 459、463、467）。
- **对我们**：
  - D3D12 视频编码没有 MFT 的异步事件，也不用猜 `ICodecAPI` 的属性，逐帧 QP 是接口本身的功能。
  - 但它要求 Win11 和支持它的驱动。**[推断]**
- **建议**：以后做。先把 MF 路径按 §0 修好。做第二个 Windows 硬件后端时，先评估 D3D12。

## 13. 1.3 s 停顿：Chrome 和 WebRTC 给的线索（按可能性排，都是 **[推断]**）

| 候选 | 从哪来 | 新日志怎么分辨 | 对应修法 |
|---|---|---|---|
| 重开退避 | §9.3：我们退避到 2 s，WebRTC 500 ms | 那一秒有没有“重开”、有没有中断错误 | 桌面中断的退避上限改 500 ms |
| 采集线程被设备锁卡住 | §4：编码线程 `Map` 占着锁；WebRTC 用独立单线程设备 | “系统 问 N 次”为 0、“两次问最长隔”达到秒级 | §0 第 3 条 |
| 程序或合成器没出新画面 | W 文档 §2 | “合成器 合成 N 帧”为 0 | 和采集方式无关；用 WGC 对照（§10） |
| 不在控制台会话 | §9.3，WebRTC 注释 | 当时是不是从远程桌面断开过 | 以后在无人值守里处理 |

## 14. 没读到、待核实

- `content/public/browser/desktop_capture.cc`：Chrome 在这里打开 DXGI 采集。还有 Blink 的 `RTCVideoEncoder`：屏幕共享给的帧率、关键帧间隔、`require_low_delay`。
- crbug 417752242（AMD 软件码控）、1462315（并发使用纹理）、377749373（不收输入）这几个问题的正文。
- 微软 `timeBeginPeriod` 文档里 Win10 2004、Win11 对进程定时器精度的规定，和 `PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION` 的原文。
- Rust 标准库在 Windows 上 `Condvar::wait_timeout` 和 `thread::sleep` 的实现：前者是否受系统时钟步长限制，后者是否用高精度可等待计时器。
  本机没有 `rust-src`，可以在 Windows CI 上量一次：睡 1 ms、14 ms，看实际睡了多久。
