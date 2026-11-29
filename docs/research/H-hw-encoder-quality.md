# 硬件编码器的画质：为什么 Quick Sync 上画面停下后一直糊（第 1 步：现象和根因）

> 2026-11-29。标注：**[已核实]** 读过原文（文档源文件或源码，下面给出文件和行）；**[未核实]** 没读到原文，只凭记忆或推断，落地前要再查。
> 第 1 步只量、只找根因，不改产品行为。产品代码的改动只有：码流里读片 QP 的模块（`crates/media/src/slice_qp.rs`，还没接进编码路径）、
> Media Foundation 胶水里给测量用的入口（软件 MFT、属性清单）。修法（第 2 步）在第 6 节，等评审。

## 0. 结论

1. **补清晰在硬件编码器上按帧数停，不按画质停**（`crates/media/src/lib.rs` 的 `finish`：`REFINE_FRAMES = 12`）。
   用户 14 场会话的逐帧记录里，停下后补了 10 帧以上的有 265 次，其中 255 次（96%）最后一帧还有 1 KB 以上——编码器还在出残差，我们就不再喂了。
   之后画面不动就一帧不发，糊多久取决于用户多久不动。
2. **12 帧一共只有约 70–100 KB，离补清晰差一个数量级。** 同样 2240×1400 的桌面，OpenH264 按 QP 补到收敛要 1.2–1.4 MB
   （27–37 帧，0.6–0.8 秒，边缘 PSNR 16 → 37 dB，本文的测量）。
3. **Quick Sync 的码控只用了我们给的预算的一小部分**（每帧字节/预算的中位数各场 0.10–0.36，多数在 0.13–0.26；按总量 21–36%），画面在变和补清晰时都一样。
   目标 8–26 Mbps，实际出 1–2 Mbps。画质受编码器自己的码控限制，不受网络限制。为什么少用，从字节数看不出来，
   要到那台机器上读片 QP 和填充数据才能定（第 5 节，需要产品负责人跑一次）。
4. **1 Mbps 起步的第一个关键帧（25–35 KB，预算的 13–18 倍）是“刚连上糊”的直接原因，但不是“一直糊”的原因**：
   按 5.3 Mbps 重开时关键帧 103 KB，后面照样 12 帧就停。
5. **只要画面有一点动静就不补清晰**（设计如此：“画面一直在变时不补”）。测量里一连上就打字 2 秒，没动的区域一直停在关键帧的画质
   （边缘 PSNR 17 dB），软件编码也一样。真实桌面上鼠标、光标、时钟让画面很少完全静止，这一条和第 1 条叠加。要不要改放到第 2 步讨论。
6. 控制端（Intel Mac）解码每帧固定 20 或 39 ms，和帧大小、是否补清晰无关（相关系数 0.01–0.28）：不是码流解码慢，是每帧固定的开销，
   要单独查（第 4.3 节）。

## 1. 原文：Media Foundation 的 H.264 编码器能怎么控画质

来源是微软文档的源文件（`MicrosoftDocs/win32` 仓库 `desktop-src/medfound/`、`desktop-src/codecapi/`，`MicrosoftDocs/sdk-api`），都 **[已核实]**。

