# WebRTC / Chrome 远程桌面框架对照审查（2026-11-29）

范围：只看**框架**——有哪些阶段、谁在哪个线程、队列多大、谁做决定、模块之间传什么信号、算法外面的那圈部件。
算法内部（GoogCC、H264RateController、节奏器、探测）由 `webrtc-send-audit.md` 管，NACK、FEC 细节、抖动缓冲、计时由 `webrtc-recv-audit.md` 管，
这里只引用结论、不重做。Chrome 远程桌面（CRD）已有的逐条对照在 `chrome-remote-desktop.md`，也不重做，只补它**怎么改了框架**。

产品负责人 11-29 的方向：「逻辑架构是互通的，我们只是场景不一样，大体框架应该差不多」。这份文档回答：框架上我们和 WebRTC/CRD 差在哪、哪些是我们自己多加的、哪些该改。

**标记**（CLAUDE.md 第 4 条：推断不能当改代码的理由）：
- **【已核实】**：这次读了原文（WebRTC / Chromium 源码，或我们仓库的代码），行号对应下面的版本。
- **【推断】**：没读到原文、读了但没法下结论、或者是从别的文档转引的、或者是“代码这样写所以应该会这样”但没跑过。**推断一律先坐实（量一下、写测试复现）再动手。**

版本：我们的代码是 `queue-head`（1bc8940）；WebRTC 和 Chromium 是 `scratchpad/chromium-src/` 里 2026-11-29 的稀疏副本（`webrtc/`、`chromium/remoting/`）。
下文 WebRTC 路径省略 `webrtc/` 前缀，CRD 路径省略 `chromium/remoting/` 前缀。

---

## 全链路导读（框架）

给产品负责人看的版本：一帧画面从被控端屏幕到控制端屏幕，WebRTC 怎么走、我们怎么走。左边是 WebRTC（括号里是 CRD 的改法），右边是我们。

| 环节 | WebRTC（CRD 的改法） | 我们 | 一句话差别 |
|---|---|---|---|
| ① 采集 | 采集器把画面交给 `VideoStreamEncoder`。CRD 不用 WebRTC 的采集，自己定时轮询：默认 30 帧，上一帧没采完不排下一帧；有键盘、点击、滚轮时临时改成 5 ms 一次、持续 50 ms | 采集线程一直等系统说“画面变了”，读出来放进**一个**槽位（新的盖掉旧的，不排队），并叫醒会话循环 | **一致**：都是单槽、取最新。CRD 是“轮询加操作加速”，我们是“系统推送，来了就醒”，我们的更快 |
| ② 节奏（cadence） | `FrameCadenceAdapter`：屏幕共享用“零赫兹”模式——画面没变就不送；没变化时按帧间隔重复同一帧直到画质收敛，收敛后每 1 秒一次保活。CRD 的编码器包装自己做这件事：空帧不编，2 秒保活，补清晰按 1.1 倍帧间隔 | 没有独立的“节奏”这一级。会话循环里 `governor.due`（帧率档位）+ `wants_frame`（编码器还要不要补）+ `frame_gate`（在途满了不编）合起来决定“这一拍编不编” | **有但不同，且分散**。决定权在三个模块手里 |
| ③ 编码队列 | 一个编码任务队列；编码忙时只留**最新一帧**（`pending_frame_`），旧的丢掉但记住变化区域；队列过载时丢帧 | 一个编码线程；编码忙时不派新任务，变化记在 `pending_change`，编完马上编最新的那一幅 | **一致**（都是“忙时只留最新”） |
| ④ 编码 | 编码器每帧得到：码率、**帧率**；自己的码控决定每帧多大。CRD 的包装在此之上加：补清晰、大变化帧、码率滤波（改码率前先做加权平均，变化不到 33% 不改） | 编码器每帧得到：**每帧字节预算**（码率 ÷ 帧率，再按排队缩小）；QP 由我们自己的 `qp.rs` 逐帧定（软件）或逐帧给硬件 | **有但不同**：我们给的是“每帧字节”，不是“码率 + 帧率”（缺口 1） |
| ⑤ 码率分配 | GoogCC 出目标码率 → 拥塞窗口反压 → 分配器 → 扣掉纠错/重传开销 → 编码器码率调整器（按近 3 秒实际超额修正） | 估计器出码率 → `frame_budget` 按每帧算、扣纠错比例、按**绝对排队延迟**缩小 | **有但不同**，少了修正和反压的标准形态（缺口 1、4） |
| ⑥ 打包 | RTP 打包、FEC、重传缓存 | `finish_frame` 切片、异或/RS 校验分片、保留最近几帧用于重传 | 一致（形式不同） |
| ⑦ 节奏器 | 唯一出口，按目标码率 ×1.1 匀速发，有优先级 | `pacer.rs`：**GccV1 下**是唯一出口；**默认的 ClassicV1 下关闭**，整帧突发 | **有但不同，默认没开**（缺口 3） |
| ⑧ 传输 | SRTP over UDP（ICE 打洞） | QUIC 数据报，QUIC 自己的拥塞控制换成不限速的安全网 | 不同，是产品选择（L-framework 4.5） |
| ⑨ 接收 | 网络线程：收包、按包序号请求重传、拼成帧 | 控制端会话循环：收数据报、`Reassembler` 拼帧 | 一致 |
| ⑩ 排队等解码 | 帧缓冲（最多 800 帧）+ 计时：屏幕共享播放延迟设成最小，“来了就解”；一次只放一帧进解码，解完才放下一帧；太晚的帧可以跳过 | 拼好的帧**马上**交给解码线程的无上限队列，不看解码线程忙不忙，也不跳 | **缺**：没有一次一帧、没有积压上限（缺口 6） |
| ⑪ 解码、显示 | 专门的解码队列，解完交给渲染 | 专门的解码线程，解完回会话循环调 `present` | 一致 |
| ⑫ 反馈 | 到达报告（TWCC，据 L-framework 约 50–250 ms 一份，【推断】未重读）+ 重传请求 + 关键帧请求；**解码失败马上请求关键帧，每 200 ms 重复到收到为止** | 一个反馈数据报，有新情况每 20 ms 一份：到达到哪一帧、排队延迟、丢包、重传请求；**解码失败没有主动请求**，要等下一次画面变化时发送端自己发现 | 形式不同；**解码失败的恢复路径缺**（缺口 6） |

**怎么读这张表**：WebRTC 的做法是“框架稳定、远程桌面的差别塞进两端”。CRD 就是这么用的。我们现在是“框架在中间、差别也长在中间”，所以每加一个特例都要和别的特例互相适应，这是 11-29 之前那些“按下葫芦浮起瓢”的根源。

---

## 结论（先看这里）

1. **框架上我们和 WebRTC 的骨架是对得上的**（一个采集槽、一个编码线程、单槽待编帧、发送端网络控制器、节奏器唯一出口、接收端重组→解码线程），
   这一层不用推翻。【已核实】
2. **问题出在“中间那一段”**：WebRTC 把远程桌面的特殊性挡在两端——CRD 只替换了**采集调度**和**编码器包装**，从 `VideoStreamEncoder` 往后（码率分配、FEC、节奏器、RTP、NACK、接收端）一行没改。
   我们反过来，远程桌面的逻辑长在中间：`MediaSender` 一个对象里同时管门控、预算、帧率、分辨率、网络受限判断、探测、重传。互相打架的机制几乎都出在这里。【已核实】
3. 对 11-29 的卡顿和糊，**框架层面最该先动的两件**：(a) 码率交给编码器的方式（每帧字节预算 + 配置帧率做分母，没有滤波/下限/超额修正，见缺口 1）；
   (b) “内容装不进预算”这条链（降帧率、降分辨率、还把它们回灌成“网络受限”，WebRTC 屏幕共享里根本没有，见缺口 2）。
4. 另有一个容易被忽略的事实：**产品默认的码率估计器是 `ClassicV1`，不是 GoogCC**（`estimator.rs:848`）。框架里节奏器、应用受限、探测、到达报告这些部件是按 GccV1 设计的，
   默认下节奏器**关着**（`media.rs:1169-1173`：`rate_for(false, …)` 返回 `u64::MAX`，即整帧突发）。两套栈并存，是“互通”的最大障碍（缺口 3）。【已核实】

---

## 2. 逐阶段：线程、队列、决定者、输入输出

### 2.1 我们的（代码读过，行号是 `queue-head`）

