# 接收端和丢包恢复：对照 WebRTC 和 Chrome 远程桌面（2026-11-29）

**对照的版本**：
- WebRTC 75c5724（2026-11-28），路径相对 `webrtc/`；
- Chrome 远程桌面（CRD），Chromium 主干的 `remoting/`，路径相对 `chromium/`；
- 我们：`queue-head` 分支 2de9e9e，路径相对仓库根。

**做法**：只读代码，没跑构建。
- **[已核实]**：读过原文，给了文件:行；
- **[推断]**：原文不在副本里，或者是按代码里的常量算出来的。要用数据验证。

CRD 是 Google 自己在 WebRTC 上做的远程桌面，和我们的场景一样，所以是更强的参照。它和普通 WebRTC 不一样的地方，每处单独写一行“CRD：”。

## 0. 结论速览（差距按对延迟、流畅、清晰的预期影响排序）

| # | 差距 | 主要影响 | 建议 | 节 |
|---|---|---|---|---|
| 前置 | “收到→解码完”拆不开：拼帧、等参考帧、排队等解码、解码本身混在一起。“上屏”记的是交给界面的时刻，不是画到屏幕上的时刻 | 量尺 | 每帧多记 4 个时刻，先跑一次真机基线 | 2.0 |
| 1 | 重传请求按“这一帧第一片到了 10 ms”计时，不看序号空洞：大帧和 Wi-Fi 成批到达时请求是假的；真丢包时又比 WebRTC 晚 10–30 ms 才要；发送端连第一次重传也要等“发出后过了往返加排队” | 延迟（大帧和排在它后面的帧）、带宽 | B3b：按空洞要（照 `NackRequester`），尾部按这一帧的到达节奏兜底，发现就发，发送端第一次重传不等 | 2.1 |
| 2 | 测延迟：单份反馈的绝对排队读数就能触发降码率；趋势按帧分组，没有到达端的成批合并 | 清晰（误降码率）、流畅 | 判断改成 GoogCC 的梯度加趋势线；分组照 `InterArrivalDelta`，或者默认用已有的到达报告（v2） | 2.4 |
| 3 | 反馈只在 20 ms 节拍上发。关键帧收齐后平均晚约 10 ms 才确认，而发送端在关键帧确认之前不编新帧；重传请求也要等节拍 | 延迟（切换后、恢复后） | 帧收齐、发现缺片时马上发一份反馈 | 2.4 |
| 4 | 丢包率按 20 ms 窗口算、不滤波，直接决定纠错比例和每帧预算；连着两份反馈有丢包就永久换成“无线”画像 | 清晰（预算来回跳，换画像后少约 11%） | 丢包率攒够 20 个包、按 1 秒窗口取大（照 WebRTC）；小帧不加纠错 | 2.2 |
| 5 | 解码完到上屏多一跳（解码线程→会话循环→界面线程）；上屏时刻没量 | 延迟（估计几毫秒，待量） | 先量；解码线程直接把画面交给界面 | 2.5 |
| 6 | 小项：每 20 ms 把所有缺的片再要一遍，所以“每秒重传请求数”里有重复；同时重组的帧最多 16 帧 | 量尺、上行流量 | 每片每个往返最多要一次，“首次请求”和“重试”分开计 | 2.1、2.3 |

我们故意和 WebRTC 不同、而且对远程桌面讲得通的地方，见第 3 节。

## 1. 全链路导读（接收端）

一个视频包到了以后，在 Chrome 里依次经过下面九环。每一环写四件事：做什么、为什么（源码注释原文）、关键参数、屏幕共享和视频通话有什么不同。最后一行“我们：”指到第 2 节的对照。

### 1.1 收包

- **做什么**：网络线程收到 RTP 包，经 `OnRtpPacket` 交给 `ReceivePacket`。
  - 空载荷的是填充包，只告诉拼帧和 NACK 模块“这个序号来过”。
  - RED 包先拆开。
  - 其余的解出视频头，先报给 NACK 模块（`ReportPacketToNackModule`），再放进包缓冲。
  - 重传（RTX）和纠错恢复出来的包走同一个入口，带 `recovered()` 标记。
- **为什么**：“This method handles both regular RTP packets and packets recovered via RTX or FlexFEC.”（`video/rtp_video_stream_receiver2.cc:933-934`）。填充包也要报，“Padding or keep-alive packet.”（`:1361`），不然它占的序号会被当成丢包 **[已核实]**。
- **参数**：没有。
- **屏幕共享 vs 视频通话**：一样。
- **我们**：`MediaReceiver::assemble`（`crates/core/src/media.rs:2280`）也是一个入口：先记延迟和到达，探测用的填充包只测速率，其余进重组。

### 1.2 RTP 和序号

- **做什么**：16 位的 RTP 序号展开成 64 位。序号往回跳的距离超过包缓冲的容量、而时间戳是新的，就当成新的一段：丢掉旧状态，等关键帧（`video/rtp_video_stream_receiver2.cc:626-720`）。
- **为什么**：“PacketBuffer cannot recover dependencies across more packets than it can retain. An RTP timestamp newer than any received media corroborates that this is resumed media, rather than a severely reordered packet from an old frame.”（`:649-652`）**[已核实]**
- **参数**：包缓冲起始 512 个包，最多 2048 个（`:110-111`）；接收统计的乱序门限 450 个包（`kMaxPacketAgeToNack`，`:114`、`:337-340`）。
- **屏幕共享 vs 视频通话**：一样。
- **我们**：每个视频数据报的序号加一（分片、校验、重传、探测都算），等于 WebRTC 的 transport-wide 序号（`crates/core/src/cc/report.rs:8-10`）。但重传请求不用这个序号，用（帧号，分片序号）。

### 1.3 NACK 模块（`modules/video_coding/nack_requester.cc`）

- **什么时候要**：来了一个比最新序号还新的包，中间缺的序号全部进列表（`AddPacketsToNack`，`:206-233`），**马上要**（`GetNackBatch(kSeqNumOnly)`，`:175-184`）。旧包（乱序到的或重传的）到了，从列表里删掉（`:150-161`）。
  - 名义上有乱序容忍：每个缺口等后面再来 `WaitNumberOfPackets(0.5)` 个包才要（`:227-229`、`:274-279`）。
  - 实际是 0：乱序统计只在“不是重传的乱序包”上更新，而代码把所有包都当成重传。原文：“For now set it to true, which will cause the reordering statistics to never be updated.”（`:133-137`）。所以今天的 WebRTC 看到空洞就要 **[已核实]**。