| 属性 | 原文 | 对我们意味着什么 |
|---|---|---|
| `CODECAPI_AVEncCommonRateControlMode` | `h-264-video-encoder.md`：CBR（“leaky bucket”，目标是 `AVEncCommonMeanBitRate`）、`PeakConstrainedVBR`（漏桶的排空速率是 `AVEncCommonMaxBitRate`）、`Quality`（“tries to achieve a constant quality level, given by the AVEncCommonQuality property”）、`UnconstrainedVBR`（默认）。枚举里还有 `LowDelayVBR:4`、`GlobalVBR:5`、`GlobalLowDelayVBR:6`（“H.264 extension”，`ne-codecapi-eavenccommonratecontrolmode.md`）。属性页写它是“static encoder properties”（那一句讲的是 UVC 摄像头编码器）。 | 我们现在用 CBR。换模式要在开编之前。 |
| `CODECAPI_AVEncCommonMeanBitRate` | “This property is ignored if the rate control mode is eAVEncCommonRateControlMode_Quality.”“In Windows 8, you can set the average bit rate during encoding. If the bit rate changes, the encoder uses adaptive encoding.” | 运行中改码率是文档允许的（讲的是微软自带的软件编码器；硬件厂商各自实现）。 |
| `CODECAPI_AVEncCommonBufferSize` | “Sets the buffer size, in bytes, for constant bit rate (CBR) encoding.” 属性页：H.264 是 HRD 的大小，单位字节。没写能不能运行中改。 | 我们按“100 ms 的量”设，单位用的是**比特**（`bps × 100 ms`），应当是字节：现在给的缓冲是本意的 8 倍（0.8 秒的量）。见第 5 节 R4。 |
| `CODECAPI_AVEncCommonQuality` | 1–100，默认 70；“applies when the rate control mode is quality-based VBR”；“In Windows 8, this property can be set at any time during encoding. Changes are applied starting at the next input frame. Internally, the encoder converts this property to an AVEncVideoEncodeQP value.” | 质量模式下可以逐帧改。 |
| `CODECAPI_AVEncVideoEncodeQP` | “Valid range: 16–51. The default value is 24. This property applies when the rate control mode is eAVEncCommonRateControlMode_Quality.”“If both properties are set, AVEncVideoEncodeQP overrides.” 属性页：64 位里四个 16 位字段（默认、I、P、B），“you should assume encoders will only look at the default QP”。认证的硬件编码器**必须**支持（“required” 清单）。 | **质量模式 + 逐帧设 QP** 是文档里唯一“必须支持”的直接控 QP 的办法：下限 16。 |
| `CODECAPI_AVEncVideoEncodeFrameTypeQP` | I、P、B 各一个 QP，0–51，默认 26；“This is a dynamic encoding property meaning that a new value can be set any time during the encoding session.” 可选（Windows 8.1）。 | 支持的话可以到 16 以下。 |
| `CODECAPI_AVEncVideoMinQP` | “Valid range: 0–51. The default value is 0. This property applies to all rate control modes. The encoder should not produce a QP value lower than what is specified.” 可选。 | 限制最好画质（省流量）。 |
| `CODECAPI_AVEncVideoMaxQP` | “This is a static property meaning that it can only be set before the encoding session starts.” 默认 51。可选（Windows 8.1）。 | 限制最差画质，只能开编前设；码率不够时编码器只能丢帧。 |
| `MFSampleExtension_VideoEncodeQP` | “Specifies the quantization parameter (QP) that was used to encode a video sample. The H.264 Video Encoder sets this attribute on the output samples.” | 微软软件编码器会报 QP；硬件 MFT 报不报没有保证。我们直接从码流读（第 3.1 节），不依赖它。 |
| LTR：`AVEncVideoLTRBufferControl`（静态）、`MarkLTRFrame`、`UseLTRFrame`（动态） | 三页都读了；可选。 | 和画质无关，丢帧恢复用（以后的事）。 |

没读到的：Intel 自己关于 Quick Sync MFT 支持哪些属性的文档（没找到公开的清单）**[未核实]**。所以加了一个直接问编码器的办法：
`MfEncoder::codec_api_report`（`IsSupported`、`IsModifiable`、`GetValue`、`GetParameterRange` 逐个属性问），测量程序在 Windows 上先打印它。

## 2. 原文：同行怎么驱动硬件编码器编静止的屏幕

- **WebRTC（屏幕共享的零赫兹模式）[已核实]**：画面不动时重复送同一帧，直到“画质收敛”才降到每秒一帧的保活。
  `video/frame_cadence_adapter.cc`：“Convergence means QP has dropped to a low-enough level to warrant ceasing to send identical frames at high frequency”；
  `frame_cadence_adapter.h`：`kZeroHertzIdleRepeatRatePeriod = 1000 ms`。收敛的判断在 `video/quality_convergence_monitor.cc`：
  QP 不高于静态门限就算收敛；否则看重复帧的 QP 序列，最近 6 帧的平均不再低于之前 6 帧的平均、且低于动态门限才算。
  **按 QP 停，不按帧数停。** 硬件编码器不报 QP 时从码流里读：`video_stream_encoder.cc` 的 `qp_parsing_allowed_` 和
  `modules/video_coding/utility/qp_parser.cc`（H.264 用 `H264BitstreamParser`）。