| 阶段 | 线程 / 任务 | 队列和上限 | 谁决定 | 输入 → 输出 |
|---|---|---|---|---|
| 采集 `crates/platform/src/capture.rs` | 专门的采集线程（`:403` 起） | **一个槽位**，新的替换旧的，不排队（文件头注释）；变化计数；`max_fps` 上限 | 系统推送 + 2 ms 轮询（等锁外面等） | 屏幕 → `Frame`，通知会话循环（`on_new_frame` → `Notify`，`host.rs:389-393`） |
| 会话循环 `net/src/host.rs:514` | 一个 tokio 任务，`select!` 带 `biased`（先数据报，最后才采集编码） | 无队列；`encoding` 标志 + `pending_change` 标志（`:472-473`）= 最多 1 帧在编 + 1 个“还有变化”记号 | 见下面三个门 | 数据报、反馈、编码结果 → 派编码任务、发包 |
| 门 1：帧率 `core/governor.rs` | 在会话循环里 | — | `FpsGovernor`：CPU 信号 + “装不进预算”信号，取小 | 编码耗时、帧大小、预算、QP → 帧率档位（60…5） |
| 门 2：在途 `media.rs:1225,1245` | 同上 | 在途字节上限 ≈ 码率 ×（往返 + 50 ms），至少两帧预算；关键帧没确认时一律不编 | `MediaSender::frame_gate` | 在途、码率、节奏器忙不忙 → 编/不编 |
| 门 3：节奏器忙 `pacer.rs:182` | 同上 | 队列字节数按速率发完超过一个帧间隔就算忙 | `Pacer::busy` | — |
| 编码 `host.rs:253-285` | 一个 `std::thread`，`std::sync::mpsc` 无界通道 | 实际最多 1 个任务（`encoding` 标志保证） | `H264Encoder`（`media/src/lib.rs`）：QP 由 `qp.rs` 逐帧定；补清晰、大变化重编、硬件/软件切换都在这里面 | `FrameJob`（帧号、**每帧字节预算**、丢失帧、确认、分辨率比例、窗口、码率是否过期）+ 画面 → 码流 |
| 打包 `media.rs:1549` `finish_frame` | 会话循环 | `recent` 保留未定论帧的包（重传用）；`unacked` 在途表 | `MediaSender` | 码流 → 数据报（+ 校验分片） |
| 节奏 `pacer.rs` | 会话循环，每 2 ms 一拍（`host.rs:485`）+ 每次有新包 | **单个先进先出队列**，重传 `push_front`；探测包另一队；队列长度无上限，靠门 3 间接限制 | 速率来自 `MediaSender::pacing_bps`（GccV1：目标 ×1.1；ClassicV1：默认不限速） | 数据报 → QUIC |
| 传输 `net/src/tls.rs`、`safety.rs` | quinn | 数据报发送缓冲 `DATAGRAM_SEND_BUFFER` | QUIC 拥塞控制被换成“安全网”（`safety.rs:161`） | — |
| 接收 `net/src/controller.rs:509` | 一个 tokio 任务 | 无 | 会话循环 | 数据报 → `Reassembler` |
| 重组 `core/transport.rs` | 同上 | 同时重组最多 16 帧（`media.rs:2151`）；超时作废（`transport.rs:719`：没进展 250 ms，硬上限 8 倍；关键帧放宽） | `Reassembler` | 分片 → 帧（按参考顺序交出，`held`） |
| 解码 `controller.rs:283` | 一个 `std::thread`，`std::sync::mpsc` **无界**通道 | **没有上限，也不看解码线程忙不忙**（`media.rs:2261-2265` 一收齐就标成“已送达”并交出任务） | `DecodeWorker`（失败后等关键帧） | `DecodeJob` → 画面 |
| 显示 | 会话循环里调 `sink.present`（`controller.rs:535`） | — | 界面实现 | 画面 → 屏幕 |
| 反馈 `controller.rs:799-821` | 会话循环，20 ms 一拍（`INPUT_RESEND`） | 有新情况才发，静止时每 1 秒一份（`IDLE_FEEDBACK_US`） | `MediaReceiver::feedback_datagram` | 到达状态 → 反馈数据报 |

【已核实】上表全部是读代码得来。

### 2.2 WebRTC / CRD 的

| 阶段 | 线程 / 队列 | 上限 | 谁决定 | 原文 |
|---|---|---|---|---|
| 采集（CRD） | 核心任务线程上的定时器；上一次采集没回来不排下一次 | 一次一个 | `WebrtcFrameSchedulerConstantRate`：间隔 = 帧率上限；有操作时用加速间隔 | `protocol/webrtc_frame_scheduler_constant_rate.cc:118-127`（`frame_pending_` 时不排）、`:140-146`（加速间隔）；`host/peer_session_impl.cc:109-110`（5 ms、50 ms） |
| 节奏（WebRTC） | 零赫兹模式在编码队列上排重复任务 | 队列里只有一帧；编码比帧间隔慢时给后面几帧打 `queue_overload` 标记，编码侧丢掉它们 | `ZeroHertzAdapterMode` | `video/frame_cadence_adapter.cc:492-520`（进帧、清重复）、`:690-740`（`SendFrameNow`、`queue_overload_count_`）、`:748-751`（收敛了按 1 秒 `kZeroHertzIdleRepeatRatePeriod`，没收敛按帧间隔） |
| 编码队列 | `encoder_queue_`（一个任务队列） | 待编帧 `pending_frame_` 只有一个；`kMaxFramesInPreparation = 10` | `VideoStreamEncoderImpl` | `video/video_stream_encoder.cc:125`、`:1897`、`:2019-2055` |
| 编码 | 编码队列上调 `VideoEncoder::Encode`；CRD 把它转到 `encode_task_runner_` | 包装同一时刻只有 1 个在编 + 1 个待编 | `WebrtcVideoEncoderWrapper` | `protocol/webrtc_video_encoder_wrapper.cc:264-274`（忙就存起来，只留最新，变化区域合并） |
| 码率分配 | 网络线程：GoogCC → `BitrateAllocator` → `RtpVideoSender::OnBitrateUpdated` → `FecController` → 编码队列 `OnBitrateUpdated` | 无队列 | 见各自原文 | `call/bitrate_allocator.cc:599-642`、`call/rtp_video_sender.cc:861-878`、`video/video_stream_encoder.cc:2538-2589` |
| 节奏器 / 打包 / 传输 | 节奏器任务队列、RTP 发送 | — | `PacingController`（见 send audit） | — |
| 接收 / 排队解码 | 网络线程拼帧 → `VideoStreamBufferController` 决定什么时候放帧 → 解码队列 | 帧缓冲 `kMaxFramesBuffered = 800`；放进解码**一次一帧**（`StartNextDecode`） | `FrameDecodeTiming` | `video/video_stream_buffer_controller.cc:46`、`:191-197`；`video/frame_decode_timing.cc:36-60` |
| 解码、显示 | `decode_queue_` + `post_decode_queue_` | 解码后任务最多 2 个（`kMaxPendingPostDecodeFrames = 2`） | `VideoReceiveStream2` | `video/video_receive_stream2.cc:710-780` 附近、`:992-1020` |

【已核实】

---

## 3. 组件对照表

图例：状态 = **一致 / 有但不同 / 缺 / 我们多出来的**。“影响”只写对**移动时的清晰度、延迟、稳定**的影响。

