# Chrome 怎么让硬件编解码在各家显卡上都能用：和 PeerDesk 对照，列缺口

> 2026-12-05。读 Chromium 和 WebRTC 源码原文，对照 `mf-texture-v1` 工作区的代码。没有编译、没有在任何真机上跑。
> - Chromium 取自 `chromium.googlesource.com/chromium/src` 的 `refs/heads/main`，抓取时的提交是 `386667e1`。文中的行号是这份拷贝的行号，以后会漂移，找的时候搜引文。
> - WebRTC 取自 `webrtc.googlesource.com/src` 的 `refs/heads/main`。
> - 微软文档取自 learn.microsoft.com，GitHub 文档取自 docs.github.com。
> - 标注：**[核实]** 读过原文，文件和行号写在旁边；**[推断]** 没读到原文，从代码推出来的效果，落地前要拿真机数据核对。
> - 读不到的东西：Chrome 的 bug 号（crbug）全在 issues.chromium.org，要登录才能读正文，我读不到。所以每个 bug 号对应的"为什么"，只能引代码注释、提交信息或黑名单条目的描述。凡是我没读到原因的，写"原因未读到"。
> - 许可证：Chromium、WebRTC 是 BSD-3。以后要借代码（例如黑名单表），要在 `THIRD_PARTY_NOTICES.md` 里注明。这一步只分析。
> - 已有的相关文档：`docs/research/chrome-linux.md`（Linux 采集和 VA-API 对照，2026-11-29）。Linux 部分这里只补几句，细节看那份。

## 1. 结论

1. **Chrome 能在各家显卡上跑，靠的不是"写得通用"，而是三层东西叠在一起**：
   - 每个 vendor 都有的分支。Windows 编码器里 `DriverVendor` 在 `mfvea.cc` 里出现 16 处，另有工具文件里的若干处（NVIDIA、Intel、AMD、Qualcomm 各有自己的绕法）。
   - 按"厂商 + 驱动版本 + 系统版本"匹配的黑名单。`gpu_driver_bug_list.json` 共 226 条，其中和视频编解码、MF、D3D11 视频、零拷贝有关的有 62 条（含 ChromeOS 的，我用脚本按工作区名筛的，表见第 2.5 节）。
   - GPU 实机测试机。Chromium 的测试机配置里有 Intel UHD 630/770、NVIDIA GTX 1660、AMD RX 5500 XT/7600、780M/890M 核显，Windows 和 Linux 各一套。
2. **PeerDesk 的 Windows 硬件编码只在一台 Intel Quick Sync 上验证过，而且代码里没有任何"这是哪家显卡"的概念**：`mf.rs` 没读厂商号，没读驱动版本，没有黑名单。所以在 NVIDIA、AMD 上出问题时，我们既不会提前避开，也不知道出的是哪家的问题。
3. **在 NVIDIA/AMD/高通上最可能出问题的有 5 处**（排序依据：会不会无声地变差，能不能被现有兜底接住）：
   - 双显卡笔记本上选错显卡：我们用 `MFTEnumEx`，再用 `GetUINT64` 读 `MFT_ENUM_ADAPTER_LUID`。微软文档写这个属性是 LUID（8 字节块），Chrome 注释写 `MFTEnumEx` 在多显卡时不填它。读不到就退回默认显卡。
   - "质量模式 + 逐帧 QP"没有按厂商开关。这就是 Chrome 的"软件码控（SW BRC）"，Chrome 对 AMD、高通专门关掉了（黑名单 #448、#449）。
   - 没有厂商和驱动版本黑名单。我们的零拷贝路径（共享 NV12 纹理 + 键控互斥锁）正是 Chrome 黑名单里 NVIDIA（#185）、AMD（#219、#321）出过"颜色错、卡死"的那一类。
   - 我们要 Baseline 档次（接收端 OpenH264 只解 Constrained Baseline），Chrome 对"受约束 Baseline + NVIDIA"直接跳过这块 MFT（crbug 1088650）。我们没有运行时检查硬件编码器真的出了 Baseline 码流。
   - 场景属性 `DisplayRemoting` 我们对所有厂商都设；Chrome 只对 Intel 设，对高通设成别的（crbug 343757695，帧率和时间戳出问题）。另外没有最小/最大分辨率探测，窗口共享（小尺寸）在 NVIDIA（最小 146×50）、AMD（最小 128×128）上会直接打不开。
4. **有几处我们做得和 Chrome 一样或更严，不用改**：键控互斥锁只认 `S_OK`（比 Chrome 的封装还直接）、拷进自己的纹理再交（Chrome 同样为了不长时间占着锁）、拷贝目标的绑定标志（和 Chrome `InitializeD3DCopying` 一致）、`SetCurrentLength`（为高通）、失败后停用再试的状态机（比 WebRTC 的"一次失败就整场软件"更适合常驻被控端）。
5. **Windows 解码是我们和 Chrome 差得最远的地方**：我们用系统的 H.264 解码器 MFT（走 DXVA），解完 `Lock2D` 读回内存；Chrome 在 2023 年把这条路整个删了，换成直接调 `ID3D11VideoDecoder`，画面不下显卡。差距的代价没有数据，要先在 Windows 控制端量一次。
6. **需要 NVIDIA、AMD 的真机**。GitHub 有 Tesla T4 的 Windows 运行器（`windows_4_core_gpu`，每分钟 $0.102），可以用来第一次探路，但 GitHub 文档没写它能不能用 NVENC 和 D3D11 视频处理，要先跑一次探测任务确认（第 7 节）。AMD 和高通没有现成的云运行器，要买机器。

## 2. Chrome 的机制，附源码

### 2.1 Windows 编码：怎么找编码器、怎么选

**枚举：每块显卡各枚举一次，自己把 LUID 写进激活对象。** `media/gpu/windows/mf_video_encoder_util.cc`：

```cpp
// 225  // If MFTEnum2 is unavailable, this uses MFTEnumEx and doesn't fill any
// 226  // adapter information if there are more than one adapters.
// 335  for (UINT adapter_idx = 0; SUCCEEDED(factory->EnumAdapters(adapter_idx, &temp_adapter)); ...
// 347  attributes->SetBlob(MFT_ENUM_ADAPTER_LUID, reinterpret_cast<BYTE*>(&desc.AdapterLuid), sizeof(LUID))
// 356  mftenum2_func(MFT_CATEGORY_VIDEO_ENCODER, flags, &input_info, &output_info, attributes.Get(), &activates, &count);
// 383  activate->SetBlob(MFT_ENUM_ADAPTER_LUID, ..., sizeof(LUID));
```

- 标志是 `MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER`（319 行）。输入 NV12，输出按编码格式。
- `MFTEnum2` 不存在时（`GetMFTEnum2Function()` 是动态加载 `mfplat.dll`）退回 `MFTEnumEx`，只在系统里只有一块显卡时才补 LUID（295 行 `if (num_adapters == 1)`）。261 行跳过微软软件适配器（`VendorId == 0x1414 && DeviceId == 0x8c`）。
- 微软文档 [MFT_ENUM_ADAPTER_LUID]：数据类型 **LUID**，"Use this attribute when calling MFTEnum2"，要求 Windows 10 1703 以上。[MFTEnum2] 的 `pAttributes` 一栏：设了这个属性就必须同时给 `MFT_ENUM_FLAG_HARDWARE`，否则返回 `E_INVALIDARG`。[核实]

**识别厂商：读激活对象的 `MFT_ENUM_HARDWARE_VENDOR_ID_Attribute`。** 同文件 99-121 行：

```cpp
DriverVendor GetDriverVendor(IMFActivate* encoder) {
  ... encoder->GetAllocatedString(MFT_ENUM_HARDWARE_VENDOR_ID_Attribute, &vendor_id, &id_length);
  if (id_length != 8) return DriverVendor::kOther;   // Normal vendor ids have length 8.
  "VEN_10DE" -> kNvidia;  "VEN_1002" -> kAMD;  "VEN_8086 " -> kIntel;  "VEN_QCOM" -> kQualcomm
```

**挑哪块 MFT、要不要给它 D3D 设备。** `media_foundation_video_encode_accelerator_win.cc`（下面简称 `mfvea.cc`）：

```cpp
// 573-580  LUID mft_luid{0, 0}; activate_->GetBlob(MFT_ENUM_ADAPTER_LUID, ...);
//          if (out_size != sizeof(LUID) || mft_luid.HighPart != luid_.HighPart || mft_luid.LowPart != luid_.LowPart)
//            dxgi_resource_mapping_required_ = true;
// 757-773  if (!dxgi_resource_mapping_required_) {
//            // Only try to set the device manager for MFTs on the correct adapter.
//            // Don't rely on MFT rejecting the device manager.
//            hr = encoder_->ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, ...);
//          }
//          if (FAILED(hr)) { dxgi_resource_mapping_required_ = true;  // fallback to non-D3D11 encoding
```

