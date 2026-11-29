# Chrome 远程桌面（CRD）怎么用 WebRTC 做远程桌面（2026-11-29，主会话读原文）

为什么要看它：Chrome 远程桌面是 Google 自己在 WebRTC 上做的远程桌面，场景和我们完全一样（看文字、静止多、突然大变化）。
WebRTC 本身是为视频通话设计的，CRD 是 Google 把它改成远程桌面时做的取舍，比通用的 WebRTC 更直接可抄。
源码：Chromium `remoting/`（`scripts/fetch-chromium-ref.sh` 拉的稀疏副本里加了 `remoting/protocol`、`remoting/codec`、`remoting/base`、`remoting/host`）。
下面每条都读过原文（**已核实**），行号对应 2026-11-29 的 Chromium 主干。

## 1. CRD 的做法

| 环节 | CRD 怎么做 | 原文 |
|---|---|---|
| 采集节奏 | 固定帧率轮询采集，默认 30 帧（客户端可改）；上一帧没采完不排下一帧 | `base/constants.h:31` `kTargetFrameRate = 30`；`protocol/webrtc_frame_scheduler_constant_rate.cc` |
| 有操作时加速 | 键盘、文字、触摸、滚轮、按着键拖鼠标时，采集间隔临时改成 5 ms，持续 50 ms（只移动鼠标不算） | `host/peer_session_impl.cc:109-110`、`:1483` `BoostFramerateOnInput` |
| 编码器忙时 | 新采到的帧先存着（只留最新一帧，变化区域合并），编完上一帧马上编它，不等下一次采集 | `protocol/webrtc_video_encoder_wrapper.cc:264` |
| 画面没变 | **不编、不发**；只有每 2 秒一帧保活，或者正在补清晰、或者对方要关键帧时才编 | 同文件 `:80` `kKeepAliveInterval`、`:358` |
| 补清晰（top-off） | 一帧编完 QP 还高于 10，就按 1.1 倍帧间隔（至少多 2 ms）把同一画面再编一次，直到 QP ≤ 10；有新变化就让位给新变化 | `:509`、`:634`、`ExtrapolateFrame` |
| QP 范围 | 10–50；QP 低于 10 只费流量、看不出区别 | `:53`、`:58` |
| 大变化帧（只对 VP8） | 变化面积比最近几帧多 30 万像素以上，按 10 万字节/百万像素估大小，估出来的发送时间超过一个帧间隔，就把这一帧的最低 QP 设成 50（先出一帧糊的、马上到），然后靠补清晰变清楚 | `:546`、`:605`、`:67`、`:73` |
| 帧间隔 | 用实际两帧之间的时间，夹在 1/120–1/15 秒，交给编码器算每帧大小 | `:236`、`:83-84` |
| 编码器码率 | 网络估计值先做加权平均（每帧权重 0.95，一秒前的值约占 21%），变化超过 33% 才改编码器码率，因为每次改码率编码器都会掉画质 | `codec/encoder_bitrate_filter.cc:22`、`:28` |
| 码率下限 | 按分辨率算：H.264 每百万像素 1800 kbps，VP9 每百万像素 2500 kbps，至少 1 Mbps。网络估计更低时，编码器也不低于这个数 | `codec/webrtc_video_encoder_gpu.cc:58`、`codec/encoder_bitrate_filter.h:16-21` |
| 码率上限 | 整个连接 100 Mbps；走中继时按中继给的上限 | `protocol/webrtc_transport.cc:75`、`BitratesForConnection` |
| 网络估计 | 标准 WebRTC GoogCC，没有自己改；打开了“应用受限时定期探测带宽”，静止时估计也不过期 | `protocol/webrtc_transport.cc:307` `periodic_alr_bandwidth_probing = true` |
| 内容类型 | 视频源标成屏幕内容；每帧标 `SCREENSHARE`，播放延迟设成最小（接收端不攒缓冲） | `protocol/webrtc_video_track_source.cc:33`、`webrtc_video_encoder_wrapper.cc:412-413` |
| VP8/VP9 码控 | 单遍 CBR，不在编码器里丢帧，`undershoot 100%`、`overshoot 15%`；VP9 按屏幕内容调优 | `codec/webrtc_video_encoder_vpx.cc:59-67`、`:160` |
| H.264 | 走 GPU 硬件编码，Main profile，NV12 输入，CBR，内容类型 `kDisplay`。编码器不回报 QP（填 0），所以 **H.264 没有补清晰**，全靠编码器自己的码控 | `codec/webrtc_video_encoder_gpu.cc:56`、`:276`、`:327`、`:372` |
| Windows 上 `kDisplay` 的效果 | Media Foundation 编码器改用 Chrome 自己的软件码控（默认打开），QP 上限 35；Intel 上另外把场景设成 `DisplayRemoting` | `media/gpu/windows/mf_video_encoder_switches.cc:28`、`mf_video_encoder_util.h:119`、`media_foundation_video_encode_accelerator_win.cc:174-176`、`:1880` |
| 逐帧计时 | 每帧带：采集耗时、采集排队、编码排队、编码耗时、发送排队、往返、带宽估计，以及接收端的收到、解码、上屏时刻 | `protocol/frame_stats.h:29-61` |

