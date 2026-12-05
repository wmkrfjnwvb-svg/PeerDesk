# P-win-d3d11-decoder：把 Chrome 的 Windows 硬件解码（D3D11VideoDecoder）移植进来，可行性和计划（2026-12-05）

产品负责人要避免用户走软解“速度慢”。现在 Windows 控制端解码是 `crates/media/src/mf.rs` 的 `MfDecoder`：系统 H.264 解码 MFT，
D3D11-aware 时交 D3D 管理器走 DXVA，否则 CPU；输出 NV12 后 `Lock2D` 读回内存，再交给 glow 显示。
本文回答：移植能不能做、做什么、值不值。**按 What → Why → How：先量现在的，再决定。第 0 步只加了测量，没有任何结论性数据（实机还没跑），
所以本文的“值不值”是给出判据，不是下结论。**

## 0. 固定的源码版本

移植是对着具体版本做的。以后核对上游，以这两个版本为基线：

| 项目 | 版本 | 备注 |
|---|---|---|
| Chromium | `b620a4358dba923494ff8ab332778726579c28ab`（2026-11-28 20:53 -0800，`mojo_core: Enable exit-time destructor checks in tests`） | 本机稀疏浅检出（depth 1，`blob:none`），路径：scratchpad 的 `chromium-src/chromium`；远程 `https://chromium.googlesource.com/chromium/src` |
| cros-codecs | 0.0.6（crates.io），上游提交 `7a4211c57ac2e791412f40df2c22fd2cf81104f6` | 提交号取自包里的 `.cargo_vcs_info.json`（`git.sha1`）；仓库 `https://github.com/chromeos/cros-codecs`；许可证 BSD-3-Clause。本机没法联网核对这个提交在上游的位置，到时要核一次 |

注意：检出是 depth 1，没有历史；googlesource 的 `+log` 页面要登录（401），所以**拿不到提交说明**。第 4 节里“Chrome 为什么换”只引了代码里的注释和 bug 表，
提交说明级别的理由没有查到，已标明。

## 0b. 读回实测（2026-12-05，办公室 Intel Iris Xe，运行 47531016122）

测的是现在的 `MfDecoder` 加暂存纹理读回（步骤 0b）。`decode_latency` 把读回拆成两段：**Map 等待**（拷贝提交到 `Map` 返回，即等显卡）和 **CPU 拷出**（映射内存拷进我们的缓冲）。60 Hz 每拍都交帧，中位数，毫秒：

| 路径 | 总时间 | 读回 | Map 等待 | CPU 拷出 |
|---|---|---|---|---|
| 2240×1400 暂存纹理（默认） | 8.86 | 8.01 | 5.40 | 2.55 |
| 2240×1400 暂存纹理 + 流式读（MOVNTDQA） | 9.12 | 8.47 | 5.39 | 3.21 |
| 2240×1400 Lock2D（旧） | 14.49 | 13.71 | | |
| 1080p 暂存纹理 | 5.76 | 5.01 | 3.92 | 1.06 |
| 1080p 暂存纹理 + 流式读 | 6.07 | | | 1.43 |
| 2240×1400 强制 CPU 解码 | 12.07 | | | |

逐字节比较（60 帧）：暂存纹理、流式读、中间纹理三条路径对 Lock2D 基准都是 0 处不同。完整日志在办公室那次运行的产物里（`qsv-stream.log`）。

**结论**

1. **读回的大头是 Map 等待（5.4 ms，占读回 67%），不是 CPU 拷出（2.55 ms）。** `decode` 调用本身只有约 0.8 ms，只是提交；`Map` 要等显卡真正把这一帧解完再拷进暂存纹理，所以这段主要是显卡的解码时间加上拷贝。CPU 读回这条路已经到头：把 CPU 拷出降到 0 也只省 2.55 ms。
2. **流式读更慢**（CPU 拷出 2.55 → 3.21 ms，1080p 1.06 → 1.43 ms）。暂存纹理映射出来的内存在这块 Intel 上是可缓存（WB）的，不是 USWC，`MOVNTDQA` 只多了开销。所以删掉了 `uswc_copy.rs`（一个只带来负收益的 unsafe 文件）和 `ReadbackMode::StagingStream`，保留两段计时。这个结论只对 Iris Xe 成立；独显（NVIDIA/AMD）的暂存映射是否可缓存没测，如果以后在独显上看到 CPU 拷出占大头，再重新评估，到时从提交 `005b318`、`bf3bf02` 能找回实现。
3. 暂存纹理读回比 Lock2D 快 5.6 ms（14.49 → 8.86），已是默认；比强制 CPU 解码（12.07）快 3.2 ms。
4. **下一个降延迟的杠杆是零拷贝显示（第 5 节步骤 6：解码纹理直接交给显示，不读回），不是读回。** 读回里能省的只剩 CPU 拷出的 2.55 ms；Map 等待是显卡解码时间，只有不读回、让显示和解码在显卡上接力才能把它从“CPU 等”变成“显卡里排队”。

## 1. cros-codecs 0.0.6

### 1.1 不带 vaapi/v4l2 特性，能给 `x86_64-pc-windows-gnu` 编过吗

在 scratchpad 建了临时 crate（没动仓库的 Cargo.toml），依赖 `cros-codecs = { version = "=0.0.6", default-features = false }`：

| 特性 | `x86_64-pc-windows-gnu` | `x86_64-pc-windows-msvc`（只 `cargo build` 编库） |
|---|---|---|
| 无特性（默认） | **编过**。依赖只有 `log`。 | **编过** |
| `backend` | **失败**（原文见下） | 没试（同样的依赖，预期同样失败） |

`backend` 的失败原文：

```
error[E0425]: cannot find value `O_CLOEXEC` in crate `libc`
  --> drm-sys-0.7.0/src/lib.rs:19:40
19 |     pub const DRM_CLOEXEC: u32 = libc::O_CLOEXEC as u32;
   |                                        ^^^^^^^^^ not found in `libc`
error: could not compile `drm-sys` (lib) due to 1 previous error
```

**原因（读 `lib.rs`、`Cargo.toml` 得到）**：`lib.rs` 里只有 `codec`、`bitstream_utils` 不要特性，`backend`、`decoder`、`encoder`、`video_frame`、`utils` 都在
`#[cfg(feature = "backend")]` 后面；`backend` 特性拉进 `gbm`、`gbm-sys`、`drm`、`drm-fourcc`、`nix`、`zerocopy` 等 Linux 专用依赖。
即使把 drm 绕过去，`decoder.rs`、`decoder/stateless.rs` 本身还用 `std::os::fd::*`、`nix::sys::epoll`、`nix::sys::eventfd`（解码事件通知）。

**结论：Windows 上能直接当依赖用的只有 `codec` 模块（解析器、DPB、图像数据），即 `codec::h264::{parser, dpb, picture, nalu}`；
“无状态解码器”（`decoder::stateless::h264`，把解析器、DPB、后端串起来的流程）在 Windows 上编不了，要自己拷一份改。**
（`codec` 模块里连带编进来的 H.265/VP8/VP9/AV1 解析器我们不用，只是多编一点时间；链接时没引用的会被裁掉。）
我们的 `Cargo.toml` 里 Linux 已经以 `=0.0.6` + `vaapi` 特性依赖它，Windows 加一行无特性依赖即可。依赖是外部 crate，不受我们的 lint（禁 unwrap/索引）约束；
但拷进仓库的代码要过我们的 lint。

### 1.2 体量

| 文件 | 行数 | Windows 上 |
|---|---|---|
| `codec/h264/parser.rs`（NALU、SPS、PPS、slice header、VUI、scaling list） | 3023 | 直接用 |
| `codec/h264/dpb.rs`（DPB、参考帧标记 MMCO、滑动窗口、参考表构造 P/B、frame/field、bumping） | 1243 | 直接用 |
| `codec/h264/picture.rs`（`PictureData`、POC 相关字段） | 415 | 直接用 |
| `codec/h264/nalu.rs` | 118 | 直接用 |
| `decoder/stateless/h264.rs`（流程：NAL 分发、POC 计算、gap 处理、field 配对、调后端；含测试之外约 1500 行） | 1501 | **要拷贝改**：去掉 `DecodedHandle`/`VideoFrame`/fd 事件相关，保留状态机 |
| `decoder/stateless/h264/vaapi.rs`（VA-API 后端，后端要做什么的参照物） | 733 | 参照，不拷 |
| `decoder/stateless.rs` + `decoder.rs`（trait、事件队列、epoll） | 495 + 266 | 只参考 trait，不拷（用 fd/epoll） |

DPB 用 `Rc<RefCell<PictureData>>`（`RcPictureData`），所以解码状态机不是 `Send`，要整个放在解码线程里，和现在 `MfDecoder` 一样只在一个线程使用。

### 1.3 后端要实现的接口（`decoder/stateless/h264.rs` 第 ~100 行起，读原文）

两个公共 trait（`decoder/stateless.rs`）：

- `StatelessDecoderBackend`：
  - `type Handle: DecodedHandle`：解完一帧交回的句柄；
  - `fn stream_info(&self) -> Option<&StreamInfo>`：当前码流参数（分辨率、格式、最少要几个缓冲）；
  - `fn reset_backend(&mut self) -> anyhow::Result<()>`：格式变了、要重置时调用。
- `StatelessDecoderBackendPicture<H264>`：`type Picture`：一帧“正在解”的状态（从 `new_picture` 到 `submit_picture`）。
- `DecodedHandle`（`decoder.rs`）：`video_frame()`、`timestamp()`、`coded_resolution()`、`display_resolution()`、`is_ready()`、`sync()`。