- **要几次**：
  - 每 20 ms 扫一遍（`NackPeriodicProcessor::kUpdateInterval`，`nack_requester.h:44`），离上次要过了一个往返的再要（`:244`）。
  - 同一个包最多要 100 次：“Number of times a packet can be nacked before giving up. Nack is sent at most every RTT.”（`:37-39`）。
  - 往返默认 100 ms（`:36`），有测量后由 `UpdateRtt` 更新（`video/rtp_video_stream_receiver2.cc:1226-1230`）**[已核实]**。
- **什么时候放弃、改要关键帧**：
  - 列表超过 1000 个：“NACK list full, clearing NACK list and requesting keyframe.”（`:214-219`）。
  - 一个包要满 100 次只是删掉，不要关键帧（`:253-257`），之后靠帧缓冲的超时（1.6）。
  - 一帧连续了，比它旧的请求全部清掉（`FrameContinuous` → `ClearUpTo`，`video/rtp_video_stream_receiver2.cc:1714-1725`）**[已核实]**。
- **恢复了的不再要**：“Do not send nack for packets that are already recovered by FEC or RTX”（`:222-226`、`:163-173`）**[已核实]**。
- **怎么发**：看到空洞时的请求先放进缓冲，这个包处理完就发；同时要了关键帧的话，关键帧请求代替这些 NACK（`video/rtp_video_stream_receiver2.cc:227-256`）。定时重试直接发：“This batch of NACKs is triggered externally; there is no external initiator who can batch them with other feedback messages.”（`nack_requester.cc:119-121`）**[已核实]**。
- **发送端怎么配合**：
  - 第一次重传不等。只有“已经重传过、离那次还不到一个往返”才不补：“This packet has already been retransmitted once, and the time since that even is lower than on RTT. Ignore request as this packet is likely already in the network pipe.”（`modules/rtp_rtcp/source/rtp_packet_history.cc:251-255`）。往返按平均往返加 5 ms（`rtp_sender.cc:390`）。
  - 节奏器里重传排在音频之后、视频之前（`modules/pacing/prioritized_packet_queue.cc:45-51`）**[已核实]**。
- **屏幕共享 vs 视频通话**：一样。NACK 模块没有内容类型参数 **[已核实]**。
- **CRD**：用默认的 NACK。`remoting/protocol/webrtc_transport.cc:298-309` 只改了 bundle、rtcp-mux 和应用受限时的探测 **[已核实]**。
- **我们**：见 2.1。

### 1.4 FEC 恢复

- **做什么（接收端）**：ULPFEC（包在 RED 里）或 FlexFEC（单独一路）一到就试着恢复。恢复出的包从 1.1 的入口再进一次，带 `recovered` 标记（`video/rtp_video_stream_receiver2.cc:923-931`），NACK 模块把它记进“已恢复”，不再要 **[已核实]**。
- **发多少（发送端算，`modules/video_coding/fec_controller_default.cc:84-168`、`media_opt_util.cc`）**：
  - 丢包率取一段时间里的最大值：“Use max window filter for now.”（`fec_controller_default.cc:108-110`）。
  - 没有丢包就不加：“No protection if (filtered) packetLoss is 0”（`media_opt_util.cc:292-299`）。
  - 有丢包时按“丢包率 × 每帧码率”查表（`:340-361`），关键帧加倍（`:397-401`），最多 50%（`:368-371`）。
  - NACK 加 FEC 的混合模式：往返小于 20 ms 只靠 NACK，增量帧纠错设成 0（`media_opt_util.h:46` `kLowRttNackMs = 20`，`media_opt_util.cc:107-124`）；往返 20 ms 以上两样都用，NACK 不设往返上限（`:534-536`，高门限 −1）。
  - 每帧字节太少就关：每帧小于 700 字节（大于 640×480 时 1000 字节）、往返小于 200 ms（`media_opt_util.cc:174-198`、`media_opt_util.h:180-184`）。
  - 一组纠错跨几帧：“We set the max number of frames to base the FEC on so that on average we will have complete frames in one RTT.”（`media_opt_util.cc:151-154`），最多 6 帧（`media_opt_util.h:176`）。
  - 掩码用随机型：“`kFecMaskBursty` is more effective for consecutive losses and little/no packet re-ordering. As we currently do not have feedback data on the degree of correlated losses and packet re-ordering, we keep default setting to `kFecMaskRandom` for now.”（`fec_controller_default.cc:138-143`）**[已核实]**。
- **屏幕共享 vs 视频通话**：
  - FEC 逻辑不看内容类型 **[已核实]**。
  - 看编码：H.264 开了 NACK 就不用 ULPFEC。“The FEC scheme used is not efficient for H264, so we should not use RED/FEC since we'll still have to re-request FEC packets, effectively wasting bandwidth since the receiver has to wait for FEC retransmissions to determine that the received state is actually decodable.”（`video/video_send_stream_tests.cc:730-733`，测试 `DoesNotUtilizeUlpfecForH264WithNackEnabled`）**[已核实：测试就是规格；实现在 `call/rtp_video_sender.cc`，不在副本里]**。
  - FlexFEC 在 Chrome 里要实验开关才开 **[推断：开关在 `media/engine`，不在副本里]**。所以 Chrome 的 H.264 屏幕共享实际只靠 NACK 加 RTX **[推断]**。
- **CRD**：没改 FEC 设置（同 1.3）**[已核实]**。
- **我们**：见 2.2。

### 1.5 拼帧

- **做什么**：包缓冲（`modules/video_coding/packet_buffer.cc`）按序号找完整的帧：从帧头到带 marker 的帧尾、中间序号连续（`FindFrames`，`:237`）。H.264 靠 SPS、PPS、IDR 认关键帧（`:266`）。拼好的帧交给参考帧查找，再进帧缓冲。
- **什么时候要关键帧**：
  - 第一帧不是关键帧：“If frames arrive before a key frame, they would not be decodable. In that case, request a key frame ASAP.”（`video/rtp_video_stream_receiver2.cc:1102-1107`）；
  - 包缓冲满了、扩不了：“Clear PacketBuffer and request key frame.”（`packet_buffer.cc:105-112`；`video/rtp_video_stream_receiver2.cc:1030-1035`）；
  - H.264 缺 SPS 或 PPS（`:899-901`）**[已核实]**。
- **参数**：包缓冲 512–2048 个包（1.2）。
- **屏幕共享 vs 视频通话**：一样。
- **我们**：`Reassembler::push`（`crates/core/src/transport.rs:464`）按（帧号，分片序号）拼，收齐就交；参考的帧还在补时放进 `held` 等着（`:357-362`，注释写明照 WebRTC 的帧缓冲）。一个分片都没收到的帧，从后面帧的参考帧号发现，请求整帧重传（`wanted`，`:365-369`、`:539-555`）。

