# PeerDesk 清晰度与延迟：方案、量尺、历史

云端有按节整理的版本（产品负责人的文档“PeerDesk 清晰度和延迟：方案与全部尝试”）。本文件是整理时的原始笔记，数字按原文档抄录，个别未逐项复核。

截止日期 2026-12-05。范围：仓库 `capture-awake` 工作树里 `docs/research/`、提交记录（664 个提交，2026-11-15 至 2026-12-05，12-01 至 12-03 没有提交）、`CLAUDE.md`。
只写文件里写明的事实。来源写法：文件名 + 章节。日期不清的地方写"日期不明"。
文件名省略了 `docs/research/` 前缀；`Q-redesign/` 是子目录；"commit xxx" 指 git 提交信息。

## 0. 目标（CLAUDE.md，2026-12-04）

- 1.0 目标：清晰度第一，延迟第二。
- 清晰度的量法：停下后 0.5 秒内变清晰的阶段数、显示 PSNR 第 10 百分位、发糊时间。
- 旧指标"变清晰用时合计"已弃用：它会跳过从没变清晰的阶段（见 3.2 的 12-04 项）。
- 硬门槛：冻结不超过 1 秒；停下后 0.5 秒内变清晰。门槛只升不降。

---

## 1. 现在的方案（按流水线阶段）

### 1.1 采集

| 做什么 | 为什么 | 来源 |
|---|---|---|
| Mac：ScreenCaptureKit 直接输出编码尺寸的 NV12（420v），显卡缩放和转色，交给 VideoToolbox | Intel Mac 实测 CPU 缩放 134 ms/帧、转色 20 ms，硬件编码只要 17 ms，帧率被压到 2 到 3 fps | commit 5a60aff；K-pipeline P12、P15 |
| Windows：桌面复制的画面在显卡里用 `ID3D11VideoProcessor` 转 BT.601 有限范围 NV12 并缩放；做不了就写日志说明原因再回退 CPU | 去掉显存读回内存再逐像素转色 | commit b4b7dc2；W-win-capture |
| Windows 采集不在等帧时持有 D3D 锁（`AcquireNextFrame` 超时 0，每 2 ms 问一次）；保持显示器常亮；关进程功耗节流；定时器精度 1 ms（对照 Chrome `ScopedHighResolutionTimer`）；桌面复制下每半个帧间隔读两次 | 读回被采集锁饿死（190 到 390 ms）；对标 Chrome | W-win-capture；chrome-windows §0；Q-redesign（fpsfix） |
| 采集到新画面就唤醒会话，不用 60 Hz 定时（平均省约 8 ms）；编码期间画面又变了就立刻编最新一帧 | 去掉定时器造成的等待 | README §3.7.x；P-fps-bitrate |
| 编码尺寸默认原分辨率；网络不够才缩；按控制端窗口大小编码（能力位 VIEW_SIZE，窗口稳定 0.5 s、变化超一成才报） | Retina 屏在小窗口里不必编 2880×1800 | commit e311ecb；commit 5a60aff |

### 1.2 编码

| 做什么 | 为什么 | 来源 |
|---|---|---|
| H.264：硬件编码优先（VideoToolbox、Media Foundation、VA-API），软件 OpenH264 兜底；OpenH264 自带码控关闭，每帧用 iDLayerQp 设 QP | 编码器听传输层指挥 | CLAUDE.md；V1-framecc §5；`media/src/qp.rs` |
| 每帧预算 = 码率 × 实际帧间隔（R6）。下限是帧率上限对应的间隔，上限 1/15 s，带 1/4 平滑 | 以前按 60 fps 算预算，实际只有 14 到 24 fps，只拿到目标码率的 19% 到 24% | V1-framecc §5；H-hw-encoder-quality §10–§12 |
| 发送端把 `Pace{at, rate_bps, link_bps}` 交给编码器 | 编码器需要知道码率和链路速度两个量 | V1-framecc §5 |
| "停下"按时间判（200 ms 没变化） | 不按帧数 | V1-framecc §5 |
| 记录每个块最后一次 QP（QP 表）；补清晰只算比目标粗的块；每帧最多补一档；一档可以超预算，但最多占 200 ms 链路时间（`link_bps × 0.2 s`）；变化帧不再强制补一档 | 停下后快速变清晰，但不一次把链路塞满 | V1-framecc §5；`media/src/qp.rs` |
| 一次停顿后的第一个变化帧按面积定大小（#70） | 变化大时先出小的 | V1-framecc §5 |
| QP 常量：`MIN_QP` 12，`KEY_MIN_QP` 22，`MAX_QP` 51，`WIDE_MAX_QP` 30（码率 ≥ 8 Mbps 打开，< 5 Mbps 关闭，带滞回），`REFINE_STEP_KEY_TIMES` 2，`KEY_BYTES_PER_MEGAPIXEL` 100000 | 见各行数据 | `media/src/qp.rs`；V1-framecc §5 |
| 大帧规则：估计大小（100 KB/百万像素，QP 每加约 7 大小减半），放不进 100 ms 就先粗编再补；变化面积按细节加权（`changed_permille`）；码率估计超过 2 s 没更新则放宽 | 大变化不能卡住画面 | V1-framecc §5；M-bigframe |
| 整屏变化超过期限 2 倍：改成关键帧重编，QP 按实际大小推 | 避免一个超大帧占满链路 | V1-framecc §5 |
| MF 编码器：支持时每帧设 QP（QSV 支持 `AVEncVideoEncodeQP`），质量码控模式；编码器不跟码率时重开 | R2：编码器按打开时的码率出帧 | H-hw-encoder-quality §10–§12 |
| 硬件编码器窄带切软件：关键帧发送要超过 500 ms 时切，回到 250 ms 以下且补清晰完成后切回；30 s 后自动重试硬件，最多 3 次 | 窄带下硬件关键帧太大 | V1-framecc §5；H-hw-encoder-quality |
| VideoToolbox：时间戳按实际帧间隔（1/120 到 1/15 s）；低延迟码控下不设 DataRateLimits；设 `MaxAllowedFrameQP`；停滞检测量"从递交一帧起的时间" | 修关键帧每帧都出、空闲后误判停滞 | commit 823c48f；commit 10e90b6；Q-redesign（fpsfix） |
| 编码器丢帧算网络受限，抬高编码器码率下限 | 不让编码器自己悄悄降 | V1-framecc §5 |
| 编码、解码在独立线程；整数颜色转换与 OpenH264 逐字节一致 | 异步循环不被卡 | README 11-20 项；CLAUDE.md 工作方法示例 |
| 帧率调节器 FpsGovernor：只在 QP 已到上限（37）且连续 3 帧超预算 2 倍时降帧率；档位 60/30/20/15/10/5；每档恢复 1.5 s；CPU 信号只算计算时间 | 先降画质，再降帧率，最后降分辨率 | P-fps-bitrate；Q-redesign（fpsfix） |
| 分辨率是最后手段：半分辨率起步（首屏先发一半尺寸），升回原尺寸按实测送达速度判断（短停顿 ≤ 0.5 s 发完原尺寸关键帧，原为 1.5 s；停下 ≤ 5 s）；先接后断 | 窄带下首屏必须出得来 | V1-framecc §3.4；README §3.7.x；M-bigframe |