| WebRTC/CRD 组件（文件） | 做什么 | 我们的（文件） | 状态 | 影响 |
|---|---|---|---|---|
| 帧节奏适配器 `FrameCadenceAdapter`（`video/frame_cadence_adapter.cc`） | 测输入帧率；屏幕共享模式下画面不变就重复同一帧直到画质收敛，之后降到 1 秒保活；编码过慢时给后续帧打过载标记 | 没有独立组件。`host.rs` 的 `tick_or_wake`（`:84`）+ `governor.due` + `wants_frame`；补清晰由编码器的 `wants_refine`（`lib.rs:1858`）驱动 | 有但不同 | 中。补清晰的起始延迟、间隔都绑在调节后的帧率上（缺口 5） |
| 画质收敛监视 `QualityConvergenceMonitor/Controller`（`video/quality_convergence_*.cc`） | 看 QP：低于静态门限，或者“最近 6 帧 QP 不再比之前 6 帧低”就算收敛。**H.264 在这里静态门限是 -1、动态判断也没开**（`quality_convergence_controller.cc:64-68`、`quality_convergence_monitor.cc:79-81`）→ H.264 永远判“没收敛” | `media/src/converge.rs`（硬件，照动态规则并加上出口）、`qp.rs` 的 `converged`（软件）、`lib.rs:1706` `legacy_refine_frame`（旧规则） | 我们多出来的（WebRTC 对 H.264 没有）| 中。**三套**并存（缺口 5）。我们的出口比 WebRTC 更全，这是对的 |
| 编码器码率调整器 `EncoderBitrateAdjuster` + 超额检测 + 利用率跟踪（`video/encoder_bitrate_adjuster.cc`、`encoder_overshoot_detector.cc`、`rate_utilization_tracker.cc`） | 用近 3 秒实际用掉的比目标多多少，反过来压低交给编码器的目标（最多压到 50%）；链路有富余时允许超一点 | **缺**。软件路径靠 `qp.rs` 每帧按上一帧大小修 QP；硬件路径靠 `hardware_rate_check`（`lib.rs:1656`） | 缺 | 高（缺口 1） |
| 编码器码率滤波 `EncoderBitrateFilter`（CRD，`codec/encoder_bitrate_filter.cc`） | 加权平均 + 变化超过 33% 才改编码器码率 + 按像素的码率下限 | **缺**。只有硬件有“放得下一帧”的下限（`lib.rs:1787`）；软件没有；码率变化每帧直接反映到预算 | 缺 | 高（缺口 1） |
| 拥塞窗口反压 `CongestionWindowPushbackController`（`modules/congestion_controller/goog_cc/congestion_window_pushback_controller.cc`） | 在途字节 ÷ 窗口（目标码率 ×（最小往返 + 350 ms））：>1.5 乘 0.9、>1 乘 0.95、<0.1 复位、否则 ×1.05；默认再变成“丢 1/N 帧”（`video_stream_encoder.cc:2519-2535`） | `frame_budget` 按**绝对排队延迟**缩小（`media.rs:1862-1866`）+ `in_flight_full` 布尔门（`:1225`） | 有但不同 | 高（缺口 4）。L-framework 4.4 保留它是有实测的，但形态和信号都不是 WebRTC 的 |
| 帧丢弃器 `FrameDropper`（`video_stream_encoder.cc:2062-2080`） | 漏桶，码控不可信时按目标码率丢帧 | 没有。硬件码控丢帧走 `encoder_dropped`（`media.rs:1302`） | 缺（对可信码控的编码器 WebRTC 也关掉，`:2066-2067`） | 低 |
| 资源适配框架 `ResourceAdaptationProcessor` / `VideoStreamAdapter`（`call/adaptation/`） | 多个“资源”（CPU、画质、带宽画质、像素上限）各报“过载/轻松”，唯一的处理器按降级偏好换档（屏幕共享：只降帧率，每档 ×2/3，最低 2 帧） | 分散在三处：`governor.rs`（CPU 信号 + 装不进预算信号）、`scale.rs`（分辨率）、`media.rs:1585`（帧率到底后降分辨率） | 有但不同（无统一处理器） | 中（缺口 2） |
| CPU 过载检测 `OveruseFrameDetector`（`video/adaptation/overuse_frame_detector.cc`） | 编码时间 ÷ 帧间隔，5 秒一查，连续两次 ≥85% 降档，<42% 且等够升档 | `core/cpu.rs` | **一致**（我们是照它写的；检查间隔 5 秒、升档等待 10/40/240 秒与 `overuse_frame_detector.cc:47-59` 一致；85%/42% 门限这次没对原文，【推断】）| 低 |
| 画质缩放器 `QualityScaler` / `BandwidthQualityScaler`（`video/adaptation/quality_scaler_resource.cc` 等） | 按平均 QP 降分辨率。**屏幕共享（保分辨率）时根本不启用**：`IsResolutionScalingEnabled` 只对“保帧率/平衡”为真（`video_stream_encoder_resource_manager.cc:72-75`、`:582`、`:626`） | 没有同名组件，但 `governor.rs:152` `on_fit` + `QP_QUALITY_SPENT = 37`（`:29`）做类似的事（按 QP 和帧大小降帧率） | **我们多出来的** | 高（缺口 2） |
| 像素上限、码率约束、平衡约束（`pixel_limit_resource.cc`、`bitrate_constraint.cc`、`balanced_constraint.cc`） | 限制降/升分辨率的条件 | 没有（我们的分辨率有自己的 `scale.rs` 规则） | 缺（对屏幕共享也基本不起作用，推断：它们只管分辨率档位） | 低【推断】 |
| 视频源限制（`VideoSourceRestrictions`）和采集反向通知（CRD `OnSinkAddedOrUpdated`，`protocol/webrtc_video_stream.cc:449-483`） | 适配器 → 采集器：最大帧率、最大像素 | `governor.fps()` 只用在 `due`（会话循环）和预算分母；采集线程的 `max_fps` 是固定值（`capture.rs:398`），不跟档位 | 有但不同 | 低：采集线程多读几帧也只是白读（槽位是单槽） |
| 带宽分配器 `BitrateAllocator`（`call/bitrate_allocator.cc`） | 多条流（音频、视频、探测）按最小/最大/优先级分配，并扣保护开销 | **缺**。音频、文件、剪贴板走各自的流/数据报，不进分配；只有视频有预算 | 缺 | 低（只在传文件时影响视频，【推断】） |
| 保护开销 `FecControllerDefault`（`modules/video_coding/fec_controller_default.cc`） | 按丢包和往返选保护方式；把**实际发出的 NACK 重传 + FEC 占比**（上限 50%）从编码器目标里扣（`:146-167`） | `fec_permille`（`media.rs:1841`）→ `frame_budget` 里 `per_frame * 1000 / (1000 + fec)`（`:1855-1859`） | 有但不同：只扣纠错，**不扣重传** | 低~中【已核实 代码；重传占比多大未量】 |
| 打包和分配的结合 `RtpVideoSender::OnBitrateUpdated`（`call/rtp_video_sender.cc:816-906`） | 扣包头开销、纠错、编码后开销，得出编码器目标 | `frame_budget` 的 `safety_permille`（画像给的折扣） | 有但不同 | 低 |
| 重传历史 `RtpPacketHistory`（`modules/rtp_rtcp/source/rtp_packet_history.cc/.h:51-56`） | 至少 1 秒、3 个往返，最多 9600 包 | `recent`（`media.rs:1478-1487` 按“没有定论的帧”保留） | 有但不同（细节归 recv audit） | — |
| 质量受限原因 `QualityLimitationReasonTracker` + 统计（`video/quality_limitation_reason_tracker.cc`、`send_statistics_proxy.cc:1340-1365`） | 只回答“现在为什么质量低”：带宽（丢帧占比 ≥20%）> CPU > 无，累计各原因的时间 | **缺**。有内部的 `NetCause`（`estimator.rs:463`）但它是给码率控制判“应用受限”用的，不是给用户和统计的；`LinkQuality`（`controller.rs:139`）只有丢包、排队、往返 | 缺 | 中。CLAUDE.md 要求“工具条显示原因”，现在没有这个信号源（缺口 8） |
| 发送统计 `SendStatisticsProxy`（`video/send_statistics_proxy.cc`） | 每帧编码、丢帧原因（按 `DropReason` 分类）、QP、码率利用 | 每秒一行日志（`host.rs:713-800`）+ 会话记录 `host_record.rs` | 有但不同：丢帧**没有按原因分类**（编码器丢、在途挡、节奏器挡混在 `net_event` 里） | 低~中 |
| 接收流 `VideoReceiveStream2` + 缓冲控制 + 解码同步（`video/video_receive_stream2.cc`、`video_stream_buffer_controller.cc`、`decode_synchronizer.cc`、`frame_decode_timing.cc`） | 一次一帧进解码；太晚的帧快进；太多帧排队就不再节流；解码失败/等不到帧就请求关键帧并重复 | `MediaReceiver` + `DecodeWorker`（`media.rs:2057-2453`）+ `spawn_decoder`（`controller.rs:283`） | 缺（一次一帧、积压处理、解码失败请求）| 中~高（缺口 6） |
| CRD：编码器包装 `WebrtcVideoEncoderWrapper`（`protocol/webrtc_video_encoder_wrapper.cc`） | 单槽待编帧、空帧不发（2 秒保活）、补清晰、大变化帧、用实际帧间隔 | 散在 `host.rs`（单槽、`wants_frame`）、`media/src/lib.rs`（补清晰）、`qp.rs`（大帧）、`media.rs`（预算）| 有但不同（分散）| 见缺口 1、5 |
| CRD：恒定帧率采集调度 + 加速（`webrtc_frame_scheduler_constant_rate.cc`、`peer_session_impl.cc:1483-1505`） | 键盘、文字、触摸、滚轮、按着键拖鼠标时 5 ms | 系统推送唤醒（`host.rs:389-393`） | 一致（我们的不依赖“猜哪些输入会引起变化”） | 低 |
| CRD：周期性应用受限探测打开（`protocol/webrtc_transport.cc:307`）、码率上限 100 Mbps（`:75`） | 静止时靠 GoogCC 的探测保持估计新鲜，不发空帧 | `idle probe`（`media.rs:446-452`，ClassicV1 用）+ GccV1 自己的 ALR 探测 | 有但不同 | 归 send audit |
| CRD：进程拆分（`host/desktop_session_agent.cc:73`、`host/ipc_video_frame_capturer.cc`） | 桌面进程（采集、输入注入）↔ 网络进程（WebRTC、编码）走 IPC | 单进程；Windows 另有服务/会话相关文件（`platform/src/winservice.rs`、`winsession.rs`） | 不同，为权限分离，非性能 | 见 5.4【推断：帧怎么过 IPC 没读】 |