H.264 专用的 `StatelessH264DecoderBackend`，6 个方法：

| 方法 | 谁调、后端要做什么 |
|---|---|
| `new_sequence(&mut self, sps)` | 解析到新 SPS（分辨率、profile、dpb 大小变了）。后端按 SPS 重建解码会话和输出纹理池。D3D11：选 GUID、`GetVideoDecoderConfig`、`CreateVideoDecoder`、建纹理数组 |
| `new_picture(timestamp, alloc_cb)` | 发现新的一帧或第一场。后端从池里取一个输出缓冲，返回 `Picture`；池空了返回“没缓冲”（上层会等输出被取走后再重试）。D3D11：取一个空闲数组切片，`DecoderBeginFrame` 在这里或 `start_picture` 做 |
| `new_field_picture(timestamp, first_field)` | 第二场，和第一场共用同一缓冲 |
| `start_picture(picture, picture_data, sps, pps, dpb, hdr)` | 一帧开始。后端据此填**每帧一次**的参数：D3D11 填 `DXVA_PicParams_H264`、`DXVA_Qmatrix_H264`（含参考帧表：每个 DPB 项的缓冲下标、长期参考标志、POC、frame_num） |
| `decode_slice(picture, slice, sps, pps, ref_pic_list0, ref_pic_list1)` | 每个 slice 一次：D3D11（短格式 `DXVA_Slice_H264_Short`）只要把 slice 的 NAL 原字节（加 `00 00 01` 起始码）追加进 bitstream 缓冲，记下偏移和长度；参考表不用交给硬件，因为 DXVA 短格式由驱动自己按 slice header 建表 |
| `submit_picture(picture) -> Handle` | 一帧所有 slice 交完。后端 `SubmitDecoderBuffers`、`DecoderEndFrame`，返回句柄；DPB 之后按 bump 顺序输出这些句柄 |

另外上层通过 `StatelessVideoDecoder::decode(timestamp, bitstream, alloc_cb)` 驱动，返回 `DecodeError::CheckEvents`（“先处理事件、再重发同一段”）等；
事件（`DecoderEvent::FrameReady`、`FormatChanged`）从队列取。拷贝改写时这些可以大大简化成“同步：喂一帧码流 → 返回 0..n 个已就绪句柄”。

### 1.4 一个要先说清的风险：cros-codecs 在 Chrome 里不是 D3D 用的

Chrome 的 Windows 路径用的不是 cros-codecs，而是 Chromium 自己的 C++ `H264Decoder`（`media/gpu/h264_decoder.cc` 2045 行、`h264_dpb.cc` 158 行；解析器在 `media/parsers/h264_parser`，
本机稀疏检出里没有这个目录，要用时补 `sparse-checkout add media/parsers`）和 `D3DH264Accelerator`（`d3d_h264_accelerator.cc` 409 行）。
cros-codecs 是 ChromeOS 同一批人用 Rust 重写的同类逻辑（VA-API、V4L2 后端），**没有 D3D11/DXVA 后端，也没有在 Windows 上跑过**。
所以：解析器和 DPB 靠 cros-codecs（Rust，已经在我们的 Linux 路径里用），“DXVA 怎么填”靠读 Chrome 的 `d3d_h264_accelerator.cc`。
两边的 DPB 逻辑都是按 H.264 规范写的，应该一致；但**行为上的细枝末节（gap 处理、错误后的恢复）要用我们自己的丢包码流去对**，不能假设。

## 2. Chrome 的 D3D11 解码（版本见第 0 节）

文件（均在 `media/gpu/windows/`，行数）：`d3d_video_decoder.cc` 1018、`d3d_h264_accelerator.cc` 409、`d3d_decoder_configurator.cc` 231、
`d3d11_video_decoder_wrapper.cc` 373、`d3d11_video_decoder_backend.cc` 394、`d3d_video_decoder_wrapper.cc` 139、`d3d_picture_buffer.cc` 205、
`d3d11_texture_selector.cc` 293、`d3d_texture_wrapper.cc` 261、`d3d11_copying_texture_wrapper.cc` 178、`d3d11_video_device_format_support.cc` 81、
`supported_profile_helpers.cc`。

**文件名已经变了**：任务书里的 `d3d11_h264_accelerator`、`d3d11_video_decoder`、`d3d11_decoder_configurator`、`d3d11_picture_buffer` 现在叫
`d3d_h264_accelerator`、`d3d_video_decoder`、`d3d_decoder_configurator`、`d3d_picture_buffer`。**原因：Chrome 现在有 D3D11 和 D3D12 两个后端共用一个 `D3DVideoDecoder`**
（`d3d_video_decoder_backend.h`；D3D12 后端 `d3d12_video_decoder_wrapper.cc` 等，由 `kD3D12VideoDecoder` 控制，`media_switches.cc`：`BASE_FEATURE(kD3D12VideoDecoder, base::FEATURE_DISABLED_BY_DEFAULT)`，**默认关**）。
D3D11 仍是默认路径。这点对我们有意义：Chrome 在往 D3D12 走，但还没默认开，我们现在做 D3D11 是对的。

### 2.1 选解码配置

- **GUID**（`d3d_decoder_configurator.cc` `GetD3D11DecoderGUID`）：H.264 的 BASELINE、MAIN、EXTENDED、HIGH 全部用 `D3D11_DECODER_PROFILE_H264_VLD_NOFGT`（无胶片颗粒的 VLD）。High 10 不支持（输出格式表里 8 位 4:2:0 才走这条）。
- **输出格式**：8 位 4:2:0 → `DXGI_FORMAT_NV12`。
- **能不能用**：`SupportsD3D11Device` 遍历 `GetVideoDecoderProfile`，看设备是否列出该 GUID；再要特性级别 ≥ 11.0（`IsFeatureLevelSupported`）、能取到 `ID3D11VideoDevice1`。
- **选 config**（`d3d11_video_decoder_wrapper.cc` `Create`）：`GetVideoDecoderConfigCount` → 逐个 `GetVideoDecoderConfig`，H.264 要 **`ConfigBitstreamRaw == 2`**（即用 `DXVA_Slice_H264_Short`，短格式）；
  找不到就当不支持。VP9/AV1/HEVC 则要 `== 1`。
- **分辨率范围**（`supported_profile_helpers.cc`）：对 1080p、1440p、4K… 一路用 `GetVideoDecoderConfigCount` 问，问到失败为止，最大成功的当上限；最小 64×64。
  注释写明：这个探测很快，但 `CreateVideoDecoder` 实际失败约 0.4%（`Media.DXVAVDA.CreateDecoderStatus` 99.6% 成功，28 天聚合），Chrome 接受这个比率，失败了就回退软解。
  我们 2240×1400 已经要走探测，**还要对实际分辨率真的 `CreateVideoDecoder` 一次**，不用 Chrome 的“估计 + 失败后回退”，因为我们要能立刻回退并写明原因（CLAUDE.md：失败给原因，不静默降级）。

### 2.2 怎么填 DXVA 结构

H.264 在 `d3d_h264_accelerator.cc`。

**`DXVA_PicParams_H264`**（每帧一个，第一个 slice 时填一次，其余 slice 不再填）：

- 常量（`FillPicParamsWithConstants`）：`MbsConsecutiveFlag = 1`；`Reserved16Bits = 3`（新版 DXVA 指南要求软件解码器遵循指南时设 3）；`ContinuationFlag = 1`；`StatusReportFeedbackNumber = 1`；保留字段 0。
- 来自 SPS：`num_ref_frames`（= `max_num_ref_frames`）、`wFrameWidthInMbsMinus1`、`wFrameHeightInMbsMinus1`（= `pic_height_in_map_units_minus1`）、
  `residual_colour_transform_flag`（= `separate_colour_plane_flag`）、`chroma_format_idc`、`frame_mbs_only_flag`、位深、`log2_max_frame_num_minus4`、
  `pic_order_cnt_type`、`log2_max_pic_order_cnt_lsb_minus4`、`delta_pic_order_always_zero_flag`、`direct_8x8_inference_flag`；
  `MbaffFrameFlag = mb_adaptive_frame_field_flag && field_pic`（原文如此，待核：规范里是“&& !field_pic”，Chrome 的写法看起来是个已存在多年的习惯，我们的流是逐行不分场，不受影响，但移植时不能照抄不查）；
  `MinLumaBipredSize8x8Flag = level_idc >= 31`。
- 来自 PPS：`constrained_intra_pred_flag`、`weighted_pred_flag`、`weighted_bipred_idc`、`transform_8x8_mode_flag`、`pic_init_qs/qp_minus26`、两个色度 QP 偏移、
  `num_ref_idx_l0/l1_active_minus1`（取 PPS 默认值）、`entropy_coding_mode_flag`、`pic_order_present_flag`（= `bottom_field_pic_order_in_frame_present_flag`）、
  `deblocking_filter_control_present_flag`、`redundant_pic_cnt_present_flag`、`num_slice_groups_minus1`。**`num_slice_groups_minus1 != 0`（FMO）直接失败**。
- 来自第一个 slice header：`sp_for_switch_flag`、`field_pic_flag`、`CurrPic.AssociatedFlag = bottom_field_flag`、`IntraPicFlag = IsISlice`。
- 来自当前帧：`CurrPic.Index7Bits` = 输出纹理数组里的下标、`RefPicFlag`、`frame_num`、`CurrFieldOrderCnt[2]`（场图只填对应那一场）。
- 参考帧表（`SubmitFrameMetadata` 里按 DPB 遍历）：`RefFrameList[i] = {Index7Bits = 该参考帧的纹理下标, AssociatedFlag = 长期参考}`，没用的项 `0xFF`；`FieldOrderCntList[i][2]`；
  `FrameNumList[i]`（长期参考放 `long_term_pic_num`）；`UsedForReferenceFlags |= 3 << (2*i)`；`NonExistingFrameFlags |= nonexisting << i`。
  DPB 超过 16 项直接失败；不是我们的图（解码器用来补 frame_num gap 的空白图）且不是参考的跳过。
