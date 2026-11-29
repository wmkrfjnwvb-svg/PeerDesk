# 硬件编码器的画质：为什么 Quick Sync 上画面停下后一直糊（第 1 步：现象和根因）

> 2026-11-29。标注：**[已核实]** 读过原文（文档源文件或源码，下面给出文件和行）；**[未核实]** 没读到原文，只凭记忆或推断，落地前要再查。
> 第 1 步（c4fd7b4）只量、只找根因。第 2a 步（诊断进日志、硬件补清晰按 QP 收敛、逐帧 QP、缓冲单位）已经做了，见第 8 节；
> 它在 Quick Sync 上有没有用，只能等产品负责人的测试包。第 3 步（有动静时也补清晰）没做，见第 9 节。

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

## 6. 第 2 步的方向（第 1 步时写的；评审后的做法见第 8 节）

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

## 8. 第 2a 步：做了什么（2026-11-29，评审后）

### 8.1 诊断（为了下一个测试包能定 R2）

- **打开编码器时写日志**：各项设置设上没有、实际的码控模式（`MfEncoder::describe`），进程里第一次打开时加上属性清单（`codec_api_report`）；
  再写一行画质走的是哪条路（逐帧 QP，还是编码器自己的码控）。
- **每秒的“编码”一行加了**：`QP 中位/最大`（软件编码是我们给的，硬件是码流里读的片 QP）、`用了预算的 N%`、`填充数据 N B`、`设属性失败 N 次`
  （`EncodeTiming` 加了四个字段，`crates/net/src/diag.rs`）。
- **改码率、改 QP 失败记日志**：每个编码器第一次失败写一行原因，之后只计数（进上面那一行）。以前失败是静默的。
- 每次补清晰结束写一行结论：为什么停、几帧、多少 KB、QP 从几到几、码率抬到多少。

拿到日志后怎么读 R2：`设属性失败` 不为 0 → 候选 (a)；`填充数据` 占大头 → 候选 (c)；QP 已经到 16–20 而字节还是少 → 画面本来就简单，不是问题；
QP 高、字节少、没有失败也没有填充 → 编码器自己的限制（(b) 或 (d)），看抬码率之后 QP 降不降。

### 8.2 补清晰按 QP 判断收敛（`crates/media/src/converge.rs`，只用在 Media Foundation 上，见 8.6）

自己管码控的硬件编码器，每个补清晰的帧从码流里读片 QP，结论有且只有一个：

| 结论 | 条件 | 算不算补清晰了 |
|---|---|---|
| 清晰了 | QP ≤ 16（Chromium 的 `kH264MinQuantizer`；OpenH264 对照最后是 14–17） | 算 |
| 收敛了 | 最近 6 帧的平均 QP 不低于之前 6 帧的平均，且之前 6 帧的平均 ≤ 19（WebRTC 的两个条件，`alpha = 0.06`） | 算 |
| 补完了 | 帧小于 64 字节（原来就有的出口） | 算 |
| 编码器在出填充数据 | 填充数据占一半以上 | 不算 |
| 读不出 QP | 码流不认识：按原来的 12 帧 | 不算 |
| 到了时间上限 | 3 秒 | 不算 |
| 到了字节上限 | 每像素 1 字节（2240×1400 约 3.1 MB） | 不算 |

用不满预算时临时抬码率（`RefineBoost`）：补清晰的帧不到预算的一半就把给编码器的码率抬 1.5 倍，最多 4 倍；超过预算降回去；画面一变回到 1 倍。
按结果调，不写死。**这一条对 Quick Sync 有没有用现在不知道**（取决于 R2 的机制），日志里看得到抬没抬、QP 降没降。

### 8.3 逐帧 QP（只有 Media Foundation）

打开时问编码器：认 `AVEncVideoEncodeQP`、质量模式和 QP 都设得上，就把码控关掉，QP 由 `qp::QpControl` 给——和软件编码同一个控制器、同样的
补清晰规则，最小 QP 16（文档的下限）。设不上就留在恒定码率，走 8.2。日志写明走了哪条。`PEERDESK_HW_QP=0` 强制不用（对照）。