---

## 4. 我们多出来的机制：WebRTC 里谁管这件事，远程桌面还需要吗

| 我们的机制 | 位置 | WebRTC / CRD 里是谁覆盖这个任务 | 远程桌面里还需要吗 |
|---|---|---|---|
| **帧率调节 `governor`**（两个信号：CPU、装不进预算） | `core/governor.rs`，`media.rs:1567` | CPU：`OveruseFrameDetector`（一致，保留）。“装不进预算”：**WebRTC 屏幕共享里没有**。大帧超预算由编码器码控 + 码率调整器 + 帧丢弃器消化；QP 只在 CRD 的包装里用来决定补清晰，不用来降帧率（`quality_scaler_resource` 在保分辨率时关闭，`video_stream_encoder_resource_manager.cc:582`） | CPU 信号：需要（保留）。**“装不进预算”信号：没有业内依据**，且它把“帧大”当成降帧率的理由，会让每帧预算变大（分母变小），放大突发（K-pipeline §1）。QP≥37 的前置条件（`governor.rs:29`）已经让它少触发，但机制本身仍是我们自己的 |
| **大帧规则**（关键帧、整屏变化按“时限内发得完”选粗 QP，再补清晰） | `qp.rs:139`、`lib.rs:1438-1450` | CRD 的 `ShouldDropQualityForLargeFrame`（**只对 VP8**，`webrtc_video_encoder_wrapper.cc:543-565`）；H.264 靠码控的缓冲模型。WebRTC 本体没有 | 需要“一帧不能超过链路在一个帧间隔内能送完的量”这个原则；具体写法是我们自己的（面积估计、`KEY_MIN_QP`、整屏重编，`lib.rs:1476-1487`），和 CRD 不同的地方应写进注释和数据 |
| **面积规则**（按变化面积估计这一帧多大，决定 QP） | `content.rs`（`AreaSampler`）、`qp.rs:139-220` | CRD：更新区域面积（`:543-565`，阈值 30 万像素、10 万字节/百万像素）。我们的抽样比较是在 CPU 上做 | 需要“告诉编码器这帧变了多少”；但 CRD 是从采集器直接拿到脏区域（`desktop_frame->updated_region()`），我们的来源（DXGI/ScreenCaptureKit）也能给，现在是在编码器里抽样比（`content.rs`）【推断：能直接用采集的脏矩形】 |
| **绝对排队削预算** | `media.rs:1862-1866`（`QUEUE_TARGET_US = 50 ms`） | WebRTC：`CongestionWindowPushbackController`（按在途 ÷ 窗口的比例，不看绝对排队）；GoogCC 的趋势线看的是延迟**变化**。排队绝对值只在 `LossBasedBwe` 里间接用 | 要“拥塞时先缩帧”这个功能：需要；形态应换成比例反压（缺口 4）。绝对值的问题 11-29 已经定位（接收端把一帧自己的传输时间当排队） |
| **应用受限判断** `SendLimit`/`NetCause` | `media.rs:1280-1297`、`estimator.rs:463-523` | GoogCC 的 `AlrDetector`（按发送量对预算的比例，`goog_cc/alr_detector.cc`）+ `is_bandwidth_limited` | 需要“发得少所以送达速率不代表链路”这个区分；我们的版本按原因判，WebRTC 按比例判，两边都能工作。**但我们把“帧率降了”“分辨率降了”“帧用了预算八成”也算成网络受限回灌给估计器**（`media.rs:1284-1288,1579`），这是编码适配反过来影响拥塞控制，WebRTC 没有这个方向 |
| **码率过期 `rate_stale`**（静止后第一帧不按大帧时限放宽） | `media.rs:1513`、`lib.rs:1440` | CRD 没有；GoogCC 靠 ALR 周期探测保持估计新鲜；TCP 的类比是 RFC 2861（我们注释里引的） | 需要“静止后第一帧别押太大”这个保险，**但它是对“估计可能过期”的补丁**，如果估计在静止时被探测维持（GoogCC 路径），这个机制应该退场【推断】 |
| **静止后第一帧特殊处理** | `qp.rs:139` 的 `Some(_) \| None` 分支、`lib.rs:1472-1487` | CRD：大变化帧（只 VP8）；WebRTC：零赫兹重复帧的第一帧就是正常帧 | 需要“静止后的第一次大变化不能排到后面所有帧前面卡住”；但我们用的是**面积估计 + 编完不行再重编成关键帧**，CRD 是估计发送时间 > 帧间隔就用最大 QP。读到的差别：我们在 QP 上更保守，但多了重编（`submit_soft` 第二次）|
| **半分辨率起步 + 升回** | `scale.rs` | WebRTC：`DropDueToSize`（码率低于 QVGA/VGA 门限时丢初始大画面，`video_stream_encoder.cc:2619-2650`）；CRD：H.264 初始码率写死很高，第一次 `SetRates` 后改成估计（chrome-remote-desktop.md §1 H.264 行） | 需要“开头不知道带宽时第一幅画面别太大”。我们的做法是降分辨率（且半分辨率文字看不清，要靠升回补）。业内是“先出画面，之后补清晰”，不降分辨率，**有出入，需要数据支持保留**（`scale.rs` 头注释有实测：720p 第一帧 90 KB 压不下去，但那是 OpenH264 软件路径） |
| **降分辨率作为最后手段** | `media.rs:1585`、`scale.rs:153` | WebRTC 屏幕共享：不降分辨率（保分辨率）；最低 2 帧 | CLAUDE.md 要求“降分辨率是最后手段且先接后断”，所以保留；但它由“帧率到底且装不进预算 2 秒”触发，依赖上一行的“装不进预算”信号 |
| **网络画像（稳定/无线）** | `media.rs:1959`、`adaptive.rs` | WebRTC 没有“画像”；丢包是否随机由 `LossBasedBweV2` 的固有丢包估计 | 需要“随机丢包不降码率”（CLAUDE.md）；GccV1 的 `cc/loss.rs` 已覆盖，画像只在 ClassicV1 下影响估计器参数，在两个栈下都影响纠错比例（`fec_permille` 取画像和丢包的大值，`media.rs:1848`）。是一个信号两个出口（见 §5） |
| **旁路探测**（起步探测、静止探测、运行中探测） | `media.rs:446-1150` | GoogCC 的 `ProbeController`（归 send audit） | 需要探测；ClassicV1 下我们自己的三套 + GccV1 下的 `cc/probe.rs` = 两套实现（见缺口 3） |
| **会话记录 / 操作到画面戳** | `record.rs`、`reaction.rs` | WebRTC 的 `getStats` + CRD 的 `frame_stats.h`（每帧采集耗时、排队、编码、发送、往返） | 需要（产品指标）。比 WebRTC 更细，没有问题 |

---

## 5. 信号和状态：对照 CLAUDE.md（一个信号一个意思；每个状态有出口和时限）

### 5.1 一个信号几个意思

