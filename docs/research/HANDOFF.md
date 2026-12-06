# 交接：所有进行中的工作和下一步（2026-11-29 02:10 UTC，主会话写）

会话没了也能接上：每一项写了分支、最后的提交、做到哪、下一步。决定和方案的详细内容在各自的文档里，这里只是索引。
分工照 CLAUDE.md：主会话调度、审查、合并、做产品；diskagent 会话做仿真框架；指纹（`crates/e2e/golden/fingerprints.txt`）只由主会话改。

## 0. 现状（2026-12-05 晚）

- `v1` = b39fa71（#107 修复已合，Linux CI 过；144 次无显著退步，PSNR p10 +0.3 dB 显著；大屏 Wi-Fi 过）。
- **测试包候选 `claude/pkg-1205`** = v1 + 显卡纹理编码 + Chrome 编码器移植（NVIDIA 不跳过、SPS 按接收端能力检查）+ 解码测量 + FineTimer + 解码读回 0b。
  - 6644d9d 的 [qsv] 实机：Intel 编码画质和移植前逐项相同；按显卡 MFTEnum2 找到编码器。Android 任务失败是外部 Gradle 插件（paparazzi 2.0.0-alpha05）解析不到，和改动无关。
  - **解码实测（Iris Xe）**：DXVA 确实在用、当次交出不攒帧；但解码 0.9 ms、Lock2D 读回 13.1 ms（2240×1400；1080p 6.7 ms），比纯 CPU 解码还慢。
    Windows 控制端“慢”的根因是读回，不是软解。0b（暂存纹理读回，FFmpeg 做法）已合进 d9d3924，[qsv][win] 在跑：看三条读回路径逐字节一致、读回降到多少。
  - 下一步：实机数据好 → `[mac]` → 合进 v1 → `[pkg]` 打包给产品负责人。
- **解码移植**（`claude/win-decode`，本地提交未推送，已有备份分支 `claude/win-decode-wip`）：步骤 1 DXVA 数据层（57045b4）、步骤 2 解码状态机（7a8bd0a、4fa574d：丢包只请求关键帧、等关键帧不换解码器、consumed 防重复解码、解出就交不攒帧、B 片报错）、0b（793cca2）。
  步骤 3（D3D11 后端 + 和 MfDecoder 逐字节比较）等 0b 数据回来再做。合并时 THIRD_PARTY_NOTICES 有两个 Chromium 节要并成一节；无特性的 cros-codecs 在 macOS/Android 目标没验证过能编。
- **Fable**（`claude/wifi-txop`）：发送闸门仿真（TickGate）、12-05 复刻和对照做完（对照证明闸门是原因）；正在：rebase 到 v1、复刻加到 12 个种子、改码率估计（只有够大的包串能把容量往下拉，和 #107 同一规矩）。
- 待做：仿真测量表加“PSNR 中位数”和“升回原尺寸的时刻”两列；Quick Sync 动起来时只用两成预算（QP 42–43，边缘 PSNR 约 16 dB）是动态清晰度最大的提升空间（#87）；VUI 改写（WebRTC SpsVuiRewriter）实测各编码器码流有没有写重排信息。

## 00. 现状（2026-12-05 傍晚，额度用尽前）

分支（都已推送）：
- `claude/v1-107`（b39fa71）：#107 修复。一个包、发得太快的关键帧只当下限（WebRTC 探测规矩：≥5 包、≥15 ms）；指纹 14 个假编码器场景变（原来卡半分辨率，现在升回原尺寸，冻结 2→2）。
  **待办**：本地 144 次测量（`scripts/bench-ms144.sh`）和大屏 Wi-Fi（`light_activity_on_wifi_keeps_the_rate -- --ignored`）跑完、没退步，再推到 `v1`。
- `claude/chrome-port`（9e900e9）：Chrome MF 编码器移植（gpu_quirks.rs 清单 15 条、按显卡 MFTEnum2、sps.rs 接收端能力检查），Chromium 版本 b620a43。
  **审查结论**：不采用 Chrome 跳过 NVIDIA 的规则（那是 WebRTC 要受约束 Baseline 才有的问题）；实测 OpenH264 0.9.10 对 Main/High（CABAC、8×8、多参考、加权预测）逐字节解对，只有 B 帧不行。所有厂商请求 Base（同移植前）。非 Intel 的场景设置按 Chrome，未上实机。