### 1.3 码率控制与传输

| 做什么 | 为什么 | 来源 |
|---|---|---|
| frame-v1 码控（`crates/core/src/framecc.rs`）：每个 ≥ 2 KB 的帧、每个探测组各算一次测量。收到比估计快 → 下界（每步最多 ×1.5，不超过发送速率，至少 3 个包）；收到不到估计的 70%（发送没变慢、跨度 ≥ 4 ms）→ 容量样本，连续 3 个低样本直接降；其间当抖动忽略 | 取代 classic-v1，LAN 上 classic-v1 被 TCP 下载打到 0.1 Mbps（12/12） | V1-framecc §2、§3.1–§3.4 |
| 码率 = 容量的 70%（`UTIL_PERMILLE` 700）；发送节奏 = 容量的 1.25 到 1.75 倍，每帧随机抖动；跨度 < 6 ms 的帧不计 | 70% 优于 55%、85%、两档方案 | V1-framecc §3、§5 |
| 平滑权重按全部测量，并按拉伸时间 ÷ 200 ms 加权；被抖动拉长的帧不是容量样本（拉伸须 ≥ 3 倍路径抖动，抖动按 RFC 3550 用每帧最早的包算） | 避免把抖动当容量 | V1-framecc §3.2、§3.3 |
| 起步探测：前 2 s 内任一帧下界 ≥ 起步码率 2 倍就触发；帧用最快节奏（1.75×）发直到首个测量；定时器结算（`on_tick` 每 25 ms，+30 ms 结算）；探测期间继续发帧。空闲探测：画面停 2 s 后；2026-12-04 提交写明起步探测和空闲探测保留在 frame-v1 | LAN 起步探测 0/12 → 12/12 | V1-framecc §3.3；commit 2026-12-04 |
| 到达报告（TRANSPORT_CC）必须有：被控端拒绝没有它的对端（`Reject(Version)`），不再回退 classic-v1。ClassicV1、GccV1、Legacy、GCC 模块、运行时探测、`core::flow` 在 12-04 删除 | 一套码控，不留死代码 | commit 2026-12-04；V1-framecc §1 |
| QUIC 数据报；QUIC 拥塞控制只做安全网（窗口约 4 倍实测送达速率 × RTT，64 KB 到 8 MB；单个丢包不收窗口；发送缓冲 4 MB → 512 KB） | 按 RTP over QUIC 草案 §8.2；BBR 把窗口压到 5 到 11 KB，数据报积压被丢 | commit 5f99b3a；K-pipeline P1 |
| 分片、NACK 重传（每轮上限约码率的 40 ms）、整帧重传（分片号 0xFFFF） | 丢包恢复 | A-transport §0、§8；README §3.7.x |
| 帧等参考帧（FrameBuffer 做法） | 11-25 T5：冻结 45 → 18，ms-09235 关键帧 46 → 2 | K-pipeline；README |
| 帧期限 `FRAME_DEADLINE_US` = 250 ms（`media.rs`） | 100 ms 在 144 次配对里更差（冻结 +0.6 ± 0.3，等待 +53 ± 28 ms） | `data/deadline-100ms`；README 11-29 |
| 进度标记把"对方还活着"和重传请求分开 | 一个信号只表示一件事 | CLAUDE.md；L-framework §6 |
| FEC：RS 纠删码（GF(256) 系统 Cauchy，能力位 `FEC_RS`），冗余 = max(档位, 3 × 实测丢包)，上限 33%，自动切无线档；随机丢包不当拥塞（固有丢包跟踪） | 异或每组只补一个包 | commit b0e3941；A-transport |
| 发送节奏器（pacer）默认关（`pacer.rs`）；frame-v1 自带 1.25 到 1.75 倍节奏 | 真实二进制平台上关 50 次冻结/303 ms，2.5× 开 57/380 ms | commit e311ecb；`pacer.rs`；README 11-26 |
| 输入走数据报并带冗余；通道优先级 输入 > 控制 > 光标 > 音频 > 视频；重丢包时先放键 | 输入延迟优先 | A-transport；README |