意思：`luid_`（Chrome 想用的显卡，来自合成器所在的显卡）和 MFT 所在显卡对不上，就**不把 D3D 设备给 MFT**，输入走内存映射。注释特别说"不要指望 MFT 拒绝不对的设备管理器"。[核实]

**按厂商跳过某块 MFT。** `mfvea.cc` 1656-1666：

```cpp
// Skip NVIDIA GPU due to https://crbug.com/1088650 for constrained
// baseline profile H.264 encoding, and go to the next instance according to merit value.
if (codec_ == VideoCodec::kH264 && is_constrained_h264 && vendor == DriverVendor::kNvidia) { continue; }
```

**媒体类型。** 1739-1815 行：先设输出类型（H.264 档次用 `GetH264VProfile(profile, is_constrained_h264)`：Baseline 且受约束就是 `eAVEncH264VProfile_ConstrainedBase`，否则 `_Base`；`mf_video_encoder_util.cc` 64-77 行），再设输入类型（NV12）。`MF_MT_AVG_BITRATE` 为 0 就不设（"Setting MF_MT_AVG_BITRATE to zero will make some encoders upset"，1783 行）。尺寸要求偶数：`encoder_info_.requested_resolution_alignment = 2`（667 行，crbug 1275453）。

**颜色：新版本把颜色信息写进媒体类型。** 特性开关 `kMediaFoundationEncodeColorSpace` 默认开（`mf_video_encoder_switches.cc` 14 行）；`mfvea.cc` 105-124 行克隆媒体类型并设 `MF_MT_VIDEO_PRIMARIES`、`MF_MT_TRANSFER_FUNCTION`、`MF_MT_YUV_MATRIX`、`MF_MT_VIDEO_NOMINAL_RANGE`，颜色变了就排空重启（2139-2150 行）。

**能力探测：尺寸和帧率上限从 MFT 自己读，不写死。** `mf_video_encoder_util.cc` 407-520 行：

```cpp
// 478  uint32_t max_macroblocks_per_second = MFGetAttributeUINT32(attributes.Get(), MF_VIDEO_MAX_MB_PER_SEC, 0);
// 480  max_macroblocks_per_second &= 0x0fffffff;  // Only lower 28 bits are supported.
// 449  case kH264: max_level = eAVEncH264VLevel5_2;   // 探测前先设一个最高级别的输出类型
// 457  // The AMD AV1 HMFT rejects levels above 6.0 in the first SetOutputType() call on a new instance ...
```

- 最小分辨率按厂商写死（527-620 行，注释说是在多款显卡上实测、同一厂商内一致）。H.264：AMD 128×128（Ryzen 7 Pro 4750U、Ryzen 9 9950X、RX 6600），Intel 18×18（UHD 750、Arc A380 等），NVIDIA 146×50（RTX 3050、3070、4080），高通 96×96（Adreno 690、X1-85）。
- `mfvea.cc` 613-640 行：打开编码器后用上面的上限和最小值检查尺寸，"If the actual encoder can't handle the incoming resolution, we can simply reject it without hesitation"。
- 查询支持哪些配置的入口 `GetSupportedProfiles` 用的缓存在 `mf_video_encoder_shared_state.cc` 142-193 行（对第一块 MFT 激活一次、读上限、再 `ShutdownObject`）。

### 2.2 Windows 编码：D3D11 纹理怎么交

- **在 MFT 自己的设备上复制一张新纹理再交，不直接把别人的纹理交进去。** `mfvea.cc` 2776-2785 行：

  ```cpp
  // Even though no scaling is needed we still need to copy the texture to avoid concurrent usage
  // causing glitches (https://crbug.com/1462315). This is preferred over holding a keyed mutex for
  // the duration of the encode operation since that can take a significant amount of time and mutex
  // acquisitions (necessary even for read-only operations) are blocking.
  ```

- **复制目标的描述**（3419-3429 行 `InitializeD3DCopying`）：`DXGI_FORMAT_NV12`，`D3D11_USAGE_DEFAULT`，`BindFlags = D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET`，`MiscFlags = 0`。**它只建一张**（`copied_d3d11_texture_`，尺寸对就复用，3409-3415 行）。
- **键控互斥锁：键 0，等 100 ms，拿不到就报错。** 3331-3341 行、3462-3472 行：

  ```cpp
  constexpr int kMaxSyncTimeMs = 100;
  hr = AcquireKeyedMutexSync(keyed_mutex.Get(), 0, kMaxSyncTimeMs);
  // If the lock is not acquired, the D3D runtime will silently drop the subsequent CopySubresourceRegion
  // command, leaving the destination texture with uninitialized GPU memory. Compressing and outputting
  // this memory can lead to a GPU memory disclosure.
  if (FAILED(hr)) { ... return hr; }
  ```

  247-260 行的 `AcquireKeyedMutexSync` 把 `WAIT_TIMEOUT`、`WAIT_ABANDONED`（它们是正数，`FAILED()` 判不出来）转成错误码。[核实]
- **缓冲区长度：** 2792-2798 行，"Some encoder MFTs (e.g. Qualcomm) depend on the sample buffer having a valid current length"，`GetMaxLength` 后 `SetCurrentLength`。
- **内存帧也先上传成纹理**（2483-2531 行）。`BindFlags = D3D11_BIND_VIDEO_ENCODER`，"Encoder MFTs generally expect consistency, either all CPU frames or all textures"。两个厂商分支：
  - `workarounds_.dont_use_d3d11_initial_data`（Intel）：不用初始数据创建，先建空纹理再 `UpdateSubresource` 并 `Flush`。黑名单 #515，bug 591583380。
  - NVIDIA：用初始数据建纹理后要 `Flush`（2524-2530 行，"it may not 'see' the data unless the device is flushed"）。
- **`ProcessInput` 返回 `MF_E_NOTACCEPTING` 不算错**（2309-2314 行，crbug 377749373）：记下来，下一帧直接复用上一张样本。

### 2.3 Windows 编码：ICodecAPI 设置和厂商分支

`mfvea.cc` `SetEncoderModes()`（1950-2100 行）的顺序和内容：

| 设置 | Chrome 怎么设 | 行 |
|---|---|---|
| 码控模式 | 恒定码率时：有软件码控（`rate_ctrl_`）就用 `Quality`，否则 `CBR`；可变码率用 `PeakConstrainedVBR`。**设不上就整个初始化失败**（`RETURN_ON_HR_FAILURE`）。 | 1959-1986 |
| 平均码率 | 没软件码控时设 `CODECAPI_AVEncCommonMeanBitRate`。 | 2022-2033 |
| 自适应模式 | `IsModifiable(AVEncAdaptiveMode)` 为 S_OK 才设成 `eAVEncAdaptiveMode_Resolution`。 | 2047-2052 |
| 关键帧间隔 | `CODECAPI_AVEncMPVGOPSize = gop_length_`。 | 2054-2057 |
| 低延迟 | `IsModifiable(AVLowLatencyMode)` 为 S_OK 才设，值来自调用方的 `require_low_delay`。 | 2059-2065 |
| 场景 | **只在 Intel 且内容是屏幕时**设 `eAVScenarioInfo_DisplayRemoting`。TODO 写着"confirm it works on other vendors"（crbug 336592435）。 | 2067-2081 |
| 高通 | 场景设成 `eAVScenarioInfo_CameraRecord`（crbug 343757695，注释："DCHECK issues with frame-dropping and timestamps due to the AVScenarioInfo"）；B 帧数设 0（crbug 343748806）。 | 2083-2097 |
| Intel | H.264 和 HEVC 要显式设 `AVEncVideoTemporalLayerCount`，哪怕是 1（"Intel drivers want the layer count to be set explicitly"）。 | 1988-1999 |
| 清空 | Intel、高通：开编之前（尺寸变化后第一帧）发 `MFT_MESSAGE_COMMAND_FLUSH`。Intel 不发会报 0x80004005；高通不发会让 SPS/PPS 出问题。 | 1371-1385 |
| 关键帧 | Intel 和 NVIDIA 在多时间层下只认基础层上的关键帧请求，Chrome 往里塞假帧再丢掉输出（H.264 + 时间层）。屏幕共享不用时间层，我们不涉及。 | 883-905 |

**软件码控（SW BRC）和厂商**，`mfvea.cc` 1843-1948 行：