- 纹理下标是 **`D3DPictureBuffer::picture_index()`**，和 `ID3D11VideoDecoderOutputView` 对应（视图在 `d3d_picture_buffer.cc` 里 `CreateVideoDecoderOutputView`，
  `ViewDimension = D3D11_VDOV_DIMENSION_TEXTURE2D`，`ArraySlice = array_slice()`，`DecodeProfile = 解码 GUID`）。

**`DXVA_Qmatrix_H264`**：`bScalingLists4x4`、`bScalingLists8x8`：PPS 带了缩放矩阵就用 PPS 的，否则用 SPS 的（Chrome 里用 `static_assert` 保证类型、大小对得上）。
cros-codecs 的 `get_raster_from_zigzag_*`（h264.rs 开头）说明它的缩放表存的是之字形顺序，要不要转成光栅序由后端决定（VA-API 要光栅序）；**DXVA 要的顺序要核对 Chrome 解析器存的是什么**，这是移植时最容易错出“偏色/块状”的地方，必须有单元测试对 Chrome 解析器的输出。

**`DXVA_Slice_H264_Short`**（`d3d_video_decoder_wrapper.cc` `AppendBitstreamAndSliceDataWithStartCode`）：每个 slice 一条，字段 `BSNALunitDataLocation`（在 bitstream 缓冲里的偏移）、
`SliceBytesInBuffer`、`wBadSliceChopping`（0 = 完整；slice 被缓冲边界切开时：开头那块 `1`、中间 `3`、结尾 `2`，代码里是 `(包含开头 ? 0 : 2) | (包含结尾 ? 0 : 1)`）。
bitstream 缓冲里每个 slice 前面加 `00 00 01` 起始码。缓冲不够大就先提交一次再继续（D3D12 不接受切开的 bitstream，所以 Chrome 一开始按整帧大小申请）。

**一帧的调用顺序**（`d3d11_video_decoder_wrapper.cc`）：
`DecoderBeginFrame(decoder, 输出视图, 0, nullptr)`（返回 `E_PENDING` 或 `D3DERR_WASSTILLDRAWING` 就让出时间片重试：硬件忙）→
`GetDecoderBuffer`/`ReleaseDecoderBuffer` 取填 4 种缓冲（图像参数、逆量化矩阵、slice 控制、bitstream）→ `SubmitDecoderBuffers(n, 描述数组)` → `DecoderEndFrame`。

### 2.3 输出纹理怎么管

- `D3DVideoDecoder::CreatePictureBuffers`：个数 = `GetRequiredNumOfPictures() + 1`；`GetRequiredNumOfPictures = DPB 最大帧数 + (kMaxVideoFrames + 1)`（`kMaxVideoFrames = 4`，给流水线里等着显示的帧），再 **+1 “给覆盖层（overlay）的怪事留余量”**（原注释）。
  我们不需要 overlay，也不是视频播放管线，可以少留。
- **纹理数组 vs 单张纹理**：`D3D11_VIDEO_DECODER_CONFIG::ConfigDecoderSpecific` 的 **第 14 位**：为 0 = 用一张带 N 个切片的纹理数组，为 1 = 每帧一张单独纹理
  （`UseSingleTexture`，引 DXVA H.264/VPx 规范）。另有驱动 bug 开关 `disable_decode_into_array_texture`（见 2.5）强制单张。
- 输出纹理：`BindFlags = D3D11_BIND_DECODER | D3D11_BIND_SHADER_RESOURCE`，`DXGI_FORMAT_NV12`，`MiscFlags` 看是否共享句柄（见 `D3DDecoderConfigurator::CreateD3D11OutputTexture`）。
- 缓冲占用：每个 `D3DPictureBuffer` 有 `in_client_use`（交给显示、还没还）和 `in_picture_use`（还在 DPB 里当参考）两个标记；`GetPicture()` 只给两个都空的；没有空的就返回 `kRanOutOfSurfaces`，等有帧还回来再重启解码。
- 交给显示有两种（`d3d11_texture_selector.cc`）：**绑定（零拷贝）**：解码输出的 NV12 纹理直接当共享图像显示；**拷贝**（`CopyTextureSelector`）：用 `ID3D11VideoProcessor` 把解码纹理拷到单独的输出纹理（NV12→NV12，或→BGRA），
  条件是 `disable_dxgi_zero_copy_video` 驱动 bug 开关、格式要转换、或输出纹理要共享句柄。
- 输出格式探测（`d3d11_video_device_format_support.cc`）：建 `VideoProcessorEnumerator`，对 `CheckFormatSupport` 和 `CheckVideoProcessorFormat` 都支持“输出”才算支持。
- 色彩：视频处理器拷贝时要设输入/输出色彩空间（`d3d11_copying_texture_wrapper.cc`），不设会偏色；我们编码端按 BT.601 有限范围转 YUV，所以不能让 VP 默认当 BT.709。

### 2.4 出错、不支持时怎么回退

- `D3DVideoDecoder::Initialize` 的链：功能开关 → `gpu_workarounds_.disable_d3d11_video_decoder`（驱动黑名单）或配置不在 `supported_configs_` → 返回 `kUnsupportedConfig`；
  `AcquireDeviceResources`（特性级别、取 video device）、`CreateDecoderConfigurator`（GUID 不对 → `kDecoderUnsupportedProfile`；设备不列出 → `kDecoderUnsupportedCodec`）、
  `CreateVideoDecoderWrapper`（`CreateVideoDecoder` 失败 → 空指针 → `kDecoderCreationFailed`）、`CreateTextureSelector`。任何一步失败都 `NotifyError` 带 `D3DStatus` 码和 HRESULT。
- **Chrome 本身不在这个类里回退**：错误交给上层 `VideoDecoder` 管线，`media/filters/decoder_stream.cc`（`fallback_buffers_`：把已经喂过的缓冲存下来，换解码器后重喂）和
  `decoder_selector.cc` 把这个解码器换成下一个能用的（软件解码器）重来。即“硬解失败 → 管线换软解、已喂的数据重放”由 Chrome 的管线做，不是解码器自己做。**我们要自己写这层**：打开失败、解到一半 `SubmitDecoderBuffers`/`DecoderEndFrame` 失败、`DecoderBeginFrame` 失败，都要换回 `MfDecoder`（再不行 OpenH264），换的时候要请求关键帧，日志写明原因。
- 解码中途：`kConfigChange`（SPS 变了）→ `RecreateDecoderWrapper`，整个换掉会话和纹理池；`kTryAgain` 不支持；其它解码错误 → `kDecoderFailedDecode`，整个解码器进入错误状态。

### 2.5 厂商驱动问题的绕法（`gpu/config/gpu_driver_bug_list.json`，和解码相关的条目）

读的是同一个检出的版本。这些都是“黑名单 + 开关”，进 `GpuDriverBugWorkarounds`，解码器里读开关：

| id | 开关 | 条件（Windows） | 现象 / bug |
|---|---|---|---|
| 185 | `disable_dxgi_zero_copy_video` | NVIDIA 驱动 < 21.21.13.7576 | 零拷贝 NV12 偏色（crbug 635319） |
| 219 | `disable_dxgi_zero_copy_video` | AMD 驱动 < 23.20.826.5120 | 零拷贝卡死或偏色（623029、1025427） |
| 321 | 同上 | AMD 0x9870/0x9874/0x98E4，驱动 < 26.20.15000.37 | 同上 |
| 339、340 | 同上 | Intel Win10，驱动 20.19.15.4285–4380、10.18.15.4256–4293 | 绑定解码纹理崩溃（971952） |
| 328 | `disable_d3d11_video_decoder` | NVIDIA 驱动 < 451.48 | 崩溃（1041166） |
| 352 | 同上 | Intel 设备 0x0166 | 不能用 D3D11 解码（1038006） |
| 353 | 同上 | Intel 0x8a56，驱动 26–27 | 同上 |
| 354 | 同上 | AMD 0x98e4，驱动 24–27 | 同上（1126834） |
| 465 | 同上 | Intel 0x9a49/0x9a78，驱动 = 27.20.100.8439 | 2020 年的 Iris 驱动硬解崩溃率高（394698156） |
| 450 | `disable_decode_into_array_texture` | Intel，驱动 32.0.101.6079–6971 | 解码到数组纹理会出花（425487302）→ 改单张纹理 |
| 507 | `disable_d3d11_video_decoder_shared_handle` | **所有** AMD | 共享句柄的解码输出纹理顶部几行花（402171652、577963606） |
| 467 | `disable_sharing_nv12_from_d3d11_to_d3d12` | 所有 Intel | NV12 从 D3D11 共享给 D3D12 可能花（417604761） |
| 497 | `use_g22_topleft_color_space_for_yuv_vp` | NVIDIA 驱动 > 591.86 | 视频处理器拷贝时色彩空间标成 BT.2020 PQ 或 G22 左色度位置，会静默输出全零；绕法是把输入输出色彩空间都重标成 BT.2020 G22 左上（556956704） |