### 1.4 接收、解码、显示

| 做什么 | 为什么 | 来源 |
|---|---|---|
| Mac 控制端：NV12 + IOSurface，`EnableHardwareAcceleratedVideoDecoder`；显示用 OpenGL 着色器转色（`media/gl.rs`） | 2026-11-29 实测：解码 22–40 → 6.8 ms/帧；收到→解码完 31–58 → 10 ms；操作响应中位数 213–393 → 131 ms | M-mac-decode；commit 5a60aff |
| Windows 硬件解码（DXVA，有显卡走 DXVA，没有则 CPU 并如实标注）、Linux VA-API；颜色 BT.601 有限范围 | 全链路颜色一致 | commit 823c48f；README |
| 着色器打不开时写日志退回 CPU | 诚实，不静默降级 | commit 5a60aff |

### 1.5 输入与响应量法

- 反应指标（11-28）：能力位 15 INPUT_STAMP，`FrameStamp` 数据报，`crates/core/src/reaction.rs`；控制端等第一个包含该输入的帧。来源：`crates/core/src/reaction.rs` 模块文档；README 11-28。
- 音频、剪贴板、文件、终端已有，不在本文范围。

---

## 2. 量尺

### 2.1 工具清单

| 工具 | 是什么 | 门槛/用途 | 来源 |
|---|---|---|---|
| e2e 仿真 `crates/e2e`（L1） | 真实 H.264 编解码、虚拟时间、确定性。场景含 office-lan、cellular、drop-while-idle、very-narrow、wifi-light、big-screen-start、real-drop、false-cut；另有 `loss_sweep.rs`、`ms_traces.rs`、`lan_replica.rs`、`homes.rs` | 冻结 ≤ 1 s；停下 ≤ 0.5 s 变清晰；首帧 2 s 内；会话开头 2 s 内清晰；wifi-light 最小 ≥ 3 Mbps 且第 5 百分位 ≥ 15 Mbps | E-e2e；README §3.8 |
| 微软 MMSys 2024 轨迹 | 11-23 取 8 条，11-25 取 12 条，M0（11-27）24 个完整通话 | 窄带真实轨迹（只有窄带，见 2.2 的 11-30 项） | README §3.7.x；Q-redesign（M0） |
| 144 世界基准 | 12 条轨迹 × 12 个种子，`crates/e2e/bench/ms144`，`scripts/paired-compare.py`；基线 `data/ms-traces-baseline-2026-11-26.md`、`2026-11-28.md`、`ms144-baseline-2026-12-05.md` | CI 门槛 `microsoft_traces_do_not_regress`：均值 + 2σ√(1/12+1/n)；release n=12，debug n=3；门槛只收紧 | L-framework §6.6；`data/ms144-baseline-2026-12-05` |
| LAN 复刻 `lan_replica.rs`（12 种子） | Wi-Fi 25 Mbps、单向 6 ms、第 21 到 75 秒一个 TCP 下载 | 抓"局域网上被打到底"的故障 | V1-framecc §1 |
| 真实二进制轨迹平台 `scripts/trace-lab.py` | 用户态 UDP 中继回放微软轨迹，X11/Xvfb 里做办公操作，每帧日志 `PEERDESK_FRAME_LOG`（12-04 加 K 编码、D 解码时间戳）；另有 `pace-lab.sh`（tbf 回环）、`e2e-live.sh` | 仿真之外的实二进制对照 | commit 0c46e00；README 11-26 |
| 回环反应测试 `crates/net/tests/reaction.rs` | 测输入到画面的反应时间 | 反应指标 | README 11-28 |
| 会话记录器 `.pdsr`（M1，默认开） | 记录帧、测量（kind 8）、决策（kind 9）；`clock_base_us`；`pdsr_report` 用 RTT/2 误差界对齐两端时钟 | 真机会话的逐帧诊断 | Q-redesign/m1-recorder（2026-12 节） |
| `docs/testing-v1.md` | 1.0 真机检查清单 | 发布前 | `docs/testing-v1.md` |
| L0/L0.5 全模型仿真（A1） | L0 会话循环比真实快 430 到 990 倍，但字节模型对账没过容差（冻结 ×3.5 到 9） | 只做探索，闸门由 L1 守 | Q-redesign/a1-plan §13–14 |
| A2/A3 人群仿真 | 分层路径模型、RFC 8867 用例、430 个世界、84 个压力格、Lumos5G/5Gophers/UCC 4G/Starlink 数据、DOCSIS-PIE、五段测量 | 看分布，不当闸门 | Q-redesign/a3-plan §15–16；`data/a3-population`、`a3-stress`、`rfc8867-baseline` |
| `hw_quality.rs`、`slice_qp.rs`、`measure` 示例（M2/M2b 编码字节模型，211,740 次编码）、办公室 Intel QSV 真机跑 | 硬件编码器画质与字节量测 | H-hw-encoder-quality；Q-redesign/data-m2、data-m2b |
| 指纹 `crates/e2e/golden/fingerprints.txt` | classic-v1 238 行，12-05 重录为 frame-v1 216 行，加记录器后 221 行 | 防无意改动 | commit 2026-12-05 |