- `claude/win-decode`（307eba2）：解码测量 `hw_quality/decode_latency`（d3df341，带 [qsv]）+ 移植计划 `docs/research/P-win-d3d11-decoder.md`。步骤 1（DXVA 数据层）有 Sonnet 代理在本地做，可能有未推送提交。
- `claude/wifi-txop`：Fable 的发送闸门仿真、FineTimer、估计修正（本地提交，未推送）。

下一步顺序：
1. v1-107 门槛过 → 推 `v1`（Linux CI）→ `[mac][win]`。
2. mf-texture-v1 + chrome-port + win-decode 的 d3df341 合成一个分支，推一次 `[qsv]`：确认 Intel 编码不变、量解码（是不是真走 DXVA、当次交出比例、读回耗时，按计划第 4 节判据）。
3. 合进 v1，`[pkg]` 打 Windows/Mac 包给产品负责人测（NVIDIA、AMD 由他找机器测；Mac→Win 局域网和公网各一次）。
4. 新发现待做：WebRTC 在发出和收到的关键帧上改写 SPS 的 VUI（`common_video/h264/sps_vui_rewriter.cc`，max_num_reorder_frames=0、max_dec_frame_buffering），
   逼解码器解出就交、不攒帧。我们没做。OpenH264 编码器自己写了；VT、MF、QSV、NVIDIA 的码流有没有要实测（decode_latency 里加一列读 VUI）。
   Chrome 的 H264Decoder 在没有 VUI 时按 DPB 大小推断重排帧数（会晚交帧），D3D11 解码移植的状态机要按“我们的码流无 B 帧”处理。
5. B 帧：Chrome 的 MF 编码器只对 Qualcomm 显式设 BPictureCount=0（crbug 343748806），其余靠低延迟模式；Mac 用 AllowFrameReordering=false（不支持就报错）；D3D12 编码 PPicturePeriod=1。
   我们 MF 显式设 0、VT 设 false。还没有运行时检查 B 片（slice_qp.rs 遇 B 片返回 None），出现就该当硬件失败。

## 000. 现状（2026-12-05 下午，主会话）——恢复从这里开始，下面 §00 是上午的

- **v1 = `2c6c447`**（#107 合成一个提交，指纹已更新）。CI 47495023603 **没过**：真实二进制回环会话停在 640×360，
  不升回 1280×720（`crates/client/tests/binary.rs:168`），是 #107 的回退；`remote::tests` 也有失败，待查。
  线索：起步探测把容量拉到约 29 Mbps，但日志里没有“编码分辨率 500‰ → 1000‰”；半尺寸关键帧只有 0–1 KB、回环 RTT≈0，
  查 `scale.rs` 的 `on_key_delivered` / `affords_full` / `full_transfer_us` / `decide` 在这种情况下为什么不升。修好前 v1 不出包。
- **Windows 显卡直接交编码器（`claude/mf-texture-v1` 3409738）**：CI 47493533710 全过，办公室 QSV 实测准备画面 p50 0.58 ms
  （读回 6.65 ms），准备加编码 10.38 ms（读回 18.33 ms），PSNR 相同。已审查通过，等 v1 绿了 rebase 合进去，`[mac][win]` 后出 `[pkg]`。
- **10 ms 发送闸门**：见 `V1-sendgate.md`。Fable 在 worktree `wifi-txop`（分支 `claude/wifi-txop`）做 `[qsv]` 定位实验
  （`crates/e2e/tests/hw_quality/send_gate.rs`），之后做仿真按拍放行部件和 12-05 复刻场景（默认不开，指纹不变），再改估计算法。
  仿真导出工具备份在远端 `claude/sim-pdsr-wip`（e1be089）。
- **手机控 Mac 98 分 vs Mac 控 Windows 80 分**：对比和修法见 `V1-sendgate.md` §3。下次实测分开测局域网和公网。
- **#111**：运动中静止区域的 QP 被 `refine_floor` 的代价上限卡在 28（滚动前起步粗时），等下次带硬件 QP 的实测再定。
- **Folio（#108）暂停**（产品负责人 12-05：先把核心解决）：WIP 在 `claude/folio-stage0`（8cc18d3），备份 `claude/folio-stage0-save`。
- 远端备份分支：`claude/folio-stage0-save`、`claude/mf-texture-v1-save`、`claude/sim-pdsr-wip`、本分支 `claude/docs-1205`（只有文档）。