### 1.6 帧缓冲和抖动估计：什么时候交给解码

- **做什么**：`VideoStreamBufferController` 收帧（`video/video_stream_buffer_controller.cc:153-177`）。解码器空了（`decoder_ready_for_new_frame_`，`:191-201`），就挑下一个能解的帧，算它最晚什么时候解（`MaybeScheduleFrameForRelease`，`:380-423`）。一次只交一帧，解完才交下一帧（`:264`；`video/video_receive_stream2.cc:1019`）**[已核实]**。
- **普通视频通话什么时候交**：
  - 渲染时刻 = 本地时间（按 RTP 时间戳外推）+ 当前延迟（`modules/video_coding/timing/timing.cc:197-212`）。
  - 当前延迟逐步追向目标：目标 = max(最小播放延迟, 抖动估计 + 解码时间 + 渲染延迟)（`timing.cc:66-69`、`:163-180`）。
  - 最晚解码时刻 = 渲染时刻 − 解码时间 − 渲染延迟（`video/frame_decode_timing.cc:89-90`）。到这个时刻才交。
  - 抖动估计 = 卡尔曼滤波（看帧大小）+ 噪声门限 + 固定 10 ms。固定的 10 ms 是“A constant describing the delay from the jitter buffer to the delay on the receiving side which is not accounted for by the jitter buffer nor the decoding delay estimate.”（`video/timing/jitter_estimator.cc:70-73`）。
  - 60 秒内有 3 帧靠重传收齐，抖动估计再加 0.9 × 往返，最多 200 ms（`:75-81`、`:448-450`）。
  - 帧率低于 5 帧时不加抖动：“Ignore jitter for very low fps streams.”（`:452-461`）。
  - 靠重传收齐的帧不更新抖动估计（`video/timing/default_video_jitter_timing.cc:56-59`）。
  - 解码时间取近期的 95 分位（`timing.h:51-53`、`timing.cc:182-189`）；渲染延迟固定 10 ms（`timing.h:37`、`:54-56`）**[已核实]**。
- **零播放延迟（屏幕共享可以用）**：发送端每帧带 playout-delay 扩展。最小 0、最大不超过 500 ms 时走低延迟的路：“Returns whether the low-latency path should be used, i.e., frames should be decoded and rendered as soon as possible.”（`timing.h:42-44`；`timing.cc:36-38`、`:76-79`）。渲染时刻填 0，“Render as soon as possible.”（`timing.cc:200-203`）**[已核实]**。
  - 最大 > 0（例如 0/50 ms）：两次解码起点至少隔 8 ms，免得一次塞满解码器。“the decoder can be choked if too many frames are sent at once. Therefore, limit the interframe delay to `kZeroPlayoutDelayMinPacing` unless too many frames are queued”（`frame_decode_timing.cc:74-78`；8 ms 在 `frame_decode_timing.h:35`）。排队超过 8 帧就全部马上交（`video_stream_buffer_controller.cc:50-54`）。
  - 最大 = 0（`VideoPlayoutDelay::Minimal()`）：不走 8 ms 节流，算出的等待时间是很大的负数，马上交。“The min/max=0 version of low-latency rendering will result in a large negative decode wait time, so the frame should be ready right away.”（`video/video_stream_buffer_controller_unittest.cc:952-954`）**[已核实]**。
  - 等待时间是负数、而后面还有能解的帧时，跳过这一帧（`frame_decode_timing.cc:42-51`，晚 5 ms 以上就跳，`frame_decode_timing.h:34`）。H.264 单层每帧都参考上一帧，能跳过的只有“后面来了关键帧”这种情况 **[推断：`api/video/frame_buffer.cc` 不在副本里]**。
  - 默认**不是**零延迟：最大播放延迟默认 10 秒（`timing.h:60-62`），要发送端打扩展（`modules/rtp_rtcp/source/rtp_sender_video.cc:1134-1145`，或实验开关 `WebRTC-ForceSendPlayoutDelay`，`:152-162`）。内容类型标成屏幕共享，接收端只拿它记统计（`video_stream_buffer_controller.cc:170-171`），不改缓冲 **[已核实]**。
- **等不到能解的帧（要关键帧）**：
  - 等关键帧时 200 ms、平时 3 秒没有能解的帧，就要（`video/video_receive_stream2.h:74-75`；`video_receive_stream2.cc:1024-1058`）。
  - 两次请求至少隔 200 ms（`:977-979`）。正在收关键帧的包（200 ms 内收到过）就不要：“If we recently have been receiving packets belonging to a keyframe then we assume a keyframe is currently being received.”（`:1221-1226`）。
  - 5 秒没有任何包就不要：“To avoid spamming keyframe requests for a stream that is not active”（`:1031-1037`）。
  - 解码失败也要（`:1098-1102`）。关键帧请求走 PLI（`video/rtp_video_stream_receiver2.cc:965-969`）**[已核实]**。
- **CRD**：发送端每帧标屏幕内容、播放延迟设成最小（`remoting/protocol/webrtc_video_encoder_wrapper.cc:412-413`），接收端因此走“最大 = 0”的路：收齐、能解就马上解，不攒缓冲，也没有 8 ms 节流。客户端专门检查这一点：“The host sets playout delay to 0, so all incoming frames are expected to be rendered as so as they are received.”（`remoting/protocol/webrtc_video_renderer_adapter.cc:161-166`）**[已核实]**。
- **我们**：收齐、参考帧在，就马上交给解码线程。和 CRD 走的路一样（见第 3 节）。

### 1.7 解码

- **做什么**：在单独的解码任务队列上解（`video/video_receive_stream2.cc:298`），解完回到网络线程，才放下一帧（`:1006-1019`）。每帧的解码时间进 95 分位滤波（`modules/video_coding/generic_decoder.cc:163-167`）**[已核实]**。
- **解码器**：Mac 和 iOS 的 VideoToolbox 用异步解码（`kVTDecodeFrame_EnableAsynchronousDecompression`，`sdk/objc/components/video_codec/RTCVideoDecoderH264.mm:178-188`）；`RealTime` 属性只在 iOS 上设（`:283-291`）**[已核实]**。
- **屏幕共享 vs 视频通话**：一样。
- **CRD**：解码器工厂默认是 WebRTC 内置的，调用方可以换（`remoting/protocol/webrtc_transport.cc:289-291`）**[已核实]**。网页版客户端走 Chrome 自己的解码和合成 **[推断：不在副本里]**。
- **我们**：单独的解码线程（`crates/net/src/controller.rs:283-316`），VideoToolbox 同步解码（`crates/media/src/vt.rs:1654`）。见 2.5。

