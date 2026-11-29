# 发送端逐项对照：WebRTC、Chrome、Chrome 远程桌面（2026-11-29）

> 只读分析：没有编译，没有跑测试。读的是 WebRTC 75c5724、Chromium b620a43（含 `remoting/`，稀疏检出，BSD-3），
> 我们这边是 `queue-head`（2de9e9e）。quinn-proto 0.11.19 读的是本机 cargo 缓存里的源码。
>
> 标注：**[核实]** 读过这段源码，文件:行写在旁边。**[推断]** 从源码或数字推出来，没在源码或实机上证实，动手前要量。
>
> 已经写过的不重复：Media Foundation 的配置细节见 `chrome-windows.md`；CRD 的整体做法见主会话的 `chrome-remote-desktop.md`
> （`capture-awake` 工作区）。本文只在某一环 CRD 和通用 WebRTC 不同时加一行“CRD：”，并把 CRD 当作我们场景的更强参照。
>
> 11-29 已经确立的五条（下文叫 R1–R5，不再推导）：
> R1 自己的逐帧 QP 控制是拼凑的（超预算就跳、每帧只降 1、锯齿；面积规则让大变化 QP ≥ 22；20 Mbps 滚动只用 20% 预算还停在 QP 27）；
> R2 每帧预算按 ÷60 算，实际 20–25 帧（2b 在别的分支）；
> R3 拥塞判断把自己的整帧突发当拥塞（243 秒降 94 次，85 次只有“绝对排队 12–37 ms”，往返一直 59–60 ms）；
> R4 切换后第一帧 200–300 KB，晚到 100–190 ms（大帧规则给 100 ms 链路量，加编码器超标）；
> R5 帧率调节一帧超 2 倍预算就减半，恢复要 1.5 秒每帧都不超，实际 35 秒。

路径简写：

| 简写 | 路径 |
|---|---|
| `fca.h/.cc` | WebRTC `video/frame_cadence_adapter.*` |
| `vse.cc` | WebRTC `video/video_stream_encoder.cc` |
| `vserm.cc` | WebRTC `video/adaptation/video_stream_encoder_resource_manager.cc` |
| `ofd.h/.cc` | WebRTC `video/adaptation/overuse_frame_detector.*` |
| `vssi.cc` | WebRTC `video/video_send_stream_impl.cc` |
| `qcc.cc`、`qcm.cc` | WebRTC `video/quality_convergence_controller.cc`、`quality_convergence_monitor.cc` |
| `fdrop.cc` | WebRTC `modules/video_coding/utility/frame_dropper.cc` |
| `rsv.cc` | WebRTC `modules/rtp_rtcp/source/rtp_sender_video.cc` |
| `pc.h/.cc`、`prober.cc` | WebRTC `modules/pacing/pacing_controller.*`、`bitrate_prober.cc` |
| `ntypes.h` | WebRTC `api/transport/network_types.h` |
| `gcc.cc` | WebRTC `modules/congestion_controller/goog_cc/goog_cc_network_control.cc` |
| `iad.cc`、`trend.cc`、`dbwe.cc` | 同目录 `inter_arrival_delta.cc`、`trendline_estimator.cc`、`delay_based_bwe.cc` |
| `aimd.cc` | WebRTC `modules/remote_bitrate_estimator/aimd_rate_control.cc` |
| `brest.cc`、`abe.cc`、`alr.h/.cc`、`probe.cc`、`loss2.cc`、`cwnd.cc` | goog_cc 的 `bitrate_estimator`、`acknowledged_bitrate_estimator`、`alr_detector`、`probe_controller`、`loss_based_bwe_v2`、`congestion_window_pushback_controller` |
| `h264rc.cc`、`h264rtc.cc`、`hrd.cc`、`fse.h/.cc` | Chromium `media/gpu/h264_rate_controller.cc`、`h264_ratectrl_rtc.cc`、`hrd_buffer.cc`、`frame_size_estimator.*` |
| `rcwrap.cc`、`util.h`、`MFVEA` | Chromium `media/gpu/windows/h264_video_rate_control_wrapper.cc`、`mf_video_encoder_util.h`、`media_foundation_video_encode_accelerator_win.cc` |
| `crd/vew.cc` | Chromium `remoting/protocol/webrtc_video_encoder_wrapper.cc` |
| `crd/` 其他 | Chromium `remoting/` 下的相对路径 |
| `quinn/pacing.rs` | quinn-proto 0.11.19 `src/connection/pacing.rs` |

---

## 1. 全链路导读（发送端）

按一帧画面走过的顺序讲。每一环讲四件事：做什么，为什么这样设计，关键参数，屏幕共享和视频通话有什么不同。

### 1.1 采集交来一帧 → 帧节奏适配器（零赫兹、补帧）

**做什么。** 屏幕共享时，WebRTC 在采集和编码之间放了一个“零赫兹”适配器。
画面不变时采集端不交帧，适配器自己把最后一帧再交给编码器。
没清晰之前按帧率重复，清晰了改成每秒一次保活。
新帧进来，适配器不马上交，先压一个帧间隔再交。**[核实]** `fca.cc:509-523`、`:617-636`。

**为什么。** 原注释：“Repeats a frame in the absence of incoming frames. Slows down when quality convergence is attained”（`fca.cc:193-195`）；
“Convergence means QP has dropped to a low-enough level to warrant ceasing to send identical frames at high frequency”（`fca.cc:177-178`）。
保活一秒的理由：“a compromise between RTP receiver keyframe-requesting timeout (3s), other backend limitations and some worst case RTT”（`fca.h:40-42`）。
压一个帧间隔的原注释只有一句：“How much the incoming frame sequence is delayed by.”（`fca.cc:229`）。
它的作用是在交出之前知道后面还有没有帧：队列里有两帧以上就不排重复（`fca.cc:625-633`）。**[推断]** 这是为了重复的节奏好排，代价是每个变化多等一个帧间隔。

| 参数 | 值 | 位置 |
|---|---|---|
| 新帧压多久 | `frame_delay_ = 1 s / max_fps` | `fca.cc:229-230`、`:520` |
| 没清晰时重复间隔 | 一个帧间隔（受源的帧率限制时取更长的） | `fca.cc:740-750` |
| 清晰后保活间隔 | 1000 ms | `fca.h:43-44` |
| 丢了帧多久开始要刷新帧 | 3 个帧间隔 | `fca.h:47` |
| 什么时候算开着 | 约束 min_fps = 0、max_fps > 0、开关打开 | `fca.cc:375-380` |

**屏幕和通话。** 只有屏幕共享（或显式允许）才开零赫兹（`vse.cc:1008-1012`、`:1647-1651`）。通话的摄像头一直出帧，用直通模式。
“清晰了没有”对 H.264 基本不判：默认静态门限是 -1，动态判断也不开（`qcc.cc:64-68`、`qcm.cc:79-81`）。**[核实]**
静态门限取 max(-1, 编码器报的最小 QP)（`qcc.cc:81-92`）。编码器不报最小 QP 时，H.264 屏幕共享就一直按帧率重复，不会转成一秒一次的保活。**[核实]**（Chrome 的 MF 编码器报不报最小 QP 没查，**[推断]**）