另有：VP9 k-SVC（426）、ChromeOS 条目（441、508、509，同时解码器个数限制）。解码器内另有的厂商分支：NVIDIA 的最小分辨率（VP9/AV1 128×128，HEVC 144×144，H.264 仍 64×64）、
Qualcomm 96×96（`supported_profile_helpers.cc`）。
**可以看出的规律**：驱动问题集中在“零拷贝/共享纹理”这一层，不在“解码本身”这一层；解码本身的黑名单只有 5 条（328、352、353、354、465）。
所以先做“解码 + 读回”这一步，驱动风险比一上来做零拷贝显示小得多。

## 3. 输出怎么到我们的显示（glow / OpenGL）

现在：`MfDecoder::read` → `Nv12::from_planes`（拷进内存）→ `Nv12Renderer`（`crates/media/src/gl.rs`）上传两张纹理（R8 亮度、RG8 色度），片元着色器按 BT.601 有限范围转 RGB。
eframe 0.32 用 glow 后端，Windows 上走 WGL 上下文（不是 ANGLE）。

| 路径 | 做法 | 好处 | 风险 / 不支持的情况 |
|---|---|---|---|
| **A 读回 CPU**（建议先做） | D3D11 解码 → `CopySubresourceRegion` 到 `D3D11_USAGE_STAGING` 的 NV12 纹理 → `Map` → 拷成 `Nv12` | 和现在完全一样的显示代码、任何显卡都行；只替换解码器；故障面最小 | 读回仍在（4.7 MB/帧，2240×1400），`Map` 要等 GPU 完成，延迟和读回耗时在第 0 步量。**这一步和现在的 MF DXVA 路径相比，读回没省，只是解码控制权拿到手** |
| **B WGL_NV_DX_interop2** | D3D11 解码 NV12 → `ID3D11VideoProcessor` 转 BGRA/RGBA 渲染目标纹理 → `wglDXOpenDeviceNV`/`wglDXRegisterObjectNV` 注册成 GL 纹理 → `wglDXLockObjectsNV` 后直接采样 | 省掉 CPU 读回和 GL 上传，帧在显存里走完 | ① **NV12 本身大概率不能注册**（我记得互操作只认 GL 能表达的单平面格式，**规范原文（`WGL_NV_DX_interop2.txt`）里没有提格式，NV12 能不能注册是未定义的，要在办公室三家显卡上实测，见 5.5**），所以必须先 VP 转成 RGBA，多一次显存里的转换（`ID3D11VideoProcessor` 的色彩空间要设成 BT.601 有限范围，Chrome 的 497 条说明 NVIDIA 的 VP 在某些色彩空间组合下会静默输出全零）；② **GL 上下文和 D3D 设备必须在同一块 GPU 上**：双显卡笔记本（Intel 核显 + NVIDIA 独显，GL 在一块上、解码在另一块上）打开会失败或很慢，要用 GL 的 `GL_RENDERER` 对 DXGI 适配器；③ 各厂商都实现了这个扩展（NVIDIA 最成熟，AMD、Intel 较新驱动有），但没有 Chrome 那样的覆盖面数据；④ 锁/解锁和 D3D 上下文要同线程或打开多线程保护；⑤ 要新增 `unsafe` 系统接口代码（WGL 函数指针） |
| **C ANGLE（EGL）绑定**（Chrome 的做法） | `EGL_ANGLE_d3d_texture_client_buffer` 把 D3D11 纹理的 NV12 **平面**直接绑成 GL 纹理，不转换 | 零拷贝、零转换 | 要把 eframe 的 GL 后端换成 ANGLE，是整个窗口系统的改动；不现实。Chrome 能这样是因为它本来就整个跑在 ANGLE 上 |
| **D GL_EXT_memory_object_win32** | D3D11 纹理用 NT 共享句柄导进 GL | 比 B 新，没有 NV 专有 API | 同样不认 NV12；支持面比 WGL interop 小；要 D3D11 fence 同步，两边的驱动都有 bug 记录（参考 Chrome 507、467） |
| **E 换 wgpu/D3D 显示** | 自己在 D3D11 里转色再显示 | 最干净 | eframe wgpu 后端和现在 glow 的界面代码耦合（`Nv12Renderer` 和 eframe 共用同一个 glow，见 `crates/client/Cargo.toml` 注释），改动面远大于解码 |

**建议**：先做 A（和现在一样读回，只换解码器），用第 0 步的数据判断读回占多少；如果读回占大头，再做 B，且**带自检和回退**：
启动时对一张测试帧跑一遍 VP 转换 + 互操作 + 采样，和读回路径的结果逐像素比（偏色就是互操作路径有问题），不过关就用 A，日志写明原因；GL_RENDERER 和 DXGI 适配器对不上时不打开 B。C、D、E 不做。

## 4. 移植比现在的 MF DXVA 解码多得到什么

**先说清楚：现在的 `MfDecoder` 和 Chrome 以前的路径是同一类做法**（系统 H.264 解码 MFT + D3D 设备管理器）。本检出的 Chrome 里这个旧路径已经没有了
（`media/gpu/windows/` 里没有 `dxva_video_decode_accelerator_win`；只剩 `supported_profile_helpers.cc` 注释里提到的已弃用直方图 `Media.DXVAVDA.*`），D3D11VideoDecoder 是替代者。
**为什么换的提交说明查不到**（见第 0 节，没有历史），下面分“代码里能读出来的”和“推断”。

代码里能读出来的（有依据）：

1. **对解码过程有完整控制，不是黑盒 MFT。** `D3DVideoDecoder` 自己跑 H.264 解析和 DPB，`kRanOutOfSurfaces`/`kConfigChange` 等状态都是自己的；输出缓冲数（`GetRequiredNumOfPictures`）、
   谁在占用哪块纹理（`in_client_use`、`in_picture_use`）、什么时候重建会话，都由我们定。MFT 里这些都看不到：我们现在只能 `ProcessInput` 然后猜它输出了没有，`MfDecoder::decode_nv12` 最多问 8 次输出；
   没有“解码器内部攒了几帧”的信息。
2. **能读到驱动能力，按能力决定。** `GetVideoDecoderProfile`、`GetVideoDecoderConfig`（`ConfigBitstreamRaw`、`ConfigDecoderSpecific` 的数组纹理位）、分辨率探测，Chrome 在打开前就能知道这块显卡行不行、该用哪种纹理布局。
   MFT 下我们只知道 `MF_SA_D3D11_AWARE`，接受 D3D 管理器后到底是不是真走 GPU，名称里写“显卡 DXVA”只是我们**假定**成功（`MfDecoder::open` 里 `SET_D3D_MANAGER` 成功就认定为 DXVA，没有验证）。
3. **能绕驱动 bug。** 第 2.5 节每一条都需要在解码器里选择“用单张纹理”“关零拷贝”“关硬解”，这是解码器自己的决定。用 MFT，这些开关要么 MFT 自己处理了（微软的 MFT 里有它自己的黑名单，我们看不到），要么处理不了。
4. **输出纹理可直接拿到。** 解码结果是我们管理的 D3D11 纹理，才有第 3 节的 B 路径（显存里直接给 GL）。MFT 其实也能（输出样本里的 `IMFDXGIBuffer::GetResource` 能取到 D3D11 纹理，要给 MFT 的 D3D 管理器设 `MF_SA_D3D11_BINDFLAGS`），
   所以**“零拷贝显示”不依赖移植**，这是个便宜得多的第一步，见第 5 节步骤 0b。
5. **错误可见。** `D3DStatus` 带码和 HRESULT，每一步失败都能写日志；MFT 路径出错是一个笼统的 `MF_E_*`。

推断（没有 Chrome 说明作依据，要以第 0 步的数据来验证，不作为理由）：

- 解码延迟：MFT 内部可能攒帧（尽管设了 `MF_LOW_LATENCY` 和 `CODECAPI_AVLowLatencyMode`）；自己的 DPB 在我们的码流上（无 B 帧、`max_num_reorder_frames = 0`）可以做到解完立刻输出。
  **这是否成立由第 0 步测：“当次调用就交出”的比例，和“交完后才出来”的帧数。**
- 对丢包的恢复：我们有 NACK、关键帧请求；自己的 DPB 能在 frame_num 出现缺口时按我们的策略处理（Chrome 的 `H264Decoder` 会用 `nonexisting` 图补洞，`h264_decoder.cc:237`），MFT 的行为不透明。

**判据：第 0 步量出来以后怎么看值不值**（门槛先写好，数据回来再填，不在数据之后调）：

| 看到什么 | 说明什么 | 做什么 |
|---|---|---|
| 产品路径名称是 “CPU” | 在测试机上这块显卡的 MFT 没走 DXVA | 先查为什么（是 `MF_SA_D3D11_AWARE` 为 0，还是 `SET_D3D_MANAGER` 失败？日志里 `H.264 解码不用显卡：…` 有原因），**这是用户说“软解慢”的直接证据，不用移植就可能能修** |
| 产品路径是 DXVA，总时间 p95 在 16 ms 以内（60 Hz 够用），其中读回 < 3 ms | 解码本身不是瓶颈 | **不移植**；把精力放在别处 |
| DXVA，当次交出的比例 < 100%，或“交完后才出来”> 0，隔 500 ms 的那种要靠问/排空才出来 | MFT 晚交帧，打字后要多等一帧以上 | 移植的收益是明确的（自己的 DPB 立刻输出）；做步骤 1–4 |
| DXVA，读回占总时间的大头（> 50%）或 p95 超 8 ms | 读回是瓶颈 | 先做 0b（取 MFT 的 D3D 纹理直接给显示，B 路径）；如果 MFT 的纹理拿不到再考虑移植 |
| CPU 对照比 DXVA 慢得多（例如 3 倍以上）而 DXVA 已经够快 | 软解是问题，DXVA 已经解决 | 重点在“确保用户机器上真的走 DXVA”（探测、日志、回退提示），不在移植 |
| 2240×1400 比 1920×1080 的耗时比远大于像素比（1.45 倍） | 读回或显存带宽有非线性 | 看读回列 |