有出口：码流里读到的 QP 和要的差 3 以上、连续 5 帧 → 记日志，这个进程之后都用恒定码率，重开编码器（出一个关键帧）。

和软件路径的差别，都是风险，如实写：
- 不知道变化面积（硬件路径不抽样），静止后第一帧变化按上一次在变时的 QP 编，之后按实际大小修正；
- 不能像 OpenH264 那样“超了重编”，质量模式也没有码率上限：整屏突变的那一帧可能是预算的好几倍，靠发送端的在途上限兜着。
  Chromium 给桌面内容的做法是把最大 QP 限在 35，我们没限（网络差时宁可慢不能糊）。真机上要看这种帧有多大。
- `AVEncVideoEncodeQP` 文档写的类型是 64 位，FFmpeg 用 32 位设。我们按文档给 64 位；Quick Sync 不认的话日志里是“逐帧 QP 没设上”，自动走 8.2。

### 8.4 没做的：画面停稳后发一个高质量关键帧

评审时排在第三位的退路。没做，理由：恒定码率下关键帧的大小由码控缓冲定（100 ms 的量，7.4 Mbps 时约 92 KB），清晰要 1.2–1.4 MB 的量级；
要它清晰就得临时把码率抬十几倍，一帧 1 MB 多在 7.4 Mbps 的链路上要发 1.3 秒，等于自己造一次卡顿，不如 8.2 的多帧补。
等 Quick Sync 的数据出来，如果 8.2、8.3 都不行再议。

### 8.5 缓冲单位（R4）

`AVEncCommonBufferSize` 改成字节（`buffer_bytes`：码率 × 100 ms ÷ 8）。只在恒定码率下起作用。预期关键帧变小（缓冲从 800 ms 变回 100 ms），
刚连上的第一帧更粗、但更快送到，这是大帧规则本来的意思。**改前改后的数字还没有**：改前是 c4fd7b4 的 CI 结果（软件 MFT），改后是这次提交的；
Quick Sync 上要看测试包日志里第一帧的大小（改前 25–35 KB）。缓冲小了编码器更容易丢帧，丢了有原来的出口（码率下限翻倍，日志里有）。

### 8.6 没动的

- OpenH264 路径：`finish` 里软件那两个分支没改，`scripts/e2e-fingerprints.sh` 逐字节相同（结果见提交信息）。
- VideoToolbox、VA-API：行为和第 2a 步之前一样（补 12 帧或者帧小于 64 字节就停，不抬码率，不因为不跟码率重开）。
  产品负责人看过 macOS 的画面是好的，这两种编码器单独量过之前不换。8.2 的收敛判断、`RefineBoost`、`RateFollow` 只在
  `HardwareEncoder::own_rate_control_needs_help` 为真时用，现在只有 Media Foundation 是真。8.1 的诊断三种后端都有（只写日志）：
  每秒的 QP、预算用了多少、填充数据，补清晰结束时的一行（几帧、多少 KB、QP 从几到几）。

### 8.7 门槛

还没加。等三个平台的基线和 Quick Sync 的日志：建议“停下后 0.5 秒内，补清晰的结论是算数的那三种之一，且边缘 PSNR 不低于 OpenH264 对照减 3 dB”。

## 9. 第 3 步（没做）：有动静时也补清晰

现在的规则是画面完全停下约 200 ms 才补（“画面一直在变时不补”）。测量 B：一连上就打字 2 秒，没动的区域一直是关键帧的画质
（边缘 PSNR 17 dB），OpenH264 也一样。真实桌面上光标、鼠标、时钟让画面很少完全静止，用户那 14 场里常见连续十几秒每秒 20–30 帧的小变化。

方向：按区域补——变化没碰到的区域照样往下补（软件编码可以按宏块给 QP 偏移或者靠跳过块；硬件编码要看有没有 ROI，
`CODECAPI_AVEncVideoROIEnabled` 是可选属性）。它改的是软件、硬件共用的补清晰策略，和已有的“补清晰策略”那一项（#79）是同一件事，
要用端到端仿真评估（流量、卡顿、指纹都会变），不在这一步里。

## 10. 同一台机器上软件对硬件（2026-11-29 01:47 和 01:53，产品负责人的对照）