CRD：不走零赫兹。它自己按 30 帧轮询采集，有键鼠输入时临时 5 ms 一采、持续 50 ms；编码器忙时只存最新一帧，编完马上编；
画面不变不编，2 秒一帧保活；补清晰按 1.1 倍帧间隔重复，直到 QP ≤ 10。
`crd/base/constants.h:31`、`crd/host/peer_session_impl.cc:109-110`、`crd/vew.cc:256-263`、`:75-80`、`:356-360`、`:509`、`:633-635`。**[核实]**
CRD 的视频源没设帧率约束（`crd/protocol/webrtc_video_track_source.*` 里搜不到 constraints），零赫兹的开启条件不满足。**[推断]**（按 grep 结果）

> 和 V 草案的出入：V 草案 2.1 说“变化帧不等节拍，WebRTC 和我们现在的 `on_new_frame` 都是这样”。
> WebRTC 零赫兹是要等的（`fca.cc:520`）；不等的是 CRD。我们和 CRD 一致，这条该留。

### 1.2 VideoStreamEncoder：码率、帧率、编码参数、丢帧、降级

**做什么。** 它是编码器的“管家”。收到网络给的目标码率，扣掉纠错，交给编码器；
告诉编码器帧率；决定这一帧编不编；按“降级偏好”决定网络或 CPU 不够时先降帧率还是先降分辨率。

**降级偏好。** 屏幕共享时，应用给 `BALANCED` 会被改成 `MAINTAIN_RESOLUTION`（`vse.cc:646-648`）。**[核实]**
`MAINTAIN_RESOLUTION` 下只允许降帧率，不允许降分辨率（`vserm.cc:72-80`）。
按 QP 判画质的 `QualityScaler` 和按带宽判的 `BandwidthQualityScaler` 都要求“允许降分辨率”，所以屏幕共享时这两个都不开（`vserm.cc:582`、`:626`）。**[核实]**
剩下能要求降帧率的只有 CPU 过载（`OveruseFrameDetector`）和应用自己设的帧率上限。

**CPU 过载。** 每 5 秒算一次编码占用，连续 2 次超过 85% 降一档，低于 42% 升。
硬件编码器“被认为是流水线的”，门限放宽到 200% / 150%（原注释：“Hardware accelerated encoders are assumed to be pipelined; give them additional overuse time.”）。
升档等 10–40 秒（`ofd.h:34-53`、`ofd.cc:47-59`、`vserm.cc:657-662`）。**[核实]**

**丢帧。** 有三处，都是丢“这一帧”，不改帧率档位：
一是 `FrameDropper` 漏桶（0.5 秒桶，比平均大 3 倍的帧摊到后面几帧，连续丢不超过 4 秒，`fdrop.cc:21-44`、`:82-125`）。
它只在编码器的码控“不可信”时开（`vse.cc:2062-2069`：“Frame dropping is enabled iff frame dropping is not force-disabled, and rate controller is not trusted.”）。
Chrome 的 MF 编码器开了软件码控丢帧时报告“可信”，WebRTC 就不再双重丢（`MFVEA:623-627`）。
二是拥塞窗口推回：在途数据超窗口时按比例隔帧丢，最多丢一半（`vse.cc:2519-2531`）。
三是编码跟不上：零赫兹发现编码一帧比帧间隔还久、其间又来了新帧，就给后面几帧标 `queue_overload`，`VideoStreamEncoder` 丢掉它们（`fca.cc:707-731`、`vse.cc:1709-1733`）。**[核实]**

| 参数 | 值 | 位置 |
|---|---|---|
| 屏幕共享最高码率不低于 | 1.2 Mbps | `vse.cc:123`、`:1183-1187` |
| 告诉编码器的帧率 | 零赫兹时就是 max_fps；直通时按约 3 秒（30 帧下 90 帧）的窗口实测 | `vse.cc:1820-1833`、`fca.cc:534-536`、`fca.h:39` |
| 帧率每多久重新告诉编码器 | 1 秒 | `vse.cc:121`、`:2001-2013` |

**屏幕和通话。** 通话默认 `BALANCED` / `MAINTAIN_FRAMERATE`，会按 QP 降分辨率；屏幕共享保分辨率，只降帧率，而且网络不够时不靠“降档”，靠编码器逐帧丢。

CRD：RTP 编码参数里把 `max_framerate` 设成 30（`crd/protocol/webrtc_transport.cc:159`）；视频源标成屏幕内容（`crd/protocol/webrtc_video_track_source.cc:33-35`）；
WebRTC 要求降帧率时照办，改采集帧率（`crd/protocol/webrtc_video_stream.cc:449-481`）。CRD 自己没有帧率调节。**[核实]**

### 1.3 编码器和软件码控（Chrome `H264RateController`）

**做什么。** Windows 上 H.264 走硬件编码器时，Chrome 不用编码器自己的码控。
编码器设成质量模式，Chrome 每帧算一个 QP 交给它（`MFVEA:1764-1773`、`:2003-2048`）。**[核实]**
算 QP 的是 `H264RateController`，三样东西：一个 HRD 漏桶、一个“QP ↔ 帧大小”的模型、一组限幅规则。

**HRD 漏桶。** 每编出一帧，桶里加这帧的字节；桶按平均码率随时间漏（`hrd.cc:41-52`、`:122-133`）。
桶满了，下一帧直接用最大 QP（`h264rc.cc:441-446`）；桌面内容时，预测的 P 帧放不进桶的剩余空间就丢这一帧，关键帧不丢（`h264rtc.cc:200-237`）。
桌面的桶最多装到 1.5 倍，原注释：“Such an overload takes a long time to drain, causing video stalls. Capping the buffer simulates the effect of packet dropping on the network.”（`hrd.cc:13-18`）。**[核实]**

桶的大小按“最多容忍多少延迟”定。原注释：“Limit max delay for intra frame with HRD buffer size (500ms-1s for camera video, 1s-10s for desktop sharing).”
摄像头 1000 ms，**桌面 3000 ms**，峰均比桌面 2.0（`rcwrap.cc:29-32`、`:47-51`、`:59-68`）。**[核实]**

**QP ↔ 大小模型。** 把 QP 换成量化步长 `q_step = 0.625 × 2^(QP/6)`，认为帧大小和 `q_step_prev / q_step²` 成正比，系数从最近的帧里学（短窗 = max(5 帧, 300 ms)，长窗 = 3 倍 HRD 时长）（`fse.h:14-43`、`h264rc.cc:277-289`）。**[核实]**
反算 QP 时目标至少按 20% 算（`fse.cc:52-58`）。“比上一帧 QP 低”本身就会让帧变大，这一项在模型里（`q_step_prev` 在分子上）。