### 2.2 量尺出过错、后来修的（按日期）

| 日期 | 量尺的毛病 | 后果 | 怎么修 | 来源 |
|---|---|---|---|---|
| 11-23 到 11-25 | 等待统计把过期的补清晰帧算作"已到" | 例：记 169 ms，实际等了 700 ms | 11-25 改成只算不早于变化时刻拍下的帧 | README §3.7.x |
| 11-25 | 8 条轨迹 × 1 种子是噪声（同一条轨迹冻结 7/11/18 次） | 前几轮"改好了"不可信 | 改 12 轨迹 × 3 种子；11-26 改 12 × 12 | L-framework §6.6 |
| 11-26 | 仿真缺真实网络毛病：Wi-Fi 省电、延迟尖峰、接收端批量读包、反馈节奏、大屏配宽带 | 用户日志里的开头画面糊复现不出来 | 加 `Doze`、`Spikes`、`Busy` 和"大屏 Wi-Fi"场景 | commit 31fc400；L-framework §6.4 |
| 11-26（6.6） | 36 次运行的总数噪声 ±15，每条轨迹 σ≈2.5；有一个门槛设在均值下面，一半概率误报 | 74/75/82/94/101 次冻结全是噪声 | 144 次基线（2.09 ± 0.13 次冻结，319 ± 10.5 ms）加统计门槛 | L-framework §6.6 |
| 11-28 | 反应指标量"下一帧显示"，补清晰帧一直在流，所以偏低 | 反应时间被低估 | 换成 INPUT_STAMP 法 | README 11-28 |
| 11-29 | `FRAME_DEADLINE_US` 仿真 250 ms，产品 100 ms | 仿真和产品不一致 | 对齐 | README 11-29 |
| 11-29 | 冻结定义（绝对 200 ms）把跨洋单向延迟也算了进去 | 跨洋世界冻结偏多 | 加"卡顿"指标（等待减单向基础延迟）和"画面延迟" | Q-redesign/a3-plan §15–16；`data/a3-population` |
| 11-30 | 仿真乱序 17% 到 18%，真实 ≤ 0.003%；微软轨迹只有窄带，没有 LAN、宽带、交叉流量 | "GCC 冻结更多"的结论作废 | 记入文档，12-04 修乱序 | Y-1130-findings；README |
| 12-04 | 仿真的 Wi-Fi/蜂窝会乱序，"缺包的帧"制造假丢包 | 假丢包 | 加 `fifo_jitter`（LTE RLC TS 36.322、NR PDCP TS 38.323） | commit 2026-12-04；V1-framecc |
| 12-04 | 配对比较里"变清晰合计 ms"这个指标：写 +114 ms，实际变清晰的阶段数 423 → 484 | 跳过没变清晰的阶段 | 弃用，改看阶段数、PSNR p10、发糊时间 | V1-framecc §1；CLAUDE.md |
| 12-04 | debug 构建画面 480×272，掩盖半分辨率的 bug；CI 只跑 release | 小画面卡在半分辨率没被发现 | 未修，写进 V1 §3.4 | V1-framecc §3.4 |
| 11-27 | 多个工作区共用一个 `CARGO_TARGET_DIR`，同名包用同一份产物 | 试验分支的编码器被带进交付分支的测试 | 每个工作区一个目录，写进 CLAUDE.md | CLAUDE.md |

---

## 3. 时间线

### 3.1 注意

- 表按日期从旧到新。结果列的数字取自来源，单位照原文。
- "留下/放弃"：留 = 现在代码里还在；弃 = 已删除或默认关；回退 = 提交后又撤销。

### 3.2 表