```cpp
// 1846  // Use SW BRC only in the case CBR encoding with number of temporal layers no more than 3.
// 1879  if (workarounds_.disable_h264_accelerator_sw_brc) {
// 1880    if ((vendor_ == DriverVendor::kAMD && FeatureList::IsEnabled(kMediaFoundationSWBRCForH264ForceAMDGPU)) ||
// 1883        (vendor_ == DriverVendor::kQualcomm && FeatureList::IsEnabled(kMediaFoundationSWBRCForH264ForceARMGPU))) {
// 1886      // Force using SW BRC on AMD and ARM platforms when the corresponding feature flags are enabled.
// 1888    } else {
// 1889      // Disable SW BRC for H264 HMFT on AMD and ARM.
// 1890      // More info: https://crbug.com/417752242 and https://crbug.com/390581539
// 1892      return;
```

- 软件码控开启时：码控模式设成 `Quality`，每帧用 `CODECAPI_AVEncVideoEncodeQP` 给 QP（2265-2280 行），同时 `MFSampleExtension_VideoEncodeQP` 写进样本。**这和 PeerDesk 的"质量模式 + 逐帧 QP"是同一个机制**。
- 黑名单 #448（高通 Windows，bug 390581539）、#449（AMD Windows，bug 417752242）：`disable_h264_accelerator_sw_brc`。强制打开的特性开关（`kMediaFoundationSWBRCForH264ForceARMGPU`、`...ForceAMDGPU`）默认关（`mf_video_encoder_switches.cc` 39-42 行）。原因未读到。
- 桌面内容的开关 `kMediaFoundationUseSWBRCForH264Desktop` 默认开（同文件 33 行）。最近一次提交（`d7c052b568`，2026-07-30）写着："enabled by default for the desktop source … The lowest allowed frame quality is limited to a maximum QP of 35. To better support low bandwidth conditions for desktop sources, HRD buffer fullness is capped and predictive buffer headroom estimation is used in delta frame dropping."（这条和我们"清晰度最后让步"的原则有可对照之处，QP 上限 35 值得量一下。）

**WebRTC 对"码控是否可信"的告知**：`mfvea.cc` 669-677 行 `has_trusted_rate_controller = false`，只有 Intel HEVC 例外（crbug 402910373）。用的是 `GetEncoderInfo` 返回值告诉上层，不是靠代码里藏着。

### 2.4 Windows 解码：为什么从 MFT 改成 D3D11 视频解码

**主要证据（提交信息，原文）：**

- `11bcb7013a`（2023-01-28，"Disable DXVAVideoDecodeAccelerator by default."）：

  > We've shipped D3D11VideoDecoder for many years now, all remaining cases where it's disabled are due to old drivers. With the removal of Windows 7 and 8.1 support, it's time to try and stop shipping the DXVA decoder and fully migrate to the VDAv2 D3D11VideoDecoder.
- `fe5f79e217`（2023-06-07）：删除 `DXVAVideoDecodeAccelerator`，"This code is no longer used on Windows following the elimination of DXVAVideoDecodeAccelerator"。
- `d6e1ad81d0`（2021-05-04，微软 Edge 的人提交）：DXVA 解码器在 `ProcessInput` 返回 `MF_E_NOTACCEPTING` 时无限循环，"`inputs_before_decode_` value has risen into the tens of millions"，导致浏览器界面卡死甚至内存耗尽；"The root cause is likely in the Media Foundation stack / store codec packs"。
- 为什么要换（设计动机）：**没有读到设计文档的原文**。从提交信息能确认的只有：Chrome 先上了 D3D11 路径、DXVA 只在旧驱动上兜底、等旧系统退役后才删。至于"为什么不继续用 MFT"，上面第三条给了一个具体的例子：MFT 路径出了问题（卡死）时，根因在 Media Foundation 栈里，应用没法插手。其余动机（比如 HDR、多种输出格式）我没读到原文，不写。

**现在的做法**（`media/mojo/services/gpu_mojo_media_client_win.cc` 51、119、133 行）：Windows 的视频解码器类型就是 `VideoDecoderType::kD3D11`；`gpu_workarounds_.disable_d3d11_video_decoder` 为真就不创建（`d3d_video_decoder.cc` 349-354 行，返回 `kUnsupportedConfig`）。

**解码输出怎么一直留在显卡上**：`d3d11_texture_selector.cc` 37-39 行 `SupportsZeroCopy()` 就是 `!workarounds.disable_dxgi_zero_copy_video`；69 行 `needs_texture_copy = !SupportsZeroCopy(workarounds)`。

- 能零拷贝：解码输出的 NV12 纹理直接绑定给合成器（"D3DVideoDecoder is binding textures"，203 行）。
- 不能零拷贝（被黑名单关掉，或者格式不同，194-199 行）：用视频处理器复制到一张新纹理（`D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET`，257-258 行），"D3DVideoDecoder is copying textures"。仍然在显卡上，只是多一次显卡内复制。
- 解码输出用共享句柄还是数组纹理，取决于 `use_single_texture`、`disable_d3d11_video_decoder_shared_handle`、`disable_decode_into_array_texture`（`d3d_video_decoder.cc` 277-295 行）。

**厂商怪癖（黑名单条目，id 对应 `gpu_driver_bug_list.json` 的 `id`，Windows）：**

| id | 厂商/驱动 | 做法 | bug |
|---|---|---|---|
| 328 | NVIDIA，驱动 < 451.48 | 关 D3D11 视频解码器（"due to crashes on NVIDIA on older drivers"） | 1041166 |
| 352 | Intel 设备 0x0166 | 关 D3D11 视频解码器 | 1038006 |
| 353 | Intel 设备 0x8a56，驱动 26–27 | 同上 | 1038006 |
| 354 | AMD 设备 0x98e4，驱动 24–27 | 同上 | 1126834 |
| 465 | Intel Iris 0x9a49、0x9a78，驱动 27.20.100.8439 | 同上（"elevated crash rate"） | 394698156 |
| 450 | Intel，驱动 32.0.101.6079–6971 | `disable_decode_into_array_texture`（"Video decoded into array texture may show artifacts"） | 425487302 |
| 507 | AMD（所有驱动） | `disable_d3d11_video_decoder_shared_handle`（"visual corruption on top rows"） | 402171652、577963606 |
| 388 | Intel 一批老设备 | 关 AV1、VP9 硬解（H.264 不受影响） | 822644、1187900 |
| 387 | AMD 一批老设备 | "Windows hardware decoding doesn't support a set of legacy AMD GPUs"（列表很长，没展开） | 原文有 |

### 2.5 黑名单机制和运行时探测

**机制**：`gpu/config/gpu_driver_bug_list.json`（数据，`entries` 数组）+ `gpu/config/gpu_workaround_list.txt`（工作区名字，135 行）。每条匹配 `os`（类型和版本）、`vendor_id`、`device_id`、`driver_version`（有 `op` 和 `schema`：`nvidia_driver`、`intel_driver`，不写 schema 的是 Windows 的 `a.b.c.d` 形式）、`gl_renderer` 等，命中的条目把 `features` 里的工作区置真。使用处在代码里直接读 `workarounds_.xxx`。

**我从 226 条里筛出的与视频编解码、MF、D3D11 视频、零拷贝相关的 Windows 条目**（`bl2.py` 脚本自动筛，下面是全部命中里和我们有关的；ChromeOS 条目没列）：