**每帧目标。** 每帧预算 = 码率 ÷ 8 ÷ 实测帧率，帧率按最近 3 帧的时间戳算，夹在 1 到目标帧率之间（`h264rc.cc:68`、`:196-213`、`:643-647`）。
目标在“长期 QP 下的预计大小”和预算之间折中（`:649-661`），再按桶的水位修正：水位加这帧超过 max(预算, 桶的 1/5) 就往下压，低于一帧预算就往上提（`:665-712`），最后防止这一帧让桶溢出或见底（`:714-736`）。**[核实]**

**限幅。** P 帧的 QP 每帧最多降 1（帧率低于 3 时降 2），最多升到 max(上一帧 + 3, (最小 + 最大) / 2)；
连续超标时上下限按“超标持续了多少个 33 ms”一起往上推（线性和平方取大）（`h264rc.cc:797-808`、`:887-901`）。
最大 QP 不低于 28（`:882-885`）。**[核实]**
关键帧：会话第一个 IDR 的 QP 不低于 34（`:37-38`、`:331-332`）；桌面关键帧目标至少 4 帧预算、至少把桶装到一半、不超过桶（`:582-606`）；
P 帧之后的 IDR 夹在“上一帧 QP − 3”到“上一帧 QP + 6~15”之间（偏移随帧率变，`:344-366`）。**[核实]**

**帧率和 QP 的交换表。** 第一帧编完桶已过半、长期 QP 又高于表里这个帧率允许的 QP，就降目标帧率（`h264rc.cc:56-64`、`:465-480`）。
表：0 帧 51、5 帧 42、10 帧 41、15 帧 40、30–60 帧 37。**[核实]** 只在第一帧用一次。

| 参数 | 值 | 位置 |
|---|---|---|
| H.264 QP 范围 | 16–51 | `util.h:111-115` |
| 桌面 QP 上限 | 35（“keeps minimum video quality at the expense of motion”） | `util.h:116-119`、`MFVEA:174-177` |
| 桌面 HRD | 3000 ms，峰均比 2.0 | `rcwrap.cc:31-32`、`:47-51` |
| 第一个 IDR 最低 QP | 34 | `h264rc.cc:37-38` |
| 帧率窗口 | 3 帧 | `h264rc.cc:68` |

**屏幕和通话。** 桌面的桶是摄像头的 3 倍，QP 上限 35 而不是 51，关键帧目标至少 4 帧预算，桶满了丢 P 帧而不是一直挤。
意思是：**桌面宁可帧率掉、宁可大变化后晚一点，也不让字糊**。这和 CLAUDE.md 的“宁可慢一点，也不能糊”一致；但 3 秒的桶不管单帧延迟，这一点和我们的低延迟目标冲突（见 G5）。

CRD：H.264 走上面这套（`kDisplay` → 软件码控、QP 上限 35，主会话文档已核实）。VP8 时 CRD 自己定 QP 范围 10–50（`crd/vew.cc:49-58`），
并且“大变化帧”估计发送时间超过一个帧间隔就先用 QP 50 出、再补清晰（`crd/vew.cc:543-568`、`:604-608`，只对 VP8，`:546-548`）。
每帧时长用实际间隔，夹在 1/120–1/15 秒（`crd/vew.cc:82-84`、`:233-239`）。**[核实]**

### 1.4 RTP 打包

**做什么。** 编好的一帧切成 RTP 包（`rsv.cc:838-841`），整批交给节奏器（`rsv.cc:257`）。**[核实]**
每个包带全局序号，接收端按序号回报到达时刻，发送端据此做拥塞判断（见 1.6）。**[推断]**（transport-cc 的回报格式不在这次读的文件里）

**屏幕和通话。** 包本身没区别。屏幕共享的帧带 `SCREENSHARE` 内容类型。

CRD：每帧设“最小播放延迟”，接收端不攒缓冲（`crd/vew.cc:412-413`）。**[核实]**

### 1.5 节奏器（pacer）

**做什么。** 包不一次全发，按“节奏速率”匀着发。允许一小段突发：最多一个时间窗（默认 40 ms）按节奏速率能发的量，再封顶 63 KB（`ntypes.h:251`、`pc.h:89`、`pc.cc:371-381`）。**[核实]**
封顶的原注释：“in order to not risk overfilling socket buffers at high bitrate. Ex: max send burst interval = 63Kb / 10Mbit/s = 50ms.”（`pc.h:85-89`）。

**节奏速率。** 有 transport-cc 回报时是目标码率的 **1.1 倍**；没有时 2.5 倍（`gcc.cc:56-59`、`:666-673`）。**[核实]**
2.5 倍的原注释：“Increasing this factor will result in lower delays in cases of bitrate overshoots from the encoder.”（`gcc.cc:51-56`）。
1.1 倍下，编码器偶尔超标就在节奏器里排队，而不是在瓶颈排队，延迟信号保持干净。**[推断]**
有个开关把节奏速率封在链路容量的上沿以内（`gcc.cc:675-681`，`WebRTC-Bwe-LimitPacingFactorByUpperLinkCapacityEstimate`，默认关）。

**排队上限。** 节奏器里平均排队超过上限（默认 2 秒）时，临时提速到“刚好在上限内发完”（`pc.h:92-108`、`pc.cc:706-724`）。
屏幕共享的 ALR 实验可以另设上限（`vssi.cc:450-455`）。**[核实]**（实验的具体值不在检出里）

**填充。** 只有探测或丢包估计要“用填充探上去”时才发填充（`gcc.cc:683-687`）；默认静默时不发（`PadInSilence` 默认关，`pc.cc:65-66`）。**[核实]**

| 参数 | 值 | 位置 |
|---|---|---|
| 节奏倍数（有回报 / 没回报） | 1.1 / 2.5 | `gcc.cc:56-59` |
| 突发窗 | 40 ms，封顶 63 KB | `ntypes.h:251`、`pc.h:89` |
| 排队上限 | 2000 ms | `pc.h:92` |

**屏幕和通话。** 机制一样。屏幕共享可以通过 ALR 实验改节奏倍数和排队上限（`vssi.cc:164-171`、`:450-460`）。

CRD：没改，用 WebRTC 默认（主会话文档：“标准 WebRTC GoogCC，没有自己改”）。

### 1.6 GoogCC：网络判断

整个流程：每份到达回报 → 确认码率 → 探测结果 → 延迟趋势 → AIMD → 丢包限制 → 取小 → 出目标码率（`gcc.cc:416-560`）。**[核实]**

**包分组。** 发送时刻相差 5 ms 以内的包算一组（`dbwe.cc:43`）。组和组比：到达间隔减发送间隔，就是这一组多排了多久。
到达挤在一起、而且比发送还挤的包并进同一组（接收端批量读包、Wi-Fi 聚合），最多并 100 ms（`iad.cc:23-24`、`:120-134`）。**[核实]**
一帧按 1.1 倍节奏发出时会分成好几组，每组按发送节奏到，**一帧自己的传输时间不会变成梯度**。**[推断]**

**趋势。** 累加这些差值，指数平滑（0.9），在最近 20 组上做线性回归求斜率。原注释：“The delay trend can be seen as an estimate of (send_rate - capacity)/capacity.”（`trend.cc:228-233`）。
斜率乘 min(累计组数, 60) 再乘 4 得“修正趋势”（`trend.cc:37-38`、`:114`、`:200-201`、`:272-273`）。窗口没满 20 组之前不出新斜率（`:226-227`）。**[核实]**