- **Chromium 远程桌面 [已核实]**：`remoting/protocol/webrtc_video_encoder_wrapper.cc`：“Top-off until the best quantizer value is reached.
  `top_off_active_ = (frame->quantizer > kMinQuantizer)`”，`kMinQuantizer = 10`、`kMaxQuantizer = 50`（VP8/VP9 的量化器）。也是按量化器停。
- **Chromium 用 Media Foundation 编 H.264 [部分核实]**：`media/gpu/windows/mf_video_encoder_switches.cc` 里
  `kMediaFoundationUseSWBRCForH264Camera` 和 `kMediaFoundationUseSWBRCForH264Desktop` 都是默认打开——H.264 默认不用 MFT 自己的码控，
  用 Chromium 自己的“软件码率控制器”逐帧给 QP；`mf_video_encoder_util.h`：`kH264MinQuantizer = 16`、`kH264MaxQuantizer = 51`，
  `kH264DesktopSWBRCMaxQuantizer = 35`（“keeps minimum video quality at the expense of motion”）。
  主文件（`media_foundation_video_encode_accelerator.cc`）这次没取到（镜像限流），它具体设哪个模式、哪个属性 **[未核实]**，第 2 步动手前要读。
- **Sunshine [已核实]**（`src/video.cpp`）：Intel 上不走 Media Foundation，走 FFmpeg 的 `h264_qsv`：`low_delay_brc = 1`、`vcm = 1`、`async_depth = 1`、
  `max_dec_frame_buffering = 1`，`rc_buffer_size = bitrate / framerate`（一帧的量）。它的 `h264_mf` 只给高通用（“Qualcomm MF encoder”，CBR + `display_remoting`）。
  Sunshine 是游戏串流，画面一直在变，没有“停下后补清晰”这回事，这一点不能照搬。
  （`mf.rs` 里“Sunshine 用 FFmpeg 的 MF 编码器时也这么设”指的就是这个高通的配置，不是 Intel 的。）
- FFmpeg `libavcodec/mfenc.c` [已核实]：`global_quality > 0` 时设 `AVEncVideoEncodeQP`；`rate_control` 可选 `cbr / pc_vbr / u_vbr / quality / ld_vbr / g_vbr / gld_vbr`。

业内的共同点：**(a) 静止时补清晰按 QP 判断收敛；(b) 硬件编码器的 QP 从码流读；(c) Chromium 对 MF 的 H.264 干脆自己管 QP。**
我们软件编码已经是 (a)(c)，硬件编码三条都没有。

## 3. 量尺

### 3.1 片 QP 解析（`crates/media/src/slice_qp.rs`）

从 Annex B 码流读 SPS、PPS、片头，算 `SliceQPY = 26 + pic_init_qp_minus26 + slice_qp_delta`；同时数填充数据（NAL 类型 12）的字节数
（CBR 编码器码率用不完时拿它凑数）。和 OpenH264 对过：我们让它用 QP 36、24、18、40 编，码流里读出来一样（单元测试
`matches_the_qp_openh264_was_told_to_use`）。读到的是片的起始 QP，编码器在片里逐宏块再调时它是近似值。
B 片、加权预测、片组不认，返回 `None`。行覆盖率 99.3%。

### 3.2 真编码器的测量（`crates/e2e/tests/hw_quality.rs`，`#[ignore]`）

放在 e2e 包里是因为要用它的仿真桌面（窗口、文字、视频区域），media 包不能反过来依赖 e2e。
量的是产品的 `H264Encoder`（补清晰的逻辑在里面），后端是本机真的编码器，按真实时间 60 帧的节拍交帧，2240×1400（用户那台机器的尺寸）：