| id | 厂商 / 条件 | 工作区 | bug | 对我们的意思 |
|---|---|---|---|---|
| **337** | NVIDIA，驱动 ≤ 24.21.13.9858（约相当于 398.58，[推断]） | `disable_accelerated_h264_encode` "Disable hardware MFT H.264 encoder on older NVIDIA drivers" | 1058583、1263058 | 老 NVIDIA 驱动的 H.264 MFT 不能用。 |
| **185** | NVIDIA，驱动 < 21.21.13.7576 | `disable_dxgi_zero_copy_video` "Zero-copy NV12 video displays incorrect colors" | 635319 | 共享 NV12 纹理颜色错。 |
| **219** | AMD，驱动 < 23.20.826.5120 | `disable_dxgi_zero_copy_video` "hangs or displays incorrect colors on older AMD drivers" | 623029、1025427 | 共享 NV12 卡死或颜色错。 |
| **321** | AMD 设备 0x9870、0x9874、0x98E4，驱动 < 26.20.15000.37 | 同上 | 623029、1025427 | 同上，特定 APU。 |
| **339、340** | Intel，Win10，两段驱动范围 | `disable_dxgi_zero_copy_video` "Binding video decoder textures triggers crash" | 971952 | 零拷贝崩溃。 |
| **448** | 高通（vendor 0x4d4f4351）Windows | `disable_h264_accelerator_sw_brc` | 390581539 | 软件码控（逐帧 QP）关。 |
| **449** | AMD Windows，所有驱动 | `disable_h264_accelerator_sw_brc` | 417752242 | 同上。 |
| **481** | 高通 Windows | `disable_media_foundation_d3d_video_processing` | 443107135 | 高通上不让 MF 用 D3D 视频处理器。我们采集端的 BGRA→NV12 用的就是 `ID3D11VideoProcessor`。 |
| **427** | AMD 设备 0x694c（Kaby Lake G 的 Vega M），驱动 < 30.0.13025.1000 | `disable_media_foundation_frame_size_change` | 无 | 老 AMD 驱动在编码中途改尺寸有问题。 |
| **515** | Intel，所有驱动 | `dont_use_d3d11_initial_data` "Creating a texture with initial data is unreliable on Intel D3D11 drivers" | 591583380 | 带初始数据建纹理不可靠。 |
| **453、454** | NVIDIA，驱动 32.0.15.7500–7658、32.0.15.7216–7327 | `disable_nv12_upload` "NV12 upload (creating a texture with init data or using UpdateSubresource) fails" | 415086846、423655169、423663681 | 往 NV12 纹理上传像素失败；我们不上传，不受影响。 |
| **303** | Intel，驱动 ≤ 0.0.99.9999（`intel_driver` 模式） | `disable_nv12_dynamic_textures` "Dynamic texture map crashes on Intel drivers less than version 24" | 890227 | 我们不用动态纹理。 |
| **324** | AMD，所有驱动 | `disable_nv12_dynamic_textures` "dynamic textures fail to work on AMD GPUs" | 1029855、1050666 | 同上。 |
| **424** | AMD，驱动 < 31.0.21029.6002 | `disable_svc_encoding` "can't change bitrate in SVC mode" | 1439689 | 我们不用时间层。 |
| **429** | Intel，驱动 ≤ 21.20.16.4551 | `disable_d3d11_update_subresource1` | 344109884 | 我们不用 `UpdateSubresource1`。 |
| 70、86、87、92 | NVIDIA ≤ 8.17.12.6973、Matrox、AMD < 8.17.10.1070、Intel ≤ 9.18.0.0，Win10 以下 | `disable_d3d11` | 349929、395861、402134、363721 | 太老，不管。 |
| 372 | Intel | `check_ycbcr_studio_g22_left_p709_for_nv12_support` | 1103852 | 显示端的颜色空间检查，不涉及。 |
| D3D12 编码 457、459、461、462、468–470 | NVIDIA <32.0.15.7602、Intel 老驱动、AMD 全部、高通全部、Win < 26100.2033 | `disable_d3d12_h264_encoding`、`disable_d3d12_video_encoder` | 40275246、453890655 | Chrome 在 Windows 上现在**先试 D3D12 编码、再试 MF**（`gpu_video_encode_accelerator_factory.cc` 230-233 行：`CreateD3D12VEA`、`CreateMediaFoundationVEA`）。我们只用 MF。 |

**运行时探测**：见 2.1 的 `MF_VIDEO_MAX_MB_PER_SEC`（最大帧率 × 分辨率）、最小分辨率表、`IsFrameSizeAllowed`。没有用"试着编一帧"去探测；我们的 `self_test` 是 Chrome 没有的额外一层。

### 2.6 失败后怎么回退

**Chrome 的编码器（WebRTC 路径）**：

- 出错就回退，**不重试硬件**。`rtc_video_encoder.cc` 2005-2029 行 `NotifyErrorStatus`：

  ```cpp
  video_encoder_.reset();
  status_ = WEBRTC_VIDEO_CODEC_FALLBACK_SOFTWARE;
  async_init_event_.SetAndReset(WEBRTC_VIDEO_CODEC_FALLBACK_SOFTWARE);
  execute_software_fallback_.Run();
  ```

  同时记指标（`RecordEncoderStatusUMA`、`encoder_metrics_provider_->SetError(status)`，每次出错只计一次）。
- 初始化阶段几种情况直接返回 `WEBRTC_VIDEO_CODEC_FALLBACK_SOFTWARE`：尺寸奇数（2802-2808 行，"hardware H.264 encoder only supports even sized frames"）、低分辨率（`UseSoftwareForLowResolution`，681-706 行）、VEA 不支持所需的 SVC。
- WebRTC 的包装 `video_encoder_software_fallback_wrapper.cc`：`Encode` 返回 `FALLBACK_SOFTWARE` 时（403-440 行）初始化软件编码器，释放硬件（295-300 行），状态进 `kFallbackDueToFailure`；软件接管后**这一帧**起就用软件编。状态机四个状态（221-226 行）：`kUninitialized`、`kMainEncoderUsed`、`kFallbackDueToFailure`、`kForcedFallback`。没有任何"再试硬件"的转移，要等外面重新调 `InitEncode`。软件编码器收不下原生帧时转 I420 并缩放（412-437 行）。
- 告诉应用：返回码 + 编码器名字（解码器侧叫"A (fallback from: B)"，`video_decoder_software_fallback_wrapper.cc` 92 行）。

**Chrome 的解码器（WebRTC 路径）**：`video_decoder_software_fallback_wrapper.cc` 34 行 `kMaxConsequtiveHwErrors = 4`；196-215 行：只数**关键帧**上的一般错误（"generic errors can happen with hw decoder due to many arbitrary reasons. However, requesting a key-frame is supposed to fix the issue"），累计 4 次或硬解码器明确返回 `FALLBACK_SOFTWARE` 就初始化软件解码器并一直用。

## 3. macOS 和 Linux（简）

**macOS（VideoToolbox）**，`media/gpu/mac/vt_video_encode_accelerator_mac.mm`：

- 要硬件：`kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder = YES`（489-492 行）；创建后用 `kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder` 核对，读不出来时（"`using_hardware` might not get initialized even if `noErr` is returned", crbug 369540616）退回按 `EncoderID` 查已知硬件编码器列表（406-430 行）。
- 低延迟码控 `EnableLowLatencyRateControl` 只在硬件、需要低延迟、且 SVC 支持时开（525-529 行）。注释："trying to use `EnableLowLatencyRateControl` with the SW encoder leads to an initialization error"。
- **`DataRateLimits` 和低延迟码控不兼容**（1492-1497 行："it is NOT compatible with EnableLowLatencyRateControl even though this fact is not documented. Even in non low latency mode … tends to make the encoder undershoot set bitrate"）。我们的 `vt.rs` 785 行已经引用了这条注释。
- `RealTime` 设失败就报错（1794-1799 行），`AllowFrameReordering = false`（1801-1806 行），`MaxKeyFrameInterval = 7200` 和 `MaxKeyFrameIntervalDuration = 240`（"Limit keyframe output to 4 minutes, see https://crbug.com/658429", 1833-1847 行）。
- 零拷贝：输入是共享图像，`GetIOSurface()` 后 `WrapIOSurfaceInCVPixelBuffer` 包成像素缓冲区，没有就报"SharedImage is not IOSurface-backed"（779-795 行）。
- 厂商怪癖：带 T2 的 Intel Mac 上 HEVC 的 `hevc.ave` 偶发建出每帧都失败的会话（crbug 580153607），优先用 GPU 编码器（505-515 行）。H.264 没有这类条目。

**Linux（VA-API）**，`media/gpu/vaapi/vaapi_video_encode_accelerator.cc`：

- 383-391 行：Intel 的 i965、iHD 驱动在非 CQP 模式下不在片头写平均 QP，所以 `reports_average_qp = false`、`has_trusted_rate_controller = false`。
- 其余（低功耗入口、AMD 黑名单 0x1506、0x1586 等）见 `docs/research/chrome-linux.md`。Chrome 桌面 Linux 默认不用 VA-API 编码，要加 `--enable-features=AcceleratedVideoEncoder`（同一份文档第 1 节，[核实]）。
- Chrome 的 VA-API 编码选择和解码器共用同一个后端（`gpu_video_encode_accelerator_factory.cc` 204-222 行：按 `ActiveLinuxVideoDecoderType()` 选）。

## 4. 测试：Chromium 怎么在多家显卡上测

