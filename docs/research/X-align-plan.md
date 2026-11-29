# X：按 Chrome / WebRTC 对齐的修复计划（2026-11-29 产品负责人批准：“按这次的来修复，缺的都给上”）

依据：`webrtc-send-audit.md`（G1–G10）、`webrtc-recv-audit.md`（R 前置、R1–R6）、`chrome-remote-desktop.md`。
编解码、采集和上屏、整体框架三份审查交回后，把它们的差距加进第 3 节。

## 1. 规矩（CLAUDE.md，先定再动手）
- 一个组件一个提交，换一个量一次；不整体替换（以前整套 GoogCC 移植 GccV1 冻结 59 次对 18 次，原因没查清）。
- 每步门槛：本地全部测试、覆盖率 99%、端到端指纹；改传输、码控、编码的再跑 144 次配对和大屏 Wi-Fi 场景。窄带、缓冲膨胀不许退步。
- 数据和预期对不上先停下查原因，不调阈值凑门槛。推断先坐实。
- 参数照 Chrome/WebRTC/CRD 原值；和它们不同的地方写理由和数据（场景差异只放在参数和策略里）。
- 借 Chrome/WebRTC 代码（BSD-3）在 `THIRD_PARTY_NOTICES.md` 注明。

## 2. 步骤（按依赖排；能并行的并行）

| 步 | 内容 | 依据 | 谁 |
|---|---|---|---|
| N1 | 网络判断照 GoogCC：发送 5 ms 分组 + 到达成批合并（`InterArrivalDelta`），趋势线判过载要持续；去掉“单份反馈绝对排队 > 12 ms 就降”，绝对排队只作常驻队列的证据（`queue-head` 的包头读数，持续一个往返）；每帧预算不再按排队打折（G8） | G2、G8、R2 | 主会话 |
| N2 | 升降码率照 AIMD：升法照 `aimd_rate_control`，不超过确认码率的 1.5 倍；反馈在帧收齐、发现缺片时马上发，不等 20 ms 节拍 | G6、R3 | 主会话 |
| C1 | 码控照 Chrome `H264RateController`：QP↔大小模型、HRD 缓冲、按实测帧率算预算、限幅（降 1、升到 max(上一帧+3, 中值)）、桌面 QP 上限 35；“该丢”的帧照 Chrome 按 QP 51 编（MFVEA:1982、:2003-2012）。缓冲大小：Chrome 桌面是 3000 ms（`rcwrap.cc:29-32`）；主会话原先定的“一个帧间隔”是从 CRD 的 VP8 大帧规则推出来的，**没核实**，第 2 步实测出问题（丢帧判断一直触发、QP 锁在 35），改成 33 / 100 / 300 / 1000 / 3000 ms 扫一遍、144 次定；软件和 Quick Sync 共用 | G1、G5、R6(2b) | 子代理分步做，主会话审 |
| C2 | 网络估计到编码器之间：0.95 加权、变化超 33% 才改，按像素的下限（H.264 每百万像素 1800 kbps，不超过已知容量） | G7 | C1 之后 |
| F1 | 帧率调节：去掉“装不进预算就降档”；只有 CPU 过载降帧率（门限照 `overuse_frame_detector`，硬件编码器 200/150%）；网络不够由码控逐帧丢 | G4 | C1 之后 |
| L1 | 重传请求按序号空洞（照 `NackRequester`，实际不等乱序）；发送端第一次重传马上发，之后一个往返内不重发；首次和重试分开计 | R1、R6 | 子代理分步做 |
| L2 | 丢包率攒够 20 个包、按 1 秒窗口取大；往返 < 20 ms 不加纠错；“无线”画像要能退回（有出口和时限） | R4 | L1 之后 |
| S1 | 起步：按像素下限起步 + 3/6 倍探测 + 记住这条线路上次的码率；第一帧原分辨率 | G9 | N1、C2 之后 |
| S2 | 应用受限周期探测：直连 5 秒、2 倍；中继保留现在的限制 | G10 | N1 之后 |
| P1 | 节奏器：按链路容量节奏（不是 1.1 倍目标）；改注释里“2.5 倍和 WebRTC 同值”的错误 | G3 | N1 之后，先量 |
| M1 | 量尺：每帧多记收齐、离开等待、开始解码、上屏四个时刻；操作到发出、编完到第一个包；`scripts/latency-report.py` | R 前置 | 子代理（只量不改） |
| U1 | 设置：分辨率、帧率（固定 15/30/60、自适应，默认 30）、画质（流畅/高清/超清/原画/自动），照 ToDesk | V 草案第 1 节 | 主链路换完以后 |