- A 会话开头：第一帧按 1 Mbps 的预算，0.3 秒后升到 7.4 Mbps，画面不动 3.3 秒；
- B 打字 2 秒、切一次窗口，停下 3 秒：停下后 0、0.5、1、2、3 秒的画质；
- C 连续滚动 2 秒，7.4 Mbps 和 20 Mbps 两档：字节数占预算多少。

每帧记字节数、预算、片 QP、填充字节；编完离线解码，算“控制端此刻显示的画面”对“被控端此刻的画面”的亮度 PSNR：整幅的，和只算边缘像素的
（相邻像素亮度差之和大于 64 的像素：文字笔画和边框，糊了先坏在这里）。

运行：`cargo test --release -p peerdesk-e2e --test hw_quality -- --ignored --nocapture`（`PEERDESK_HWQ_CSV=目录` 写逐帧表）。
CI 的 `test + release` 任务（`[win]`、`[mac]`）里加了一步跑它，结果写进运行摘要。现在只量不判。

局限，如实写：
- GitHub 的 Windows 机器没有显卡，硬件 MFT 一个也没有（产品在那里用的是 OpenH264，不是微软的软件 MFT）。为了在 CI 上量同一套
  `ICodecAPI`，`mf.rs` 加了打开微软软件 H.264 MFT 的入口（同步 MFT，`open_software`），**只给测量用**。它的码控不是 Quick Sync 的，
  能回答“属性设不设得上、运行中改码率起不起作用、补清晰的帧数够不够”，不能回答“Quick Sync 为什么少用预算”。
- 仿真桌面不是用户的真实画面（文字是画出来的窗口内容）。绝对的 PSNR 数字不能和用户的屏幕直接比，只在后端之间比。
- Windows 的同步 MFT 路径我在 Linux 上只能做到编译通过（`clippy --target x86_64-pc-windows-gnu`），没跑过，第一次 CI 可能要修。

### 3.3 Linux（OpenH264，对照）实测

原始输出在 `data/H-hw-quality/linux-openh264-2026-11-29.txt`。

| 场景 | 结果 |
|---|---|
| A 开头静止 | 首帧 49.5 KB（预算的 23.8 倍）、QP 51，边缘 PSNR 11.5 dB；0.5 秒 25.9；**1 秒 38.3**，之后不变。补清晰 37 帧共 1436 KB，0.80 秒补完，最后一帧 QP 14。QP 每帧降 1：50、49、48…… |
| B 打字后停下 | 打字的 2 秒里边缘 PSNR 中位 17.4 dB（没动的区域一直是关键帧的画质）。刚停下 16.0；**0.5 秒 33.6**；1 秒 36.9，之后不变。补清晰 27 帧共 1173 KB，0.63 秒补完，最后一帧 QP 17。 |
| C 滚动 7.4 Mbps | 字节/预算 p10 0.16、p50 0.26、p90 1.43；QP 中位 37；边缘 PSNR 中位 24.0 dB |
| C 滚动 20 Mbps | 字节/预算 p10 0.09、p50 0.17、p90 0.21；QP 中位 22；边缘 PSNR 中位 36.0 dB |

读法：这块 2240×1400 的桌面补到收敛要 1.2–1.4 MB、QP 降到 14–17。这是“清晰”的参照。
注意 OpenH264 滚动时也只用了预算的 17–26%（中位），所以“少用预算”本身不是硬件独有的现象，要看 QP 才知道是不是已经够清晰（20 Mbps 时 QP 22，是）。

## 4. 用户实测数据（2026-11-29，Mac 控制 Windows，直连，RTT 27–40 ms，无丢包）

数据：文字日志两份，逐帧会话记录（`.pdsr`）被控端 14 份、控制端 9 份。读的办法在 `data/H-hw-quality/`
（`pdsr_dump.rs` 把记录转成文本，`hwq_runs.py` 按类别统计，`hwq_plateau.py` 找等长帧，`hwq_dec.py` 配对两端）。
被控端：“硬件 Intel® Quick Sync Video H.264 Encoder MFT（D3D11）”，2240×1400，60 帧，程序版本 e2ec765。

### 4.1 会话开头（会话 ab653837，00:45:34）