- **GPU 测试机**：`testing/buildbot/mixins.pyl` 里按"显卡 PCI 号-驱动版本"做 Swarming 维度，池名 `chromium.tests.gpu`。Windows 的有：
  - `win10_intel_uhd_630_stable`：`8086:9bc5-31.0.101.2127`
  - `win10_intel_uhd_770_stable`：`8086:4680-31.0.101.5333`
  - `win10_nvidia_gtx_1660_stable`：`10de:2184-32.0.16.1074`
  - `win11_amd_rx_5500_xt_stable`：`1002:7340-32.0.21037.1004`
  - `win11_amd_rx_7600_stable`：`1002:7480-32.0.12033.1030`
  - `win11_amd_780m_experimental`：`1002:1900-32.0.21025.10016`
  - `win11_amd_890m_experimental`：`1002:150e-32.0.21025.10016`

  Linux 有 Intel UHD 630/770、AMD RX 5500 XT/7600/780M/890M、NVIDIA GTX 1660/RTX 4070 Super；Mac 有 Mac mini（Intel 0x3e9b）和几款 AMD。我在 `waterfalls.pyl`、`mixins.pyl` 里没搜到高通（qcom、snapdragon）的 Windows 测试机维度，**这个结论只限于我读到的这两个文件**。
  **没有核实**哪些测试套件跑在这些机器上（`test_suites.pyl` 抓不下来，会话里没有拿到完整文件）。所以"`video_encode_accelerator_tests` 在 NVIDIA 机器上跑"这句我不能写成事实。
- **编码器测试**：`media/gpu/test/video_encode_accelerator_tests.cc`（1186 行）+ `video_encode_accelerator_perf_tests`，直接跑在编码器实现上，不用整个浏览器。文档 `docs/media/gpu/video_encoder_test_usage.md`：测试视频是 `bear_320x192_40frames.yuv.webm` 一类，附 `.json` 元数据。和 Windows 相关的用例：
  - `KeyFrameOnFirstFrameOfGOP`（432-460 行，仅 Windows）：GOP 到头时必须出关键帧。
  - `BitrateCheck`（578 行起）：算实际码率和目标的偏差，有容差。
  - `DesktopDropFrameCheck`、`CameraDropFrameCheck`（665-747 行，仅 Windows）：码控丢帧。
  - 码流验证（`media/gpu/test/video_encoder/bitstream_validator.cc`、`decoder_buffer_validator.cc`）：把编出来的码流解码回来对比。
- **一致性套件**：解码有 `video_decode_accelerator_tests`（文档 `video_decoder_test_usage.md`），用带 MD5 的参考码流。我们这边只测解码出来的画质，没有用标准码流。

**我们可以便宜地复用的**：

1. 黑名单 JSON 里的条目作为我们的初始表（见第 6 节 G1）。BSD-3，注明出处。
2. 测试用例的**思路**（不是代码）：GOP 关键帧、码率偏差、丢帧、码流验证。`hw_quality` 里已有类似测量；缺的是"按厂商分组的验收表"。
3. 测试机配置清单：直接照 Chrome 的"PCI 号 + 驱动版本"做我们的矩阵（第 7 节）。

## 5. 对照：Chrome 的每个机制，我们有没有

下面每行写 Chrome 的做法、我们的做法（文件和行号）、差在哪、怎么改、优先级。
优先级：**P0** 在 NVIDIA/AMD/双显卡上很可能出错或无声变差；**P1** 某个厂商/场景会出问题，有绕法；**P2** 体验和成本；**P3** 小毛病。

### 5.1 缺口表