### 1.8 渲染时刻

- **做什么**：解码出的每帧带一组“渲染参数”：是不是低延迟、合成器最多可以攒几帧（`generic_decoder.cc:153-160`、`timing.cc:226-230`）。
  - 播放延迟 0/X（X > 0）时，按 60 帧把 X 换算成帧数，再减去缓冲里的帧（`video_receive_stream2.cc:1283-1294`）；
  - 0/0 时不设上限，到了就画（`video/video_receive_stream2_unittest.cc:559-571`）**[已核实]**。
- **WebRTC 自带的渲染排队**（`enable_prerenderer_smoothing`，`video_receive_stream2.cc:401-404`）：按渲染时刻提前 10 ms 放出，到点只放最新的一帧，“Get the newest frame that can be released for rendering.”（`video/render/video_render_frames.cc:96`）；比现在早 500 ms 以上的帧丢掉（`:25-26`）**[已核实]**。Chrome 把它关掉，交给自己的合成器 **[推断：`media/engine`、`blink` 不在副本里]**。
- **屏幕共享 vs 视频通话**：视频通话按渲染时刻平滑地画；零播放延迟时到了就画。
- **CRD**：原生客户端里，解码出的帧先回主线程，再在线程池里把 YUV 转成 RGB，回主线程画（`remoting/protocol/webrtc_video_renderer_adapter.cc:118-119`、`:227-265`）。逐帧记三个时刻：收到、解码完、上屏（`remoting/protocol/frame_stats.h:59-61`）。但“收到”其实是解码以后的时刻：“TODO(sergeyu): |time_received| is not reported correctly here because the frame is already decoded at this point.”（`webrtc_video_renderer_adapter.cc:234-235`）**[已核实]**。
- **我们**：解码线程 → 会话循环 → `FrameSlot`（只留最新一帧）→ 界面重画（`crates/client/src/gui/session.rs:592-597`）。见 2.5。

### 1.9 反馈

- **接收端只记、不估计**：GoogCC 在发送端，要每个包的到达时间，接收端照着报。
  - TWCC：每个包相对上一个包的到达时间差（250 µs 一格），按周期发。周期 = 报文大小 ÷（本端发送方向估计的 5%），夹在 50–250 ms，默认 100 ms。“Let TWCC reports occupy 5% of total bandwidth.”（`modules/remote_bitrate_estimator/transport_sequence_number_feedback_generator.cc:38-41`、`:149-173`）**[已核实]**。估计在约 220 kbps 以上时就是 50 ms **[推断：按 `:158-169` 算]**。
  - RFC 8888（新格式，实验开关）：收到帧尾（marker）就发，两次至少隔 25 ms、最多隔 250 ms；没等到帧尾最多等 25 ms（`congestion_control_feedback_generator.cc:55-59`、`:110-120`）**[已核实]**。
- **NACK 和关键帧请求**：单独发，不等周期（1.3、1.6）**[已核实]**。
- **屏幕共享 vs 视频通话**：一样。
- **CRD**：标准 GoogCC，没有改；打开了应用受限时的定期探测（`remoting/protocol/webrtc_transport.cc:307`）**[已核实]**。另有一条数据通道逐帧回传计时（`frame_stats.h:29-61`）。
- **我们**：控制端在 20 ms 节拍上发一份聚合的反馈（`crates/net/src/controller.rs:799-821`）。见 2.4。

### 1.10 一张表：视频通话、CRD、我们

| 环节 | 视频通话（WebRTC 默认） | CRD（每帧播放延迟 0/0） | 我们 |
|---|---|---|---|
| 收齐以后 | 等到“渲染时刻 − 解码时间 − 10 ms” | 马上交给解码 | 马上交给解码 |
| 抖动缓冲 | 抖动估计 + 10 ms 系统抖动 + 95 分位解码时间 + 10 ms 渲染；常有重传时再加 0.9 个往返 | 不攒 | 不攒 |
| 解码节奏 | 一次一帧 | 一次一帧，不节流 | 一次一帧（在通道里排队） |
| 渲染 | 按渲染时刻，合成器平滑 | 低延迟，到了就画 | 只留最新一帧，下次重画时画 |
| 重传请求 | 看到空洞马上要，每个往返重试 | 同 WebRTC | 第一片到了 10 ms 才要，每 20 ms 全量再要（2.1） |
| 纠错 | 往返 ≥ 20 ms 且有丢包才加；H.264 + NACK 不用 ULPFEC | 同 WebRTC | 丢包 ≥ 1% 就按 3 倍加（2.2） |
| 反馈 | 到达时间每 50–250 ms；NACK、PLI 马上发 | 同 WebRTC | 聚合测量，20 ms 节拍 |

## 2. 差距逐条

### 2.0 前置：先把“收到→上屏”拆开量

- **现在记了什么**（**[已核实]**）：
  - 每帧第一片到的时刻（`DecodeJob::first_seen`，`crates/core/src/media.rs:2052`）；
  - 解码线程交回的时刻（`crates/net/src/controller.rs:512-520`）；
  - `sink.present` 返回的时刻（`controller.rs:535-539`）。这只是把画面放进 `FrameSlot`，不是画到屏幕上。
- **缺的**：
  - 收齐的时刻 `Frame::completed`（`crates/core/src/transport.rs:177`）只进了每秒的计数（总和、最大，`media.rs:2337-2340`），没跟着每一帧走；
  - 在 `held` 里等参考帧等了多久、在解码通道里排了多久、解码本身多久，混在一起；
  - 界面真正画出来的时刻。
- **证据**：“收到→解码完”中位 15 ms，约 10% 的操作有 65–148 ms 的尾巴；Mac 解码本身 7–11 ms。尾巴里多出来的 50–140 ms 是拼大帧、等重传，还是解码排队，现在说不清。
- **WebRTC 的对应**：`jitterBufferDelay` 量第一个包到放出帧缓冲（`video/video_stream_buffer_controller.cc:338-350`）。CRD 逐帧记收到、解码、上屏，但它的“收到”是解码以后的（1.8），我们的 `first_seen` 比它准。
- **建议**：每帧多记 4 个时刻，进会话记录（`view_record`），`pdsr_pair` 按段统计：
  1. 收齐（`completed`）；
  2. 交给解码（离开 `held`）；
  3. 解码开始（离开通道）；
  4. 画到屏幕（界面线程上传纹理、交换缓冲之后）。
  
  有了这几段，“收到→解码完”= 拼帧 + 等参考帧 + 排队 + 解码，每段一个数。改 2.1–2.5 之前，先在 11-29 同样的条件下跑一次真机，作为基线。这一步不改行为。