| 帧 | 类别 | 字节 | 预算 |
|---|---|---|---|
| 1 | 关键帧 | 34605 | 1874（18.5 倍） |
| 2 | 变化 | 4401 | 12014 |
| 3–14 | 补清晰 ×12 | 3330 3245 3219 3310 3451 2765 2728 5329 2900 6742 2627 12202 | 11043–13252 |
| — | 之后 9.6 秒一帧不发 | | |

12 帧补清晰一共 51.8 KB，加上关键帧 86 KB。最后一帧 12.2 KB：编码器刚开始把预算用起来，我们停了。
另一场（8046fbe5，00:41）：5.3 Mbps 重开，关键帧 103 KB，补清晰后 26 秒一帧不发。

### 4.2 全部 14 场的统计

| 项 | 数 |
|---|---|
| 关键帧 字节/预算 | 2–18.6 倍（1 Mbps 起步的那一帧 13–18.6 倍，25–35 KB） |
| 变化帧 字节/预算 中位数（各场） | 0.10–0.36（只有 3 帧的一场除外）；总量 21–36% |
| 补清晰帧 字节/预算 中位数（各场） | 0.13–0.32（只有 35 帧的一场 0.63） |
| 补了 ≥10 帧的补清晰 | 265 次；最后一帧 ≥ 1 KB 的 255 次（96%） |
| 一次补清晰的总量（各场中位） | 67–98 KB（一场 151 KB） |
| 第 1 到第 12 帧的大小 | 不下降（各场每个位置的中位数都在 1–12 KB 之间来回），没有收敛的迹象 |
| 编码器丢帧 | 0 |

等长帧：有 9 场出现连续 4 帧以上大小只差几个字节的补清晰帧（例如 84ffaadc 里 61 帧都是 15795±10 字节，c7e97def 里约 100 帧是 5303 字节上下），
当时的预算是它的 3–8 倍。画面不动、QP 稳定时 P 帧应该只有几百字节；几千到一万多字节而且一模一样，像是 CBR 的填充数据，
也可能是编码器每帧固定重编同一块区域。**从字节数分不出来，这是推测**；到那台机器上数 NAL 类型 12 就能定。

### 4.3 控制端解码（Intel Mac，VideoToolbox）

| 会话 | 帧数 | 解码 p50 / p90 ms | 和帧字节数的相关系数 | 关键帧 |
|---|---|---|---|---|
| 84ffaadc、930d9f0c、faec8409、2e36d5f6、8046fbe5（00:27–00:42） | 171–1877 | 38.8–39.9 / 42.7–54.2 | 0.01–0.10 | 56–240 ms |
| ab653837、dd1419f3、c7e97def、c2827ecb（00:45 之后） | 398–994 | 19.6–20.7 / 24.1–32.5 | 0.08–0.28 | 59–221 ms |

按帧大小分五档（<2 KB 到 >40 KB），每档的中位数都一样；变化帧和补清晰帧一样；隔了 0.5 秒以上再来的帧慢 2–19 ms。
1120×700 的那几帧 14 ms。所以这是和像素数有关的每帧固定开销（取回画面、转颜色、上传），不是码流解码；39 → 20 ms 的台阶在 00:42 和 00:45 之间，
原因不明（窗口大小或显示路径变了？）。**要单独查**：20–39 ms 一帧把显示帧率压在 25–50 帧，还直接加在操作延迟上。不在本任务里。

## 5. 根因

- **R1（确定，代码 + 数据）补清晰按帧数停。** `finish` 里硬件编码走 `None if changed || fresh || key => REFINE_FRAMES`、
  `None => refine_left - 1`，另一个出口是帧小于 64 字节。它假设“12 帧够了，或者编码器会自己出空帧”。Quick Sync 两条都不满足：
  12 帧只有 70–100 KB（收敛要 1.2–1.4 MB 的量级），帧也从不小于 64 字节（96% 的情况最后一帧还在 1 KB 以上）。
  仿真没发现是因为仿真只走软件路径（按 QP 判断）；之前 Mac 上的测量（`bench-competitors-2026-11-28.md` 第 2 节）VideoToolbox 12 帧内帧就变小了，所以没暴露。