**过载判断和自适应门限。** 修正趋势超过门限，而且超的时间累计超过 10 ms、连着两次以上、斜率还在涨，才判过载（`trend.cc:274-292`）。
门限从 12.5 ms 起，趋势在门限内时按 0.039 往下靠、超出时按 0.0087 往上靠，夹在 6–600 ms；离门限 15 ms 以上的尖峰不参与（`trend.cc:173-176`、`:311-323`）。原注释：“Avoid adapting the threshold to big latency spikes, caused e.g., by a sudden capacity drop.”**[核实]**
门限会被持续的排队拉高，所以和 TCP 共存时不会被饿死。**[推断]**（WebRTC 的公开说明，没读论文原文）

**AIMD。** 过载：降到“确认码率 × 0.85 − 5 kbps”，一个往返（夹在 10–200 ms）最多降一次，或者确认码率不到估计的一半时马上再降（`aimd.cc:35`、`:119-133`、`:275-280`）。
原注释：“Set bit rate to something slightly lower than the measured throughput to get rid of any self-induced delay.”
正常：不知道链路容量时每秒乘 1.08；接近容量时每“(往返 + 100 ms) × 2”加一个包（`aimd.cc:191-207`、`:342-362`）；升的上限是确认码率的 1.5 倍加 10 kbps（`:235-239`）。
排队在消退（欠载）：保持（`aimd.cc:378-380`）。还没有确认码率时过载：每 200 ms 减半（`dbwe.cc:225-232`）。**[核实]**

**确认码率。** 按包的到达时刻累计确认字节，用 150 ms 的窗（开头 500 ms），再过一个贝叶斯滤波，不确定度系数 10（`brest.cc:29-32`、`:48`、`abe.cc:44-58`）。**[核实]**
它是“降到多少”的依据，所以一份回报里只收到半帧，不会让降的目标塌下来。**[推断]**

**丢包。** 丢包估计 v2 在“固有丢包”之上的丢包才压码率，带 1.5 倍的升码率上沿、300 ms 的延迟升（`loss2.cc:408-476`）。**[核实]** 细节没逐行读。

**探测。** 开头按起始码率的 3 倍、6 倍各探一组（`probe.cc:87-88`、`:306-314`，注释里的例子是“6x 300”，**[推断]** 起始码率默认 300 kbps）。
探到的结果达到目标 70% 就按 2 倍接着探（`probe.cc:89-90`）。等结果最多 1 秒（`:39`）。
大幅下降（降到 66% 以下）后 5 秒内回到正常，在应用受限里或刚离开应用受限 3 秒内，就按降前的 85% 探一次，两次之间至少隔 5 秒（`probe.cc:48-60`、`:385-418`）。**[核实]**

**应用受限（ALR）。** 按“预算桶”判：桶按估计的 65% 充，桶里剩 80% 以上进应用受限，降到 50% 以下出（`alr.h:60-62`、`alr.cc:62-88`）。
应用受限只用来限升、触发探测；过载判断不放宽（`dbwe.cc:210-216` 里 `in_alr` 参数没用）。**[核实]**

**应用受限时的周期探测（主会话文档第 4 节的第一个待核实项）。** 定下来了：**[核实]**
- 开关：发送流设了 `periodic_alr_bandwidth_probing`，或者有 ALR 实验（`vssi.cc:457-460`）。
- 节奏：在应用受限里，从“进应用受限”和“上次探测”两者晚的那个起，满 **5 秒**探一次（`probe.cc:96`、`:441-448`、`:512-515`）。
- 大小：目标是**当前估计的 2 倍**（`probe.cc:97`、`:513-514`），封顶在应用设的最高码率；没设时 5 Mbps，有“最大分配码率”时不超过它的 2 倍（`probe.cc:43`、`:567-576`）。
  一组至少 15 ms、至少 5 个包，字节数 = 目标速率 × 15 ms（`probe.cc:118-119`、`:535-538`、`prober.cc:116-118`、`:192`）。
  例：估计 20 Mbps、应用设的最高码率够高时，一组约 75 KB。证实（结果 ≥ 目标的 70%）就按 2 倍接着探（`probe.cc:513-515`、`:618-623`）。
- 不探：延迟判过载/欠载、RTT 过高、丢包在压码率时（`probe.cc:578-590`）。

**拥塞窗口推回。** 按“最小往返 + 余量”算一个数据窗；在途超过窗口时把给编码器的码率按 0.9 / 0.95 一步步压，回到 10% 以下复原（`cwnd.cc:45-72`）。
节奏速率按推回前的目标算，原注释：“because we don't want to build queues in the pacer when pushback occurs.”（`gcc.cc:667-668`）。**[核实]**
是否默认打开由 `RateControlSettings` 决定，那个文件不在检出里。**[推断]**

**屏幕和通话。** 估计器完全一样。屏幕共享的区别只在 ALR 探测实验和发送流的配置上（`vssi.cc:164-171`）。

CRD：打开了应用受限周期探测（`crd/protocol/webrtc_transport.cc:307`），连接上限 100 Mbps（`:75`）。估计器本身没改。**[核实]**

### 1.7 码率怎么回到编码器

GoogCC 出目标码率和“是否网络受限”（`gcc.cc:600-660`）。
发送流扣掉纠错的码率，交给 `VideoStreamEncoder::OnBitrateUpdated`（`vssi.cc:870-883`）。
它更新 `FrameDropper` 的速率，按当前帧率重新分配，调编码器的 `SetRates`（`vse.cc:2538-2589`、`:1835-1880`）。
Chrome 的 MF 编码器把新码率交给软件码控，下一次算 QP 时生效（`h264rtc.cc:121-165`）；码率变小时，桶在 0.5–5 秒内慢慢缩，不一下子缩（`hrd.cc:68-102`）。**[核实]**
帧率变了不重开编码器，而是按比例改码率来模拟（`MFVEA:103-128`，`AdjustBitrateToFrameRate` 和它的注释）。**[核实]**

CRD：网络估计先做加权平均（每帧 0.95），变化超过 33% 才改编码器码率，原注释：“the encoder drops quality every time it's being reconfigured”（`crd/codec/encoder_bitrate_filter.cc:15-28`、`:39-48`）；
编码器码率不低于按像素算的下限，H.264 每百万像素 1800 kbps、至少 1 Mbps（`crd/codec/webrtc_video_encoder_gpu.cc:58`、`crd/codec/encoder_bitrate_filter.h:16-21`、`.cc:50-56`）。**[核实]**

### 1.8 主会话 CRD 文档第 4 节两个待核实项的结论