### 2.1 NACK（a）

**WebRTC**（1.3）：看到序号空洞马上要（`modules/video_coding/nack_requester.cc:175-184`）；每个包每个往返最多要一次，最多 100 次（`:37-39`、`:244`）；发送端第一次重传不等，只挡“一个往返内的第二次”（`modules/rtp_rtcp/source/rtp_packet_history.cc:251-255`）**[已核实]**。

**我们**（都 **[已核实]**）：
- **判丢**：“这一帧第一片到了 10 ms，缺的全要”（`crates/core/src/media.rs:55` `NACK_AFTER_US`、`:2384-2390`）。`Reassembler::missing` 按 `first_seen` 算年龄，不看后面有没有更新的包到（`crates/core/src/transport.rs:426-445`）。
- **时机**：只在 20 ms 的节拍上判、上发（`crates/net/src/controller.rs:427`、`:799-821`），所以缺片后 10–30 ms 才要。
- **重试**：每个节拍把所有缺的片再要一遍，不看往返（`media.rs:2387-2394`）。计数 `nacks_sent` 每次都加（`:2395-2398`），所以“每秒多少个请求”里含同一片的重复请求。
- **发送端**：同一片“上次实际发出（原包或重传）以后过了往返 + 排队”才补（`media.rs:1743-1762`、`:1793-1800`）。**第一次重传也要等**，这一点和 WebRTC 不同。补发的放到节奏器最前面（`crates/net/src/host.rs:549-550`），和 WebRTC 的优先级一样。
- 一份反馈最多 48 个请求（`media.rs:51`），新格式里进度标记占 4 个（`:53`、`:2400-2405`）。
- 代码里已经写了这个规则的副作用：“现在的重传请求在一次延迟尖峰里就会发（按第一片到达计时）”（`media.rs:1734`）。

**证据**：
- 以前一条干净、不丢包的直连上，每秒 80–178 个重传请求。
- 4G（`bench-competitors-2026-11-28.md` 第 4 节）：Mac 端每秒收到 100–235 个，网络丢包 0，线上多 20%；手机 78 秒发了 2162 个，重复分片 0、过期分片 1975（原包都到了，补来的都扔了）。
- 11-29：每秒中位 0 个、最多 459 个。
- 11-29 两端逐帧配对：64 KB 以上的帧比最快的一帧晚 39–53 ms（p90 57–114），小于 4 KB 的晚 7–10 ms（p90 11–44）。

**为什么会有假请求**：
- **大帧**：27 Mbps 上，64 KB 要约 19 ms 才排完瓶颈 **[推断：大小 ÷ 速率]**。第一片到了 10 ms 时后半截还在路上，全被要了。
  - 发送端的“往返 + 排队”挡不住：排队读数取的是串头（queue-head），不含这一帧自己的传输时间；请求到发送端时，离原包发出已经过了约“往返 + 10–30 ms”。
- **Wi-Fi 成批到达**：第一片先到、后面一批晚 10 ms 以上才到，同样被要。
- **乱序本身不是原因**：规则根本不看顺序 **[推断]**。
- **代价**：
  - 带宽：4G 上多 20%。干净直连上 80–178 个/秒 × 约 1.2 KB，最多约 0.8–1.7 Mbps **[推断：发送端只补其中一部分，K-pipeline P2 本机量过 741 个请求补 112 个]**。
  - 延迟：补发的包进瓶颈，排在原包后面。27 Mbps 上每 1.2 KB 多 0.36 ms；一个大帧被补 30–50 片，下一帧就多等 11–18 ms **[推断]**。这和“小帧 p90 晚 11–44 ms”在同一个量级，要用 2.0 的分段数据核实。
- **真丢包时反而慢**：
  - WebRTC：缺口后面的包一到就要，补回约等于一个往返加几毫秒；
  - 我们：缺片后 10–30 ms 才要；请求到了发送端，如果离原包发出还不到“往返 + 排队”，还要再等下一个节拍（再加 20 ms）。
  - 往返 30–60 ms 时，每次真丢包比 WebRTC 多等 10–50 ms，参考它的帧在 `held` 里一起等 **[推断：按常量算]**。“收到→解码完”65–148 ms 的尾巴里可能有一部分是这个，要用 2.0 核实。

**之前试过按空洞判丢，为什么退回**（`L-framework.md` 6.9）：
- drop-while-idle 最长等待 1666 ms。当时 1164 片请求里 992 片被发送端的额度（码率 × 40 ms，`media.rs:1725`）截掉，码率随后被降到 399 kbps。主因在额度和码率，不全在判丢。
- 当时的规则是“后面到了 3 片才判丢”，比 WebRTC（实际 0 片）还保守。

**建议（B3b）**：
1. **判丢照 `NackRequester`**：后面有更新的包到了，前面缺的就要。“更新”的证据：同一帧序号更大的分片或校验分片，或者更新的帧的任何一个包。
   - 乱序容忍取 0–1 个包（WebRTC 实际是 0）。
   - 另一种更接近 WebRTC 的做法：按数据报序号（`header.seq`，transport-wide）报缺口，发送端用已有的发送历史（`crates/core/src/cc/report.rs` 的 `SendHistory`）查回（帧号，分片序号）。重传的包丢了，也能靠序号空洞再发现。
2. **尾部兜底**：这一帧最后一个到的包之后，过多久没有新包才算尾巴丢了。按这一帧已经观察到的到达间隔算（例如 max(3 × 平均间隔, 2 ms)），不从第一片算 10 ms。
   - WebRTC 没有这一条：它等下一帧来。屏幕共享的“零赫兹”模式下，画面清晰之前按帧间隔补发、清晰以后每秒一帧（`video/frame_cadence_adapter.h:40-44`）。
   - 我们静止时没有下一帧，必须有这一条。
3. **发现就发**：判出缺片就马上发一份反馈，不等 20 ms 节拍（两份之间至少隔几毫秒）。
4. **发送端第一次重传不等往返**，只挡“一个往返内的第二次”（照 `rtp_packet_history.cc:251`）。**这一条必须和第 1 条一起改**：按空洞要的请求到发送端时，离原包发出只有约一个往返，会被“往返 + 排队”挡回去，又落到下一个节拍，改了等于没改 **[已核实：两边的规则都读过；后果是推断]**。
5. **接收端每片每个往返最多要一次**（往返用 QUIC 的平滑往返），“首次请求”和“重试”分开计。
6. **验收**：
   - e2e 里“重传片数对实际丢包”现在只报告、不卡，改成门槛；
   - wifi-light、big-screen-start、narrow-light 和 4G 日志场景的假请求数；
   - 真丢包时补回的延迟；
   - drop-while-idle 用多个种子，最长等待不超过 1 秒；
   - 144 次配对。