## 00. 现状（2026-12-05，主会话，产品负责人额度用完要求保存）——恢复从这里开始

目标不变（12-04 定）：清晰度达标，画面和操作延迟流畅，行业第一；全自动测，额度用到 80% 时出 1.0。界面等非核心先不管。
12-05 实测（Win QSV 2240×1400 被控 → Mac）：不再卡住，操作接近 ToDesk，产品负责人打 80 分，要 95 分：清晰度和流畅度还要提。

**#107 升回原尺寸（分支 `claude/scale-up-107`，基于 v1 2568868）**——待合进 v1：
- 内容：关键帧送达速度达到节奏器速率 50% 以上只当下限、不封顶链路（大屏起步回退的根因，`V1-framecc.md` §3.4 第二轮）；
  显示清晰度（略放大 ≤1.1 倍时 1:1 并对齐物理像素，放大时亮度用 Catmull-Rom，`V1-display.md`、`scripts/display-sharpness.py`）；
  硬件编码的帧记录带上从码流读的片 QP；mac/win 调试构建不跑 e2e 仿真（ci.yml 注释写了原因）。
- 已验：大屏起步 33 s、Wi-Fi 195 s 两项都过；144 次 v3：PSNR p10 +0.3±0.3 dB，其他指标无差异。
- 本地门槛（scratchpad `gate107/`）：clippy 过；fmt 有两处（已 `cargo fmt` 修，随本提交）；覆盖率那次是**磁盘满**编译失败，不是测试失败，要重跑；
  e2e 和指纹录制在跑（`fp107.txt`），scratchpad 没了就重跑：
  `CARGO_TARGET_DIR=$PWD/target PEERDESK_E2E_FINGERPRINTS=<文件> scripts/local-gate.sh <目录>`。
- 下一步：门槛全过 → `sort <指纹文件> > crates/e2e/golden/fingerprints.txt`（提交信息写原因）→ 把 6 个 WIP 合成一个干净提交 → v1 上没任务在跑时推 v1，带 `[mac][win]`。

**#109 实测 12-05 的瓶颈**（数据和分析在对话里，结论如下）：
- 编码串行受限：编码 p50 20.5 ms（读回 7.5 + QSV 12.8），采集间隔 p50 0.8 ms → 先做 GPU 纹理路径，流水线不急。
- 超码率主要是 WIDE_MAX_QP=30 / CAPPED_MAX_UP=3 的取舍；链路估计 35.6% 时间低于 20 Mbps（实际约 30）：抖动路径上容量样本有选择偏差，
  先用真实数据建量尺再改，等硬件 QP 记进记录（#107 已加）。
- GPU 纹理路径（Fable 在做，worktree `mf-texture-v1`，本地分支 `claude/mf-texture-v1` 0c86333 + 未提交改动）：
  备份在远端 `claude/mf-texture-v1-save`（b7dbae3）。下一步：审查、`[qsv]` 自托管机验、出包给产品负责人，和 12-05 数据前后对比。
- 之后：QP 下限、4:4:4、Mac 解码零拷贝。

**#108 Folio：远程桌面专用编码（产品负责人要的颠覆点）**——第 0 阶段（Linux 语料）结果，Fable 在补磁盘满时断掉的几项（web_code、switch x264）：
- 变化像素里文字 + 纯色占 99%+（终端、中文网页、切窗口），web_code 79%；精确解释（复制 + 填充 + 字形命中）占 92–99%，其中 92–96% 是从上一帧复制。
- 字形命中：终端 72–96%，2 倍屏只有 50–60%，中文网页 25–55%。
- 理想码率（停下后 PSNR ≥45 dB），kbps：

  | 场景 | Folio 理想 | x264 | x265 | SVT-AV1 | 比 AV1 |
  |---|---|---|---|---|---|
  | 终端 Agent | 15.8 | 275 | 438 | 107 | 6.8× |
  | 终端滚动 | 40.6 | 1269 | 1553 | 863 | 21× |
  | 终端打字 | 8.3 | 172 | 209 | 149 | 18× |
  | 网页代码 | 141 | 676 | 945 | 380 | 2.7× |
  | 中文网页 | 171 | 909 | 984 | 407 | 2.4× |
  | 切窗口 | 68 | — | 932 | — | 比 x265 13.7× |

- 结论：大头来自无损参考 + 精确复制，不是字形字典；剩下的主要是新字形（中文网页 171 里 108），所以跨会话持久字典、预置字体打的是最大项。
  风险：Mac/Windows 的 ClearType、亚像素定位、小数缩放。