1. **应用受限时多久探一次、探多大**：见 1.6 末尾。5 秒一次，目标 2 倍估计，一组 15 ms、≥5 包；证实就翻倍接着探；拥塞或丢包限速时不探。**[核实]**
2. **WebRTC 什么时候要求屏幕源降帧率**：**[核实]**
   - 屏幕共享的有效降级偏好是 `MAINTAIN_RESOLUTION`（应用给 `BALANCED` 时，`vse.cc:646-648`）；
   - 按 QP 的 `QualityScaler`、按带宽的 `BandwidthQualityScaler` 都要求允许降分辨率，屏幕共享时**都不开**（`vserm.cc:72-80`、`:582`、`:626`）；
   - 所以**只有 CPU 过载**会要求降帧率：5 秒一查，连续 2 次超 85%（硬件 200%）降，低于 42%（硬件 150%）升，升要等 10–40 秒（`ofd.h:34-53`、`ofd.cc:47-59`、`vserm.cc:657-662`）；
   - 降帧率的要求经 `OnVideoSourceRestrictionsUpdated` 写进 `VideoSinkWants.max_framerate_fps`，和应用设的上限取小（`vse.cc:2652-2691`、`video_source_sink_controller.cc:179-191`），CRD 收到后改采集帧率（`crd/protocol/webrtc_video_stream.cc:449-481`）；
   - **网络不够时不要求降帧率**，而是编码器逐帧丢：软件码控的桌面规则（预测 P 帧放不进桶就丢）、`FrameDropper`（码控不可信时）、拥塞窗口推回的隔帧丢（见 1.2）。

---

## 2. 差距排行（按对产品负责人抱怨的预期影响）

抱怨是三件事：**滚动时比 ToDesk 糊**，**不如 ToDesk 顺**（包括它的自适应帧率模式），**切换、右键顿一下**。

| # | 差距 | 对应 | 建议 |
|---|---|---|---|
| G1 | 码控没有“时间”和“桶”：QP 跟上一帧大小走，超了 +10、降每帧 1；没有 QP 上限 35 | R1、R2，滚动糊 | 改造：照 `H264RateController` 移植（模型 + HRD + 限幅），桶大小按我们的延迟预算定 |
| G2 | 单份回报的绝对排队直接降码率；降的基准是 20 ms 窗口的接收速率 | R3，糊、码率来回跳 | 照搬 GoogCC 的判断链（5 ms 分组、持续过载、确认码率滤波）；绝对排队只留作常驻队列证据 |
| G3 | 不节奏：整帧按 QUIC 的约 5 倍速率冲出去 | R3、R4 | 改造：按链路容量节奏，不按 1.1 倍目标 |
| G4 | 帧率调节按“装不进预算”降档、恢复条件几乎达不到 | R5，不顺 | 照 WebRTC 屏幕共享：只按 CPU 降帧率；网络不够由码控逐帧丢 |
| G5 | 大帧规则按“100 ms 目标码率的量”，不看实际帧间隔，也不跟桶联动 | R4，顿 | 改造：单帧上限按 CRD 的“一个帧间隔的发送时间”，进 G1 的桶 |
| G6 | 升码率太快（每份回报 +8% 或补一半差距），降得又狠 | R3（升 82 次、降 94 次） | 照搬 AIMD 的升法和 1.5 倍确认码率上限 |
| G7 | 网络判断和编码器之间没有平滑，也没有按像素的下限 | 糊、跳 | 照 CRD：0.95 加权、变化超 33% 才改、按像素下限（不超过已知容量） |
| G8 | 每帧预算按排队延迟再打折 | R3 的放大器 | 和 G2 一起去掉 |
| G9 | 起步 1 Mbps、半分辨率 | 开头糊 | 改造：按像素下限起步 + 3/6 倍探测 + 记住上次 |
| G10 | 应用受限周期探测条件太严 | 静止后估计过期 | 直连时照 WebRTC/CRD 5 秒 2 倍；中继时保留现在的限制 |

下面逐条。

### G1 码控：没有桶、没有时间、没有桌面 QP 上限

**WebRTC / Chrome。** **[核实]**
- QP 由模型反算：“q_step = sqrt(qp_size_value * q_step_prev / (frame_bytes + qp_size_correction))”（`fse.h:40-43`）。模型系数从最近 300 ms 的帧里学（`h264rc.cc:277-281`）。
- 预算用实测帧率：`float frame_rate = std::clamp(... GetFrameRateMean(), 1.0f, target_fps_); size_t frame_size_budget = curr_layer_bitrate / 8 / frame_rate;`（`h264rc.cc:643-647`）。
- 限幅：`min_qp = last_frame_qp() - (GetFrameRateMean() < kMinQPFrameRateThreshold ? 2 : 1); max_qp = std::max(last_frame_qp() + 3, (min_qp() + max_qp()) / 2);`（`h264rc.cc:799-807`）。
  桌面 QP 16–35 时中点是 25。连续超标才继续放宽：“QP range continues growing as long as frames overshoot”（`:887-901`）。
- 桶满：“HRD buffer is already full: use max QP to limit the damage.”（`h264rc.cc:441-446`）；桌面内容预测放不下就丢帧（`h264rtc.cc:215-224`）。
- 桌面 QP 上限 35（`util.h:116-119`）。

**我们。** **[核实]**
- `crates/media/src/qp.rs:188-216`：上一帧也在变时，按“上一帧实际大小 ÷ 目标”每 7 个 QP 翻倍去换算，每帧最多 +10、−2（`:37-38`）。
- 再和 `refine_floor` 取大（`qp.rs:233`）：降一步的估计用的是“整幅关键帧在两个 QP 下的差”（`:147-162`），按 `KEY_BYTES_PER_MEGAPIXEL` 估，2240×1400 从 QP 27 降到 26 一步约 65 KB，超过一帧预算，所以实际每帧只降 1。**[推断]**（按 `qp.rs:29-35` 的模型算）
- 面积规则把大变化压在 QP ≥ 22（`qp.rs:206-215`、`:219-228`）。QP 上限 51（`qp.rs:28`）。
- 没有任何随时间漏的量：一帧超了，下一帧只看这一帧大小，不看“这一秒已经发了多少”；静止后的第一帧也没有积攒的额度。
- 硬件（Quick Sync 质量模式）走同一个控制器（`crates/media/src/lib.rs:1153-1200`），预算 = 码率 ÷ 60（`crates/core/src/media.rs:1858`），见 R2。

**证据。** R1 的锯齿正是“+10 / −1”的不对称；Chrome 上调每帧最多 +3（或到 25），下调同样每帧 1，所以不会锯齿。**[推断]**（按限幅规则推）
20 Mbps 下预算按 60 帧是 37.5 KB（含 0.9 折扣），按实际 20–25 帧是 90–112 KB：滚动帧只占“20%”有一大半是分母错了（R2）。**[推断]**
桌面上限 35：滚动时 QP 不会超过 35，代价由丢帧（掉帧率）承担。这正是“清晰度最后让步”。