### 2.2 FEC（b）

**WebRTC**（1.4）：丢包率按一段时间取最大；往返小于 20 ms 只用 NACK；每帧字节太少不加；H.264 开 NACK 就不用 ULPFEC **[已核实]**。丢包率至少攒够 20 个包才算：“Don't generate a loss rate until it can be based on enough packets.”（`modules/congestion_controller/goog_cc/send_side_bandwidth_estimation.cc:43`、`:345-351`）**[已核实]**。

**我们**：
- 纠错只在一帧之内：异或分组或 RS（`crates/core/src/transport.rs:81-160`），不跨帧 **[已核实]**。
- 比例 = max(画像的比例, 按丢包算的比例)。丢包 ≥ 1% 时按 3 × 丢包率，夹在 10%–33%（`media.rs:208-210`、`:1841-1849`）**[已核实]**。
- 丢包率只看**最近一份**反馈（`media.rs:1842`），一份反馈只覆盖 20 ms（`crates/core/src/adaptive.rs:214-251`）**[已核实]**。
  - 20 ms 里只有几个包时，丢一个就是几百‰。纠错比例因此每 20 ms 在 0 和 10%–33% 之间跳，每帧预算也跟着按比例让出（`media.rs:1851-1867`）**[推断：常量和公式核实过，跳动的实际幅度没量]**。
- 画像：开头按往返选“稳定”，不带纠错（`crates/net/src/host.rs:442`）。连着两份反馈丢包 ≥ 1% 就永久换成“无线”（`media.rs:1959-1977`）：纠错常开 15%，预算折扣从 0.9 降到 0.8（`adaptive.rs:275-296`）**[已核实]**。
- 每帧至少一个校验分片（向上取整，`transport.rs:86-90`），所以 1–3 片的小帧（补清晰帧）纠错开销是 33%–100% **[已核实]**。

**证据**：11-29 是直连、往返 30–60 ms、几乎不丢包。Mac 那头多半在 Wi-Fi 上，两份 20 ms 的反馈各丢一个包就会换成“无线”画像 **[推断：要在 11-29 的日志里找“网络画像 稳定 → 无线”这一行]**。换了以后每帧预算少约 11%、线上多 15% 的校验包，清晰度直接受影响。

**往返 30–60 ms 时，FEC 和 NACK 怎么选**：
- NACK 补一次 ≈ 发现（按空洞判，几毫秒）+ 一个往返（30–60 ms）+ 补发的传输时间。代价是这一帧和后面参考它的帧晚 35–70 ms 显示，但不糊。
- FEC 的代价是一直多发 10%–33% 的字节，好处是单个随机丢包当场补回。
- 按 CLAUDE.md“宁可慢一点，也不能糊”：
  - 链路干净时 NACK 就够。Chrome 的 H.264 屏幕共享也只靠 NACK **[推断]**。纠错的字节不如给画质。
  - 随机丢包持续 1% 以上时（Wi-Fi 干扰），每秒几次 35–70 ms 的停顿比少 10%–20% 的码率更伤。这时加纠错是对的。
- **建议**：
  1. 丢包率照 WebRTC：攒够 20 个包才出数，按 1 秒窗口取最近几个窗口的最大值。纠错比例按这个数定，不按单份反馈。
  2. 换“无线”画像也看这个滤过的丢包率，并且能换回来（加滞回）。
  3. 小帧（不超过 3 片）不加纠错，或者几帧合成一组（WebRTC 最多 6 帧一组）。小帧丢了靠 NACK，补得快、包少。
  4. 往返小于 20 ms（局域网）不加纠错，照 `kLowRttNackMs`。

### 2.3 拼帧、帧缓冲、关键帧（c）

| 项 | WebRTC / CRD | 我们 | 结论 |
|---|---|---|---|
| 什么时候交给解码 | 视频通话等到渲染时刻；CRD（0/0）能解就马上交（1.6） | 收齐、参考帧在就马上交（`media.rs:2252-2268`、`:2280-2334`） | 和 CRD 一样 **[已核实]** |
| 缺参考帧 | 帧缓冲里等，不跳过 | `held` 里等参考帧；参考帧作废就跟着作废（`transport.rs:357-362`、`:694-717`） | 一样 **[已核实]** |
| 整帧丢光 | 按包序号要，自然覆盖 | 从后面帧的参考帧号发现，请求整帧（`WHOLE_FRAME`，`transport.rs:333`、`:365-369`、`:539-555`） | 等效 **[已核实]** |
| 等多久放弃 | 等关键帧时 200 ms、平时 3 秒没有能解的帧，要关键帧（`video/video_receive_stream2.h:74-75`） | 一帧 250 ms 没有新分片就作废（关键帧放宽到 2 秒），发送端从“没送达”知道，下一帧编关键帧（`transport.rs:719-759`、`media.rs:1386-1396`） | 我们放弃得早，对远程桌面合理（第 3 节）**[已核实]** |
| 关键帧限速 | 两次请求至少隔 200 ms；正在收关键帧时不要（`video/video_receive_stream2.cc:977-979`、`:1216-1227`） | 不是接收端要：任何一帧没送达、而且不早于最近的关键帧，就让编码器出关键帧（`media.rs:1386-1396`）；关键帧没确认之前不编新帧（`media.rs:1238-1239`、`:1343-1345`） | 等效于“同时只有一个关键帧在路上” **[已核实]** |
| 同时重组几帧 | 帧缓冲 800 帧（`video/video_stream_buffer_controller.cc:46`），包缓冲 2048 个包 | 16 帧（`media.rs:2151`），满了作废最旧的（`transport.rs:512-537`） | 30 帧、250 ms 时最多约 8 帧，够；60 帧加补清晰帧时可能触顶 **[推断]**。建议在日志里记“因为满了作废”的次数 |
| 解码失败 | 要关键帧（`video_receive_stream2.cc:1098-1102`） | 之后的帧不交、算没送达，发送端出关键帧（`media.rs:2087-2104`、`:2274-2277`） | 等效 **[已核实]** |

**建议**：这一块不用大改。补两条量尺：进 `held` 的次数和每次等多久（2.0 的第 2 个时刻）；重组缓冲满了作废的次数。

### 2.4 反馈和测延迟（d）

**反馈多久发一次、发什么**