## 5. 分步计划

每一步都先本地（Linux 能测的先测）、再 CI、最后办公室实机（`[qsv]` 标记），一步稳了再下一步；不通的步骤停下量清楚。行数是新增的、含测试的估计。

**步骤 0（已做）**：`hw_quality/decode_latency.rs` 测量，`MfDecoder` 加测试用的 `open_cpu_only`、`poll_nv12`、`drain`、`take_read_time`。≈ 420 行。
运行：`cargo test --release -p peerdesk-e2e --test hw_quality decode_latency -- --ignored --nocapture`。**等实机数据，用上面第 4 节的判据决定后面做哪些。**

**步骤 0b（便宜的先做，不依赖移植，约 300–500 行）**：让 MFT 吐 D3D 纹理（`MF_SA_D3D11_BINDFLAGS = D3D11_BIND_SHADER_RESOURCE`），取 `IMFDXGIBuffer::GetResource` 拿纹理；验证 GL 显示用 B 路径。
验证：同一段码流，A（读回）和 B 的 PSNR 对比（要求一致），`decode_latency` 加一列“B”。这一步能回答“读回到底占多少”，也能回答第 3 节的 GL 互操作在办公室机器上能不能用。

**步骤 1：DXVA 结构的纯数据层（约 700 行，Linux 上能测）**
- `crates/media/src/dxva_h264.rs`（不用 COM，Linux 也编）：`#[repr(C, packed)]` 的 `DxvaPicParamsH264`、`DxvaQmatrixH264`、`DxvaSliceH264Short`（windows-rs 0.62 里没有 DXVA 结构，要自己定义；字段和位域按 `dxva.h` 手写）。
- 从 cros-codecs 的 `Sps`/`Pps`/`SliceHeader`/`PictureData`/`Dpb` 填这些结构的函数（对着 `d3d_h264_accelerator.cc` 第 2.2 节逐字段）。
- 验证：单元测试，用 cros-codecs 自带的测试码流（`src/codec/h264/test_data`）解析，对每个字段断言（手工算一遍预期值，不用同一份代码生成预期）；
  结构的 `size_of` 必须等于 `dxva.h` 里的（具体数字要在有 Windows SDK 头文件的机器上用 `sizeof` 量出来再写进测试，本机没有 SDK 头，没有猜）。缩放矩阵的顺序（第 2.2 节说的坑）用带自定义缩放矩阵的码流单独测。

**步骤 2：解码状态机（约 1100 行，Linux 上能测）**
- 拷贝 `decoder/stateless/h264.rs` 的流程，去掉 `DecodedHandle`/`VideoFrame`/epoll/事件队列，改成同步：`decode(nal_data, timestamp) -> Vec<输出>`；
  定义我们自己的 `H264Backend` trait（第 1.3 节 6 个方法），只做逐行（progressive）、不做 FMO、不做 MBAFF 和场图（我们的编码器不出，遇到就报“不支持”，由上层回退）。
- 每个状态有出口和时限（CLAUDE.md 的状态机规矩）：缺参考帧、frame_num 缺口、DPB 溢出、没有关键帧开头，都要有明确的结论和日志，并通过 `Result` 告诉上层“请求关键帧”。
- 验证：用 `dummy` 后端（只记录调用）跑 cros-codecs 的测试码流，对比输出顺序和 POC；再用我们自己编码器（OpenH264、MF 编码器）出的码流；加丢包注入（丢一个 P 帧、丢关键帧）看恢复行为。

**步骤 3 现状（2026-12-05，代码已写，等办公室实机数据）**：`crates/media/src/d3d11dec.rs`（约 560 行，系统接口文件）实现 `H264Backend`（`D3d11Backend`）和对外的 `D3d11Decoder`（状态机加后端，读回复用 `StagingReader`）。
`PEERDESK_D3D11_DECODE=1` 时 `open_system_hardware_decoder` 先试它，打不开写日志回到 `MfDecoder`；`PEERDESK_D3D11_SINGLE_TEXTURE=1` 强制单张纹理（排查数组纹理出花）。
纯数据的决定放在 `dec_surface.rs`（Linux 上测）：选配置（`ConfigBitstreamRaw == 2`）、纹理数组还是单张（`ConfigDecoderSpecific` 第 14 位）、`DecoderBeginFrame` 忙的 HRESULT、开关解析。
`decode_latency` 加一行“D3D11 解码器（自己的）”；`readback_paths_give_identical_nv12` 把它和 Lock2D 的 MF 基准逐字节比。运行方式不变。
和 Chromium 的差别（都在文件头注释里）：`DecoderBeginFrame` 放在 `submit_picture` 里（出错没有开着的帧要收拾）；`DecoderBeginFrame` 忙时有 500 ms 时限（Chromium 无限让出）；
码流缓冲不补 128 字节对齐（Chromium 没补，FFmpeg 补；实机若在大帧上花屏先查这个）。
**步骤 3 办公室数据（2026-12-05，Intel Iris Xe，运行 47535481918）**：逐字节比较 60 帧 0 处不同。2240×1400、60 Hz：总时间 8.09 ms（MF 暂存纹理 8.86），
解码调用 0.38 ms（MF 0.80），Map 等待 5.45 ms、CPU 拷出 2.31 ms，第 0 帧 41 ms（MF 65），每帧当次交出（119/0/0/0）；1080p 总时间 5.48 ms（MF 5.76）。

**步骤 4（已做，等办公室实机）**：降级链、出错分类、关键帧请求、延迟门槛，见下面第 5.1 节。`PEERDESK_D3D11_DECODE` 仍默认关，等 NVIDIA、AMD 的数据。

### 5.1 出错分类和降级（步骤 4）

原则（CLAUDE.md：失败给原因，不静默降级；每个状态有出口和时限）：**只有硬件真的用不了才换解码器；码流的问题请求关键帧、留着解码器。**
归类的代码是 `dec_surface::classify`（Linux 上有单元测试），后端各步的出错在 `d3d11dec.rs` 里按下表标成 `Failed`（硬件）或 `Transient`（这一帧）。

| 事件 | 类别 | 怎么办 | 出口 / 时限 |
|---|---|---|---|
| 开头没有关键帧、帧号缺口、slice 头解析失败、P 帧找不到参考、序列参数变了但不是 IDR、DPB 溢出、参考帧标记失败 | 码流 | `HwError::Stream`：丢参考帧，接收端请求关键帧，解码器留着 | 等到 IDR；每 2 秒重新请求一次，一直等，不换解码器 |
| 等关键帧期间又来了非 IDR 帧 | 码流 | 丢掉，`Ok(None)`，不重复请求 | 同上 |
| `DecoderBeginFrame` 忙超 500 ms、提交缓冲或 `DecoderEndFrame` 失败，设备没丢 | 这一帧（`Transient`） | 按码流处理：请求关键帧，留着解码器 | 连续 3 帧都这样 → 硬件故障；解出一帧就清零 |
| `GetDeviceRemovedReason` 报错（设备拔了、驱动重置、超时重置） | 硬件 | `HwError::Hardware`：换下一级 | 立即 |
| 建会话失败（没有短格式配置、`CreateVideoDecoder`、建纹理或视图失败）、显卡没列出 H.264 | 硬件 | 换下一级，原因写明 | 立即（`open` 阶段失败直接不进降级链，用 MF） |
| 码流用了不支持的特性（隔行、FMO、4:4:4、位深大于 8、SP/SI） | 码流内容我们解不了 | 换下一级 | 立即 |
| B slice、输出顺序倒退（要重排） | 同上（我们的编码器不出 B 帧，出了说明编码器配错） | 换下一级 | 立即 |
| 输出缓冲连续 8 次不够（调用方没还帧，是我们自己的泄漏） | 我们的 bug | 换下一级 | 立即 |
| 读回（拷贝、`Map`）失败 | 硬件 | 换下一级 | 立即 |
| 输出缓冲暂时用完 | 重试 | 读回、还帧后用没处理的部分重调一次 | 一次 |

降级链（`hw_chain::HardwareChain`，`PEERDESK_D3D11_DECODE=1` 时）：**D3D11 → 系统解码器（Media Foundation）→ OpenH264**。
每降一级写一条 `warn` 日志（谁失败、为什么、降到谁）；换了之后新解码器没有参考帧，换的那一次调用返回码流问题，接收端请求关键帧。
下一级也打不开时把两个原因一起交给 `AutoH264Decoder`，它再降到 OpenH264 并写日志。没有任何一步是静默的。

关键帧请求用的是现有的路：`AutoH264Decoder::decode_picture` 返回解码错误 → `DecodeWorker` 标记 broken → 接收端 `decode_failed` 之后等关键帧并通过反馈请求。
（以前硬件解码器任何出错都当成“硬件坏了”整个换软解，丢一个包就会这样；现在只有硬件故障才换。）

### 5.2 码流缓冲要不要补零到 128 字节