同一台办公室 Windows（Quick Sync）、同一条链路，程序还是第 2a 步之前的版本（e2ec765）。软件：会话 c893c20b（OpenH264，151 秒）；
硬件：会话 eae3c9bb（Quick Sync，33 秒）。逐帧记录里没有 QP（第 2a 步之后每秒的日志里才有），下面只有字节、预算、帧率、耗时。
统计脚本：`data/H-hw-quality/hwq_ab.py`。产品负责人的观感：软件静止时清晰一些，但快速切页面就糊；硬件整体很糊。

| | 软件 OpenH264 | 硬件 Quick Sync |
|---|---|---|
| 码率目标 p10 / p50 / p90 | 6.1 / 13.7 / 20.2 Mbps | 12.0 / 29.2 / 30.0 Mbps |
| 实际发出（整场平均） | 1.07 Mbps | 1.09 Mbps |
| 编码任务耗时 p50 / p90 / p99 / 最大 | 41 / 62 / 153 / 369 ms | 17 / 22 / 28 / 325 ms |
| 有动静的秒里的帧率 p10 / p50 / p90 | 9 / 14 / 20 | 21 / 24 / 31 |
| 每帧预算等于 码率 ÷ 8 ÷ 多少（中位） | 71 | 71 |
| 忙的秒（≥8 帧）：这些帧的预算合计，中位 | 2.6 Mbps（目标的约 19%） | 6.9 Mbps（约 24%） |
| 忙的秒：实际发出，中位 | 1.1 Mbps | 0.84 Mbps |
| 变化帧 字节/预算 p10 / p50 / p90 | 0.02 / 0.16 / 1.11 | 0.02 / 0.11 / 0.30 |
| 补清晰帧 字节/预算 p50 | 0.30 | 0.09 |
| 超过预算 2 倍的变化帧、关键帧 | 77 个（其中 100 KB 以上 33 个） | 5 个（1 个） |
| 补清晰：自己停下 / 被新的变化打断 | 10 / 40 次 | 14 / 17 次 |
| 自己停下的那些：帧数中位、总量中位（最大） | 11 帧、83 KB（335 KB） | 12 帧、71 KB（92 KB） |

### 10.1 新的根因 R6：每帧预算按 60 帧算，实际只有 14–24 帧，链路的四分之三以上根本没给编码器

`MediaSender::frame_budget`（`crates/core/src/media.rs`）：每帧预算 = 码率 ÷ 8 ÷ 帧率上限 × 安全系数，帧率上限一直是 60（日志里“帧率上限 60”），
实测正好是 码率 ÷ 8 ÷ 71。但这台机器实际每秒只出 14 帧（软件：编一帧 41 ms）或 24 帧（硬件：采集每秒只有这么多新画面）。
于是就算每一帧都把预算用满，一秒也只能发出目标码率的 19–24%。再乘上编码器只用了预算的一成到四成，实际发出的是目标的 4%（硬件）到 8%（软件）。

**这一条两个后端都有，是“整体比 ToDesk 糊”里最大的一块，比 R2 还靠前**：R2 说的是给了预算编码器不用，R6 说的是大部分码率压根没给。
仿真没发现，因为仿真里每一拍都出帧（帧率就是帧率上限）。修法在传输层（预算按“距上一帧过了多久”算，或者帧率上限跟着实际出帧率走），
会改所有路径的端到端指纹，要用仿真和微软轨迹评估——不在第 2a 步里，**没动**，交主会话定。

### 10.2 软件为什么一快速切页面就糊

用户切一次页面，软件路径出一个 60–270 KB 的大帧（这一场 32 次，其中 7 次是“整屏变化编出来远超大帧时限，按实际大小重编成关键帧”）。
这个大小就是大帧规则的设计：装进 100 ms 的链路量（15 Mbps × 100 ms ≈ 190 KB）。2240×1400 的整屏文字要 1.2–1.4 MB 才清晰（第 3.3 节），
190 KB 是粗的。所以：

- **是预算把 QP 顶上去的，不是码率被降了**：32 次里切换前一秒的码率目标多数在 10–30 Mbps，只有 1 次很低（3.2 Mbps，那一帧 77 KB）；
  切换后 2 秒码率最多降到一半左右（排空），不是主因。