- 代码和结果备份在远端 `claude/folio-stage0-save`（c1dd5c5，`research/folio-stage0/`，不含 1.2 GB 无损语料）。
- 计划：0b Mac/Windows 语料（CI 机器自动录）→ 第 1 阶段终端优先的真实码流原型（量真实比特和 4K60 CPU）→ 第 2 阶段文字层 + 硬件 H.264 画图像，进 e2e 门槛。
  1.0 不等 Folio。已问产品负责人对块编码有没有具体想法（固定块、块缓存、多设备共享），还没答。

**仓库搬家了**：推送时远端提示新地址 `wmkrfjnwvb-svg/PeerDesk`（旧地址还能推）。

## 0. 现状（2026-11-29 05:40 UTC，主会话）——恢复从这里开始

**dev 候选 = 本地分支 `handoff-save`**（3a8f6b9 起）：dev 554c437 + qsv-try（2a 逐帧 QP、250 ms 拼帧时限）+ t2a-flaky（终端 T2a 和三处被控端 bug）
+ mac-tests + mac-decode（NV12 选项，默认关）+ sim-a2 c7c0fdb、1826767（A3、5G、UCC、压力格）+ capture-awake（下面）+ 文件取消修复。
- 已过：fmt、clippy、覆盖率（98.03% 区域 / 99.05% 行，436e3ef）、e2e；指纹原 185 行不变、新增 53 行和 sim-a2 清单逐行一致，已录进 golden（fd9efd9）。
- 推送计划：全部测试过了（磁盘满时失败过一次，在重跑）就推到 dev，先 `[win][pkg]`，过了再 `[mac]`。

**产品负责人 11-29 的反馈：Windows 被控端不如 Mac、手机清楚，切换慢，有一次切页面卡了。** 数据和分析：
- 清晰度：R6，每帧预算按 60 帧算、实际 18–25 帧（`H-hw-encoder-quality.md` §10.1）。修法 2b 的设计在 §13（子代理分支 `worktree-agent-af9125e0cc82e79a4`：
  a1238ff 设计、4fb24af 第 1 步只记不改；第 2、3 步的补丁在主会话 scratchpad 的 step2/、tools/，因磁盘满停下）。Chrome 的 H.264 软件码控也是按实测帧率分预算
  （`media/gpu/h264_rate_controller.cc:643-647`）。
- 采集：切页面 1.3 s 没有新画面、滚动 18–25 帧（`W-win-capture.md`）。已改（capture-awake）：每秒记 DXGI 和合成器（DWM）计数、刷新率；采集期间显示器常亮、
  关进程节能降速、**定时器精度 1 ms**（Chrome `desktop_capture_device.cc:568`；默认 15.6 ms 会把帧间等待拉到 31 ms）。等新包的日志定根因。
- Mac 控制端解码 38–55 ms/帧：Chrome 一律设 `EnableHardwareAcceleratedVideoDecoder=YES`，我们没设（可能在软解）；NV12、零拷贝显示见 `chrome-mac.md`。
  下一步：自托管 Intel Mac（192）上跑解码基准（硬件开关 × BGRA/NV12），按数据定默认。
- 待产品负责人回答：11:48 切的是什么页面；办公室显示器当时开没开。

**Chrome 对照**（产品负责人定：采集、编解码、硬件适配拿不准先看 Chrome，`chrome-reference.md`、`scripts/fetch-chromium-ref.sh`）：
`chrome-windows.md`（AMD 不用逐帧 QP：驱动问题表 449；MF 一组小改；采集单独设备）、`chrome-mac.md`、`chrome-linux.md`（VA-API 没上过真机；Wayland 不支持）。

**diskagent（仿真会话 session_01Nox3vSCDMeL3rE5xk4ew9h）**：在查 5G 逐包抖动下“停下后从不变清晰”的根因（`data/repro-5g-jitter/`），先交根因和方案，批了才交合并请求。

**磁盘**：每个会话的配额约 40 GB，同时编译的不要超过两个；调试目录会越攒越大（一次攒到 12 GB），推送后清掉。

## 0.1 上一个暂停点（2026-11-29 02:10 UTC）（2026-11-29 02:10 UTC，产品负责人额度用完，要求保存）——恢复从这里开始