| | WebRTC | 我们（产品默认是 ClassicV1，`crates/core/src/estimator.rs:848`） |
|---|---|---|
| 多久一次 | TWCC 50–250 ms（码率不太低时 50 ms）；RFC 8888 帧尾就发，至少隔 25 ms | 20 ms 节拍上，有新包、帧号界线变了或者有缺片才发；静止时每秒一份（`controller.rs:31-33`、`:814-821`） |
| 内容 | 每个包的到达时间，接收端不算 | 帧送达界线和 32 帧位图、排队延迟、丢包率、接收速率（`adaptive.rs:15-26`，18 字节）+ 趋势、分组数、包串速率（`estimator.rs:49-57`，10 字节）+ 重传请求和进度标记 |
| 每包到达时间 | 有 | 有（v2，`TRANSPORT_CC`，`crates/core/src/cc/report.rs`），但只在 gcc 估计器下才协商（`host.rs:309-313`），默认不用 |
| NACK、关键帧请求 | 单独发，马上发 | 跟着 20 ms 节拍 |
| 帧级确认 | 没有 | 有，发送端据此判丢、放行新帧 |

以上都 **[已核实]**。

- 我们的反馈比 TWCC 勤（20 ms 对 50 ms），这不是问题：每份几十字节，上行占得很少 **[推断]**。
- **问题是和节拍对齐**：关键帧收齐到被确认，要等下一个节拍（平均约 10 ms、最多 20 ms）再加一个单程。发送端在关键帧确认之前不编新帧（`media.rs:1238-1239`），所以关键帧之后的第一帧白等这一段 **[已核实：门控在代码里；等多久是推断]**。切换后的第一帧如果是关键帧，这一段直接加在“切换 → 看到”上。
- **建议**：帧收齐时（至少关键帧收齐时）、判出缺片时，马上发一份反馈，不等节拍；两份之间至少隔几毫秒。RFC 8888 的 25 ms 是为了省 RTCP，我们一份几十字节，可以更短。

**接收端怎么测延迟：queue-head（8d2ec10）对照 WebRTC 的 `InterArrivalDelta`**

| | WebRTC（`modules/congestion_controller/goog_cc/inter_arrival_delta.cc`） | 我们 queue-head（`crates/core/src/adaptive.rs:102-251`） |
|---|---|---|
| 分组 | 发送时间离这一组**第一个包**不超过 5 ms 的同组（`:115-116`；`delay_based_bwe.cc:43`） | 和**上一个包**的发送间隔超过 5 ms，才是新一串的头（`adaptive.rs:184-190`）；一串可以一直连下去，连着发 100 ms 以上后面的包也算 |
| 到达端合并 | 到达离这一组最后一个包不超过 5 ms、传播时间差小于 0、整组到达跨度小于 100 ms：并进这一组。Wi-Fi 一次吐出一批、接收端一次读一批，都并成一组（`:120-134`） | 没有 |
| 用的量 | 两组之间：最后一个包的到达差 − 发送差，也就是梯度，和时钟差无关（`:52-55`） | 串头的绝对单程延迟 − 10–20 秒里的最小值（`adaptive.rs:214-222`） |
| 怎么判 | 每组一个梯度进趋势线（20 组，平滑 0.9，增益 4）。门限自适应，6–600 ms；超过门限累计 10 ms 以上、而且至少 2 次才算过载（`trendline_estimator.cc:37-38`、`:112-115`、`:173-174`、`:275-299`） | 20 ms 里计入的包取最小；没有串头时沿用这一串的头。链路受限时一份读数超过门限就降（`estimator.rs:1886-1893`） |
| 乱序 | 发送时间早于当前组的包不算；连着 3 次到达差为负就重置（`:46-48`、`:69-80`） | 发送时间更早的包不当头 |

以上规则都 **[已核实]**。结论：
- queue-head 用了 WebRTC 的 5 ms，但意思不同：WebRTC 的 5 ms 是“一组有多长”，我们的是“两个包之间空多久”。节奏器默认关（`crates/core/src/pacer.rs:33-53`），一帧几乎一次发完，所以两种分法分出来的组差不多 **[推断]**。
- 它修对了一件事：一帧自己的传输时间不再读成排队（单元测试 `a_frame_queued_behind_itself_is_not_queueing`，`adaptive.rs:550`）**[已核实]**。
- 它没改的：读数还是**绝对值、一份就用**。串头本身会被 Wi-Fi 的信道争用、省电唤醒和接收端批量读包推迟。一份 20 ms 的读数里往往只有一两个串头，推迟一次就是一次“排队” **[推断]**。WebRTC 根本没有这种信号：它只看梯度，单个尖峰被趋势线平掉，还要持续 10 ms 以上才算。
- 接收端的趋势（`ReceiverMetrics`）按**帧**分组（`estimator.rs:260-294`），不是按 5 ms。两帧在 5 ms 内连着发时（大变化帧加紧跟着的补清晰帧），WebRTC 算一组，我们算两组：第一组梯度是正的，第二组是负的。也没有到达端合并 **[已核实：分组规则；影响是推断]**。
- **证据**：11-29，243 秒里降码率 94 次，其中 85 次延迟趋势正常、只是“排队 12–37 ms”；往返一直是 59–60 ms（`V-steady-stream.md` 第 0 节）。
- **建议**（和 V 草案 2.3 一致；判断属于发送端审查，这里只说接收端要给什么）：
  1. 拥塞判断改成梯度 + 趋势线 + 自适应门限。绝对排队只用来判“常驻队列”：持续至少一个往返或 100 ms 的最小值。
  2. 接收端分组照 `InterArrivalDelta`：5 ms 的发送窗口（从组的第一个包算）加到达端合并。更直接的做法是默认协商 v2 到达报告，所有计算放到发送端，和 WebRTC、CRD 一样。代码已经有（`crates/core/src/cc/`、`estimator.rs` 的 `GccV1`），差的是把 gcc 估计器做到能当默认。
  3. 到达时间要尽量贴近收包时刻。现在是应用读数据报时打的时间，代码注释写过批量读包会把间隔压成 0（`estimator.rs:36-39`）；会话循环忙的时候，串头的读数会偏大 **[推断]**。

### 2.5 解码和上屏（e）