- **切完之后补不上**：之后 2 秒里画面还在变（页面在加载、鼠标在动），变化帧 20–48 个、补清晰帧多数是 0。50 次补清晰里 40 次被新的变化打断
  （打断前只补了 27 KB，中位）。这就是 R5。变化帧自己只用了预算的 16%（中位），加上 R6，切完后的 2 秒只发了 45–665 KB。
- **编一个大帧要 100–270 ms**（软件，2240×1400），之后隔 150–250 ms 才有下一帧：切页面时还会顿一下。硬件同样的帧 22–27 ms。
- “静止后第一帧用的 QP 太粗”不是单独的原因：它就是大帧规则在整屏变化时的结果。

软件静止时清晰一些，是因为它按 QP 补到收敛（自己停下的 10 次里最大补了 335 KB）；硬件 12 帧 71 KB 就停（R1）。
但软件自己停下的总量中位也只有 83 KB，离仿真桌面上的 1.2 MB 差很多：是真实画面比仿真桌面简单，还是“补不动了”那个出口提前停了，
现在分不清——新日志里软件每秒也有 QP 了，下一次能看到。

### 10.3 对“硬件、软件共用一个画质控制器”的结论

方向是对的，但光共用不够：硬件接上 `qp` 模块之后，会原样继承软件现在的三个毛病——R6（预算只有链路的五分之一）、R5（有动静就不补）、
整屏切换只给 100 ms 的量。硬件接上之后能得到的是：静止时和软件一样补到收敛（R1 没了），帧率比软件高一倍（编码 17 ms 对 41 ms），切页面不顿。
“切页面糊”两个后端要一起治，顺序建议：

1. 这次的测试包（第 2a 步 + 诊断）：先确认 Quick Sync 认不认逐帧 QP，R2 是哪种机制；
2. R6：预算跟实际出帧节奏走（传输层，主会话）。预期两个后端在有动静时的画质都明显变好，是最大的一块；
3. R5 / #79：有动静时也补清晰（按区域）；
4. 整屏切换的大帧时限要不要按链路放宽（现在 100 ms；链路 15–30 Mbps、RTT 30 ms 时 200 ms 的量也只多等 100 ms，换来两倍的字节）——
   这是 `M-bigframe.md` 定过的取舍（当时按窄带的微软轨迹定的），要拿宽带的数据重新量，不能直接改。

## 11. R2 定了：编码器一直按“打开时的码率”编——不是硬件不行，是我们的用法

产品负责人的问题：“这台机器播 2K 高清都没问题，自带的硬件不可能这么差。”对。数据和代码：

**数据**（14 场 Quick Sync 会话，`data/H-hw-quality/` 的脚本；每场取最后一次打开编码器之后的帧）：

| 打开时的每帧预算 | 场数 | 之后平均帧大小 ÷ 打开时的每帧预算 | 之后平均帧大小 ÷ 当时的每帧预算 |
|---|---|---|---|
| 7–12.5 KB（3.4–6 Mbps） | 7 | **0.95、0.97、0.97、0.98、0.98、0.99、0.99** | 0.21–0.41 |
| 1.9–4.9 KB（0.9–2.4 Mbps） | 7 | 1.3–3.7（平均帧都是 6.2–6.8 KB） | 0.13–0.57 |

平均帧大小和打开时预算的相关系数 0.87，和后来预算的相关系数 0.40。打开时码率够的 7 场，编码器分毫不差地按打开时的码率出（恒定码率，
每帧 = 码率 ÷ 60）；后来目标升到 2–5 倍，它不动。打开时码率很低的 7 场，平均帧都卡在 6.2–6.8 KB——推测是这块屏在最大 QP 下的大小（没有 QP 数据，
新日志能证实）：整场会话都在最粗的画质上。Windows CI 上微软的软件 MFT 也一样：属性全部报“运行中不可改”，补清晰时 QP 一路升到 51。