**最高优先：远端 Windows 画质**（产品负责人：Mac 连公司 Windows 模糊、帧率码率低；“先修这个，最重要”）。
- 证据：Windows 被控端日志和 records（产品负责人发的，A/B：软件 OpenH264 对硬件 Intel Quick Sync）。
  - 硬件：码率目标 10–30 Mbps，Quick Sync 实际只出 0.5–2.9 Mbps（常在 1 Mbps，正是会话起步码率）；补清晰按帧数 12 帧就停（R1）。
  - 疑似根因 R2：运行中改 `AVEncCommonMeanBitRate` 不生效（`set_bitrate` 不看 `SetValue` 的返回，静默失败），编码器停在打开时的码率；
    CI 上 Windows 自带软件 MFT 报所有属性“运行中不可改”。待在代码里定位“用哪个码率打开”并用真机日志证实。
  - R4：`AVEncCommonBufferSize` 单位应为字节，我们传了比特（大 8 倍）。
  - 软件路径：静止能补清，快速切页面糊（我们自己的 QP 控制偏省：预算 18–53 KB/帧只用 9–24 KB），2240×1400 编码 20–60 ms/帧。
  - 另：这条路没丢包，控制端每秒 100–200 个虚假重传请求（B 阶段 NACK 3b）。
- 分支 `hw-quality`：c4fd7b4 = 第 1 步（量尺 `crates/e2e/tests/hw_quality.rs`、`media/src/slice_qp.rs`、`docs/research/H-hw-encoder-quality.md`），
  903bc9c = 第 2a 步 WIP（未完成、未审）。Fable 子代理在做：2a 只动 Windows 硬件路径（refine 按 slice QP 收敛、编码器真用上预算、
  记录每个 `SetValue` 结果、修 R4、每秒写 slice QP/填充/字节比预算）；2b 再改共用 QP 控制（动 e2e 指纹，要 144 次配对）。
  完成后：CI `[win][mac]` → 出 Windows 测试包给产品负责人真机验证（Quick Sync 只能在他公司机器上验）。
- 证据文件在会话 scratchpad（会丢）：恢复时请产品负责人重发，或从 `docs/research/H-hw-encoder-quality.md` 里的统计接着做。

**拼帧时限 250 ms**（sim-a2 的 aad2001）：144 次配对证明 250 比 100 好，产品和仿真共用一个常量；要进下一个测试包。

**其他进行中的分支（都已推送）：**
- `term-t2a`（42d66b0）：桌面终端窗口 T2a 完成（Ctrl+C 0.13–0.41 s，覆盖率 ≥ 99%，截图齐）。
- `t2a-flaky`（bef5121）：dev(f126d52) 合了 T2a 的合并提交 + 排查 WIP。全门槛在覆盖率跑时两个测试失败（终端 cat_100mb 在负载下 10 s 没输出、
  auth 的 frames_delivered），单独跑都过；正在排查是不是真死锁。修好后才能把 T2a 推进 dev，再跑 `[mac]`。
- `mac-tests`（c637db1 WIP）：macOS CI 上 5 个失败（APFS 不允许非 UTF-8 文件名的 3 个测试；reaction 的字块计数；term 的 kill_tree），在修。
- `sim-a2`（diskagent 会话）：A3-4 总体跑完、卡顿指标（扣基础单程）、报告待写；已让它保存后暂停。
- 下一步排队：只开终端的连接 P1–P4（设计在 T-terminal-design.md）；F1b 冲突对话框；剪贴板 C1；U2-b Android 状态；Intel Mac 解码慢（20–39 ms/帧，固定按像素的开销）。

## 1. 已经合进 dev 的（2026-11-28）

| 项 | 提交 | 说明 |
|---|---|---|
| #71 帧率、码率不稳修完 | 7c56f8c（[pkg]，CI 过，安装包给产品负责人测） | `P-fps-bitrate.md` 第 10 节；固定基线 `data/ms-traces-baseline-2026-11-28.md` |
| golden 补 ms-02651 十二行、真实日志节奏测试的调试构建门槛 | 81b5bfb（CI 过） | |
| 账户和订阅调研 | f14bfbf | `O-accounts-research.md`；胶水代码定 Cloudflare Workers + Rust |
| 第一阶段计划（付钱和留存，P1–P10，含 1.1 同账户免密） | 0330976、705ef55 | `O-phase1-plan.md` |
| 补齐标配的优先计划（S1–S8、G1–G4）和 S1 连入确认的设计 | 98f68ce、8d3bf8c | `O-standard-plan.md` |
| 调研：同类产品周边功能、Agent 远程操作（Jump）、隐私屏和虚拟显示器 | a4fabad、bef2823、c2e8b80 | `reports/PeerDesk 同类产品周边功能对照.md`、`industry-agent-remote-control.md`、`industry-privacy-virtual-display.md` |
| CLAUDE.md：常规决定主会话自己定；Mac 版官网分发不上 Mac App Store；Windows 虚拟显示器驱动走 attestation 签名 | 05ede3c | |