| 信号 | 谁产生 | 谁在用（各自把它当什么） | 判断 |
|---|---|---|---|
| `queue_delay_us`（反馈里的排队延迟） | 接收端 `DelayTracker`（`adaptive.rs`） | (1) ClassicV1 当拥塞信号；(2) `frame_budget` 当“剩多少排队空间”（`media.rs:1862`）；(3) `resend_after_us`（`:1793-1799`）当“重传要隔多久”；(4) 界面 `LinkQuality.queue_ms`；GccV1 路径另有 `cc/delay.rs` 自己的趋势 | **一个信号 ≥3 个意思**。WebRTC 里延迟只给趋势线，重传间隔用往返，反压用窗口比例。【已核实】|
| `loss_permille` | 接收端 | (1) 码率（ClassicV1 看，GccV1 不看这个而看逐包结果）；(2) `fec_permille`（加纠错，`:1841`）；(3) 画像切换（`adapt_profile`，`:1959`）；(4) 起步探测取消（`:1888-1897`）；(5) 界面 | 多个出口，各有各的阈值（1% 加纠错、连续两次 1% 换画像、1% 取消探测）。WebRTC 的丢包反馈分别走 `LossBasedBwe`、FEC 控制器（`UpdateFecRates` 的 `fraction_lost`）、编码器 `OnPacketLossRateUpdate`，也是多出口，但每个出口只有一个意思。【已核实】|
| `NetCause`（“网络受限”的原因） | `media.rs` 多处 `net_event` | 估计器：判断“送达速率能不能当链路能力”。原因里有**编码侧状态**：`FpsReduced`、`ScaleReduced`、`FrameNearBudget`、`EncoderDropped`（`estimator.rs:463-485`，`media.rs:1284-1288,1302,1579`） | **一个信号两个意思**：“网络挡住了发送”（`FrameBlocked`、`KeyPending`、`ResendCapped`）和“编码适配降级了”（`FpsReduced`、`ScaleReduced`）。后者是适配的结果，不是网络的状态。`ScaleReduced` 在分辨率低于原尺寸的整段时间都成立（`:1286`）。【已核实 代码；对码率的实际影响没量】|
| `fit_limited()` / `governor.fps()` | `governor.rs` | (1) 会话循环定节拍；(2) `frame_budget` 的分母（`:1858`）；(3) `NetCause::FpsReduced`；(4) 降分辨率的计时（`overflowing_for`）；(5) 统计 `fps_cap` | 一个状态（帧率档位）四个用途，其中“当预算分母”在帧率变化时让**每帧预算变大**，等于把“帧率降低”变成“单帧变大”（K-pipeline §1 已写）。WebRTC 零赫兹模式里编码器的帧率是配置的最大帧率（`frame_cadence_adapter.cc:534-537` `return max_fps_`），**不随适配档位变**。【已核实】|
| `rate_seen` / `rate_stale` | `media.rs:1941-1945` | 编码器大帧时限放不放宽（`lib.rs:1440`）。“证实”的条件是“包串测速到了，**或**送达速率 ≥ 估计的一半”：后者在应用受限时本来就低 | 想表达“估计还可信吗”，却用“有没有人在用链路”来代理，应用受限时两者不是一回事。【已核实 条件；是否造成误判没量】|
| `wants_refine`（编码器要不要继续出帧） | `lib.rs:1858-1864` | 会话循环决定“画面没变也编”；`media.rs` 的 `wants_frame`（`:1349`）还把“有丢失帧待通知”“要升分辨率”并进来 | 一个函数名至少四个意思：补清晰（`refine_left`）、要恢复（`force_key`）、要换分辨率（`resize_reason`）、硬件还攒着帧要取回（`hw_sent`）。WebRTC 里这几件事分别是零赫兹重复、关键帧请求、`VideoSourceRestrictions`、编码器回调。【已核实】|
| `lost` | 发送端 `lost()`（`media.rs:1386`） | 接收端明确没收到（反馈 `delivered` 位）**和**发送端等不到反馈超时（`expire_unacked`）都走它，都变成“下一帧编关键帧” | 同一个结论（接不上），不同原因（丢了 / 反馈丢了 / 太慢）混在一起，统计和日志里分不开。【已核实】|

### 5.2 每个状态有没有出口和时限

做得好的（写进了测试，值得当模板）：
- 起步探测：`START_PROBE_MAX_US`、`START_PROBE_WAIT_MAX_US`（`media.rs:473,481`），测试 `startup_ends_after_two_seconds_without_the_first_keyframe`（`:4055`）。
- 静止探测：`IDLE_PROBE_TIMEOUT_US`（`:484`），测试 `every_idle_probe_ends_with_a_verdict`（`:3992`）。
- 运行中探测：`RUN_PROBE_WAIT_US`（`:488`），测试 `i4_every_probe_round_ends_within_its_time_limit`（`:3669`）。
- 补清晰：`converge.rs` 每次都有且只有一个结论（头注释），帧数、字节数上限。
- 应用受限判断：`APP_LIMITED_AFTER_US = 500 ms`（`:532`）。
【已核实】

**没有出口或没有时限的**：

| 状态 | 在哪 | 问题 |
|---|---|---|
| `scale.held`（降分辨率之后保持） | `scale.rs:52,159`；只在 `on_idle` 里清（`:143`） | 清除条件是“画面停下 ≥ `IDLE_AFTER_US` 且原尺寸关键帧送得完”。画面一直在变（看视频）就一直不清，期间 `NetCause::ScaleReduced` 持续成立（`media.rs:1286`）。**没有时限**。【已核实 代码；视频场景下是否真发生【推断】】 |
| 会话循环的 `encoding` 标志 | `host.rs:472,856,873` | 派出编码任务后，只有编码线程回结果才清（`:657`）。循环层没有“编码超过 N 秒”的出口；硬件卡死有 `media/src/stall.rs` 在编码器里面兜（交了活 2 秒没动静就换软件），软件编码器卡死没有。【已核实 代码】 |
| 接收端“等关键帧”（`decoded = None`） | `media.rs:2274-2277`、`:2351-2360` | 解码失败后进入这个状态；出口是“下一帧到了发现接不上 → 反馈里记为没送到 → 发送端出关键帧”。**如果之后画面静止，没有后续帧**，接收端没有任何主动出口（没有超时、没有请求），停在旧画面直到下一次画面变化。WebRTC：解码失败立刻请求关键帧（`video_receive_stream2.cc:1098-1103`），之后每 200 ms 重复到收到为止（`:1191-1203`，`kMaxWaitForKeyFrame = 200 ms`，`video_receive_stream2.h:74`）。【已核实 代码路径；“静止时真的卡住多久”没复现，**先写测试坐实**】 |
| `governor` 的 CPU 升档等待 | `cpu.rs`（10 秒起，反复过载加倍到 240 秒） | 照 WebRTC，有出口有时限（最长 240 秒是 WebRTC 的值）。但 240 秒对远程桌面是不是太长，是策略问题，没有数据【推断】 |
| `refine_left`（补清晰剩余次数） | `lib.rs` | 有出口（`converge.rs` 的帧数/字节上限）；**起点**绑在帧率上，见缺口 5 |

### 5.3 “一个信号一个意思”最需要改的三处（按改动小、收益大）

1. `NetCause` 里的 `FpsReduced`、`ScaleReduced`、`FrameNearBudget`：这三个是**适配的结果**，不该进“网络受限”（缺口 2）。
2. `queue_delay_us` 的第二个意思（削预算）：换成窗口比例反压（缺口 4）。
3. `wants_refine` 的四个意思拆开（缺口 5）。

### 5.4 关于 CRD 的进程拆分（回答“要不要学”）

CRD 把“采集 + 输入注入”放在桌面进程，“WebRTC + 编码”放在网络进程，原因是**权限**（服务进程在 SYSTEM，用户桌面在用户会话；`host/desktop_session_agent.cc:73` 注释：“Provides screen/audio capturing and input injection services for the network process”），不是为了性能。
我们的 Windows 也有服务/会话相关代码（`platform/src/winservice.rs`、`winsession.rs`），这部分是产品需求（无人值守、登录界面）。**框架上不需要学**；要注意的是它证明了“采集在一边、编码在另一边、中间只传帧”是一条干净的边界——`ScreenSource` trait（`host.rs:48`）已经是这条边界。【推断：IPC 里帧是共享内存还是拷贝，没读】

---

## 6. Chrome 远程桌面对 WebRTC 框架做了什么改动

【已核实】以下全部读过原文。

| 改动 | 原文 | 属于哪一类 |
|---|---|---|
| 自己的采集调度：恒定帧率、上一帧没采完不排下一帧、有操作时加速 | `protocol/webrtc_frame_scheduler_constant_rate.cc:118-146`；`host/peer_session_impl.cc:109-110,1483-1505` | **替换两端之一**（采集端） |
| 自己的编码器，实现 WebRTC 的 `VideoEncoder` 接口（`WebrtcVideoEncoderWrapper`）：单槽待编帧、空帧不编（2 秒保活，`:80,356-362`）、补清晰（QP>10 就按 1.1 倍帧间隔再编，`:509,625-640`）、大变化帧用最大 QP（`:543-565`，只 VP8）、实际帧间隔夹在 1/120–1/15 秒（`:83-84,233-240`） | `protocol/webrtc_video_encoder_wrapper.cc` | **替换两端之一**（编码端） |
| 码率滤波：加权平均（0.95）、变化 <33% 不改；按像素的码率下限 | `codec/encoder_bitrate_filter.cc:22,28,45`；用在 `codec/webrtc_video_encoder_gpu.cc:270-272` | 在编码器**内部**，WebRTC 看不到 |
| 内容类型标成屏幕、播放延迟设最小 | `protocol/webrtc_video_encoder_wrapper.cc:412-413`；`protocol/webrtc_video_track_source.cc` `is_screencast() → true` | **给框架的提示**（参数） |
| 打开应用受限周期探测；码率上限 100 Mbps；走中继时按中继上限 | `protocol/webrtc_transport.cc:307,75,1088-1105` | **参数** |
| 最大帧率从 WebRTC 的限制回到采集 | `protocol/webrtc_video_stream.cc:449-483`（`OnSinkAddedOrUpdated` → `SetMaxFramerateFps`） | **接口**（适配框架的出口） |
| **没有改**：GoogCC、`BitrateAllocator`、`RtpVideoSender`、FEC、`PacingController`、NACK、接收端缓冲、`VideoStreamEncoder` 的适配资源（CPU 过载照常工作） | 全文搜不到对它们的替换；`DegradationPreference` 在 `remoting/` 里没有设置（`grep` 无结果） | — |