- **R2（确定是现象，机制未定）Quick Sync 的 CBR 码控不把预算用起来。** 补清晰的帧不随帧序变大也不变小，中位只有预算的 13–32%。
  候选机制，都要真机数据才能分辨：
  (a) 运行中改 `AVEncCommonMeanBitRate` 没完全生效或生效很慢（`set_bitrate` 里 `SetValue` 失败时不记日志，我们不知道）；
  (b) 我们按“每秒 60 帧”给时间戳、实际每秒只交 20–30 帧，编码器按帧分预算时每帧只有 码率/60；
  (c) CBR 在画面简单时已经到了它愿意用的最低 QP，剩下的用填充数据凑（等长帧的现象支持这一条）；
  (d) `DisplayRemoting` 场景或低延迟模式下驱动自己的限制。
- **R3（确定，影响有限）1 Mbps 起步的关键帧很粗**：25–35 KB 编 2240×1400（0.08–0.09 比特每像素）。它决定“刚连上糊”，是大帧规则有意的取舍
  （先送到、再补清晰）。补清晰修好之后它只糊 0.5–1 秒；补清晰不修，它就一直糊。不建议动起步码率。
- **R4（确定，代码）`AVEncCommonBufferSize` 的单位错了**：文档写 H.264 是字节，我们给的是比特数（`bps × 100 ms / 1 s`），按文档算实际是 800 ms 的缓冲。
  这可能解释了关键帧能到预算的 13–18 倍（100 ms 的缓冲放不下 34 KB @ 1 Mbps，800 ms 的放得下）。它让大帧比设计的大，但不是糊的原因；
  改它会改变关键帧大小，要和 R1、R2 一起量，不单独动。
- **R5（设计，待讨论）有一点动静就不补清晰。** 见结论第 5 条。

## 6. 第 2 步的方向（待评审，没动手）

按证据排的顺序：

1. **硬件路径也按 QP 判断补清晰收没收敛**：用 `slice_qp` 读每帧的 QP，喂给和软件路径同一个判断（到最小 QP，或者 QP 不再下降——照 WebRTC
   `QualityConvergenceMonitor` 的两个条件），取代“12 帧”。每个状态要有出口：QP 读不出时退回按字节数判断并记日志；补清晰加总时限和总字节上限，
   到了上限记“超时”。这一条不依赖编码器支持任何可选属性，三个平台通用，先做。
2. **让编码器把预算用起来**（要先有 Quick Sync 真机的属性清单和逐帧 QP）：按能力从强到弱——
   质量模式 + 逐帧 `AVEncVideoEncodeQP`，QP 由我们的 `qp` 模块给（和软件编码共用一个控制器，Chromium 的做法；文档里是认证必须支持的属性，下限 16）；
   不行就留在 CBR、补清晰时把码率临时抬到链路能给的上限；再不行，画面停稳后发一次高质量的关键帧收尾。
3. `set_bitrate` 的 `SetValue` 失败要记日志（现在静默）；`AVEncCommonBufferSize` 的单位改成字节，和上面一起量。
4. 门槛：真编码器上“停下后 0.5 秒内清晰”。清晰的定义建议用量尺的两项同时满足：片 QP 不高于某个值、边缘 PSNR 不低于 OpenH264 对照减几 dB；
   具体数等三个平台的基线出来再定（现在 OpenH264：0.5 秒 33.6 dB、1 秒 36.9 dB）。OpenH264 路径的指纹不能变。

## 7. 还缺什么数据

- Windows、macOS 的 CI 基线：推这个分支（提交带 `[win][mac]`），看 `Hardware encoder quality` 那一步的摘要。
- **Quick Sync 真机**：`ICodecAPI` 属性清单、逐帧片 QP、填充字节。CI 没有 Intel 显卡，只能在产品负责人的 Windows 机器上取。
  最省事的办法是把属性清单和“每秒片 QP 中位数、填充字节数”接进被控端的统计日志（`slice_qp` 已经有了），出一个测试包；这一步要改 `net`，等评审。