## 2. 进行中

### 2.1 Android 控制端（主会话）——**已合进 dev**（57b9fc2，后续 ab79991：中文输入、手机诊断日志、截图测试）

- 方案和进度：`R-android.md`（第 7 节进度表，真机反馈和根因都写在里面）。
- 合进 dev 的：`peerdesk-net::viewer`（桌面和手机共用的访问驱动）、OpenH264 可选、`crates/mobile`（会话、手势状态机、按键映射、MediaCodec 解到 Surface、JNI）、
  `android/` Kotlin + Compose 界面（连接页、会话页、虚拟鼠标、点击水波、软键盘让位、会话全屏、返回键按两次、手势记录导出）、CI 的 `android` 任务（`[android]` 标记）。
- 真机记录回放（`crates/mobile/tests/trace_replay.rs`，两份产品负责人的记录）：滚动 25 次、捏合 26 次全对；修过的根因：系统取消只带一根手指时卡死、
  两指上下叠着滚动时一根比另一根早动 40 多毫秒被当成捏合。
- 合并的 CI 带 `[mac]`（桌面控制端改用共用驱动、OpenH264 改可选，先在 macOS 上验证），过了再推一次 `[win]`。
- 下一步：等产品负责人测 4d3f302 的 APK；诊断页（首帧、解码耗时、帧率、冻结）、切后台不断开；iOS 以后。
- 构建：`source scripts/android-env.sh`；SDK 在 `~/android-sdk`（`scripts/android-setup.sh` 装，许可协议产品负责人已同意）。新容器要重新装。

### 2.2 仿真框架 A2-4（diskagent 会话）——分支 `sim-a2`

- **A2-4a（多会话共享瓶颈）和 A2-4b（NR-BPDV 抖动、TCP SACK）已审过、合进 dev**（本次合并，sim-a2 38fa76c）。golden：带 TCP 交叉流的 3 行改了、A2-4a 新增 `zero` 一行（154 行）。
  - A2-4a 审出的 `Shared::pop` 提前送达已修（断言又抓到同函数第二个洞，一起修）。
  - SACK 让量尺更接近真实，带长 TCP、A 家上传丢尾的场景变差（最长等待 410→790、657→988 ms）：是产品问题（和 TCP 抢带宽，B 阶段），不是仿真的错。
  - 两条同 RTT 的 TCP 收敛到 0.9995–1.0005：丢尾同步丢包，比真实规整；A3 给交叉流随机的开始时刻和确认抖动。
- A2-4c（RFC 8867 用例，360p 主报告 + 720p 5.1 补充表）在跑 12 个种子。11-28 的发现：
  - 720p udp-50 宽段偏低是内容上限（1002 kbps），按“稳定÷min(公平, 上限)”是 0.91。
  - **5.2 窄段一路被饿死的机制**：不是重传，是“常驻队列”规则（没用满码率时，100 ms 窗口里排队读数的最小值 > 12 ms 就降）
    在另一路的周期性突发上锁相采样：大流每帧在 2 Mbps 上要排约 19 ms，小流每帧一个包总落在同一位置，把别人的突发当成常驻队列。
    udp（4 Mbps，突发约 9.5 ms，低于门限）不饿死。已登记进已知产品问题和 a3-plan §11，不改算法。
  - 是不是仿真假象要先修量尺：仿真里编码耗时为 0、帧严格按时钟出发。diskagent 在加“帧出发时刻”层（逐帧编码耗时分布，默认关、指纹不变），
    再扫相位；另加“我们 + 30 fps 周期突发的视频通话流”用例（同一机制更常见的形态）。真机逐帧数据从被控端 `records/*.pdsr` 来（默认开）。
- B 阶段“帧大小和重传时机按链路送一帧要多久缩放”有三个验收场景：5.1 窄段低利用率、4G 虚假重传、5.2 窄段饿死；两条规则（NACK 定时、常驻队列门限）都要看。