**建议：改造后移植。** **[推断]**
1. 移植 `FrameSizeEstimator`、`HRDBuffer`、`H264RateController` 的单层部分（BSD-3，写进 `THIRD_PARTY_NOTICES.md`）。我们已经是逐帧给 QP，接口接得上（`mf.rs` 质量模式）。
2. QP 范围：最小用我们的 12（软件）/ 16（MF 质量模式下限，`mf.rs:92`），**最大 35**。
3. **桶的大小不照搬 3 秒**：用我们的单帧延迟预算（见 G5）。Chrome 桌面用 3 秒是“不追求单帧延迟”（`rcwrap.cc:29-32`），我们的目标正相反。
4. 保留我们的补清晰（`Kind::Refine`）作为独立状态，不交给 Chrome 的模型。Chrome 的 H.264 没有补清晰（见 §3）。
5. 先在仿真里对照现有控制器：动的时候的 QP 分布、边缘 PSNR、单帧传输时间，加 144 次配对。

CRD：H.264 就是这套（QP 上限 35）；VP8 时 QP 10–50，加大变化先粗后补（`crd/vew.cc:49-58`、`:543-568`）。

### G2 网络判断：单份回报的绝对排队直接降码率

**WebRTC。** **[核实]**
- 没有“绝对排队超过某个值就降”的路径。降只有一个入口：趋势判过载（`dbwe.cc:219-236`）。
- 过载要持续：`if (time_over_using_ > overusing_time_threshold_ && overuse_counter_ > 1) { if (trend >= prev_trend_) { ... kBwOverusing` （`trend.cc:286-291`），`kOverUsingTimeThreshold = 10`（`:113`）。
- 分组按 5 ms 发送窗（`dbwe.cc:43`），一帧按节奏器发出时自己的传输时间不进梯度。
- 修正趋势的乘数是累计组数（最多 60）：`std::min(num_of_deltas_, kMinNumDeltas) * trend * threshold_gain_`（`trend.cc:272-273`），`num_of_deltas_` 一直累加到 1000（`:114-115`、`:200-201`）。
- 降的基准是滤波后的确认码率（150 ms 窗 + 贝叶斯，`brest.cc:29-32`、`:48`）。

**我们（产品默认 `ClassicV1`，`crates/core/src/estimator.rs:848`）。** **[核实]**
- 接收端按**帧**分组（`estimator.rs:260-298`），一帧多大都是一组；大帧的到达跨度整个变成梯度（`:374-399`）。
- 修正趋势乘的是窗口里的点数：`let trend = slope_milli * n.min(60) * 4 / 100_000;`，`n = points.len()` 最多 20（`estimator.rs:29`、`:401-408`）。**比 WebRTC 少乘 3 倍**，同样的斜率更难判过载。
- 判过载没有持续时间、没有“连着两次、斜率在涨”（`estimator.rs:1465-1492`）。
- 拥塞的三条路里第二条是单份回报的绝对排队：`let queue_high = queue_us > high_cmp && contiguous;`（`estimator.rs:1901`），稳定链路的门限 12 ms（`crates/core/src/adaptive.rs:278`）。
- 降的目标：`recv_bps.saturating_mul(u64::from(p.decrease_permille)) / 1000`（`estimator.rs:1920-1921`），`recv_bps` 是这一份回报（约 20 ms）收到的字节 ÷ 时长（`adaptive.rs:233-247`）。
- 排队读数 = 这 20 ms 里最小的单程延迟 − 基准（`adaptive.rs` 的 `DelayTracker`）。`queue-head` 分支改成只看每串包的头（8d2ec10）。

**证据。** R3：94 次降里 85 次趋势正常、只有绝对排队 12–37 ms，往返一直 59–60 ms。这 85 次在 GoogCC 里一次都不会发生（没有那条路）。**[推断]**
每次降到 58%：基准是 20 ms 窗口里的接收速率，一份回报只收到半帧时它就偏低。GoogCC 的确认码率有 150 ms 窗和滤波，不会被半帧拉低。**[推断]**

**建议：照搬判断链，分三步。** **[推断]**
1. 接收端分组改成 5 ms 发送窗 + 突发合并（`iad.cc` 原样），趋势乘数改成累计组数（≤60）、加持续判据（`trend.cc:272-292` 原样）。
   我们的 `crates/core/src/cc/delay.rs` 已经逐条移植过（常量 `:20-42` 和 WebRTC 一致），直接复用，不重写。它是发送端按逐包到达报告算的（要对端支持 `Caps::TRANSPORT_CC`）；`ClassicV1` 在接收端算，所以要么把同一段逻辑搬到接收端，要么改用到达报告。
2. 去掉“单份绝对排队就降”。绝对排队只保留一个用处：`queue-head` 的串头读数，持续一个往返以上才算“常驻队列”（V 草案 2.3 第 2 条已经这么写）。
3. 降的基准换成确认码率滤波（`brest.cc` 原样）。
- **先后顺序有讲究**：第 1 步把趋势的灵敏度提高 3 倍，第 2 步去掉绝对排队。只做第 2 步，窄带的真拥塞会反应慢（`ClassicV1` 的注释记过“连着 3 份才算时卡顿 31 → 58”，`estimator.rs:1839-1841`）。
- **注意 `GccV1` 的前车之鉴**：整个 GoogCC 移植（`EstimatorKind::GccV1`）在 8 条轨迹上冻结 59 对 18 次（`docs/research/README.md:78`）。
  原因没查清。所以不整体换，按组件移植，每步过 144 次配对；同时查 `GccV1` 冻结多的原因（**[推断]** 候选：1.1 倍节奏让大帧在节奏器里排很久；它的探测和起步跟我们的大帧冲突）。

CRD：估计器没改，就是 GoogCC。

### G3 发送节奏：整帧冲出去

**WebRTC。** **[核实]** 有回报时节奏速率是目标的 1.1 倍（`gcc.cc:59`、`:671-673`），突发不超过 40 ms 的量、封顶 63 KB（`ntypes.h:251`、`pc.h:89`）。

**我们。** **[核实]**
- 产品默认 `ClassicV1` 下节奏器关着：`pacer::enabled()` 只认 `PEERDESK_PACE=1`（`crates/core/src/pacer.rs:35-46`、`crates/net/src/host.rs:181`），关着时速率是 `u64::MAX`（`pacer.rs:47-54`）。
- 所以实际节奏是 quinn 自己的：`window × 1.25 × 经过的往返数`（`quinn/pacing.rs:92`），窗口是“近 10 秒最大送达速率 × 往返 × 4”（`crates/net/src/safety.rs:11-31`）。约等于**最近最大送达速率的 5 倍**。**[推断]**
- `pacer.rs:68` 的注释说 2.5 倍“WebRTC 同值”。只对一半：那是 WebRTC 没有发送端回报时的值；有回报时是 1.1 倍。

**证据。** `pdsr_pair`（ad603d0）量到“帧越大到得越晚，约 0.3 ms/KB，合 27 Mbps”：帧以高于瓶颈的速率冲到瓶颈，在那里排队。R3 的假排队、R4 的晚到都从这里来。**[推断]**