**事实**：FFmpeg（`libavcodec/dxva2_h264.c` `commit_bitstream_and_slice_buffer`，n7.1）把码流补零到 128 字节的整数倍，补的字节加进最后一个 slice 的
`SliceBytesInBuffer`，并断言 D3D11 码流缓冲的 `DataSize & 127 == 0`（已经对齐时它还会多补一整块 128）。Chromium（`scoped_d3d_buffers.cc`
`ScopedSequenceD3DInputBuffer::Commit` 用写入的字节数、`d3d_video_decoder_wrapper.cc` 没有任何对齐）不补。我们的实机（Iris Xe，60 帧，逐字节与系统解码器相同）不补也对。
**没查到的**：DXVA H.264 规范（`DXVA_H264.doc`）的原文。这台机器取不到 Microsoft 的规范文档（learn.microsoft.com 的页面是网页外壳、GitHub 上 `MicrosoftDocs` 的相关页没有这句话），
所以**我不能说规范写了要补**。FFmpeg 的断言是它对规范的理解，不是规范原文。
**为什么两边不同（推断，没有提交说明作依据）**：FFmpeg 要在所有厂商的老驱动上跑（DXVA2 时代起），保守地按 DXVA 1 的惯例补；Chromium 只在有 D3D11 视频解码的 Windows 10+ 上用，
并且有驱动黑名单兜底，没有因为不补而出过要写进黑名单的条目（第 2.5 节的表里没有一条是码流对齐）。
**决定**：默认跟 Chromium（不补），因为它是我们移植的基线、规范原文拿不到、实机正确；**留一个开关** `PEERDESK_D3D11_PAD128=1` 补零（`SliceBatch::pad_to_alignment`，
补法和 FFmpeg 一样，只是已经对齐时不多补一块），办公室在 NVIDIA、AMD 上如果出现花屏、末尾 slice 解错，先开这个对比。补零安全：H.264 允许 NAL 后面有 `trailing_zero_8bits`。
等拿到规范原文或 NVIDIA/AMD 的数据，再改默认；改默认前要在三家各跑一次逐字节比较。

### 5.4 办公室注入测试（真硬件上的出错行为）

`hw_quality/stream_faults.rs` 的 `lost_p_frame_is_a_stream_problem_and_an_idr_recovers`（`-- --ignored`，约 20 秒，默认 1080p，`PEERDESK_HWQ_SIZE` 换尺寸）。
用办公室的 QSV 编 60 帧（第 0、40 帧是 IDR），丢第 20 帧，走产品的路（`open_d3d11_hardware_decoder` 降级链，外面套 `AutoH264Decoder`），
直接问分类结果和经 `AutoH264Decoder` 各跑一遍：

| 检查 | 期望 |
|---|---|
| 丢帧前每一帧 | 当次交出，和系统解码器 Lock2D 的基线逐字节相同 |
| 丢帧后的下一个 P 帧 | 码流问题（`HwError::Stream`；经 `AutoH264Decoder` 是解码错误），解码器名称没变（没换） |
| 等关键帧 5.5 秒（60 Hz 喂非 IDR 帧） | 任何一帧都不出画面、不报硬件故障；请求关键帧共 3 次（丢帧那次，加 2 秒、4 秒各一次），相邻间隔 2 秒（容差 -0.05 / +0.25 秒） |
| 第 40 帧 IDR 起的 20 帧 | 和基线逐字节相同，解码器没换 |

注意：等关键帧期间“已经请求过”的丢帧返回的是“没有画面、没有错误”（`Verdict::Wait`），只有每 2 秒的重新请求才是码流问题；所以这里数的是请求次数，不是每帧都报错。

**没有做的两类**：
- **B 帧码流（应分到硬件故障、降级链换到 MF 并写原因）**：办公室的编码器都不出 B 帧（QSV 低延迟配置不开 B，OpenH264 是 Baseline），仓库里也没有现成的 B 帧样本。手改 P slice 头的 `slice_type` 不是真码流（后面的字段会错位），不拿它造假。
  这一类现在只靠 Linux 的单元测试：`h264_dec` 的 B slice 测试（报 `UnexpectedBSlice`）、`dec_surface::classify`（归到换解码器）、`hw_chain`（换解码器、写原因、换了之后等关键帧）。要在真硬件上验证，需要一个真的 B 帧样本（例如 x264 或 FFmpeg 编一个 Main profile 带 B 帧的短片，放进仓库当固定样本）。
- **设备丢失**：这台机器上触发不了（拔显卡、驱动重置），由 `hw_chain` 和 `classify` 的单元测试用假解码器覆盖；`frame_failure` 里查 `GetDeviceRemovedReason` 的那一支没在真硬件上走过。

### 5.3 延迟门槛（办公室 hw_quality 跑，CI 判不了）

`decode_latency_of_media_foundation_decoder` 末尾 `check_gate`。**量尺要分得出好坏**（CLAUDE.md）：原来比两个 p50，同一个系统解码器两次运行在 1080p 差 0.17 ms（5.60 对 5.77），
门槛的余量（0.09 ms）在噪声里，好坏分不开。现在（统计在 `peerdesk_e2e::gate_stats`，Linux 上有单元测试）：

1. **成对比较**：同一次运行里，每一帧交替让两个解码器各解一遍（偶数帧系统解码器先，奇数帧我们先，抵消先后顺序和显卡时钟的影响；30 Hz 节拍，因为两遍放不进 60 Hz 的 16.7 ms），
   取每帧的差（我们 − 系统），算平均和标准误差。**平均差减两倍标准误差仍大于 0 才算“显著地慢”，才失败**；噪声大时不判慢也不判快。成对的帧少于 30 个判不了，也算失败。
   （任务书写的是“mean + 2 SE > 0”：按字面它在噪声里也会失败，我取的是它的意图——显著地慢，即置信区间的下界大于 0。）
2. **对记录的基线**：60 Hz 下 p50 超过 `基线 + 2 × p50 的标准误差` 才失败，标准误差取自本次运行里的帧间波动（正态近似 1.2533·sd/√n）。基线数字不放宽（8.86 / 5.76 ms，只升不降）。
3. **每帧当次交出**（不攒帧）：硬性，一帧都不许差。D3D11 解码器打不开直接失败，不能“没数据所以过了”。

办公室数据：8.32 对 8.86、5.51 对 5.60（上一次），7.41 对 9.01、5.48 对 5.77（这次）；同一个系统解码器在 1080p 的两次是 5.60 和 5.77。

### 5.5 步骤 6：零拷贝显示（设计，只有计划，没有代码）

#### 现在的显示路径（读过代码）

`D3D11 解码 → StagingReader（CopySubresourceRegion 到暂存纹理，Map 等显卡，CPU 拷出）→ Nv12（内存）→ YuvView::set(Arc<Nv12>)
→ eframe 的 GL 回调里 Nv12Renderer::upload（两次 glTexSubImage2D：R8 亮度、RG8 色度）→ paint（片元着色器 BT.601 有限范围转 RGB）`
（`crates/media/src/gl.rs`、`crates/client/src/gui/yuv.rs`）。eframe 0.32 的 glow 后端，Windows 上是 WGL 上下文，仓库里目前没有任何 WGL 扩展代码。
`YuvView::take_upload` 已经在统计上传耗时（微秒），所以“上传”这一段现在就有数。

**零拷贝能省什么、不能省什么（别夸大）**：第 0b 节的数据里，读回 8.01 ms = Map 等待 5.40 + CPU 拷出 2.55（2240×1400）。
Map 等待大部分是显卡在解这一帧，**不是拷贝**，换成零拷贝它不会消失，只是从 `Map` 挪到“GL 采样前要等显卡解完”。
真正省掉的是：CPU 拷出 2.55 ms、`Nv12` 内存分配和写入（4.7 MB/帧）、GL 上传（`take_upload` 的数，办公室还没单独报过）、以及这些带来的内存带宽和 CPU 占用。
所以指标要同时看“解码到上屏的延迟”和“每帧 CPU 时间/拷贝字节”，不能只看前者。

#### 规范和同行怎么做（读了原文的部分和没读到的）

读了原文（`KhronosGroup/OpenGL-Registry` 的 `WGL_NV_DX_interop.txt`、`WGL_NV_DX_interop2.txt`，2011 年 NVIDIA）：
- 能注册成 GL 对象的是 `ID3D11Texture2D` 等，**D3D 资源必须是 `D3D11_USAGE_DEFAULT`**；D3D11 设备**必须是多线程的**（表里写 “XXX Must be multithreaded”，原文自己都标了 XXX）。
- `wglDXOpenDeviceNV` 对“设备所在的显卡 GL 访问不了”返回 `ERROR_NOT_SUPPORTED`：双显卡机器上 GL 和解码不在同一块卡时，**这个调用会直接告诉我们**，这就是回退的触发点。
- 用之前必须 `wglDXLockObjectsNV`，用完 `wglDXUnlockObjectsNV`；原文说 Lock/Unlock 是 GL 和 DirectX 之间的同步点（“保证一边的渲染完成后另一边才接手”）；不加锁访问或锁着时从 D3D 访问，行为未定义。D3D 和 GL 不能同时读写同一资源。
- **规范里一个字也没提格式。** 没有 NV12，也没有说哪些 DXGI 格式能注册。所以“NV12 能不能直接注册、GL 那边看到什么”规范回答不了，只能在三家显卡上实测（和第 3 节“大概率不能”的说法一致，现在确认：那是未定义，不是已知不支持）。
- 同一规范是 NVIDIA 写的；AMD、Intel 都实现了这个扩展，但行为是否一致规范里没有，也没有覆盖面数据。