### 2.3 账户设备表（主会话）——分支 `devices-s1`，最后 4acff3a

- `devices` 分支 rebase 到 dev 之后推成了新分支 `devices-s1`（原来的 `devices` 不能强推）。S0、S1a–S1d，测试和 lint 都过。
- 下一步：O-phase1-plan P1 的两处改动——账户号改成 16 字节（老的 8 字节补零，UUID 第 9 字节是变体位、不会重号；令牌、账本、中继票、心跳的兼容做法见本次会话的设计：老账户号仍写 16 位十六进制）；入表令牌改成绑定账户、默认一次性、1 小时。然后合进 dev。

### 2.4 终端、文件、界面的打磨（主会话，2026-11-28 产品负责人提）

- 计划和标准：`N-terminal-files-ui-plan.md`（文件像 Windows 资源管理器、终端到 iTerm2 一档、界面照国外最好的做各种状态；文件和拷贝合成一个传输引擎；观看模式以后加；不做帧率设置）。
- 调研：`industry-terminal.md`、`industry-file-manager.md`（带我们代码缺口的行号）、`industry-ui-reference.md`、`industry-lowlatency-hevc-avc444.md`（编解码，v1 之后）。
- 审查：`U1-review-desktop.md`、`U1-review-android.md`（问题表按严重度、验收各 8 条）。
- 截图：桌面端按 CI 的 gui-screenshot 在 Xvfb 下跑；Android 用 `android/screenshots.sh`（Paparazzi，256 张，PNG 不进仓库）。
- **11-28 晚合进 dev（本地全门槛过：覆盖率 99.03%、e2e 全过、185 行指纹逐字节不变）**：F1 文件传输、U2-a 默认官方服务器和结构化失败原因、
  T1a/T1b 终端被控端和协议（`crates/term`，能力位 TERMINAL=13、FILE_CONFLICT=14，有“能力位互不重叠”的测试）、A2-4c 仿真。
  覆盖率余量很薄（99.03%），新代码要带足测试。
- U2-a 留下的：初次登记失败不自动重试；“只在局域网用、不连服务器”的选项没了（以后在“高级”里单独加）；会员令牌暂放“高级”，账户做好后挪；
  **官方服务器没核对证书指纹**（上线前要固定，向产品负责人要服务器启动时打印的指纹）。
- 第一次 `[win]` 跑出的 Windows 问题，已修并在 Windows CI 上全过（分支 `win-fixes`，03644d4）：
  - 终端：portable-pty 0.9 建 ConPTY 时带 `PSEUDOCONSOLE_INHERIT_CURSOR`，启动先发 `ESC[6n` 等回答；ConPTY 的输出管道在子进程退出后不 EOF，
    只有 `ClosePseudoConsole`（丢掉 master）才关。改成按进程句柄判断退出（`crates/term/src/exit.rs` 状态机，静默 200 ms 后释放 PTY）。
  - 下载取消在 Windows 上 1.39 s（门槛 1 s）：接收方原来只在 select 里偶尔看到取消标志，改成每次读和每条消息前直接看；加了各阶段计时（`Progress::mark`）。
    这次 Windows 上过了，只跑了一次；再出现时看计时定位。
- 终端 T2a（桌面终端窗口，Opus 子代理，分支 `term-t2a`）进行中：Ack 改成“解析完才确认”、不开画面的纯终端连接、`Refused` 带代码、帧时间重测、覆盖率、截图。
  之后 T2b（连字、真斜体、平滑滚动、搜索、点链接、Option 当 Meta、OSC 52 提示、配色字体设置）。