| 日期 | 问题 | 试过的方案 | 结果 | 留下/放弃 | 来源 |
|---|---|---|---|---|---|
| 11-15 | 块（tile）编码在真实桌面太慢：1080p 首帧 3.9 MB，10 s 以上才变清晰，起步码率固定 4 Mbps | 换 OpenH264 | 首帧 143 到 174 KB，静止约几十字节，1080p 约 14 ms/帧 | 留 H.264；块编码只做对照 | README §0 |
| 11-20 | 编解码卡住异步循环；颜色转换慢 | 编解码独立线程；整数颜色转换；丢分片重传 | 与 OpenH264 逐字节一致 | 留 | README；CLAUDE.md 示例 |
| 11-21 | QUIC 自带拥塞控制和媒体层抢 | 对照 Cubic/NewReno/BBR | 8 s 内 Cubic/NewReno 交付 0 帧，BBR 9 帧 | 后来换成安全网（11-25）；v1 估计器设为默认：3% 随机丢包 PSNR 46.7 对 40.6 dB，等待 52 对 104 ms | README §3.7.x |
| 11-21 | 积压、过时画面 | 在途上限、"编最新一帧"、12 个补清晰帧、FpsGovernor | 留 | 留 | README |
| 11-22 | 帧率恢复太慢 | 按时间恢复（每档 1.5 s），原为 45 帧 | 留 | 留 | README |
| 11-23 | 10% 丢包：11 次冻结、17 个关键帧 | 异或 FEC → 按丢包自适应 → RS 纠删码 | 自适应：3% 丢包冻结 8 → 0，5% 9 → 4。RS：5% 8 → 0、关键帧 10 → 2，10% 7 → 3、画质 37.7 → 42.5 dB，微软 8 Mbps+12% 丢包冻结 27 → 16 | 留 RS | commit b0e3941；README |
| 11-23 | 窄带（400 kbps）10 s 出 0 帧 | 修 3 个根因；做发送节奏器 | 修好；节奏器当实验，默认关 | 节奏器弃（默认关） | README §3.7.x |
| 11-23 | 用户日志：Windows 软件编码 48 ms/帧约 4 fps，可用 5.9 Mbps 只用 0.5 Mbps | 记录为 CPU 受限 | 推动采集和硬件编码路径 | 日期以日志为准 | README |
| 11-24 | Mac VideoToolbox 每帧都出关键帧（Intel Mac 30/30，110 ms/帧） | 低延迟码控 + 攒 0 帧 + Baseline；不再每帧 CompleteFrames | 关键帧 30/30 → 1/30，110 → 10 ms/帧；连续 5 帧意外关键帧则改软件 | 留（"不限 Baseline"软件解码失败，没采用） | commit 10e90b6；commit 823c48f |
| 11-24 | 硬件编码器同步模型 | 改成 WebRTC/FFmpeg 的异步模型 | 留 | 留 | README §3.7.x |
| 11-24 | 发送节奏器默认打开后微软轨迹变差 | 每种倍数都有一项变差（2.5 倍时 ms-09401 冻结 4 → 7） | 改回默认关；三条微软轨迹比原来好（最长等待 3382 → 1519 ms、3404 → 1531 ms，首帧 2148 → 526 ms） | 弃（默认关） | commit e311ecb；`pacer.rs` |
| 11-24 | 小窗口里不必编满分辨率 | VIEW_SIZE 画面区域流 | 窗口 320×180 时收到 320×180 | 留 | commit e311ecb |
| 11-25 | 14 个问题（P1 到 P14）：Mac CPU 缩放 133.8 ms/帧 → 5 fps → 2.3 fps → 估计器降到 100 kbps | 逐条处理 | 见下面各行 | 留 | K-pipeline |
| 11-25 | QUIC BBR 把窗口压到 5 到 11 KB，PROBE_RTT 压到 4 个包 | 窗口改安全网 | tbf 1.5 Mbps：BBR 第 2 秒交 306 发 273，窗口 5 KB；安全网交出 = 发出，窗口 64 到 84 KB | 留 | commit 5f99b3a |
| 11-25 | 采集到显示还有 CPU 逐像素 | Mac/Windows 显卡出 NV12 | 见 1.1 | 留 | commit 5a60aff、b4b7dc2 |
| 11-25 | T2–T4：仿 GCC 的控制器 | 对照 classic | 8 条轨迹冻结 59 对 18，等待 700 对 433 ms，更差 | 弃（当时） | K-pipeline |
| 11-25 | T5 帧顺序 | 帧等参考帧 | 冻结 45 → 18；ms-09235 关键帧 46 → 2 | 留 | K-pipeline |
| 11-25 | T6 一串：每帧 QP、大帧规则、硬件 DataRateLimits、分辨率兜底 | 逐项量 | DataRateLimits：VideoToolbox 不遵守（300 kbps 的关键帧 94786 B）弃；补清晰步长上限：冻结 202 → 145；按细节加权面积 145 → 95；整帧重传 95 → 87；固有丢包 87 → 83 | 前述留，DataRateLimits 弃 | K-pipeline；README |
| 11-25 | T7 起步码率 | 4 Mbps → 1 Mbps | 首帧 935 → 295 ms；去掉半分辨率起步 8 条轨迹全变慢 +26%（弃该试验，保留半分辨率）；起步前预探测 71/254 ms（弃） | 1 Mbps 留 | K-pipeline |
| 11-25 | #26 空闲探测；#45 升分辨率保护；#46 窄带用软件编码 | #45：冻结 61 → 45 | 留；#46 后来在 11-26 去掉 | #46 弃 | README |
| 11-26 | 真实二进制平台 | 建 trace-lab | 冻结 135 → 50，最长等待 1341 → 303 ms，首画面 562 → 191 ms；节奏器 50 对 57 次冻结，默认关 | 留 | commit 0c46e00；README |
| 11-26 | 会话开头画面糊好几秒（用户日志：Mac 2880×1800、Wi-Fi 30 Mbps） | 3 个根因：单次反馈超队列阈值就算拥塞；接收端批量读包测出 Tbps；窄带切软件。改成连续 3 次不断档反馈才算拥塞；起步探测只在首个关键帧证明链路宽时进行；首尾间隔 < 1 ms 不算；去掉窄带切软件 | 大屏 Wi-Fi 码率中位数 100 kbps → 24 Mbps，开头 1.25 s 清晰；窄带 36 次卡顿 78 → 74，最长等待 297 → 302 ms | 留 | commit 31fc400；L-framework §6.4 |
| 11-26 | 轻操作时码率被 Wi-Fi 尖峰打到底（用户日志：17 Mbps 一次降到 100 kbps，画面 6 s 不动） | 发送端没用满码率时排队持续 100 ms 才算拥塞，一次最多降一半 | 仿真 2 s 后最低码率 100 kbps → 16.4 Mbps；36 次卡顿 74 → 75（噪声内） | 留 | commit c08faba；L-framework §6.5 |
| 11-26 | "在途多算用满"（按发送量） | 试做 | 36 次卡顿 75 → 94，退回 | 弃 | commit 12227b9 |
| 11-26 | 144 次基线 | 建立 | 2.09 ± 0.13 次冻结、319 ± 10.5 ms | 留 | L-framework §6.6 |
| 11-26 | 状态机重写第 0 到 3a 步 | wifi-light 最小码率 360 kbps → 19.6 Mbps；RFC 9002 式空洞判断重传在 drop-while-idle 等待 1666 ms | 状态机留，空洞判断弃 | | L-framework §6.6–§6.9；commit c08faba |
| 11-27 | 用户反馈："目前最好的版本，丝滑，基本没模糊" | 整体重设计（Q-redesign）启动：M0、C1/C2、M1、M2、M2b | M2 字节模型没过验收（指针、打字、视频不可靠）；M2b：低 QP 底只看 QP（q ≤ 17 每静止帧 0.5 到 2.9 KB，q ≥ 18 为 14 字节）；分步补清晰比一步多花 7 dB（OpenH264 跳过规则：参考 QP > 26 且差 > 5） | 字节模型弃作闸门 | Q-redesign/README、data-m2、data-m2b |
| 11-27 | fpsfix 第 1 步 | 硬件停滞空闲后误判；Windows 读回被采集锁饿死（190 到 390 ms）；CPU 信号混入等待 | 修 | 留 | Q-redesign（fpsfix） |
| 11-28 | #71：BBR 规则（受应用限制的样本只往上推）、按时长算抖动、降帧率前先到 QP 37 | 144 次配对 | 冻结 2.1 → 1.7，降半次数 4.3 → 1.0，第 5 百分位码率 725 → 1402 kbps（+93%）；重传分片 +19% | 留 | README 11-28；`data/ms-traces-baseline-2026-11-28.md` |
| 11-28 | 4G 假重传 | 手机 78 s 发 2162 个重传请求，重复 0，过期 1975；根因："首个分片后 10 ms"规则对上 16 Mbps 链路上 25 ms 突发 | 未修（NACK 3b，B 阶段） | 未解决 | README 11-28；Q-redesign |
| 11-28 | 竞品对照 | 见第 5 节 | | | bench-competitors-2026-11-28 |
| 11-29 | Quick Sync 开头画面糊：R1 补清晰 12 帧就停（只发 70 到 100 KB，需要 1.2 到 1.4 MB）；R2 编码器按打开时的码率出帧（帧大小 ÷ 打开预算 0.95 到 0.99，7 个会话）；R4 缓冲单位写成 bit；R5 有东西在动就不补清晰；R6 预算按 60 fps 算 | 2a 修复 | 办公室真机：静止起步 34.5 dB 卡住 → 45.2 dB（1 s，0.77 s 完成）；打字 22.8 → 43.2 dB；滚动 7.4 Mbps 仍 QP 41（R6 的影响） | 留 | H-hw-encoder-quality §10–§12 |
| 11-29 | R6 第一版（预算按帧间隔缩，step 4/4b） | 放在分支 `worktree-agent-af9125e0cc82e79a4` | 打字延迟 p95 +34.5 ± 13.7 ms；主会话改方向为"GoogCC + Chrome H264RateController" | 弃该分支，12-04 重做并合入 | commits de89ebd、018b1b3、25696fb、f0196fe、5585944、b0157ee；README |
| 11-29 | 帧期限 100 ms 对 250 ms | 100 ms | 冻结 +0.6 ± 0.3，等待 +53 ± 28 ms | 留 250 ms | `data/deadline-100ms` |
| 11-29 | Windows 采集在切页面时停 1.3 s | 只加了诊断 | 原因没查明 | 未解决 | W-win-capture |
| 11-29 | Mac 解码 | NV12 + IOSurface 硬件解码 | 22–40 → 6.8 ms/帧 | 留 | M-mac-decode |
| 11-29 | A3 人群报告 | 430 个世界 | 跨洋、卡类冻结被绝对延迟定义主导 | 量尺已改（见 2.2） | `data/a3-population` |
| 11-30 | Win→Mac 体验"很完美"；LAN Win→Win：classic-v1 被 TCP 下载打到 100 kbps（12/12） | QP 上限滞回（8/5 Mbps）；两个补丁（送达速率被稀释时上限减半）保留；另两个试了撤回 | 门槛没过 | 决定弃 classic-v1，围绕 GCC 重建（`Z-gcc-rebuild-plan.md`） | Y-1130-findings；Z-gcc-rebuild-plan |
| 11-30 | `core::flow` 骨架 | 建好、审了 14 处问题 | 12-04 放弃并删除 | 弃 | Z-skeleton；Y-1130-skeleton-review |
| 12-04 | 转向：frame-v1 | 见 V1 各节：窗口式到达速率（LAN 12/12 崩，弃）；双方向 ≥ 4 ms 跨度（起步卡住，改只用于降）；NDTC FDACE（8 Mbps 估成 1.9 Mbps，退回）；70% 对 55%/85%/两档；错过的帧（反馈比下一帧早到）LAN 冻结 2.5 → 1.3，等待 665 → 319 ms；2 包帧当下界（退回 ≥ 3）；升分辨率保护 1.5 s → 0.5 s；起步探测 LAN 0/12 → 12/12，探测冻结 8/12 → 0/12 | 默认切换：LAN 复刻第 5 百分位码率 0.1 → 19.1 Mbps，崩溃 12/12 → 0/12，冻结 2.7 → 1.3；144 窄带：冻结 1.5 → 2.1（+0.7 ± 0.3），变清晰阶段 423 → 484 | 留 frame-v1 | V1-framecc §1、§3.1–§3.4 |
| 12-04 | "挤压算测量"变体 | 更准但清晰度更差 | 没合 | 弃 | V1-framecc |
| 12-04 | Version A 编码器（R6、QP 表、补清晰） | 144 配对 | 冻结 2.1 → 1.8，发糊总时间 17.9 → 16.4 s，字节 +9.5%；drop-while-idle PSNR 24.7 → 31.9 dB；滚动发糊 710 → 0 ms | 留 | V1-framecc §5 |
| 12-04 | 一步补清晰变体 C | 冻结 +0.7 ± 0.3，等待 +128 ± 55 ms；ms-02683 最坏 2.3 s 等待 | 没合 | 弃 | V1-framecc §5 |
| 12-04 | 删除 ClassicV1、GccV1、Legacy、GCC 模块、运行时探测、`core::flow` | | | 留（删除） | commit 2026-12-04 |
| 12-05 | 门槛收紧、基线换新、记录器扩充、1.0 真机清单 | 首帧门槛 110/39/113/121 → 70/34/72/76 ms；144 世界基线 `ms144-baseline-2026-12-05.md`：冻结 1.8，第 5 百分位码率 +120 ± 117 kbps | 留 | | `data/ms144-baseline-2026-12-05`；`docs/testing-v1.md` |
| 12-05 | 小画面卡在半分辨率（V1 §3.4）；试"升分辨率判断里扣 RTT" | 冻结 +1.6 ± 0.5 | 没合 | 未解决 | V1-framecc §3.4 |