**建议：改造，不照搬 1.1 倍。** **[推断]**
- 1.1 倍目标码率在目标低于容量时会让大帧在节奏器里多排：300 KB、目标 20 Mbps 时节奏器要 109 ms，瓶颈 27 Mbps 本来只要 89 ms。
- 按“链路容量估计 × 0.9–0.95”节奏，不低于目标的 1.1 倍。这就是 WebRTC 那个开关的思路（`gcc.cc:675-681`，“limit pacing factor by upper link capacity”）。帧以接近瓶颈的速度离开：不在瓶颈排队，也几乎不比瓶颈慢。
- 容量估计用 V 草案 2.3 第 5 条的“多帧包串中位数”。
- 节奏器排队也要算进“这一帧什么时候能到”：`pacer.busy`（`pacer.rs:182-190`、`host.rs:854`）已经在挡下一帧，保留。

CRD：用 WebRTC 默认节奏，没改。

### G4 帧率调节：按“装不进预算”降档

**WebRTC。** **[核实]** 屏幕共享时只有 CPU 过载会要求降帧率；网络不够由编码器逐帧丢（见 1.8 第 2 条）。
Chrome 桌面软件码控的丢帧规则：`drop_frame = pred_inter_frame_size > buffer_left;`，关键帧不丢，桶空且 QP 到顶时必须编（`h264rtc.cc:200-229`）。

**我们。** **[核实]**
- `crates/core/src/governor.rs` 有两个信号。CPU 那个（`crates/core/src/cpu.rs:17-27`）和 WebRTC 的 `OveruseFrameDetector` 一致：5 秒、连续 2 次、85/42%，硬件另有门限。
- 另一个是“装不进”：连续 3 帧超过 2 倍预算（且 QP ≥ 37 或不知道 QP）降一档（`governor.rs:18`、`:23`、`:29`），**连续 1.5 秒每帧都不超预算**才升一档（`:21`，`on_fit` 里 `size > budget` 就清零）。

**证据。** R5：恢复要 35 秒。码控本来就让帧围着预算走，“每帧都不超”几乎达不到。WebRTC 屏幕共享没有这个信号。**[推断]**

**建议：照搬 WebRTC 屏幕共享的做法。** **[推断]**
- 去掉“装不进”信号，只留 CPU。
- 网络不够时由 G1 的桶决定逐帧丢（桌面规则），加上已有的在途上限和节奏器忙（`crates/core/src/media.rs:1225-1242`、`host.rs:854`）。逐帧丢没有“档位”，所以没有“恢复要多久”的问题。
- 用户设了固定帧率（V 草案）时，它是上限，不是承诺：桶装不下照样丢。
- 降分辨率（`crates/core/src/scale.rs`）不受影响，仍是最后手段（`MAINTAIN_RESOLUTION` 也不降分辨率，见 §3）。

CRD：自己没有帧率调节，照 WebRTC 的要求改采集帧率（`crd/protocol/webrtc_video_stream.cc:449-481`）。

### G5 大帧规则：时限按目标码率的 100 ms

**Chrome / CRD。** **[核实]**
- Chrome 桌面：关键帧至少 4 帧预算、至少装到半桶（桶 3 秒），不追求单帧延迟（`h264rc.cc:582-606`、`rcwrap.cc:31-32`）。
- CRD（VP8）：“大变化”估计发送时间超过**一个帧间隔**，最低 QP 设成 50，先出糊的、再补（`crd/vew.cc:556-563`）：
  `expected_send_delay = base::Seconds(expected_frame_size * 8 / (bitrate_kbps_ * 1000.0)); if (expected_send_delay > current_frame_interval_) { should_drop_quality = true;`

**我们。** **[核实]** 时限 = 目标码率 × 100 ms（`crates/core/src/policy.rs:42`；软件 `crates/media/src/lib.rs:1438-1446`，硬件 `:1178-1186`）。
硬件路径不知道变化面积，只能按上一帧推（`lib.rs:1150-1151` 注释）；软件超了还能重编（`lib.rs:1472-1486`）。

**证据。** 20 Mbps 时 100 ms 是 250 KB，正是 R4 的 200–300 KB；在 27 Mbps 的瓶颈上要 74 ms，加上前面的排队，晚到 100–190 ms。**[推断]**

**建议：改造。** **[推断]**
- 单帧上限 = 链路容量 × 一个帧间隔（CRD 的规则；V 草案 2.2 的“单帧传输时间上限”，档位里 ½–1 帧间隔）。30 帧、27 Mbps 时约 112 KB（1 帧）或 56 KB（½ 帧）。
- 把它做成 G1 桶的大小，而不是单独的规则：桶满了下一帧丢、QP 到 35 为止，余下的靠补清晰。这样大帧规则、面积规则（R1）、“静止后第一帧”的特殊处理都合进一个机制。
- Chrome 的 3 秒桶**不抄**：它是为“看得清”牺牲延迟，我们的抱怨是顿。

### G6 升码率太快

**WebRTC。** **[核实]** 不知道容量时每秒 ×1.08（`aimd.cc:342-354`）；接近容量时加性（`:191-207`）；升不超过确认码率 × 1.5 + 10 kbps（`:235-239`）。

**我们。** **[核实]** 每份回报（有动静时 20 ms 一份）升 8%（`adaptive.rs:281`、`estimator.rs:2014`）；知道容量时每份补一半差距（`estimator.rs:2012-2013`）；没有“确认码率 × 1.5”的上限。

**证据。** R3：243 秒升 82 次、降 94 次。每秒 ×1.08 的 50 次方约 47 倍，补一半差距 5 份回报（100 ms）就到容量的九成：升得快，紧接着被假排队砍，来回跳。**[推断]**

**建议：照搬 AIMD 的升法和上限。** 只在 G2 落地之后做，否则假降之后回不来。**[推断]**
起步和探测证实之后的快速升仍按探测结论（WebRTC 也是探测结果直接设估计，`dbwe.cc:237-241`）。

### G7 网络判断和编码器之间没有平滑和下限

**CRD。** **[核实]** 0.95 加权、变化超过 33% 才改（`crd/codec/encoder_bitrate_filter.cc:22-28`、`:39-48`）；H.264 每百万像素 1800 kbps 的下限，至少 1 Mbps（`crd/codec/webrtc_video_encoder_gpu.cc:58`、`encoder_bitrate_filter.h:16-21`）。
WebRTC 本身没有这层，每次目标变了就 `SetRates`（`vse.cc:2538-2589`）；屏幕共享的最高码率不低于 1.2 Mbps（`vse.cc:1183-1187`）。

**我们。** **[核实]** 每帧预算直接用估计器当下的码率（`media.rs:1858`）；下限 64 kbps（`lib.rs:59`）。

**证据。** 2240×1400 时 CRD 的下限是 5.6 Mbps；R3 每次降到 58%，预算跟着跳。**[推断]**

**建议：改造。** **[推断]** 平滑照搬（加在估计器和码控之间）。下限按像素算，但**不超过已知链路容量**：CRD 不管网络多窄都按下限编，我们的窄带门槛（微软轨迹 400 kbps 一类）不允许。
G1 的桶本身也能吸收短时跳动（桶按平均码率漏，`hrd.cc:68-102` 缩桶还是渐变的）。