**代码**（都是我们这边的）：
1. 打开编码器用的是**触发打开的那一帧的每帧预算**换算的码率（`crates/media/src/lib.rs` `encode_input` 里 `let bps = self.budget_bps(budget)`，
   传给 `hardware_ready` → `(self.hw_open)(…, bps)`）。会话第一帧的预算是 1 Mbps 起步的 1874 字节（0.9 Mbps）；
   01:53 那一场重开时目标 10.5 Mbps，但那一刻排队延迟把每帧预算缩到四分之一（4928 字节，2.4 Mbps，`MediaSender::frame_budget`）。
2. 之后每帧调 `MfEncoder::set_bitrate` 改 `AVEncCommonMeanBitRate`（`crates/media/src/mf.rs`）。改之前的代码**不看返回值、不记日志**
   （`if … .is_ok() { self.bps = bps }`，失败就什么也不发生）。Quick Sync 不照办，我们不知道。
3. 所以 2240×1400 的屏幕全程按 1–6 Mbps 的恒定码率编，再叠加 R1（补 12 帧就停）和 R6（每帧预算按 60 帧算）。

硬件本身：同一台机器编一帧 12 ms（软件 30 ms），打开时给到 5 Mbps 的那几场它就老老实实出 5 Mbps。同行的做法（第 2 节）：
Chromium 对 Media Foundation 的 H.264 不用编码器的码控，自己逐帧给 QP；Sunshine 在 Intel 上直接用 Quick Sync 的接口、打开时就按会话码率配好。
没有人像我们这样“按起步码率打开、指望运行中改”。

**第 2a 步里对应的修法**（都有日志）：
- 认质量模式 + 逐帧 QP：码控关掉，QP 我们给，不依赖运行中改码率（8.3）；
- 不认：`converge::RateFollow` 看结果——要的码率已经是打开时的 1.5 倍以上，可连续 12 帧不到预算的一半而且 QP ≥ 28 → 按现在的码率**重开**
  编码器（一个关键帧）；码率降到三分之二以下、连续 12 帧超过预算两倍也重开。重开后条件不再成立，不会连着重开；
- 运行中改码率：失败记原因并计数，头 8 次成功也记；属性清单里 `IsModifiable` 的返回码一起写出来（查询没实现和真不能改要分开）。

## 12. Real-device results: the product owner's office Intel machine (2026-11-29, self-hosted runner, CI run 46218188454)

Measured on the office Windows machine (Intel Quick Sync, service-mode runner). The test program was built on GitHub's Windows machines and run on the office machine. Source: the "QSV quality on the office machine" job log.

- **QSV `ICodecAPI` properties**:
  - `AVEncVideoEncodeQP` and `AVEncVideoEncodeFrameTypeQP` are supported and can be changed while encoding (S_OK). So 2a goes down the "per-frame QP from our qp module" path, with rate-control mode Quality (3).
  - `MinQP`/`MaxQP` and `ContentType` are not supported.
  - `MeanBitRate` and `BufferSize` can't be read back (E_NOTIMPL).
- **Quality** (2240×1400, edge PSNR):

| Scenario | Old: CBR, encoder runs its own rate control (Windows software MFT for comparison) | New on QSV: per-frame QP from our qp module | OpenH264 |
|---|---|---|---|
| A: static at session start | stays at 34.5 | 11.9 → 26.8 (0.5 s) → **45.2 (1 s)**, done at 0.77 s, QP 16 | 38.3 (1 s) |
| B: typing, then stop | stays at 22.8 | 14.3 → 33.8 (0.5 s) → **43.2 (1 s)**, done at 0.65 s, QP 18 | 36.9 (1 s) |
| C: scrolling at 7.4 Mbps | QP 51 | QP 41, edge 21.4 dB | QP 37, edge 24.0 |
| C: scrolling at 20 Mbps | QP 51 | QP 27, edge 37.4 dB | QP 22, edge 36.0 |

- **Conclusions**:
  - Once 2a is applied, the picture gets sharp after it stops changing: within 0.65–0.8 s, sharper in the end than OpenH264.
  - During continuous change, the shared qp controller is still too stingy (QP 41 at 7.4 Mbps). That is R6: the per-frame budget is computed as if 60 fps were achieved, which needs fixing in 2b.
  - Sharp within 0.5 s after stopping is not yet reached (at 0.5 s the edge PSNR is 27–34 dB). Same as OpenH264; this is about the shared refine rate.