---

## 4. 失败和放弃的方案

| 方案 | 想解决什么 | 结果数据 | 为什么失败 | 教训 | 来源 |
|---|---|---|---|---|---|
| 块（tile）编码 | 不用视频编码也能清晰 | 1080p 首帧 3.9 MB，10 s 以上才清晰 | 真实桌面上太慢 | 先在真实桌面量；块编码只做对照 | README §0 |
| 固定 4 Mbps 起步 | 首屏快 | 首帧 935 ms（对 1 Mbps 的 295 ms） | 窄带上首帧积压 | 起步码率要保守，再探测 | K-pipeline T7 |
| 发送节奏器默认开 | 平滑发送 | 关 50 次冻结/303 ms，2.5× 开 57/380 ms；ms-09401 冻结 4 → 7 | 真实轨迹每种倍数都有一项变差 | 默认关；frame-v1 自己的 1.25 到 1.75 倍另算 | commit e311ecb；`pacer.rs` |
| 仿 GCC 控制器（11-25 T2–T4） | 业内标准码控 | 8 条轨迹冻结 59 对 18，等待 700 对 433 ms | 当时量尺不对（乱序 17%，见 2.2 的 11-30） | 量尺不对，结论可能错；后来的"GCC 冻结更多"也作废 | K-pipeline；Y-1130-findings |
| 11-30 围绕 GCC 重建 + `core::flow` 骨架 | 修 LAN 崩溃 | 骨架审出 14 处问题 | 12-04 找到更简单的 frame-v1，转向 | 先查清真正根因，再动大工程 | Z-gcc-rebuild-plan；Z-skeleton；Y-1130-skeleton-review |
| 按 500 ms 窗口算送达速率 | 抗抖动 | LAN 复刻崩 12/12 | 窗口稀释送达速率 | 一个信号表示一件事 | V1-framecc §3 |
| CoDel 式 100 ms 队列判断 | 判拥塞 | 轻操作时 17 Mbps → 100 kbps | 零星小包读到 Wi-Fi 省电延迟 | 测量要看样本是否可靠 | L-framework §6.5 |
| 按发送量判"没用满"（在途多算） | 避免误降 | 36 次卡顿 75 → 94 | 变差 | 退回 | commit 12227b9 |
| 去掉半分辨率起步 | 简化 | 8 条轨迹全变慢 +26% | 窄带首屏变慢 | 留着，且先接后断 | K-pipeline T7 |
| 首帧前预探测 | 起步更准 | 71/254 ms | 变差 | 弃 | K-pipeline T7 |
| 每帧按面积定 QP；"小变化 QP 不低于 22" | 变清晰更快 | encfix：982 ms 才清晰 | 数据不支持 | 弃 | H-hw-encoder-quality |
| 硬件 DataRateLimits 限关键帧 | 控制关键帧大小 | 300 kbps 的关键帧 94786 B | VideoToolbox 不遵守 | 靠 QP 自己控 | K-pipeline T6 |
| VideoToolbox 低延迟在 300 kbps | 窄带硬件编码 | 73/90 帧被丢，最小关键帧 48 KB | 低码率下硬件做不到 | 窄带切软件（11-26 又改成硬件优先、只在关键帧发送时间过长才切） | commit 31fc400；V1-framecc §5 |
| RFC 9002 式空洞重传 | 更快重传 | drop-while-idle 等待 1666 ms | 窄带变差 | 退回 | commit c08faba |
| camera 模式 OpenH264 做长期参考 | 静止更省 | 静止码率 3.4 → 4.2 Mbps，冻结更多 | 变差 | 弃 | H-hw-encoder-quality（日期不明） |
| FEC 按平滑丢包算 | 更稳 | ms-05729 冻结 19 → 31 | 平滑后滞后 | 弃，用 max(档位, 3 × 实测) | A-transport |
| 大小估计加修正系数 | 估计更准 | 87 → 113 | 变差 | 弃 | K-pipeline T6 |
| ALR 退避 | 应用受限时少降 | 77 → 101 | 变差 | 弃 | L-framework §6 |
| 帧期限 100 ms | 更低延迟 | 冻结 +0.6 ± 0.3，等待 +53 ± 28 ms（144 配对） | 变差 | 留 250 ms | `data/deadline-100ms` |
| M2/M2b 字节模型当闸门 | 仿真里预测字节 | M2 对指针、打字、视频不可靠；L0 冻结差 ×3.5 到 9 | 对不上 | 只做探索，闸门放 L1 | Q-redesign/data-m2；a1-plan |
| R6 第一版（step 4/4b，分支 `worktree-agent-af9125e0cc82e79a4`） | 预算按帧间隔 | 打字 p95 +34.5 ± 13.7 ms | 主会话改方向 | 12-04 重做合入 | commits de89ebd..b0157ee |
| 窗口式到达速率 / NDTC FDACE / 2 包帧下界 / "挤压算测量" / 一步补清晰变体 C / 升分辨率扣 RTT | frame-v1 里各种改法 | 见 3.2 的 12-04、12-05 行 | 各自变差或崩溃 | 门槛只升不降，数据对不上先查原因 | V1-framecc §3.1、§3.4、§5 |