| # | Chrome | 我们 | 差距 | 建议改法 | 优先级 |
|---|---|---|---|---|---|
| G1 | 每块显卡一次 `MFTEnum2`，用 `SetBlob(MFT_ENUM_ADAPTER_LUID)` 写进激活对象；退回 `MFTEnumEx` 时只在单显卡时补 LUID（`mf_video_encoder_util.cc` 225-304、306-391）。LUID 对不上就不给 MFT 设备（`mfvea.cc` 573-580、757-773）。 | `MfEncoder::enumerate` 只调 `MFTEnumEx`（`mf.rs:647`）；`d3d_manager` 用 `activate.GetUINT64(&MFT_ENUM_ADAPTER_LUID)` 取 LUID（`mf.rs:360`）。取不到（微软文档写数据类型是 LUID 块，Chrome 注释写 `MFTEnumEx` 多显卡时不填）就 `adapter = None`，`d3d_device(None)` 用 `D3D_DRIVER_TYPE_HARDWARE`（默认显卡）建设备（`mf.rs:367-385`）。打开不知道采集在哪块显卡上：`HardwareOpener` 只有 `(w, h, fps, bps)`（`lib.rs:727`）。`texture_input` 比的是采集和**我们建的设备**的 LUID（`lib.rs:507-535`），不比 MFT 的显卡。 | 双显卡笔记本（Intel 核显 + NVIDIA/AMD 独显，常见）：MFT 的显卡和我们建的设备可能不是同一块。我们没有"MFT 在哪块卡"的信息，也没有告知机制。后果 [推断]：要么 `SET_D3D_MANAGER` 失败退回内存路径（每帧读回，P0 的延迟收益没了），要么 MFT 接受了别的显卡的纹理，第一次 `ProcessInput` 才出错，经 `texture_gate` 停用再试。单显卡机器（我们验证过的那台）不受影响，所以没暴露。 | ① 打开前先枚举 DXGI 适配器；先在**采集所在显卡**上 `MFTEnum2`；没有再枚举其它显卡。② 用 `SetBlob/GetBlob`，LUID 不匹配就不设 D3D 管理器（照 Chrome）。③ `HardwareOpener` 加 `capture_luid: Option<u64>` 参数。④ 日志写"MFT 在哪块显卡、采集在哪块显卡"。⑤ 单测：用假适配器列表测选择逻辑。 | **P0** |
| G2 | 读 `MFT_ENUM_HARDWARE_VENDOR_ID_Attribute`，分 NVIDIA/AMD/Intel/高通（`mf_video_encoder_util.cc` 99-121）。20 多处分支用它。 | `mf.rs` 里没有读厂商号，也没读驱动版本（`grep VENDOR_ID` 无结果）。日志只有 MFT 友好名（`mf.rs:710-722`）。 | 没有任何"哪家显卡"的信息，下面 G3–G8 都没法做。用户反馈"硬件编码卡了"，我们也说不出是哪家。 | `open_one` 读厂商号 + 显卡驱动版本（`IDXGIAdapter::CheckInterfaceSupport(IDXGIDevice)` 的 UMD 版本，Chrome 黑名单里 Windows 的 `driver_version` 就是这个形式）。写进 `describe()` 和日志；`hw-check` 输出。 | **P0**（别的都依赖它） |
| G3 | 黑名单：厂商 + 驱动版本 + 系统版本匹配，命中后关功能（NVIDIA ≤24.21.13.9858 关 H.264 MFT #337；NVIDIA <21.21.13.7576、AMD <23.20.826.5120 关 DXGI 零拷贝 #185、#219、#321；Intel 不用初始数据 #515；等）。 | 没有。有运行时兜底：`self_test` 试编一帧黑画面（`mf.rs:673-692`，**只试内存路径**）；`texture_gate` 在第一次交纹理失败后停用（`texture_gate.rs`）；`share_off` 建共享纹理失败后整进程不再共享（`wingpu.rs:56-65`）。 | 兜底只接得住"报错"。Chrome 黑名单里 #185、#219 的症状是**颜色错、卡死**（"displays incorrect colors"、"hangs"），不报错：我们的零拷贝路径（共享 NV12 + 键控互斥锁 + 另一台设备打开，`wingpu.rs:331-358`、`mf.rs:247-296`）正好是这一类。卡死只能靠 `STALL`（2 秒，`mf.rs:96`）发现；颜色错没有任何检测。 | 做一张小表：`{vendor, device?, driver_range, feature: Texture|Hw|Qp|Scenario…, why, chrome_ref}`；数据先从第 2.5 节抄。命中的功能直接关，日志写原因。再留 `PEERDESK_HW_FORCE=1` 给复现问题用。**零拷贝路径要在 `self_test` 里也过一遍**：用 `wingpu` 合成一张已知颜色的共享 NV12，经 `copy_shared` 交给编码器，解码回来比 PSNR，颜色错就关。 | **P0** |
| G4 | 软件码控（质量模式 + 逐帧 QP）：AMD（#449）、高通（#448）关掉；其余厂商默认开。 | 只要 `IsSupported(AVEncVideoEncodeQP)` 成功就设质量模式和逐帧 QP，不分厂商（`mf.rs:784-795`）。有一层结果核对：码流里读到的片 QP 和要的差超 `HW_QP_TOLERANCE`（3），连续 `HW_QP_MISS_LIMIT`（5）帧就放弃（`lib.rs:64-67`、`1940`）。 | 在 AMD、高通上，Chrome 明确关掉这条路（原因未读到，bug 417752242、390581539）。我们的核对只对"QP 对不上"有用，对"QP 对得上但画面别的毛病（卡顿、码率乱、丢帧）"没有用。AMD 市场占比大，这一条决定"清晰度最后让步"在 AMD 上能不能成立。 | AMD、高通先走 CBR + 缓冲（我们已有的"恒定码率"分支，`mf.rs:796-805`）直到有真机数据；在 `hw_quality` 里加"QP 模式 vs CBR"并排量（场景 A/B/C 已有），数据说话再放开。加开关 `PEERDESK_HW_QP=0/1`（`qp_mode_disabled()` 已有，`mf.rs:123`）。 | **P0** |
| G5 | 档次：受约束的 Baseline + NVIDIA → 跳过这块 MFT（`mfvea.cc` 1659-1666，crbug 1088650，原因未读到）；`GetH264VProfile` 区分 `ConstrainedBase`/`Base`（`mf_video_encoder_util.cc` 64-77）。 | 要 `eAVEncH264VProfile_Base`（`mf.rs:835`），因为接收端 OpenH264 的解码器只写了 Constrained Baseline（OpenH264 README 第 27 行："Constrained Baseline Profile up to Level 5.2"，[核实]；`mf.rs` 顶部注释同样）。运行时没有检查硬件编码器真的出了 Baseline 码流（只有单元测试读 SPS：`lib.rs:4259`、`4383`、`4964-4985`，测试里跑一次）。 | 有的 MFT 对"要求 Baseline"会返回别的档次（CABAC、Main）而不报错 [推断，没有 NVIDIA 数据]。出了 Main/High 码流，OpenH264 解不出，**控制端黑屏或花屏，被控端不知道**。 | 编码器出第一个 IDR 后读 SPS（`profile_idc`、`constraint_set*`）；不是受约束 Baseline 就当作"这块编码器不合格"：关掉并写日志，退回软件。或者在 Windows/macOS 控制端用硬件解码时允许 Main（需要两端协商，别先做）。 | **P0**（NVIDIA 上） |
| G6 | 场景属性：只在 Intel + 屏幕内容时设 `DisplayRemoting`（TODO 说其它厂商没确认）；高通设 `CameraRecord`（crbug 343757695）；高通 B 帧设 0（crbug 343748806）。 | 所有厂商都设 `DisplayRemoting`（`mf.rs:817-821`），注释写"Sunshine 给高通的 Media Foundation 编码器也这么设"。B 帧所有厂商都设 0（`mf.rs:806-810`，比 Chrome 宽，没问题）。 | 高通上：Chrome 说 `DisplayRemoting` 引起帧丢弃和时间戳的断言，Sunshine 的做法和这个冲突，我们没验证过哪个对。设失败只写日志不报错（`set` 闭包返回 bool，`mf.rs:757-770`），但"设上了却出问题"没人发现。 | 高通：按 Chrome 设 `CameraRecord`，等真机再评估；NVIDIA、AMD：先不设 `DisplayRemoting`，真机上对比（`hw_quality` 加一个开关）。**不要因为 Chrome 只在 Intel 设就删掉我们在 Intel 上的收益**：Intel 保持。 | P1 |
| G7 | 能力探测：`MF_VIDEO_MAX_MB_PER_SEC` 算最大帧率×分辨率；各厂商最小分辨率（NVIDIA 146×50、AMD 128×128、高通 96×96、Intel 18×18）；打开后检查尺寸，超出就拒绝（`mfvea.cc` 613-640）。 | 没探测。打开就按桌面尺寸 `(w, h, fps)` 试（`lib.rs:1225-1250` 的 `hardware_ready`），失败就整体退回 OpenH264，不降尺寸也不降帧率。窗口共享（`docs/research/R-window-mode.md`）会出小尺寸。 | ① 小窗口在 NVIDIA（宽 < 146 或高 < 50）、AMD（< 128）上打不开，退回软件，没人知道为什么。② 大屏（如 5120×2880@60，MB/s = 320×180×60 = 3.46M，超过 H.264 Level 5.2 的 2.07M，[推断]）没有"先降帧率再放弃硬件"。2240×1400@60 = 140×88×60 = 0.74M，没有问题。 | 读 `MF_VIDEO_MAX_MB_PER_SEC`，写进日志；超过上限时先降帧率，再降尺寸，最后才回软件（符合 CLAUDE.md "降级顺序是画质 → 帧率 → 分辨率"）；小于厂商最小尺寸时给编码器补边（宽高垫到最小值，接收端裁剪），或直接用软件并说明原因。 | P1 |
| G8 | 颜色：把 primaries/transfer/matrix/range 写进输入和输出媒体类型（`mfvea.cc` 105-124、2139-2150；开关默认开）。 | 不设。采集端 GPU 转换：BGRA 全范围 sRGB → NV12 BT.601 有限范围（`wingpu.rs:8`、`179-183`）；`mf.rs` 里没有 `MF_MT_YUV_MATRIX` / `MF_MT_VIDEO_NOMINAL_RANGE`（`grep` 无结果）。 | 编码器没被告知输入的矩阵和范围，写进码流 VUI 的是各家的默认值。接收端 OpenH264 解码后我们按什么矩阵转 RGB？如果解码端按"高清用 709"，而 NVIDIA 默认写 709 或不写，会出现**整体偏色**（文字颜色、深浅）。Intel 上没偏，只证明 Intel 的默认和我们的假设一致。 [推断，需要 NVIDIA/AMD 数据] | 在输入、输出媒体类型上显式写 `MF_MT_YUV_MATRIX = BT601`、`MF_MT_VIDEO_NOMINAL_RANGE = 16-235`、primaries、transfer（和 `wingpu.rs` 的输出色彩空间一致）；`hw_quality` 加"纯色块 + 渐变"的颜色往返检查，各厂商各跑一次。 | P1 |
| G9 | 键控互斥锁：键 0，100 ms；失败（含超时、废弃）当错误（`mfvea.cc` 247-260、3331-3341、3462-3472）。 | 一样，更直接：调虚表里的 `AcquireSync`，只认 `S_OK`（`mf.rs:180-197`、`wingpu.rs:69-80`）。采集端新建共享纹理时就拿着锁，转换完放开（`wingpu.rs:355-358`、`300-312`）。 | 无。"只认 S_OK"这个假设是对的：没拿到锁时 D3D 会无声丢掉后面的命令。**没有厂商会让 `AcquireSync` 在正常情况下返回别的成功码**，这里不是 Intel 独有的假设。 | 不改。 | — |
| G10 | 复制目标：NV12，`SHADER_RESOURCE \| RENDER_TARGET`，`DEFAULT`，不共享（`mfvea.cc` 3419-3429）。 | `nv12_texture` 同样的标志（`mf.rs:298-323`）。但**每帧新建一张**（`mf.rs:270`），Chrome 复用一张（`copied_d3d11_texture_`）。 | 标志一致，没有厂商问题。每帧新建是我们为"编码器可能还拿着上一张"（`mf.rs` 注释）选的；Chrome 复用一张是靠"编码器用完才会取下一次输入"。每帧建 2240×1400 NV12 的开销没量过（"texture 路径 prep 0.58 ms"已经包含）。 | 不用改；量一下纹理池能省多少再说。 | P3 |
| G11 | 采集端共享纹理：Chrome 的解码输出共享纹理用 NT 句柄（`d3d_video_decoder.cc` 277-295 行）。 | `shared_texture`：NV12，`BIND_RENDER_TARGET`，`SHARED_NTHANDLE \| SHARED_KEYEDMUTEX`，`CreateSharedHandle` 给读写权限（`wingpu.rs:331-358`）。建失败整进程不再共享（`wingpu.rs:56-65`，`OnceLock`）。 | 建不了共享 NV12 纹理在 NVIDIA/AMD 上可能发生（NV12 + 键控互斥锁 + NT 句柄的组合，不是所有驱动都认 [推断]）。我们的处理是**永久**读回（同一个进程里不再试），和 `texture_gate` 的"失败后 30 秒再试、最多 3 次"不一致。 | 要么把 `share_off` 也并进 `TextureGate`（统一规则），要么写明为什么这一步不会"一时失败"（建纹理失败多半是驱动不支持，不会自己好，那就是合理的；要补一句注释和数据）。 | P2 |
| G12 | 输入表示：编码器要的输入长度，`SetCurrentLength(GetMaxLength)`（高通，`mfvea.cc` 2792-2798）。 | 一样（`mf.rs:1167-1173`），注释也引用了 Chrome。 | 无。 | — | — |
| G13 | `MFT_MESSAGE_COMMAND_FLUSH`：Intel、高通在尺寸变化后第一帧前发，否则 Intel 报 0x80004005、高通 SPS/PPS 错（`mfvea.cc` 1371-1385）。 | 尺寸变了就整个编码器重开（`lib.rs:1236-1250` 的 `reopen`），不在同一个 MFT 实例上改尺寸，不用发 FLUSH。 | 无，更保守。代价是重开多一次 `self_test`。 | 不改。 | — |
| G14 | 码控模式设不上 → 初始化失败（`mfvea.cc` 1985-1986，`RETURN_ON_HR_FAILURE`）。 | 设不上只记日志（`mf.rs:757-770` 的 `set`），继续用编码器的默认码控。 | 编码器默认码控可能是 VBR 或别的，**码率会不守预算**：2026-11-29 Quick Sync 的教训就是"码控卡在它自己的码控上"（`H-hw-encoder-quality.md`）。这时没有任何检查报警。 | 码控模式设不上时在日志和详情面板里标出来；再加一个"实际码率/预算"的运行时监控（我们已有每帧字节数），连续超出就按 `HW_QP_MISS_LIMIT` 的思路处理。 | P2 |
| G15 | 回退：WebRTC 一次出错就整场软件，不再试（`rtc_video_encoder.cc` 2005-2029；`video_encoder_software_fallback_wrapper.cc` 295-306，没有"回硬件"的转移）。解码：关键帧上连续 4 次错才回退（`video_decoder_software_fallback_wrapper.cc` 34、196-215）。 | 编码：出错后改软件，`HW_RETRY_AFTER` 30 秒后再试，最多 `HW_RETRY_MAX` 3 次，之后不再试（`lib.rs:74-76`、`1148-1170`、`1225-1236`）；纹理路径同样规则（`texture_gate.rs:18-20`）。每次转移写日志，原因写进 `soft_reason`，详情面板显示（`lib.rs:1135-1140`）。解码：硬解出错一次就改 OpenH264，不再换回（`lib.rs:418-420`、`453-457`）。 | 编码：和 Chrome 不同，**有理由**（被控端常驻几周，驱动重置、睡眠唤醒会让一帧失败，WebRTC 的会话几分钟到几小时）。我们更好，保留。解码：我们一次错就永久回软件，比 Chrome 的"4 次关键帧错"激进。一次花屏（丢包后没有关键帧）就把硬解弃了，可能不合理 [推断]。 | 解码回退照 Chrome：只数关键帧上的错，连续 N 次才回退；解码出错先请求关键帧再判。 | P2 |
| G16 | 把"为什么回退"报给应用：返回码 + 实现名带"fallback from"，WebRTC 统计里能看到。 | 有：`soft_reason` 显示在详情面板，日志有原因（`lib.rs:1135-1140`）。 | 相当。我们没有厂商和驱动版本可以放进去（见 G2）。 | G2 做了之后把厂商、驱动版本、MFT 名字一起放进详情面板。 | P2 |
| G17 | Windows 解码：直接用 `ID3D11VideoDecoder`（`d3d_video_decoder.cc`），输出纹理留在显卡上，绑定给合成器，或用视频处理器复制（`d3d11_texture_selector.cc`）；DXVA/MFT 解码器 2023 年删除（提交 `fe5f79e217`）。 | 用系统 H.264 解码器 MFT（`CLSID_MSH264DecoderMFT`），给它 D3D11 管理器，用默认显卡的设备（`d3d_device(None)`，`mf.rs:1592-1606`）；每帧 `Lock2D` 读回内存成 NV12（`mf.rs:1803-1850`）。系统解码器只对"和 Main 兼容"的码流用显卡，否则悄悄用 CPU（`lib.rs:4964`）。 | ① 路线不同：Chrome 提交信息写它们自己出过 `MF_E_NOTACCEPTING` 无限循环（Edge 报告，根因在 Media Foundation 栈）。我们 `ProcessInput` 出错立刻返回（`mf.rs:1746`），不会死循环。② 画面每帧读回内存（macOS 上同类问题见 `M-mac-decode.md`，我没读它，不引用结论），2240×1400 的 NV12 约 4.7 MB，读回成本没量。③ 默认显卡建设备，双显卡笔记本上可能不是显示用的那块 [推断]。④ Chrome 黑名单里有 D3D11 解码的厂商怪癖（#328 NVIDIA <451.48 崩溃，#352–354、#465 Intel/AMD 特定设备，#450 Intel 数组纹理花屏，#507 AMD 共享句柄顶部几行花屏）：我们走系统 MFT，驱动同一份，**这些条目可能也影响我们** [推断，需要真机]。 | 先量：Windows 控制端 `decode_nv12` 的耗时拆成"解码"和"读回"，各厂商各一次。读回超过预算再考虑直接用 `ID3D11VideoDecoder`（工作量大，不要先做）。解码端也读厂商和驱动版本，套上第 G3 的黑名单（解码功能关了就用 OpenH264）。 | P2（先量） |
| G18 | 回退触发的"每次转移写指标" | 我们不收集用户数据，只有本机日志（CLAUDE.md "AI 网络预估：不收集用户数据"）。 | 不同，**有理由**。但要让"哪家显卡出了问题"能回到我们手里：用户主动导出的 `hw-check` 报告（见第 7 节）。 | 做 `peerdesk hw-check --json`（只含 GPU 型号、驱动版本、MFT 名、各属性支持情况、自检结果，不含用户内容），贴在 issue 里。 | P1 |
| G19 | D3D12 视频编码（`CreateD3D12VEA` 排在 MF 前面，`gpu_video_encode_accelerator_factory.cc` 230-233）。 | 只有 MF。 | Chrome 自己对 D3D12 编码也有一串厂商黑名单（#457、#459、#461、#462、#468–470）。短期不需要。 | 不做；记下来作为以后"MFT 在某厂商上不行时"的备选。 | P3 |