### 回答第 4 项：这是“场景差别只在参数和策略”的模型吗

**一半是。** 准确的说法是：

> CRD 的模型 = **WebRTC 框架原样用，远程桌面的差别收在两端插件（采集调度、编码器包装）+ 给框架的提示参数 + 传输参数**。中间的码率控制、分配、节奏、重传、接收端一行不改。

这和产品负责人说的“逻辑架构是互通的，场景只是参数和策略不同”**方向一致**，但要补一句：**“策略”必须住在两端**，不能住在中间。CRD 的补清晰、大变化帧、空帧丢弃、码率滤波全在编码器包装里；`VideoStreamEncoder`/GoogCC/节奏器看到的是一个普通的 `VideoEncoder`。

我们现在的结构是反过来的：`MediaSender`（`media.rs`，4556 行）自己做了帧门控、预算、帧率、分辨率、受限判断、探测、重传，编码器 trait（`video.rs:119`）要接收 `on_feedback`、`on_lost`、`set_scale`、`set_view`、`set_rate_stale` 五种“来自中间的事件”。边界应该是 WebRTC 那个：

```
进编码器：  画面 + 码率 + 帧率（+ 要不要关键帧）
出编码器：  码流 + QP + 是不是关键帧 + （补清晰要不要继续）
```

这条线以内（补清晰、大帧、码率滤波、QP 逐帧、硬件/软件切换）是“远程桌面策略”，写成一个对着这条接口的“编码器包装”；这条线以外照 WebRTC。**建议采用这个模型**，分步（见下面各缺口的建议）。

---

## 7. 缺口，按对（移动时清晰度、延迟、稳定）的预期影响排序

每条：WebRTC/CRD 原文行号和关键行 → 我们的行号 → 建议（搬/改/删/留）。
**每条里“影响”的大小来自读代码推出的机制，没有单独量过**；11-29 的实测数字（帧率 18–25、预算按 60 帧算）出自 `HANDOFF.md` §0 和 `chrome-remote-desktop.md`，这里**引用但没有重新核对**，标【推断】。动手前每条都要先按 CLAUDE.md 的 What→Why→How 在 `microsoft_traces`（144 次）和 e2e 上量前后。

### 缺口 1：码率交给编码器的最后一段（清晰度、稳定）——高

**WebRTC / CRD**
- 编码器拿到的是 **码率 + 帧率**，由它自己的码控算每帧：`video/video_stream_encoder.cc:2584,2589`
  ```
  frame_dropper_.SetRates((target_bitrate.bps() + 500) / 1000, framerate_fps);
  SetEncoderRates(UpdateBitrateAllocation(new_rate_settings));
  ```
- 交出去之前先过码率调整器（默认打开，`rtc_base/experiments/rate_control_settings.h:43` `bool bitrate_adjuster = true;`，创建在 `video_stream_encoder.cc:1495-1499`）：用近 3 秒（`encoder_bitrate_adjuster.h:36` `kWindowSize = 3 s`）实际超额倍数反推目标，`encoder_bitrate_adjuster.cc:259-266`：
  ```
  if (layer_info.link_utilization_factor < 1.0) { // Don't boost target bitrate if encoder is under-using.
  ... std::min(layer_info.link_utilization_factor, 2.0);   // Don't reduce encoder target below 50%
  ```
- 帧率的取法：零赫兹模式下是**配置的最大帧率**（`frame_cadence_adapter.cc:534-537` `return max_fps_;`）；直通模式下是测量值（`:288-291`）。CRD 的包装用**实际两帧间隔**，夹在 1/120–1/15 秒：`webrtc_video_encoder_wrapper.cc:236-240`
  ```
  current_frame_interval_ = std::clamp(base::TimeDelta(frame_timestamp - last_frame_received_timestamp_), kMinFrameDuration, kMaxFrameDuration);
  ```
  并把 `bitrate_kbps_`、`duration`、`fps` 一起交给编码器（`:601-603`）。
- CRD 的码率滤波（`codec/encoder_bitrate_filter.cc:22,28,45`）：权重 0.95 的滑动平均；`bitrate_kbps_ * 33 / 100` 以内的变化不改；还有按像素的下限：过滤器默认至少 1000 kbps、每百万像素 2500 kbps（`encoder_bitrate_filter.h:16,21`）；H.264 的 GPU 编码器另设每百万像素 1800 kbps（`webrtc_video_encoder_gpu.cc:58`，引自 `chrome-remote-desktop.md`，这次没重读）。注释说明原因：“the encoder drops quality every time it's being reconfigured”（`.cc` 文件头）。

**我们**
- `media.rs:1858` `let per_frame = self.rate.rate_bps() / 8 / u64::from(self.governor.fps().max(1));`，再 `× safety_permille`、`× (50ms − 排队)/50ms`（`:1860-1866`）→ `FrameJob.budget`（`:1501`）。
- 编码器再乘回去：`media/src/lib.rs:1777-1783` `budget.saturating_mul(8).saturating_mul(u64::from(self.fps)).clamp(MIN_BPS, self.max_bps)`，而 `self.fps` 在 `lib.rs:838` 固定为配置值（`fps.max(1)`），之后没有任何地方更新。
  结果：交给编码器的码率 = 码率 × 安全系数 × 排队系数 ×（配置帧率 ÷ 调节后帧率）。【已核实 代码】
- **每帧**都用当前码率重算，没有滤波、没有“变化不到 33% 不改”、软件路径没有按像素的下限（硬件路径有 0.02 比特/像素的下限，`lib.rs:1787-1796`，是为了不丢帧，不是为了画质）、没有“用了多少”的反馈修正。
- 11-29 的证据（引自 `HANDOFF.md` §0 R6）：每帧预算按 60 帧算，实际 18–25 帧，预算用不满。【推断：未重新核对数据，机制是 `:1858` 的分母 ≠ 实际到帧率，代码上成立】

**建议：改（搬 CRD 的做法）**
1. 接口改成（码率，帧率）而不是每帧字节：帧率用 CRD 的“实际间隔，夹在 1/120–1/15 秒”（对我们的采集槽位同样成立：`capture.rs` 能给出两次交帧的间隔）。
2. 在 `MediaSender` 和编码器之间放一个 `EncoderBitrateFilter`（搬 CRD，BSD，要进 `THIRD_PARTY_NOTICES.md`），再放一个超额调整（搬 `encoder_overshoot_detector` 的“虚拟缓冲 + 利用率”，只取 `HandleEncodedFrame` 那一段，`encoder_overshoot_detector.cc:114-148`）。
3. 软件路径加按像素的下限（CRD 值 1800 kbps/百万像素是按硬件编码器定的，我们软件 OpenH264 的值要量；**不照抄数**）。
4. 先量：同一条轨迹上，预算按“配置帧率”对“实际帧率”算，各自的 `video_bytes / 目标` 用满率。有这个数才能说收益。

### 缺口 2：“装不进预算”链路：降帧率、降分辨率、还回灌成“网络受限”（清晰度、稳定）——高

**WebRTC**
- 屏幕共享保分辨率：`video/video_stream_encoder.cc:645-649`
  ```
  (is_screenshare_ && degradation_preference_ == DegradationPreference::BALANCED) ? DegradationPreference::MAINTAIN_RESOLUTION : degradation_preference_;
  ```
  （默认偏好本身在 `media/engine`，稀疏副本里没有，引自 L-framework 4.1，【推断】。）
- 保分辨率下**画质缩放器和带宽画质缩放器都不启用**：`video/adaptation/video_stream_encoder_resource_manager.cc:72-75`（`IsResolutionScalingEnabled` 只对 `MAINTAIN_FRAMERATE`/`BALANCED` 为真）、`:582`、`:626`。也就是屏幕共享时**只有 CPU 过载一个资源会降帧率**，每档 ×2/3，最低 2 帧：`call/adaptation/video_stream_adapter.cc:40,47`。
- 码率不够时，WebRTC 的办法是编码器码控 + 码率调整器（缺口 1）+ 帧丢弃器（`video_stream_encoder.cc:2062-2080`，且对可信码控关闭），不是降帧率。

**CRD**：没有自己的帧率调节：“`OnSinkAddedOrUpdated` → `SetMaxFramerateFps`”只是照 WebRTC 适配框架的要求限制采集帧率（`protocol/webrtc_video_stream.cc:449-483`）。大变化帧靠一个 QP（`webrtc_video_encoder_wrapper.cc:543-565`），然后补清晰。