**C1 第 2 步的结果（2026-11-29，子代理分支 `worktree-agent-a2bbdf6408e2c45cb` 78fdc79，没合）**：Chrome 码控在 4 条微软轨迹 × 3 个种子上
每一档缓冲都比我们原来的控制器差，缓冲越大越差（经典估计器冻结每次：原来 2.50；33 ms 4.00、100 ms 4.17、300 ms 14.25、1 s 17.58、3 s 19.33；
GoogCC：原来 4.50；33 ms 8.33 … 3 s 20.17）。原因（推断，待核实）：Chrome 桌面那套（3 秒桶、按桶的五分之一攒）是给 WebRTC 屏幕共享的，
容得下几百毫秒延迟；我们的冻结门槛是 200 ms。CRD 自己 H.264 也不是默认（`webrtc_video_encoder_gpu.cc` 的 TODO“if we decide to make H.264
generally available”），默认走 VP9 + libvpx 实时码控。**量尺缺口**：这 12 条轨迹几乎都是窄带（0.2–8 Mbps），测不到 11-29 的宽带问题
（27 Mbps、滚动 QP 27、预算只用 20%）。先把 2b 分支的办公室复刻（14 → 22 → 30 Mbps、大屏）等测量搬过来，在宽带上再比，再决定 C1 怎么接。

V 草案（`V-steady-stream.md`）按 CRD 修正：不发空帧保活估计，靠周期探测；变化帧不等节拍（CRD 同样）。

## 3. 其他三份审查加进来的
**产品负责人 11-29 定：网络控制器整体换成 GoogCC 框架（`cc/`，GccV1），有问题就解决问题。** N1、N2 改成 G0：
先在今天的量尺上量 GccV1 和经典算法（144 次配对），找 GccV1 冻结多、静止后画质低的根因并修，修到门槛不低于经典再设成默认，
然后删掉经典算法里那些临时规则。GccV1 以前输，部分原因是下游（每帧预算按帧率除、按排队打折、帧率调节）还是按经典算法搭的，
这些本来就在 C1、C2、F1 里换。

- 采集和上屏（`chrome-capture-render-audit.md`）：
  - M1 加上屏的三个时刻（进单槽、等了多久、真正画出来）。
  - K1 光标形状和主机光标位置照 CRD 的 `mouse_shape_pump` 传（Agent 在主机上动鼠标，控制端要看得见）。
  - K2 采集知道编码器忙不忙、Windows 纹理复用（先量转换耗时和“采了没编”的帧数）。
  - K3 读系统给的脏矩形（DXGI、ScreenCaptureKit、X11 damage），先只记日志。
  - K4 运行中黑屏检测：报原因，不静默换采集方式。
  - K5 主机分辨率跟控制端窗口（CRD 每秒最多改一次），归无人值守那条线。
- 整体框架（`webrtc-framework-audit.md`）：
  - L3 解码失败马上要关键帧，200 ms 没来再要（`video_receive_stream2.cc:1060-1097`），不再等下一次画面变化。
  - C2 里加 WebRTC 的码率调整器：编码器实际超出就修正给它的码率（`encoder_bitrate_adjuster.cc`）。
  - G0 里用 GoogCC 的拥塞窗口反压（在途 ÷ 窗口），替掉“按绝对排队缩预算”和布尔在途门。
  - 补清晰按时间起算，不按编码调用次数（帧率降档时 200 ms 会被拉成 2.4 秒）；三套收敛判断合成一套。
  - 工具条显示“画质受限的原因”（照 `QualityLimitationReasonTracker`：网络、CPU、无）。
  - 一个信号一个意思：`queue_delay_us`、`NetCause`、`wants_refine` 拆开；`scale.held` 加时限。
  - 仿真和产品各有一份会话循环（`host.rs`、`e2e/src/session.rs`），合成一份（纯重构，放在 G0 之后）。
- 编解码（`chrome-codec-audit.md`，主会话复核了 D1、D6）：
  - D1 发送端改写 SPS，关掉解码器的帧缓冲（照 WebRTC `SpsVuiRewriter`：“force decoders to deliver decoded frame immediately”，
    `frame_encode_metadata_writer.cc:288`、`sps_vui_rewriter.h:29-30`）；控制端按帧号对上解码输出，记下解码器有没有压帧。
  - D2 编码尺寸不超过编码器上限（VT 的 H.264 4096×2304，OpenH264 3840×2160），超了先缩；编码出错不结束整场会话，换后备编码器并说明原因。
  - D3 OpenH264 大于 1080p 时多线程、多片（Chrome WebCodecs 8 线程 8 片），先量提速。
  - D4 `mf-texture` 在办公室 Quick Sync 上过对照后合进来；照 Chrome 关掉视频处理器的自动处理。
  - D5 Windows 编码器认厂商（LUID 读法核对）；驱动问题表的相关条目（编号见审查）。
  - D6 Mac 被控端在低延迟码控下不设 `DataRateLimits`（Chrome：“NOT compatible with EnableLowLatencyRateControl”，
    还会让编码器低于设定码率，`vt_video_encode_accelerator_mac.mm:1493-1497`）。
  - D7 每台机器的编解码表现记下来（诊断包里）。
  - D8 Linux 控制端 cros-codecs 解码要等下一帧才出、编码端 SPS 缺 `constraint_set` 标志：照 Chrome 打补丁，用它的假后端写测试。

## 4. 交付
全部换完、门槛全过以后打一个测试包（`[pkg]`），产品负责人真机测：Mac 控 Windows，滚动清晰度、右键响应、切窗口顿不顿、刚连上糊不糊，和 ToDesk 同一时段对比。