---

## 5. 和竞品的对比

### 5.1 写明的内容

来源：`bench-competitors-2026-11-28.md`、`B-industry.md`、`industry-lowlatency-hevc-avc444.md`。测法：Mac 被控端 2880×1800，Android 控制端，只凭产品负责人的眼睛，没有仪器。

| 产品 | 写明的情况 | 来源 |
|---|---|---|
| ToDesk | 稳定 30 fps；响应比我们晚几 ms；清晰度比我们低约 3% 到 5%（负责人估计）；11-25 的旧记录：前几分钟断过几次 | bench-competitors-2026-11-28 |
| UU | 改过的 libwebrtc，带 H.265 和 ZeroHertz 屏幕共享开关；爆发后帧率掉到 1 到 3；清晰度最差，比我们低约 10% 到 20%；11-25：2.6 Mbps 约 20 fps，400 到 500 kbps 约 6 到 7 fps | bench-competitors-2026-11-28；B-industry §1.x |
| Parsec | 闭源，FEC/HDR 未核实；4 到 8 ms 是 Parsec 自己 240 fps 测试的厂商说法 | B-industry |
| RustDesk | 整条流可靠传输，粗 AIMD（150 ms 阈值） | B-industry |
| Airhand | 同类技术栈，长期参考帧 + 冒烟测试，空闲时补到无损 | B-industry |