**我们**
- `governor.rs:152` `on_fit`：编出的帧连续 3 帧超过预算 2 倍（`DOWN_AFTER = 3`，`:18`）→ 降一档；QP 没到 37 时不降（`:29`，这是后来加的缓解）。
- `media.rs:1284-1288` 把“帧率因装不进降档”“分辨率低于原尺寸”都报成 `NetCause`（`FpsReduced`、`ScaleReduced`），告诉估计器“网络受限”；`:1576-1580` 帧用了预算 ≥80% 也算（`FrameNearBudget`）。
- `media.rs:1585` 帧率到底且装不进 2 秒 → `scale.down`。
- 方向问题：**WebRTC 里适配对拥塞控制是单向的（拥塞控制 → 码率 → 适配），我们多了一条反向边（适配结果 → “网络受限” → 估计器）**。【已核实 代码】

**建议：删（保留 CPU 信号）**
1. 删 `on_fit` 及它引出的 `FpsReduced`；帧率只由 CPU 过载（`cpu.rs`，已与 WebRTC 一致）和用户/策略上限决定。
2. `ScaleReduced`、`FrameNearBudget` 不再回灌成“网络受限”（先在 `microsoft_traces` 里量去掉的影响；11-26 的结论“应用受限按原因判”是为了窄带，去掉要有数）。
3. 大帧超预算的消化交给缺口 1 的码率调整 + 大帧 QP + 补清晰。
4. 降分辨率（CLAUDE.md 要求保留的“最后手段”）的触发改成按结果：关键帧送不到、冻结超过阈值，而不是“装不进预算”。
5. 这是**会改 e2e 指纹的大改**，按 CLAUDE.md 要 144 次配对，分步（先 1，再 2）。

### 缺口 3：默认栈是 ClassicV1，框架其余部件按 GccV1 设计（稳定、延迟）——高（归 send audit，这里只写框架后果）

【已核实】`estimator.rs:848` `pub const PRODUCT: Self = Self::ClassicV1;`，`host.rs:305-308` 默认用它。后果：
- 到达报告（TWCC）：`host.rs:311-313` 不是 gcc 就把 `TRANSPORT_CC` 能力去掉；接收端按老格式发“接收端算的趋势 + 包串”。
- 节奏器：`media.rs:1169-1173` `rate.pacing_bps().filter(|_| self.reports).unwrap_or_else(|| rate_for(legacy_pacing, …))`，`pacer.rs:47-53` `rate_for(false, …) = u64::MAX`，`pacer.rs:35-37` 只有 `PEERDESK_PACE=1` 才开。**默认下一帧整个突发。**
- 应用受限、探测：`cc/` 下是 GccV1 的；ClassicV1 下是 `media.rs` 里另一套（`idle probe`、`start probe`、`run probe`，共 ~700 行，`:446-1150`）。同一个功能两套实现。
- WebRTC 对应：一个 `GoogCcNetworkController` 出三样（目标、节奏速率、探测），下游只读这三样（`cc/mod.rs` 头注释自己也这么写）。

**建议：留（不在本审查改）。** 但**框架层面要明确一个结论**：产品换成 GccV1（或者 GccV1 不够好就明说为什么），然后删 ClassicV1 路径里的探测/节奏分叉；否则本文件第 1、2、4 条改动要在两套栈上各验一遍。由 send audit 的结论定。

### 缺口 4：拥塞反压的形态（延迟、稳定）——中高

**WebRTC**：`modules/congestion_controller/goog_cc/congestion_window_pushback_controller.cc`（`UpdateTargetBitrate`）
```
fill_ratio = total_bytes / current_data_window_;   if (fill_ratio > 1.5) ratio *= 0.9; else if (fill_ratio > 1) *= 0.95; else if (< 0.1) = 1.0; else *= 1.05 (≤1)
```
窗口 = 目标码率 ×（最小往返 + 350 ms）（`goog_cc_network_control.cc:396-413`，`rate_control_settings.cc:30-33` 默认 `QueueSize:350,MinBitrate:30000,DropFrame:true`）。默认 `DropFrame:true` 时不降目标，而是告诉编码队列“丢 1/N 帧”（`goog_cc_network_control.cc:604-613` → `video_stream_encoder.cc:2519-2535`：`cwnd_frame_drop_interval_ = max(2, target / reduce)`，下限 30 kbps）。

**我们**：两个机制叠加：(1) `frame_budget` 的 `(50 ms − 最近一份反馈的排队延迟)/50 ms`（最少留 1/4，`media.rs:1862-1866`）；(2) `in_flight_full`（在途 > max(码率 ×（往返+50 ms），两帧预算) 就不编，`:1225-1240`），再加 `pacer.busy`（`host.rs:854`）。
- 信号是**绝对排队延迟**（接收端量的，11-29 已定位的问题之一）和“最近 `往返 + 100 ms` 内发出的字节”，不是“在途 ÷ 窗口”。
- L-framework 4.4 保留了它，理由是去掉实测更差（微软 8 条轨迹 ms-05729 卡顿 7→18 次等）【已核实 文档；数据没重核】。结论没问题：**需要反压**；问题是形态。

**建议：改。** 用 WebRTC 的比例反压替换 (1)，输入改成“在途字节 ÷ 窗口”（我们已有 `in_flight()`，`media.rs:1802`），出口改成“丢 1/N 帧”或乘比例，和 (2) 合成一个。先别删，换一个以后 `microsoft_traces` 144 次对比，和 L-framework 4.4 的结论一致才合并。

### 缺口 5：补清晰/收敛：三套实现，起点绑在帧率上，没有统一状态机（停下后清晰）——中

**WebRTC / CRD**
- 收敛判定：`video/quality_convergence_monitor.cc`（静态门限 + 动态“最近 6 帧不比之前 6 帧低”）；**H.264 两个都没开**（`quality_convergence_controller.cc:64-68`：`// -1 will effectively disable the static QP threshold`；monitor 的 `GetParameters` 对 H.264 `break`，`:79-81`，动态检测不启用）→ WebRTC 对 H.264 永远判“没收敛”，零赫兹一直按帧间隔重复。CRD 的 H.264 不报 QP（填 0），**没有补清晰**（`chrome-remote-desktop.md` §1 H.264 行，已核实）。
- 节奏：补清晰按 1.1 倍帧间隔（至少多 2 ms），有新变化就让位（`webrtc_video_encoder_wrapper.cc:625-640,645-650`）；上一帧没编完就不补（`ExtrapolateFrame`）。

**我们**
- 三套：`converge.rs`（硬件，QP 静态 16 + 动态，`SHARP_QP` 等）、`qp.rs`（软件，`converged()`、`REFINE_STEP_KEY_TIMES`）、`lib.rs:1706` `legacy_refine_frame`（VT/VA-API，12 帧）。【已核实】
- 起点：`lib.rs:1313` `self.still < self.refine_after()`，`refine_after = fps / 5`（`:1731-1733`，`self.fps` 是**配置**帧率，60 → 12 次）。但 `still` 是**每次编码调用加一**（`:1303`），调用频率是 `governor.due`（调节后的帧率）。**帧率调到 5 档时，“等 200 ms”变成 12 次 ÷ 5 = 2.4 秒。**【已核实 代码算术；真实会话里调节后的帧率分布没量】
- CLAUDE.md 硬门槛“停下后 0.5 秒内变清晰”是在 e2e 里按配置帧率守的，帧率被调低时这个门槛是否还成立，e2e 里没有对应场景【推断，没查 e2e 场景表】。

**建议：改（先量）。** 起点改成按时间（200 ms 墙钟），间隔取 CRD 的 1.1 倍帧间隔；三套收敛合成一个以 `converge.rs` 的“每次都有结论”为模板的状态机。**先做一个 e2e：帧率档位在 5 时画面停下，量多久出第一帧补清晰**，数据出来再动。

### 缺口 6：接收端：解码积压无上限、没有一次一帧、解码失败没有主动恢复（延迟、稳定）——中高（机制已核实，是否在真机上发生待量）

**WebRTC**
- 一次一帧进解码：`video/video_stream_buffer_controller.cc:191-197` `StartNextDecode`；解完才调下一次（`video_receive_stream2.cc:1016-1020`）。
- 帧缓冲 800 帧、太多帧排队就不再节流：`:46`、`:54`、`:354-356`（`kZeroPlayoutDelayMaxDecodeQueueSize = 8`）。
- 太晚的帧快进：`video/frame_decode_timing.cc:36-50`
  ```
  if (max_wait <= -kMaxAllowedFrameDelay && next_temporal_unit_rtp != last_temporal_unit_rtp) { ... return std::nullopt;   // fast-forward
  ```
  （`kMaxAllowedFrameDelay = 5 ms`，`.h:34`）。注意：对一条 P 帧链，快进之后后面的帧需要重新对上参考，WebRTC 里这是否真能快进没有读到（`api/video/frame_buffer.cc:145-157` 只是删到下一个可解单元）【推断】。