### 5.2 我们的 macOS 和 Linux 对照（简）

| Chrome | 我们 | 差距 |
|---|---|---|
| VT：要硬件（`Require...=YES`），建好后核对 `UsingHardwareAcceleratedVideoEncoder`，读不出就查已知编码器 ID（`vt_video_encode_accelerator_mac.mm` 406-430、489-497） | `vt.rs:648` 要硬件；没有建好后的核对 | `Require=YES` 时硬件不可用会直接建失败，所以核对只是多一层保险。P3 |
| VT：`RealTime`、关帧重排、低延迟码控、不设 `DataRateLimits`（低延迟下）（1492-1497、1794-1806） | `vt.rs:696-785` 同样，注释引用了 Chrome | 一致。 |
| VT：IOSurface 包成 `CVPixelBuffer`（779-795） | 采集交 `CVPixelBuffer`，`GpuInput::AsIs`（`lib.rs:487-492`） | 一致。 |
| VA-API：Intel i965/iHD 非 CQP 模式下片头没有平均 QP，`has_trusted_rate_controller=false`（`vaapi_video_encode_accelerator.cc` 383-391） | `vaapi.rs` 用 CBR，`gpu.rs` 只按 PCI 厂商号选 Intel、AMD，不分 i965/iHD | 见 `chrome-linux.md`（那份已列了 5 件事，这里不重复）。我们读不到片 QP 就无法核对逐帧 QP；这和 G4 同一类。 |

## 6. 推荐的修复顺序

1. **G2：先读厂商号和驱动版本，写进日志和 `hw-check`。** 半天。没有这一步，后面都没法做，也没法在真机出问题时知道是哪家。
2. **G1：按采集所在显卡枚举、用 `MFTEnum2` 和 `SetBlob/GetBlob`。** 1–2 天。双显卡笔记本是常见配置，这一步错了，零拷贝的收益在最常见的"有独显的笔记本"上拿不到。单测可以用假的适配器列表在 Linux 上做。
3. **G3、G4、G5：黑名单表 + 厂商分支 + 运行时 SPS 检查。** 2–3 天。先把第 2.5 节的条目抄成数据表，只启用明确对应我们功能的几条（#337、#185、#219、#321、#448、#449、#481、#515），再加 SPS 检查和"零拷贝路径的颜色自检"。
4. **G14、G6、G7、G8：在真机上量了再改。** 属性设置、场景、尺寸探测、颜色类型。
5. **G17：先量 Windows 解码读回的耗时，再决定要不要换路线。**

每一步改完，前后对比的指标：`hw_quality` 的 prep、prep+encode、PSNR（整幅 + 边缘）、实际码率/预算、QP 对得上的帧比例；以及新增的"颜色往返"和"SPS 档次"。基线是已有的 Intel Quick Sync 数字：读回路径 prep 6.65 ms、prep+encode 18.3 ms；纹理路径 prep 0.58 ms、prep+encode 10.4 ms；2240×1400。**这些改动必须保证 Intel 的数字不退步**（CLAUDE.md "已经证明没问题的部分不许动"）。