读了原文的同行做法：
- **mpv** `hwdec_d3d11egl.c`：整个依赖 ANGLE（`EGL_ANGLE_stream_producer_d3d_texture`、`EGL_NV_stream_consumer_gltexture_yuv`，从 ANGLE 的 EGL 设备取 `EGL_D3D11_DEVICE_ANGLE` 拿到 D3D11 设备），不是 WGL。mpv 的 GL 本来就跑在 ANGLE 上。
- **ANGLE `EGL_ANGLE_d3d_texture_client_buffer`**（Chrome 的零拷贝）：明确支持 `DXGI_FORMAT_NV12`、`P010` 等，平面格式必须带 `EGL_D3D11_TEXTURE_PLANE_ANGLE` 选平面，每个平面当一张 R8 / RG8 GL 纹理。这正是我们现在 `Nv12Renderer` 要的两张纹理，**没有颜色转换**。代价是整个 GL 栈换成 ANGLE，对 eframe 不现实（第 3 节 C 方案）。
- **Chromium** 的 `d3d11_texture_selector.cc`：有“绑定（直接用解码输出）”和“拷贝（视频处理器转成别的格式再给）”两条，AMD 上因为共享句柄的解码输出顶部几行花（驱动问题表 507）强制走拷贝。（这条来自第 2 节读源码的结果；本次没有重读。）
- **libplacebo**（mpv 的 `--gpu-api=d3d11/vulkan`）：用原生 D3D11 或 Vulkan，不走 WGL 互操作；Vulkan 走 `VK_KHR_external_memory_win32`。**本次没有读它的源码**，只是知道方向，不据此设计。

#### 方案：带自检、能回退的 WGL 互操作（第 3 节的 B，细化）

不换 eframe、不换 GL 后端，只在 `YuvView` 的 GL 回调里多一条路径。分两步，**先量能不能直接注册 NV12，再决定要不要做 VP 转换**：

1. **步骤 6.0（实验，一两天，办公室跑）**：一个 `-- --ignored` 的小测试，对每块显卡试：
   (a) `wglDXOpenDeviceNV(解码用的设备)`：成不成，`GetLastError`；
   (b) 解码输出的 NV12 纹理（单张，非数组）`wglDXRegisterObjectNV(TEXTURE_2D)`：成不成，GL 看到的是什么（`glGetTexLevelParameteriv` 的内部格式、能不能采样、采出来的是亮度还是乱码）；
   (c) 视频处理器转成 BGRA 的渲染目标纹理再注册，采样结果和现有路径比。
   (b) 通了就不需要 VP 转换（着色器不变，还省一次显存里的转换），但 NV12 在 GL 里怎么表示没有规范可依，只信实测；(c) 是已知规范内的路线。两条结果写进本文档，三家（Intel、NVIDIA、AMD）各一栏。
2. **步骤 6.1（做）**：按 6.0 的结果做 (b) 或 (c)。
   - **设备**：解码用的 D3D11 设备要打开 `ID3D11Multithread::SetMultithreadProtected(TRUE)`（规范要多线程）；设备所在适配器必须是 GL 在用的那块：用 `GL_RENDERER`（`gl::describe` 已经读了）对 DXGI 适配器描述；对不上不打开，打得开 `wglDXOpenDeviceNV` 但返回 `ERROR_NOT_SUPPORTED` 同样回退并写原因。这要求解码器的适配器选择听显示的，现在是反过来（MFT 按自己的方式选卡）。
   - **纹理**：解码输出是纹理数组的一片，不能直接注册成 `TEXTURE_2D`；所以 `CopySubresourceRegion`（NV12 → NV12 单张，6.0 (b)）或 `ID3D11VideoProcessor`（NV12 → BGRA，6.0 (c)）到**一小圈（2–3 张）专用纹理**，`D3D11_USAGE_DEFAULT`、`BIND_SHADER_RESOURCE`（VP 路径加 `BIND_RENDER_TARGET`）。**注册一次，循环使用**（`wglDXRegisterObjectNV` 贵，不能每帧做）。VP 的色彩空间必须设成 BT.601 有限范围（我们编码端就是这个；Chrome 的 497 条说 NVIDIA 的 VP 在某些色彩空间组合下会静默输出全零，所以要有全零检测）。
   - **线程和同步**：解码在解码线程，GL 在界面线程。D3D 即时上下文不能两个线程同时用：拷贝/VP 在解码线程做完后 `Flush`，把“这一张纹理的序号”交给界面线程；界面线程 `wglDXLockObjectsNV` → 采样 → `wglDXUnlockObjectsNV`。纹理圈里没被占用的才能写（占用计数，和 `SlotPool` 同一套规矩）；界面线程来不及时丢旧帧、用最新的（远程桌面要最新不要全部）。
   - **`unsafe`**：WGL 函数指针和 `wglDX*` 调用，只放进一个新的系统接口文件（建议 `crates/media/src/wgl_interop.rs`，加进 `scripts/coverage.sh` 的排除名单，理由写脚本注释里），每处写 `// SAFETY:`。互操作的状态机（空闲/已写/已锁/已丢）写成不碰系统的纯逻辑，Linux 上全测。
3. **步骤 6.2（自检和回退，必做，不静默）**：第一次用之前，拿解码出来的**真实第一帧**（不是合成画面）两条路都显示一遍：现有读回 + 上传路径、互操作路径，各自画进一个 FBO 读回比较。
   - 比较标准：互操作路径用 VP 转换时不可能逐字节相同（VP 的色度上采样和取整和我们的着色器不同），所以用 **PSNR 门槛**（先测，再定；初值参考：同一路径内逐字节相同必须 0 处不同，跨路径要 ≥ 办公室实测值减余量，**只升不降**）；用 6.0 (b) 直接注册 NV12 时着色器是同一个，应当逐字节相同，不同就是互操作的 NV12 表示有问题。
   - 不过关、`wglDXOpenDeviceNV`/`Register`/`Lock` 任何一步失败、采样出全零、连续 N 帧锁失败：回退到读回路径，日志写“为什么、在哪块显卡上、驱动版本”，并记进 `gpu_quirks` 同一份清单，下次启动对这块卡直接不试。运行中回退要在界面线程下一帧生效，不丢画面（读回路径一直是热备：解码器仍然能出 `Nv12`，代价是互操作开着时多一次读回，所以**默认只在自检过关后才关掉读回**，可以在“只读回”“互操作 + 读回对比”“只互操作”三档之间切，调试用环境变量）。
   - 默认关，`PEERDESK_D3D11_INTEROP=1` 打开，直到 NVIDIA/AMD 数据齐（和 `PEERDESK_D3D11_DECODE` 同一套规矩）。

#### 度量（进办公室 hw_quality，成对比较，用 `gate_stats`）

- **主指标：解码到可显示**，从 `decode` 调用开始，到界面线程里这一帧的采样画完（用 `glFinish` 或 GL 时间戳查询，只在测试里开）。对照组是现在的读回 + 上传 + 采样，同一批帧交替跑，成对差和标准误差，**显著更慢才失败**。期望：不比现有路径慢（Map 等待还在，只是挪了位置），门槛先设“不显著更慢”，用实测数据再升。
- **副指标（零拷贝真正买到的）**：每帧 CPU 时间（`GetThreadTimes`，解码线程和界面线程分别）、每帧 CPU 拷贝字节数（读回路径 4.7 MB，互操作路径应为 0）、`take_upload` 的上传耗时。这些才是 2240×1400 / 60 Hz 下省出 CPU 给其他事的证据；只有它们改善、主指标持平，也算成功，要在文档里这么写，不要拿“延迟降了 X ms”来讲。
- **正确性**：见 6.2：互操作显示结果和读回显示结果的 PSNR / 逐字节比较，用真实编码流（办公室 QSV 编出来的 60 帧，和第 0b 节同一批）。
- **稳定性**：长跑（30 分钟）中纹理圈不泄漏（占用计数回零）、没有 `Lock` 失败；窗口缩放、全屏切换、显示器热插拔（GL 上下文重建时要重新注册）各一次。

#### 风险

| 风险 | 说明 | 对策 |
|---|---|---|
| 厂商差异 | 规范 2011 年只有 NVIDIA 一家写，规范没说格式；AMD、Intel 的行为、速度没有覆盖面数据；Chrome 有 AMD 共享纹理顶部花的前科（507） | 6.0 三家实测后才定；自检不过就回退；先只对测过的厂商和驱动打开 |
| 双显卡（Optimus、AMD 混合） | GL 在一块卡、解码在另一块；互操作要么打不开（`ERROR_NOT_SUPPORTED`），要么能开但每帧跨卡拷贝，比读回还慢 | 适配器对照（`GL_RENDERER`）；打开后再用主指标和读回路径比一次，更慢就回退 |
| 同步 | Lock/Unlock 是唯一同步点；D3D 侧忘了 `Flush`、或另一线程还在写，画面撕裂、花屏、或驱动崩溃，且只在某些驱动上出现 | 占用计数 + `Flush` + 注入测试；长跑；崩溃不能拖垮整个客户端（先在同进程里做，后续可考虑在子线程里打开并带超时） |
| GL 上下文丢失 | 窗口重建、显示器热插拔、`eframe` 重建 GL 上下文，注册的对象全部失效 | 回调里检测上下文变化，重新注册；不能就回退 |
| 色彩 | VP 色彩空间不对会偏色，NVIDIA 在某些组合下输出全零；GL 侧如果选了 sRGB 内部格式会二次伽马 | 6.2 的 PSNR 门槛、全零检测、BT.601 有限范围写死并测 |
| 维护面 | 新增 `unsafe` 的系统接口、一套回退逻辑，每家驱动一个怪癖清单 | 纯逻辑放 Linux 全测、系统文件小而薄；怪癖进 `gpu_quirks`，和解码器共用一份 |
| 收益不如预期 | Map 等待不会消失；如果上传只占零点几毫秒，零拷贝的主要价值是 CPU 和内存带宽，而不是延迟 | 6.0 之前先让办公室报 `take_upload` 的数；如果上传加 CPU 拷出加起来占比小，**这一步可以不做** |

#### 不做的