- 解码失败立刻请求关键帧并每 200 ms 重复：`video_receive_stream2.cc:1098-1103,1191-1203`；没有可解帧超时也请求（`:1023-1050` `OnDecodableFrameTimeout`）。

**我们**
- `controller.rs:283-310`：`std::sync::mpsc::channel` 无界；`controller.rs:651-656` 帧一收齐就 `decode_jobs.send`，不看解码线程在不在忙；`media.rs:2261-2265` 一交出任务就把帧标成“已送达”（`log.delivered`）。
- 解码线程慢于到帧速度时，积压按帧累积，**每一帧都解**。注释里记录过 Mac 解码 22–55 ms/帧（`HANDOFF.md` §0，已改 NV12 后 6.8 ms），60 帧时 ≥16.7 ms 就会积压。【机制已核实；是否在产品里出现过积压未量】
- 解码失败：`controller.rs:553-558` `media.decode_failed()` → `decoded = None`，**没有发任何东西给发送端**；恢复靠下一次画面变化（见 5.2）。

**建议：先量，再改。** (1) 加一行统计：解码任务排队深度、从“收齐”到“开始解码”的时间（`first_seen`/`decoded` 已有两头，缺中间）；(2) 写 e2e：解码失败后画面静止，量恢复时间。**这两个数出来再决定**：一次一帧 + 积压时丢到下一个关键帧；解码失败时立刻请求关键帧（新增一个控制消息，对 `Caps` 要协商）。不要先改。

### 缺口 7：仿真和产品各有一份会话循环（测量可信度）——中

【已核实】`net/src/host.rs:514-875`（产品）和 `crates/e2e/src/session.rs`（仿真，`:571-583` 的注释“和产品一样：上一帧还在编码时这一帧不编（产品的 `encoding`，不问 `frame_gate`）”）各写了一遍门控、节奏器、编码调度的顺序。`MediaSender` 是共用的，但**调度顺序（谁先谁后、哪些标志什么时候清）是两份**。WebRTC 的 `VideoStreamEncoder` 是一份代码，单元测试和真实流共用。
CLAUDE.md 的核心要求是“量尺要像真的”，两份循环就是量尺和产品之间的一条缝（11-26 的“仿真复现不出用户糊”就是这类问题）。

**建议：改（重构，不动行为）。** 把“一拍里做什么”（门控 → 派编码 → 编完打包 → 节奏器）抽成 `core` 里一个不做 IO 的 `SendPipeline`，`host.rs` 和 `e2e/session.rs` 都只当驱动。指纹不变是验收标准。这是纯重构，风险小，但要先于缺口 1、2 的改动做（否则每个改动要在两个循环里各改一遍）。

### 缺口 8：质量受限原因（用户可见、统计）（产品要求）——中

**WebRTC**：`video/send_statistics_proxy.cc:1340-1356`：丢帧占比 ≥0.2（`kIsBandwidthLimitedFrameDropThreshold`）→ 带宽；否则 CPU 适配过 → CPU；否则无；累计各原因时间（`video/quality_limitation_reason_tracker.cc`）。丢帧还按 `DropReason` 分类（`video_stream_encoder.cc:1733,1900,2021,2079` 等）。

**我们**：没有对应物（`grep` “限制原因/quality_limit” 无结果）。`NetCause` 是内部判断用的（给估计器），而且混有编码侧状态（见 5.1）。`LinkQuality`（`controller.rs:139-170`）有丢包、排队、往返，但没有“为什么画质低”。CLAUDE.md：“网络差要告诉用户：工具条显示原因（丢包多少、是本机到路由器还是公网的问题）和建议”。

**建议：加。** 搬 `QualityLimitationReasonTracker` 的形状：原因 ∈ {无, 带宽, CPU, 其他}，按时间累计，发送端每秒随 `HostStats`（`stats.rs`）发给控制端；丢帧按原因分类（编码器丢 / 在途挡 / 节奏器挡 / 编码队列只留最新）。顺手让它成为 `NetCause` 里编码侧状态的出口，缺口 2 的“不回灌”就有了去处。

### 缺口 9：关键帧请求没有统一出口、没有限频（稳定）——低~中【推断】

**WebRTC**：关键帧请求由接收端发出（`video_receive_stream2.cc:906-912`），重复间隔 `kMaxWaitForKeyFrame = 200 ms`；发送端 300 ms 限频（L-framework 3 节引 `EncoderRtcpFeedback`，该文件不在稀疏副本里，【推断】）。
**我们**：发送端按“帧丢了”自己出（`media.rs:1386-1396` `lost()` → `encoder.on_lost` → `lib.rs:1852` `force_key = true`），代码里没有最小间隔（`grep` 无）。多个来源（丢帧、`expire_unacked`、窗口大小变化、分辨率变化、`UNASKED_KEY_LIMIT` 的硬件重开）各自置位。
**建议：量后再说。** 在会话记录里加“关键帧原因 × 间隔”的统计（`key_reason` 已有，`lib.rs:1296-1299,1486`），看有没有 <300 ms 连着两个的；有再加限频。

### 缺口 10：保护开销只扣纠错、不扣重传；音频/文件不进分配（稳定）——低

**WebRTC**：`modules/video_coding/fec_controller_default.cc:146-167` 把“实际发出的 NACK 码率 + FEC 码率”占总码率的比例（封顶 `kProtectionOverheadRateThreshold = 0.5`，`:31`）从编码器目标里扣：`return estimated_bitrate_bps * (1.0 - protection_overhead_rate);`；`call/rtp_video_sender.cc:861-878`。
**我们**：`media.rs:1855-1859` 只扣 `fec_permille`；重传额度 `allowance = 码率 × 40 ms`（`:1725`）**每份反馈**算一次，没有跨份累计（反馈 20 ms 一份时，理论上限可以到码率的 2 倍【推断，没量实际重传占比；`stats` 里有 `retransmitted` 可以直接看】）。
**建议：先看数。** 会话日志里已有 `重传 N 片`（`host.rs:722`）；有数据表明重传占比 >5% 的轨迹再加。

### 其他对得上的（不用动，记一笔）

- 单槽采集 + 取最新（一致，缺口表里已列）。
- 编码忙时只留最新、编完马上编最新（`host.rs:656-661,856-858`；对应 WebRTC `pending_frame_`、CRD `:264-274`）。一致。
- 输入、音频绕过节奏器直接发（`host.rs:538`、`controller.rs:705`）：WebRTC 没有输入通道；音频在节奏器里有更高优先级。我们的输入是小包、不进节奏器的预算，这个选择讲得通，**但音频应该进预算**（缺口 10 的一部分）。
- CPU 过载检测（一致）。

---

## 8. 没核实、不拿来改代码的

- WebRTC 屏幕共享的**默认降级偏好**（`media/engine/webrtc_video_engine.cc`）：稀疏副本里没有。引自 `L-framework.md` 4.1。
- 零赫兹模式在 CRD 里到底有没有打开：需要同时设“屏幕内容类型 + 源约束 min_fps = 0 且 max_fps > 0”（`video_stream_encoder.cc:1001-1004` 注释）；CRD 用自己的恒定帧率调度，源约束是什么没找到。CRD 的包装自己做了空帧丢弃和补清晰，**推断**零赫兹没有起主要作用。
- 对 P 帧链，WebRTC 的“快进”能否真的丢中间帧而不要关键帧。
- CRD 里 IPC 传帧的方式。
- 缺口 1、2、5、6、9、10 的“影响”大小：机制已核实，量级没量。
- “Mac/Windows 真机上解码是否积压”：没有数据。
- 重传占比。

## 9. 和另外两份审查的接口

- `webrtc-send-audit.md`：GoogCC、H264RateController、节奏器、探测。缺口 3、4 的结论由它定；缺口 1 的“码率滤波/码率调整”要和它对 H264RateController 的结论对齐（CRD 的 Windows H.264 用 Chrome 软件码控，`chrome-remote-desktop.md` §1）。
- `webrtc-recv-audit.md`：NACK、FEC、抖动缓冲、计时。缺口 6 里“一次一帧、快进”的细节归它；这里只提了框架上缺。

## 10. 建议的顺序

1. 缺口 7（合并两份会话循环，纯重构，指纹不变）。
2. 缺口 8 的统计一半（原因 + 丢帧分类）、缺口 6 的两个测量、缺口 5 的 e2e：**先量**，不改行为。
3. 缺口 1（接口改成码率 + 实际帧率 + 滤波 + 超额修正），144 次配对。
4. 缺口 2（删“装不进预算”链，分两步），144 次配对。
5. 缺口 3 的结论（send audit 交回后）→ 缺口 4。
6. 缺口 6 的改动（按量到的数）、缺口 5 的状态机统一、缺口 9、10 按数据决定。