### 5.2 没量过的

- Parsec、ToDesk 在弱网下的表现；Windows 被控端；中继；跨境；高丢包。
- 用仪器测的 SSIM/PSNR；慢动作延迟视频；ToDesk/UU 的码率数字。
- 我们已知的弱点：空闲流量 140 到 300 kbps。
- AVC444、AV1、H.265 推迟到 v1 之后。来源：industry-lowlatency-hevc-avc444。

---

## 6. 还没解决的问题

| 问题 | 数据 | 来源 |
|---|---|---|
| ms-02683 冻结偏多 | 56 到 62 次（窄带） | `data/ms144-baseline-2026-12-05` |
| ms-05729 冻结偏多 | 70 到 78 次（1 Mbps + 20% 丢包） | 同上 |
| 窄带上大变化是估计的 4 到 6 倍 | | V1-framecc §5 |
| 空闲补清晰流量 | 140 到 300 kbps | bench-competitors-2026-11-28 |
| 4G 假重传（NACK 3b） | 78 s 2162 个请求，过期 1975 | README 11-28 |
| 5.2 窄段饥饿（持续队列规则锁相到周期突发） | 换成 QSV 编码耗时形状仍在 | Q-redesign/a3-plan |
| 5G 抖动：每包 1 ms 抖动就让清晰度卡住 | `data/repro-5g-jitter/README` | 同左 |
| 跨洋重传 对 250 ms 帧期限 | 日期不明 | A-transport |
| Windows 采集切页面停 1.3 s | 原因不明，只加了诊断 | W-win-capture |
| Intel Mac 解码零拷贝；Windows 硬件编码零拷贝 | 没做 | M-mac-decode；W-win-capture |
| Windows QSV 持续运动 QP 41 | | H-hw-encoder-quality |
| 小画面卡在半分辨率 | debug 构建 480×272 才暴露，CI 只跑 release | V1-framecc §3.4 |
| debug 构建 e2e 有 3 个场景失败 | | V1-framecc §3.4 |
| LAN 起步探测 | 4/12 种子在前 0.25 s 冻结 209 到 223 ms | V1-framecc §3.3 |
| 长期参考帧（LTR）恢复没做 | | Q-redesign |
| 文字区域指标（QP_text / M3）没做 | | Q-redesign |
| Parsec、ToDesk 没用仪器量过 | | bench-competitors-2026-11-28 |
| AI 网络预估没开始 | | CLAUDE.md；Q-redesign |
| A3 里低可信类型（Starlink、酒店、蜂窝上行、换网） | | `data/a3-population` |
| Wi-Fi 最差 1% 分钟没覆盖 | | Q-redesign/a3-plan |
| L0 字节模型不能当闸门 | | Q-redesign/a1-plan |
| GCC 在 LAN 复刻上的结果从没写进文档 | | V1-framecc §1 |