- **（以下是合并前的记录）进行中**：
  - U2-a（子代理，分支 `ui-u2a`）——默认官方服务器（桌面和手机）、结构化的失败原因（核心给原因代码，两端翻成原因加办法，英文原样进“详情”，文件传输失败不再是调试输出）。
  - F1（子代理，分支 `files-f1`，4088a02 已审）：冲突（`Exists`/`Resolve`，替换、跳过、都保留 `a (2).txt`，默认不静默覆盖）、取消（`Cancel`，两端 0.15 s 内返回、删 `.part`）、
    符号链接不跟随、坏名字只拒绝那一个、失败带原因和办法（`F1-file-errors.md`），能力位 `FILE_CONFLICT`（第 14 位），老对端字节不变。
    在补：下载时被控端跳过的项传到控制端（`Skipped`）、不区分大小写的系统上同名自动改名、客户端 crate 编译和 lint。合并顺序：U2-a → F1 → 跑一次全门槛。之后 F1b 冲突对话框和结果文案。
  - T1（子代理，分支 `term-t1a`）：设计 `T-terminal-design.md`。T1a（`crates/term`：协议、快照和逐格标准答案、环形缓冲、背压状态机、会话表，覆盖率 99.59%）已审；
    T1b 在做（PTY 胶水、被控端流处理、权限默认关、审计日志、Ack、控制端接口、重连和 100 MB 测试）。T1a、T1b 一起合进 dev。之后 T2a/T2b 桌面终端控件（Opus）。
- 剪贴板重做分 C1（跨平台按需取，修“一复制就卡”）、C2（系统延迟提供）、C3（Windows 文件流式），见 N 计划“文件和拷贝是一件事”。在 F1 之后。
- 接下来：U2-b Android 状态（连接中步骤、重连压暗加横幅、三格信号、横屏自动隐藏、配色和对比度、手势提示）；U2-c 桌面“状态截图台”和修。
- 磁盘：三个子代理同时编时只剩几百 MB（一次全工作区覆盖率要 9 GB）。规矩：大构建前 `df` ≥ 8 GB；测试要自己删临时目录（不少老测试不删，`/tmp/peerdesk-*` 会攒上万个）。

## 3. 排队（按 `O-standard-plan.md` 的顺序）

1. Android 真机反馈继续（2.1），诊断页、切后台不断开。
2. S1 连入确认（设计已定，见 `O-standard-plan.md` 2.1）。
3. S2 多显示器、S3 Mac 和 Linux 无人值守、S6 唤醒和重启连回、S7 会话内开关、S8 文件权限（S7、S8 可以派 Sonnet）。
4. 账户线 P1–P3b（本地用自己生成的密钥测，不等 Supabase）。
5. Agent 功能 G1–G4（工具分层草案在 `industry-agent-remote-control.md`）。
6. 隐私屏、虚拟显示器（做法在 `industry-privacy-virtual-display.md`；Mac 虚拟屏要无显示器的 Mac mini 实测）。
7. “停下后没变清晰”在微软轨迹上很普遍（11-28 基线 144 次里 111 次）：和 #79 补清晰策略一起查。
   真机：静止时补清晰的小帧让闲着也有 140–300 kbps（中继成本），小变化只补变化的那块（bench-competitors 第 2 节）。
8. 打字的“操作到画面”量尺（分支 `reaction`，Fable 在做第 1 步）；4G 虚假重传（NACK 3b，B 阶段第一步，bench-competitors 第 4 节）。

## 4. 推到云端的其他分支（没合进 dev，保存着）

`worktree-agent-a5dace8a1cc798296`（电影模式音画同步）、`worktree-agent-aa350fb390850f11b`（剪贴板按需取）、
`worktree-agent-a8b1b3f174e8aa283`、`worktree-agent-a9615c6713cd1d397`、`a2-cross`（已合）、`tray`、`panel`、`rate2`（已合）、
`presence`（在线状态轮询，不合并，换成订阅）、`music-mode`、`ui-redesign`、`ui-stage3`。

## 4.5 对标实测

`bench-competitors-2026-11-28.md`：ToDesk、UU 远程（响应、帧率、画质），4G 虚假重传的两端日志和根因，以后怎么量。

## 5. 要产品负责人办的（不急，到了再准备）

- Lumos5G 数据集的下载账号（A3 的 5G 类型要用；没有之前 5G 用合成轨迹，标“可信度低”）。

- 真机测（11-28 已发 ab79991 的 Windows、Mac 安装包）：两台 Windows 局域网互连，和 ToDesk、UU 同样操作对比；
  每台打包发回 `%APPDATA%\PeerDesk\logs` 和 `%APPDATA%\PeerDesk\records`（逐帧记录，校准仿真的帧出发时刻）；Mac 是 `~/.config/peerdesk/` 下同名目录。
- 以后：Supabase 测试项目、Stripe 沙盒、发信服务（账户线 P2、P8）；苹果开发者账号和 Mac（iOS、Mac 公证）；
  微软 Partner Center 和 EV 代码签名证书（Windows 虚拟显示器驱动）；无显示器的 Mac mini（虚拟屏实测）。