## 2. 和我们对比（11-29 的根因，见 `HANDOFF.md` §0）

| 我们的问题 | CRD 的对应做法 | 结论 |
|---|---|---|
| (a) 接收端把一帧自己的传输时间当排队，243 秒降码率 94 次 | 网络估计用标准 GoogCC（包分组、趋势、自适应门限），不看单份反馈的绝对排队 | 照 GoogCC。`queue-head` 分支只修了一半，最终要和 GoogCC 的 `InterArrival` 加 trendline 逐条对齐（发送端审查在做） |
| (b) 自己写的 QP 跟踪，锯齿、用不满预算 | Windows H.264：Chrome 的软件码控（`H264RateController`），QP 上限 35 | 换成 Chrome 的软件码控（BSD，要在 `THIRD_PARTY_NOTICES.md` 注明）。我们已经是每帧给 QP 的方式（`mf.rs` 里的 CQP），接口能接上 |
| (c) 每帧预算按 60 帧算 | 用实际帧间隔，夹在 1/120–1/15 秒 | 照做 |
| (d) 切换后第一帧 200–300 KB，晚到 100–190 ms | VP8：估计发送时间超过一个帧间隔就用 QP 50 先出一帧，再补清晰。H.264：靠码控的缓冲模型限住单帧 | 照做：单帧上限按“发送时间不超过一个帧间隔”，然后补清晰 |
| (e) 一帧超预算就降帧率，35 秒才恢复 | 没有自己的帧率调节：帧率上限默认 30，WebRTC 的自适应模块要求降帧率时照办（`webrtc_video_stream.cc:448` `OnSinkAddedOrUpdated`） | 去掉我们自己的帧率调节（governor），改成照 WebRTC 自适应模块的条件降帧率。具体条件（CPU 过载、按 QP 判画质）等发送端审查核对 |
| 码率来回跳（降 94 次、升 82 次） | 编码器码率做加权平均，变化超过 33% 才改 | 照做，加在网络估计和编码器之间 |
| 网络估计降得太低，画质崩（1.5–2 Mbps） | 按像素的码率下限：2240×1400 时 H.264 是 5.6 Mbps | 照做，下限按画质档位乘系数 |
| (f) 刚连上糊半秒（1 Mbps 起步） | H.264 初始码率写死很高，第一次 `SetRates` 后就改成网络估计；连接起步靠 GoogCC 的起步探测 | 起步码率按像素下限给，加起步探测；记住这条线路上次的码率（我们自己加的，CRD 没有） |
| 静止时码率估计过期 | 不发空帧，靠“应用受限时定期探测带宽” | **和 V 草案不同**：V 草案打算静止时按 30 帧一直发空帧来保持估计准。CRD 不发空帧，而是定期探测。照 CRD 改 V 草案 |
| 操作后多久采到变化 | 有操作就把采集间隔改成 5 ms，持续 50 ms | 我们是系统一出新帧就唤醒编码（`on_new_frame`，Windows 上 DXGI 等新帧），效果相同或更快。保留 |

## 3. 对 V 草案（`V-steady-stream.md`）的修正

1. **节奏**：固定的是“采集和帧率上限”，不是“每拍都发一帧”。画面没变不发，2 秒保活；补清晰按 1.1 倍帧间隔，直到够清晰。
2. **静止时的码率估计**：用定期探测（GoogCC 的应用受限探测），不靠空帧。
3. **“像 ToDesk 一样维持码率”**：靠三件事做到——编码器码率平滑（加权平均、变化超过 33% 才改）、按像素的码率下限、网络估计不误判（GoogCC）。不是靠一直发数据。
4. **画质档位**：CRD 只有一套参数，QP 范围 10–50，H.264 的 QP 上限 35。我们的档位就是在这套框架里换参数：QP 上限、码率下限系数、帧率上限。

## 4. 还没核实的（不拿来改代码）

- ~~GoogCC 应用受限时多久探一次~~：**已核实**（发送端审查，主会话复核）：5 秒一次，探到当前估计的 2 倍（`probe_controller.cc:96-97`）。
- ~~WebRTC 什么时候要求屏幕源降帧率~~：**已核实**：屏幕内容的降级偏好是“保分辨率”，按 QP 和按带宽的画质缩放都只在“可降分辨率”时开，所以屏幕共享里不开（`video_stream_encoder_resource_manager.cc:72-80`）；只有 CPU 过载要求降帧率，网络不够只逐帧丢帧。
- CRD 的客户端怎么解码、上屏：没读 `remoting/client`，接收端审查覆盖 WebRTC 的接收端，CRD 客户端另外看。
- Chrome 软件码控在 Intel Quick Sync 上的实测效果：要在办公室真机上量。