## 7. 没有 NVIDIA 和 AMD 真机时的测试计划

### 7.1 GitHub 的 GPU 运行器能不能跑 `hw_quality`

**GitHub 文档写了什么**（docs.github.com，2026-12-05 读）：

- [Larger runners reference]：GPU 运行器规格 4 vCPU、1 块 **Tesla T4**、28 GB 内存、16 GB 显存、176 GB 硬盘，系统 Ubuntu 和 Windows。
- [Actions runner pricing]：`linux_4_core_gpu` **$0.052/分钟**，`windows_4_core_gpu` **$0.102/分钟**。
- 只对 GitHub Team 或 Enterprise Cloud 的组织开放（"larger runners … are only available for organizations and enterprises using the GitHub Team or GitHub Enterprise Cloud plans"），**公开仓库也不免费**（"Larger runners are not free for public repositories"）。
- **文档没写**：GPU 驱动版本、是不是装了 NVENC、DirectX/D3D11 的视频处理器能不能用（"display or graphics support, including D3D/DirectX or NVENC" 页面没提）。

**所以"能不能跑"只能这样答：**

| 问题 | 答案 |
|---|---|
| T4 本身有没有 H.264 硬编码 | 有，T4 是 Turing 架构，带 NVENC [推断，不是 GitHub 文档写的，是对显卡的了解；落地前要在运行器上确认] |
| 运行器里 Windows 的 MFT 能不能枚举到 NVIDIA 的 H.264 编码器 | **不知道**。云虚拟机里的 T4 常见是计算专用（TCC）驱动或 vGPU 驱动，不一定注册 Media Foundation 的编码 MFT，也不一定有 D3D11 视频处理器 [推断] |
| `hw_quality` 要不要桌面 | 不要。它用合成的画面，不抓屏（`crates/e2e/tests/hw_quality.rs` 文件头；纹理路径用 `wingpu.rs` 里的合成源，`SyntheticGpu`，`wingpu.rs:503-549`）。要的是 D3D11 设备和硬件 MFT |
| 能跑的前提 | ① Windows 运行器上 `MFTEnumEx(HARDWARE)` 能找到 H.264 编码器；② `D3D11CreateDevice` 带 `VIDEO_SUPPORT`（`mf.rs:378-386`）成功；③ `ID3D11VideoProcessor` 支持 BGRA 输入、NV12 输出（`wingpu.rs:140-160` 会检查，不支持就返回原因） |
| 费用 | Windows GPU 每分钟 $0.102。`qsv-run` 在办公室那台机器上的超时是 20 分钟（`ci.yml:125`）。**按 20 分钟的上限算，一次 ≤ $2.04**；实际时长要先跑一次量出来再算。再加一个 `windows-latest` 编译任务（`qsv-build`，已有）。假设一周跑 5 次、每次 10 分钟，≈ $5/周。（这是估算，不是文档数字） |
| 谁能用 | 要把仓库挂在 Team 或 Enterprise Cloud 组织下，目前不知道我们是不是；**这一条要产品负责人确认** |

**建议先做的探测任务**（不是测试，只是确认运行器里有什么，成本一两分钟）：新增一个手动触发的 job，`runs-on: windows_4_core_gpu`（要先在组织里建这个运行器），跑 `peerdesk hw-check`（已有，`lib.rs:185 hardware_report`）并上传输出。输出里要有：DXGI 适配器列表（厂商号、驱动版本）、`MFTEnumEx` 结果、`codec_api_report`。**如果枚举不到硬件 MFT，就不用继续了，T4 运行器对我们没用**，改走 7.2。

### 7.2 分阶段计划

**阶段 0：不要任何显卡（现在就能做，在 Linux CI 上）**
- 把厂商识别、黑名单匹配、适配器选择、尺寸探测写成纯逻辑（不调 Windows 接口），用假数据做单元测试：Chrome 的 `d3d11_texture_selector_unittest.cc`、`supported_profile_helpers_unittest.cc` 同样是这么做的（文件在 `media/gpu/windows/`）。
- 覆盖率门槛 99% 对这部分适用，因为它们不是系统胶水。

**阶段 1：让真实用户帮忙收数据（不收用户内容）**
- `peerdesk hw-check --json`：GPU 型号、PCI 号、驱动版本、MFT 名和 CLSID、`MF_VIDEO_MAX_MB_PER_SEC`、`codec_api_report`、`self_test` 结果、SPS 档次、纹理路径自检。用户主动贴在 issue 里，不上报。
- 在 README 里请有 NVIDIA、AMD、骁龙笔记本的测试者各跑一次，写明目的。一台机器出一份，比我们猜 20 个怪癖都强。

**阶段 2：GitHub T4（如果探测通过）**
- 手动触发的 `[t4]` 标记（和 `[qsv]` 同样的写法，`ci.yml:100-135`），跑 `hw_quality -- --ignored`，并保存逐帧 CSV（`PEERDESK_HWQ_CSV`）。
- 对比项：QP 对得上的比例（G4）、SPS 档次（G5）、颜色往返（G8）、纹理路径是否成功（G1、G3）。
- T4 是 NVIDIA 数据的**第一份**，但它是数据中心卡、驱动路径和 GeForce 不同 [推断]，不能当作"NVIDIA 通过"。

**阶段 3：买机器（AMD 和骁龙没有云运行器）**
- 照 Chrome 的测试机配置（`mixins.pyl`）选型号，驱动版本也记下：
  - NVIDIA：GTX 1660（`10de:2184`，Chrome 用的），最好再加一块新的（RTX 30/40，Chrome 黑名单里 NVIDIA 驱动的坑集中在 7500–7658 这一段）。
  - AMD：RX 5500 XT 或 RX 6600/7600（`1002:7340`、`1002:7480`），再加一台 780M 核显的小主机（`1002:1900`，Ryzen 7 8700G/7840U 一类，正是"Mac mini 替代品"人群会买的）。
  - 骁龙：一台 Snapdragon X（Adreno X1），Windows on ARM。
  - 双显卡笔记本：Intel 核显 + NVIDIA 独显，验 G1。
- 云上租的 AMD GPU Windows 机器（Azure NVv4、AWS g4ad 一类）我没有核实它们能不能用 AMD 的 H.264 MFT，**不要凭印象采购**，先租一小时跑阶段 1 的 `hw-check`。
- 每台装成自托管运行器（像办公室那台）：默认只在提交信息带 `[qsv]` 一类标记时跑，公开仓库只跑自己推送（`ci.yml` 里的安全说明已经写了）。

**每个厂商的验收表**（每台机器都填，数字写进 `docs/research/H-hw-encoder-quality.md` 一类文档，只升不降）：

| 项 | 门槛 / 内容 |
|---|---|
| 枚举 | 找到哪块 MFT，厂商号，驱动版本，在哪块显卡 |
| 自检 | `self_test` 通过；SPS 是受约束 Baseline；纹理路径自检通过（颜色往返 PSNR 不低于读回路径） |
| 延迟 | prep、prep+encode（读回 / 纹理两条路），2240×1400 与 1280×720 |
| 码控 | 实际码率 / 预算；QP 对得上的帧比例；场景 A、B、C 的停下后 0.5/1/2/3 秒画质 |
| 边界 | 最小尺寸（用 128×128、146×50 试）；大尺寸高帧率（4K60）；奇数尺寸 |
| 故障 | 睡眠唤醒、锁屏、切换用户后能否继续；人为让 `AcquireSync` 超时（另一进程占着键 0）后回退和恢复 |
| 双显卡 | 采集在核显、独显、各一次，MFT 选对 |

## 8. 没核实 / 要真机确认的事

1. 所有 bug 号背后的原因（issues.chromium.org 要登录）。
2. NVIDIA、AMD 的 H.264 MFT 对"要求 Baseline"到底返回什么档次、对质量模式 + 逐帧 QP 的反应、对 `DisplayRemoting` 的反应。
3. GitHub T4 运行器里有没有硬件 MFT、D3D11 视频处理器。
4. Chromium 的哪些测试套件跑在 GPU 测试机上（`test_suites.pyl` 没读到）。
5. `MFTEnumEx` 在多显卡机器上是否真的不填 `MFT_ENUM_ADAPTER_LUID`：Chrome 的注释这么写，微软文档说该属性配合 `MFTEnum2` 用；我没有在多显卡机器上验证。Intel 机器上我们的日志"设备在显卡 LUID …"来自 `IDXGIDevice::GetAdapter`（`mf.rs:211-243`），不是来自这个属性，所以这条日志不能证明属性读到了。
6. Windows 解码读回的耗时没有数据。