| 项 | WebRTC / CRD | 我们 | 差距 |
|---|---|---|---|
| 解码线程 | 单独的任务队列，一次一帧 | 单独的线程，一次一帧（`controller.rs:283-316`） | 一样 **[已核实]** |
| VideoToolbox | 异步解码（`RTCVideoDecoderH264.mm:178-179`） | 同步，回调里拷出两个平面（`crates/media/src/vt.rs:1654`；`M-mac-decode.md` 第 1 步已改成 NV12） | 单帧延迟差得不多；帧排队时异步能重叠 **[推断]**。按 M-mac-decode 第 4 步，先量再定 |
| 拷贝和转颜色 | WebRTC 交 `CVPixelBuffer`；CRD 原生客户端在线程池里转成 RGB（`webrtc_video_renderer_adapter.cc:242-248`） | 拷一遍 NV12，界面在显卡上转颜色 | 我们比 CRD 原生客户端少一次 CPU 转换 **[已核实]**；零拷贝是 M-mac-decode 第 2 步 |
| 解码完到界面 | CRD：解码线程 → 主线程 → 线程池 → 主线程 | 解码线程 → 会话循环（`controller.rs:512-547`）→ `FrameSlot` → 界面线程重画 | 多经过一次会话循环；它在处理别的分支时，画面要等 **[推断]** |
| 积压时 | 渲染只取最新一帧（`video/render/video_render_frames.cc:94-105`） | `FrameSlot` 只留最新一帧（`crates/client/src/gui/session.rs:520-556`） | 一样 **[已核实]** |
| 渲染提示 | 每帧带“低延迟”标记给合成器（`generic_decoder.cc:153-160`） | 界面收到就请求重画；eframe（Glow）没改 `vsync`，默认按垂直同步交换缓冲（`crates/client/src/gui/app.rs:116-120`） | 等垂直同步平均半帧（60 Hz 约 8 ms），macOS 的合成器可能再加一帧 **[推断]** |
| 上屏时刻 | CRD 记“上屏”（`frame_stats.h:61`） | 没记（`shown` 是放进 `FrameSlot` 的时刻） | 见 2.0 |

**建议**：
1. 先量（2.0 的第 4 个时刻）：界面线程上传纹理、交换缓冲之后记一笔。
2. 解码线程解出画面后直接放进 `FrameSlot` 并请求重画，会话循环只收计数和计时，省一跳。
3. 零拷贝、异步解码按 `M-mac-decode.md` 的第 2、4 步，有了第 1 条的数再做。
4. 这几条合起来估计是几毫秒 **[推断]**，排在 2.1–2.4 后面。

## 3. 我们故意不同、对远程桌面讲得通的

1. **不攒抖动缓冲**：收齐、能解就解。和 CRD（每帧播放延迟 0/0）一样。WebRTC 普通视频通话会多攒 10 ms 系统抖动 + 抖动估计 + 10 ms 渲染延迟，常有重传时再加 0.9 个往返（1.6）。远程桌面看的是操作有没有反应，不是连贯的人像，晚到的帧马上显示比整体往后推好。**保留**。
2. **帧级确认**（送达界线 + 32 帧位图）：发送端知道每一帧送没送到，据此判丢、出关键帧、限制在途。WebRTC 是接收端要关键帧。我们这样做，“同时只有一个关键帧在路上”是结构上保证的。**保留**，但确认要及时（2.4）。
3. **250 ms 放弃一帧**（WebRTC 平时等 3 秒）：画面停住几百毫秒比多一个关键帧更糟。250 ms 是 144 次配对比出来的（`HANDOFF.md` 0.1 节）。**保留**。
4. **整帧重传请求、进度标记**：WebRTC 按包序号要，天然覆盖整帧丢光；我们按帧号要，所以要这两个补丁。进度标记把“还活着”和“要重传”拆成两个信号（`transport.rs:334-337`），符合 CLAUDE.md“一个信号只表示一件事”。如果 2.1 改成按数据报序号要，整帧重传可以并进去。
5. **保留 FEC**：Chrome 的 H.264 屏幕共享实际只靠 NACK **[推断]**。我们在持续随机丢包时加纠错，是为了避免 Wi-Fi 上每秒几次的停顿。但丢包率要滤波（2.2）。
6. **只留最新一帧上屏**：和 WebRTC 的渲染排队、CRD 一样。

## 4. 建议的先后

1. 2.0 量尺（只加记录，不改行为）。在 11-29 同样的条件下跑一次真机，作为基线。
2. 2.1 的第 1、3、4、5 条一起做（按空洞判丢、发现就发、第一次重传不等、每片每往返一次）；第 2 条（尾部兜底）单独一步。各自过 e2e、144 次配对、drop-while-idle 多种子。
3. 2.4 的“帧收齐马上确认”。改动小，单独量关键帧之后第一帧的延迟。
4. 2.2 的丢包率滤波和画像能换回来。量清晰度和预算。
5. 2.4 的测延迟改法，跟着 V 草案第 2 步（发送端审查）。
6. 2.5 按 2.0 的数据定。

## 附：读过的文件

- WebRTC：`modules/video_coding/nack_requester.{h,cc}`、`packet_buffer.cc`、`fec_controller_default.cc`、`media_opt_util.{h,cc}`、`generic_decoder.cc`、`timing/timing.{h,cc}`；`video/rtp_video_stream_receiver2.cc`、`video_receive_stream2.{h,cc}`、`video_stream_buffer_controller.cc`、`frame_decode_timing.{h,cc}`、`decode_synchronizer.cc`、`timing/jitter_estimator.cc`、`timing/default_video_jitter_timing.cc`、`render/video_render_frames.cc`、`frame_cadence_adapter.h`，以及 `video_receive_stream2_unittest.cc`、`video_stream_buffer_controller_unittest.cc`、`video_send_stream_tests.cc` 里引用的测试；`modules/rtp_rtcp/source/rtp_packet_history.cc`、`rtp_sender.cc`、`rtp_sender_video.cc`；`modules/pacing/prioritized_packet_queue.cc`；`modules/remote_bitrate_estimator/transport_sequence_number_feedback_generator.cc`、`congestion_control_feedback_generator.cc`；`modules/congestion_controller/receive_side_congestion_controller.cc`、`goog_cc/inter_arrival_delta.cc`、`delay_based_bwe.cc`、`trendline_estimator.cc`、`send_side_bandwidth_estimation.cc`；`sdk/objc/components/video_codec/RTCVideoDecoderH264.mm`。
- CRD：`remoting/protocol/webrtc_video_encoder_wrapper.cc`、`webrtc_video_renderer_adapter.cc`、`frame_stats.h`、`webrtc_transport.cc`。
- 不在副本里、所以只能推断的：`api/video/frame_buffer.cc`、`call/rtp_video_sender.cc`、`media/engine/`、Blink 的视频合成。
- 我们：`crates/core/src/media.rs`、`transport.rs`、`adaptive.rs`、`estimator.rs`、`pacer.rs`、`cc/report.rs`；`crates/net/src/controller.rs`、`host.rs`；`crates/client/src/gui/session.rs`、`app.rs`；`crates/media/src/vt.rs`。