### G8 每帧预算按排队延迟打折

**我们。** **[核实]** `crates/core/src/media.rs:1863-1867`：`left = 50 ms − 排队`，最少 1/4，预算乘 `left / 50 ms`。R3 那种 37 ms 的假排队，预算只剩 26%。
**WebRTC。** **[核实]** 编码器看不到排队延迟；在途过多时走拥塞窗口推回，按 0.9/0.95 慢慢压，也只压给编码器的码率（`cwnd.cc:45-72`）。
**证据。** 假排队一来，码率降到 58%、预算再乘 26%，叠起来只剩约 15%。**[推断]**
**建议：和 G2 一起去掉。** 在途过多由在途上限（`media.rs:1225-1242`）和 G1 的桶管。**[推断]**

### G9 起步

**WebRTC / Chrome。** **[核实]** 开头按起始码率的 3 倍、6 倍探两组（`probe.cc:87-88`、`:306-314`），同时照常出帧；第一个 IDR 的 QP 不低于 34（`h264rc.cc:331-332`）。
**CRD。** **[核实]** 按像素下限给编码器（见 G7）。
**我们。** **[核实]** 1 Mbps（`policy.rs:39`）、半分辨率（`scale.rs:22`）；起步探测先 4 倍、证实了按 2 倍（`media.rs:463-467`），探完之前不出画面（`media.rs:597-598`）。
**证据。** V 草案第 0 节：刚连上糊半秒，0.4 秒才测到 26 Mbps。**[核实]**（草案里的实测）
**建议：改造。** **[推断]** 按像素下限（不超过上次这条线路测到的容量）起步，第一帧就用原分辨率；探测和第一帧并行（WebRTC 是并行的）。
`policy.rs:35-38` 记过“先探测再编第一帧、或者和第一帧并行，实测都不如 1 Mbps”，那是窄带轨迹的结论，所以要带“记住上次”和“有丢包不探”一起量。

### G10 应用受限的周期探测

**WebRTC / CRD。** **[核实]** 5 秒一次，2 倍估计（见 1.6），CRD 打开了（`crd/protocol/webrtc_transport.cc:307`）。
**我们。** **[核实]** 只在码率低于已知容量七成时探，间隔 5 秒起、没探上去翻倍到 30 秒；一组 30 ms、至少 16 包，不超过容量 × 50 ms（`estimator.rs:1043-1107` 的注释和常量）。
理由写在注释里：中继流量是成本、轻操作时探测占一两成。
**建议：改造。** **[推断]** 直连（产品负责人 11-29：不走中继、流量不是问题）时按 WebRTC 的 5 秒、2 倍；走中继时保留现在的限制。窄带保护（`probe_fits`）保留。

### 其他小项（不进排行）

- **MF 编码器的小改**（QP 写进样本属性、Intel 层数、AMD 不用逐帧 QP 等）：`chrome-windows.md` §0 第 4 条已列，这里不重复。
- **探测包大小和时长**：我们 30 ms、16 包（`estimator.rs:584-587`），WebRTC 15 ms、5 包。我们的理由是接收端在应用层打时间戳、批量读包（注释里有数据），保留。

---

## 3. 我们有、WebRTC 没有、该留的

远程桌面看的是文字，不是人脸（CLAUDE.md“和 WebRTC 的根本区别”）。下面这些和 WebRTC 不同，但有理由、有数据，不要在移植时顺手扔掉。

| 我们的做法 | WebRTC 的做法 | 为什么留 |
|---|---|---|
| 补清晰到 QP 12（软件）/ 按码流 QP 判收敛（硬件，`crates/media/src/converge.rs`） | H.264 默认不判收敛，零赫兹按帧率一直重复（`qcc.cc:64-68`、`qcm.cc:79-81`） | “静止后必须马上补清晰”。CRD 的 VP8/VP9 补到 QP 10（`crd/vew.cc:509`）；CRD 的 H.264 编码器不回报 QP，没有补清晰（主会话 CRD 文档）。我们的收敛判据照 WebRTC 的 VP8/9 公式（16 + 0.06×51 = 19，`converge.rs:24-30`），H.264 是我们补上的 |
| 画面一变马上编，不压一个帧间隔 | 零赫兹压一个帧间隔（`fca.cc:520`） | 操作响应。CRD 同样不压（`crd/vew.cc:256-263`） |
| 随机丢包不降码率，只有伴随排队的丢包才算拥塞（`estimator.rs:1905-1910`） | 丢包估计 v2 在固有丢包之上就压码率（`loss2.cc`） | CLAUDE.md 定的：Wi-Fi 随机丢包只加纠错 |
| 在途上限，满了跳到最新一帧（`media.rs:1225-1242`） | 节奏器排队可以到 2 秒（`pc.h:92`） | 远程桌面要最新画面，不要排队的旧画面 |
| 节奏器里还有上一帧就不编下一帧（`host.rs:854`） | 节奏器排队，编码照常 | 同上 |
| 应用受限按“原因”判（`SendLimit`，`estimator.rs:462-525`） | 按发送量占估计的比例判（`alr.h:60-62`） | 注释里有数据：按比例判会把真拥塞判成没用满（窄带卡顿变多）。G2 之后要重新核对它还需不需要放宽 |
| 窄带不探、有丢包不探（`probe_fits`） | 照常探 | 微软轨迹的数据（注释里 26/38 轮被否定、白发 1.7 MB） |
| 大帧先粗后补 | Chrome 桌面不做（3 秒桶硬扛） | CRD 的 VP8 就是这么做的。G5 只是把时限改对，机制保留 |
| 按结果核对编码器有没有跟码率（`RateFollow`）、码流里读 QP | 没有 | Quick Sync 实测运行中改码率不生效（`converge.rs:224-234`） |
| 输入优先、NACK、前向纠错的策略 | 通用策略 | 远程桌面的输入延迟比画质更直接 |

和 WebRTC 一致、不用动的：CPU 过载的门限和节奏（`cpu.rs` 对 `ofd.cc`）；一个往返只降一次（`estimator.rs:1913` 对 `aimd.cc:119-133`）；降到确认码率的 0.85（系数一致，基准不一致见 G2）；自适应门限的系数和上下界（`estimator.rs:1194-1198` 对 `trend.cc:173-176`、`:320-322`）。

---

## 4. 没核实、动手前要量的

- `GccV1` 为什么冻结多（59 对 18），G2、G3 落地前要先知道。
- G1 移植后 Quick Sync 上的实际效果：要办公室真机，每帧 QP 和大小进日志。
- G3 的容量估计在 Wi-Fi 上准不准（V 草案 2.3 第 5 条记过一次 10.8 对 18 Mbps 的偏差）。
- 拥塞窗口推回在 Chrome 里是不是默认开（`RateControlSettings` 不在检出里）。
- 屏幕共享 ALR 实验（`WebRTC-ProbingScreenshareBwe`）的默认值：`AlrExperimentSettings` 不在检出里。
- WebRTC 默认起始码率 300 kbps 只从 `probe.cc:306-307` 的注释推出。