- ANGLE（Chrome 的零拷贝）：要换整个 GL 后端；mpv 只在整个跑在 ANGLE 上时才这么做。
- `GL_EXT_memory_object_win32`、换 wgpu/D3D 显示：第 3 节 D、E，改动面比收益大，理由不变。
- DirectComposition / 叠加层（overlay）：能做到硬件叠加，但界面的工具条要盖在画面上，叠加层做不到。

#### 先决条件和下一步

1. 办公室跑一次现有 `take_upload` 的数（2240×1400），决定值不值得做。
2. 6.0 实验，三家显卡的表。
3. 数据支持再写 6.1、6.2。每一步都先交数据和代码，我审完再继续。

## 6. 许可证

- Chromium 是 BSD-3-Clause（`LICENSE` 文件第一行 `Copyright 2015 The Chromium Authors`，三条款），cros-codecs 是 BSD-3-Clause（`Copyright 2022 The ChromiumOS Authors`，已经在 `THIRD_PARTY_NOTICES.md` 里有一段，Linux 路径在用）。两者都和 Apache-2.0 兼容，不带 GPL/AGPL。
- 移植时要在 `THIRD_PARTY_NOTICES.md` 加一段 **Chromium**（BSD-3 全文 + 版权行 `Copyright 2015 The Chromium Authors`），并写明下表，哪些文件改编自哪里：

| PeerDesk 文件（计划） | 改编自 |
|---|---|
| `crates/media/src/dxva_h264.rs` | Chromium `media/gpu/windows/d3d_h264_accelerator.cc`（DXVA 参数填法）、`d3d_video_decoder_wrapper.cc`（slice 数据和 bitstream 缓冲组装） |
| `crates/media/src/d3d11dec.rs` | Chromium `d3d11_video_decoder_wrapper.cc`、`d3d_decoder_configurator.cc`、`d3d_picture_buffer.cc`、`supported_profile_helpers.cc` |
| 驱动问题表 | Chromium `gpu/config/gpu_driver_bug_list.json`（事实数据，也按 BSD-3 标注来源） |
| `crates/media/src/h264_dec.rs`（步骤 2） | cros-codecs `src/decoder/stateless/h264.rs`（BSD-3，已在清单里，补文件对应关系） |

- 每个改编的源文件头部写来源路径和版本（第 0 节的提交号），保留原版权行。
- Chromium 的 BSD-3 第三条（不得用 Google 名义推广）：文档和界面不要写“基于 Chrome”之类的宣传语，只在 NOTICES 里写来源。

## 7. 推荐

1. **先别动手移植，先等第 0 步的实机数据**，按第 4 节判据走：它能回答“是不是真在走 DXVA”（现在这件事没验证过）、“当次交出的比例”、“读回占多少”。三个问题里任何一个的答案都可能让移植变得不必要或换成更便宜的办法。
2. **第一优先**是 0b（便宜、不依赖移植、能回答读回和互操作能不能用）。
3. 如果数据显示 MFT 晚交帧或 DXVA 实际没走起来又修不了，才做步骤 1→4，顺序不要换：数据层 → 状态机（Linux 全测）→ D3D11 后端（实机）→ 接进产品。
4. 难的部分不在解码，在“**稳**”：驱动黑名单、回退链、丢包恢复，这三件 Chrome 都是靠多年的线上数据补出来的（第 2.5 节条目的 bug 号都是后补的）。所以第 8 节的“跟上游”不是可选项。

## 8. 以后怎么跟上游（How to follow upstream later）

Chrome 的价值有很大一部分是它不断补的兼容性修复（第 2.5 节每一条都是一次线上故障后加的）。移植之后要持续拿到这些，办法：

**基线和记录**：本文第 0 节的两个提交号是“我们对齐到哪一版”。每次对完，把新的提交号和日期写回第 0 节（并在 `THIRD_PARTY_NOTICES.md` 对应文件头里同步）。

**要比的文件**（Chromium，`media/gpu/windows/` 除非另写；按“出问题的概率”排）：

| 优先级 | 文件 | 为什么 |
|---|---|---|
| 1 | `gpu/config/gpu_driver_bug_list.json`，只看和 `d3d11_video_decoder`、`dxgi_zero_copy`、`decode_into_array_texture`、`video_decoder_shared_handle`、`yuv_vp`、`nv12` 相关的条目 | 新的驱动故障都先出现在这里；只有数据，直接对我们的驱动表 |
| 1 | `d3d_h264_accelerator.cc`、`d3d_video_decoder_wrapper.cc`、`d3d11_video_decoder_wrapper.cc` | DXVA 怎么填、缓冲怎么交，出 bug 时改的就是这里 |
| 2 | `d3d_decoder_configurator.cc`、`supported_profile_helpers.cc`、`d3d11_video_device_format_support.cc` | 选配置、探测分辨率、厂商特例 |
| 2 | `d3d_video_decoder.cc`、`d3d_picture_buffer.cc`、`d3d11_texture_selector.cc`、`d3d11_copying_texture_wrapper.cc` | 缓冲个数、占用、拷贝路径 |
| 2 | `media/gpu/h264_decoder.cc`、`h264_dpb.cc`（Chrome 自己的 DPB）和 `media/parsers/h264_parser.*`（本检出里没有，要时 `sparse-checkout add media/parsers`） | 和 cros-codecs 的同类逻辑对照，找我们状态机里漏掉的情形（gap、MMCO 边界、SPS 变化） |
| 3 | `gpu/config/gpu_blocklist` 和 `gpu_control_list` 的版本比较规则（`nvidia_driver` 版本号格式等） | 版本区间怎么比，我们的表要一致 |
| 3 | D3D12 的 `d3d12_video_decoder_wrapper.cc`、`d3d12_video_decode_task.cc` | 只看：`kD3D12VideoDecoder` 是否被默认打开。一旦默认打开，说明微软/各厂商把重心移了，我们要评估 |

cros-codecs：对 `src/codec/h264/{parser,dpb,picture}.rs` 和 `src/decoder/stateless/h264.rs`（我们的拷贝）看上游的提交（`git log 7a4211c.. -- src/codec/h264 src/decoder/stateless/h264.rs`），
重点是解析错误、DPB 边界的修复。因为 Linux 路径依赖固定到 `=0.0.6`，升版本是一次有意的动作：升之前跑 Linux 的 VA-API 测试和我们步骤 2 的状态机测试。

**怎么比**：
1. 用本机稀疏检出：`git -C <chromium> fetch --depth=N origin main`（浅检出，没有历史；要看某个文件两版之间的差，就用 `git diff <旧提交> <新提交> -- <路径>`，需要先把两个提交都 fetch 下来），
   或者对固定的文件列表，两版各取一份直接 `diff -u`。**不要用 googlesource 的 `+log` 页面**（要登录）。
2. 结果只看三类：(a) 驱动表条目增删，直接合进我们的表（单元测试照步骤 5 加）；(b) DXVA 填法或调用顺序的变化，对应改步骤 1/3 的代码，并用步骤 3 的逐字节比较复测；(c) 新的 `D3DStatus` 码或新的回退，评估我们是否缺这个回退。
3. 每次对完，记录：对到哪个提交、看了哪些文件、采纳/不采纳哪些改动及理由（写进本文件末尾的“上游对照记录”表）。

**频率**：
- 每月一次（驱动表和第 1 优先的三个文件，约一小时）；
- 每个 Chrome 稳定版发布后（约每 4 周）看一次第 1 优先级的 `git diff`，只看有变化的；
- **出事件时马上查**：用户反馈某块显卡花屏、卡顿、黑屏，先在 `gpu_driver_bug_list.json` 里按厂商 ID 和驱动版本找，这通常是最快的答案；
- 每半年做一次完整对照（第 2 优先级的文件、`h264_decoder.cc`）。

**脚本化**（步骤 7，约 100 行 shell/Python）：`scripts/chromium-d3d-diff.sh` 读上面的文件清单和“上次对到的提交”，输出变化文件的差异摘要，给人看；不自动合并。

### 上游对照记录

| 日期 | Chromium 提交 | cros-codecs | 看了什么 | 采纳 / 不采纳 |
|---|---|---|---|---|
| 2026-12-05 | `b620a4358dba923494ff8ab332778726579c28ab` | 0.0.6 / `7a4211c57ac2e791412f40df2c22fd2cf81104f6` | 基线，读了第 2 节列的文件 | — |

## 9. 没做、没查到的

- **没有数据**：第 0 步的测量在 Linux 上跑不了（要 Windows 实机），本文没有任何解码耗时数字。本机只做了 `x86_64-pc-windows-gnu` 的 clippy（`-D warnings`）干净。
- **Chrome 为什么从旧的 MFT 路径换到 D3D11VideoDecoder 的提交说明没查到**（浅检出、`+log` 要登录）。第 4 节“能读出来的”部分都是代码依据，“推断”部分标了。要补，需要能拉 Chromium 历史的环境（或者能看 crbug 的），按 `d3d11_video_decoder.cc`（旧名）的第一批提交查。
- `MbaffFrameFlag` 的写法（第 2.2 节）和缩放矩阵的顺序（第 2.2 节）两处我没有对规范，移植时第一步要核。
- WGL_NV_DX_interop2 不接受 NV12 这一条（第 3 节）是凭记忆，没有读扩展规范；其余第 3 节的“各厂商支持情况”同样没有数据。
- 第 4 节“推断”里的延迟和丢包恢复，都等第 0 步数据。
- `x86_64-pc-windows-msvc` 只试了无特性编库（通过），没试带 `backend`，没链接。
- 没有量 CI 的 Windows 机器有没有 D3D11 视频解码（预期没有，WARP 不支持 D3D11 video decode）；步骤 3 的验证依赖实机。
