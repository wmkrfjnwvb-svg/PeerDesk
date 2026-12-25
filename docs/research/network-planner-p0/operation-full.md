# 全链路复核与取图耗时

接续 [工作线程复核](operation-workers.md) 与 `d50dbb9`。操作在 RTT 35–45 ms 每轮 P95 ≤60 ms。另核对全量每一条的源变、采集到显示、画质和冻结。W18 的显示亮度 PSNR P10 基线 43.093155 dB。逐场保留原有更高的质量要求，另列低于 43 dB 的条目。不得把一条链路的目标或结果套给另一条，也不从计时中减去网络、应用或线程等待。

## 取图定位

[readstage 的 72 次原始分段](evidence/t20-read.csv)使用 input-trace 才启用的线程 CPU 与缺页计数。Linux 受控端用合成桌面绘制与读出 640×360 RGB。逐笔先相加再取最近秩，以下各行只用于定位，不是可替代验收的计时方式。

| 累计纳入的阶段 | P95 ms | 超过 60 ms 的笔数 |
| --- | ---: | ---: |
| 上行、模拟应用重绘等待、回传 | 59.108 | 3 |
| 再计取图 | 62.185 | 8 |
| 再计编解码 | 62.305 | 8 |
| 完整输入到首图 | 63.313 | 9 |

取图单段 P95 3.356 ms，线程 CPU P95 也是 3.356 ms。20 次超过 1 ms，6 次出现次缺页。最大 6.810 ms 中线程 CPU 占 6.699 ms。编码和解码单段 P95 为 0.224 和 0.939 ms。#38 单上行 68.472 ms，全程 111.682 ms。#61 上行 42.270 ms。此处取图包含生成合成画面，不能解释为 Mac 采集 API 开销。时间戳和测试图保持原样。

## 编译配置对照

[逐次结果](evidence/t20-pixels.csv)与[逐轮结果](evidence/t20-runs.csv)都保留失败场。仍为 B A A B B A，原网络定时器，两端设置 PEERDESK_LOSSLESS_INPUT=1，按协商分组。仅构建 office_latency 测试程序，不打安装包。原始日志在 /workspace/p8/{packaged,compute,readstage}。

- packaged 使用 `cargo test --release --locked -p peerdesk-net --test office_latency --no-run`，原配置。前两轮 A / B 的 P95 为 93.231 / 67.818 和 74.699 / 59.732 ms。最大间隔分别为 202.533 / 228.813 和 246.477 / 190.554 ms。第三轮 B 的 #25 与 #26 只隔 1.577 ms 发出并出现倒序，中止。B 每幅达到测量上限 99 dB 也不能补偿倒序或间隔增加。
- compute 仅额外设置 `--config 'profile.release.package.peerdesk-core.opt-level=3' --config 'profile.release.package.peerdesk-net.opt-level=3'`。合计 66.922 / 62.339 ms，B 的三轮 P95 分别是 62.339、60.098、63.249 ms。第 2、3 轮最大间隔增加 3.318 和 6.784 ms，第 3 轮出现一次超过 200 ms 的间隔。拒绝调整发布配置。

## 验证方法

`scripts/latency_ab.py` 仅对完整会话导出 60 ms 内比例、超线笔数、P95 判定以及与其他输入共用显示帧的笔数。旧版无 le60 汇总时仍核验既有字段。新汇总与明细冲突则标 partial。共帧输入只能用作定位，需按实际画面判断。input_stages.py 对原日志导出与此前一致。分析脚本 3 项、研究目录 8 项测试、Rust 格式和带 input-trace 的 office_latency 严格 Clippy 通过。

全量使用 [上一轮桌面索引](evidence/t10-paired.csv.gz)和单列的[布里斯班派生记录](evidence/t10-by-sa/paired.csv)。gate60.py 检查 5,527 条目、5,517 个独立世界的输入、二进制和帧与阶段摘要。静态无后续变化、源存在变化但没有响应、无画面分别统计。全量期间首个差异已在[异步换窗](operation-workers.md#异步换窗)单场复核。下一步保留该失败，用一套固定程序跑完并比对全部结果和九组多流报告。

## 把传播下限和实测分开

[基线核对](evidence/t20-propagation-before.csv)用 [propagation.py](propagation.py) 将 5,527 个条目的世界文件逐个和索引 SHA-256 配对。只统计传播下限。布局 1 采用双向对称链路的所有时间片中最小固定值，包含断网片。布局 2 只在双向各五段齐全、传播固定、无路由切换或参数更新时按方向求和。其余 70 个条目不推断。代码对应 [Net::set_link](../../../crates/core/src/sim.rs)、[路径噪声](../../../crates/core/src/path/dir.rs)。校验各条的采集和源变 P95 均不小于该方向的下限，未从任何实测值中减去传播。

- 4,488 条仅传播往返已超过 60 ms，其中 4,291 条主机到控制端单向已超过 60 ms。需要输入到达对端才能生成的画面没有办法在这个目标内返回。其余条目不据此推断合格。
- 26 条的最低传播往返在 35–45 ms 之间，其中 13 条有源变到显示 P95，6 条超过 60 ms。动态链路的最低传播时间不能等同于测得的 RTT。即使源变计时很短，也不能视为完成真实操作验收。
- A3 的 37 个世界主机到控制端单向传播已超过 200 ms。它们合计记录 2,204 次冻结。传播本身就长，不能用这组事件的总数证明调度失误，也没有剔除这些事件。需分开检查超出传播之外的等待、交付和画质。

用法为 `python3 -B propagation.py /workspace/p3/survey /workspace/p3/history /workspace/p3/population evidence/t10-paired.csv.gz`。新增不对称双向、时变链接、缺段、阈值测试。研究目录 10 项通过。

## 多流复验和远端检查

[原多流基线](evidence/t10-rfc-trial.md.gz)与[本轮多流输出](evidence/t20-rfc.md.gz)逐组核验。沿用[第 10 轮命令](ocean.md#多流与网络抽样)，相同种子 1、640×360、原时长，逐组运行 `rfc8867 --seeds 1 --jobs 1 --only 组名 --out 文件`。仅跳过标题里记录本机耗时的首行，[9 组共 16 项](evidence/t20-rfc.csv)正文逐字相同。两轮二进制分别生成的[网络类型抽样](evidence/t10-nettype.md)按原文件对比相同。当前程序 SHA-256 分别为 `68e7a396f87a024399344dd728c85cbf1cde781ab435ae6705ee74a2ae94e1ab` 和 `d3970b2d019b7d7fd8627c68e63f236451f9e6aed82182da57d2e53a0c59a124`。这些结果只验证报告一致性。

[31fde3c CI](https://github.com/wmkrfjnwvb-svg/PeerDesk/actions/runs/51763047894) Windows 与三个系统的 platform live 通过。Linux 行覆盖率 97.87%（119,081 行中 2,531 行未覆盖）低于原 99%。e2e 仍有 ms-02560 冻结和最长等待均值失败、慢软件和零耗时 WAN 模糊期 2360.184 和 1043.929 ms，均远超 500 ms。

[Mac peer_stage](https://github.com/wmkrfjnwvb-svg/PeerDesk/actions/runs/51763047894/job/160022890028) 4 过 5 败。三场静止余量低于原 200 ms，另两场打开接收反馈时 21 ms / 40 ms 解码压力只交付 29/84、28/70 帧，排队 P95 530.634 / 1309.268 ms。此前也见同类错误。仅凭尾数不能判断是停手后仍开编、首次排队过晚、丢帧还是清空不足。

新增仅在 peer_stage 会话结束后解析已有追踪和录制的逐帧表。发送计数与收端帧号分别保留，时间按各自时钟，不能直接相减。没有调整压力、会话、调度或门槛。格式、严格 Clippy 和 Linux 的 9 项 peer_stage 通过，见 /workspace/p8/peer-verify.log。开启反馈的 21 / 40 ms 两场分别交付 102/102、48/48 帧，排队 P95 14.918、143.139 ms。下一步复核原生 Mac 失败场的首处分歧，等待全部桌面结果后验证原始和归档索引。

## Mac 压力场首帧与后续积压

[025ea7c 的 Mac 测试](https://github.com/wmkrfjnwvb-svg/PeerDesk/actions/runs/51767002604/job/160035239001)的[逐帧记录](evidence/t21-mac-queue.csv)按录制顺序保留。40 ms 压力、反馈开启时，第 1 幅只排队 21 µs，服务已耗 166.400 ms。接着三幅排队 97.873、196.937、372.509 ms，第 4 幅后下一个交付是 #22。共 18/78 幅。21 ms 压力下第 3 幅服务 170.630 ms，下一幅排队 156.111 ms，仅交付 30/70。静止开启反馈时第 17 次发送计数在 782.542 ms，末次解码后仅余 28.813 ms。时钟按各端记录，发送计数不作收端帧号。

[同轮 Windows](https://github.com/wmkrfjnwvb-svg/PeerDesk/actions/runs/51767002604/job/160035238874)静止场 9/9 交付但末次排队不足测试要求的 1 ms，终端中断另有超时。硬件质量诊断在 Windows 纹理分支构建 Out 时漏填了 timing 和 call_wall_us，本次与普通入口一致，绕 encode_frame 取墙钟和编码器报告。Windows GNU 目标 `cargo check --locked -p peerdesk-e2e --test hw_quality --target x86_64-pc-windows-gnu` 通过，保留已有 clipsync 警告。未测真实显卡。Linux 覆盖率和 e2e 仍失败。

新增仅在测试中把服务拆为显式休眠实耗与 H264 解码调用，两段均按同线程墙钟。独立增加双方显式协商 B 的 40 ms 压力场，沿用原时限、队列门槛与全交付要求。未调低任何原场压力。Linux `peer_stage` 10 项、严格 Clippy 和格式通过，日志 /workspace/p8/split-peer-verify.log。协商 B 在 40 ms 压力下 50/50，排队 P95 173.992 ms，原开启反馈场 49/49，167.720 ms。只测保留参考链，不能用它们验收 60 ms 操作。下一步核对 Mac 实际线程等待和解码拆分，复核桌面全量索引。

## 桌面全量完成，未通过

与 [第 10 轮](ocean.md)的固定策略对照，所有结果来自当前分支的同一仿真程序，SHA-256 为 `ccfe8a757e9f0e9787945e341b24a5c25deab1eb621f8970f8bd011654cc67ac`。自 `43462b5` 的测试批次起未替换程序。该测试使用原 H.264 模拟路径，不覆盖实机系统调度、双端协商的实验单包协议或物理显示。用同一已固定策略跑全量复核基线，未把单场失利的候选推开。没有剔除零容量、超高 RTT、换窗和静态场。

[逐场变更与 60 ms 判定](evidence/t20-suite.csv) · [按变化汇总](evidence/t20-measures.csv) · [逐条索引](evidence/t20-paired.csv.gz) · [布里斯班](evidence/t20-by-sa/paired.csv)及[许可](evidence/t20-by-sa/NOTICE.md) · [A3 全部冻结](evidence/t20-a3.csv.gz)

| 项目 | 基线 | 复跑 |
|---|---:|---:|
| 条目 / 唯一世界 | 5,527 / 5,517 | 5,527 / 5,517 |
| 变化 / 已响应 / 未响应 | 367,420 / 366,101 / 1,319 | 367,420 / 366,101 / 1,319 |
| 冻结事件 | 4,417 | 4,417 |
| A3 冻结事件 / 跨洋部分 | 4,033 / 2,472 | 4,033 / 2,472 |
| 采集至显示 P95 超 60 ms | 5,300 / 5,526 | 5,300 / 5,526 |
| 源变至显示 P95 超 60 ms | 684 / 838 | 684 / 838 |
| 显示亮度 PSNR P10 低于 43 dB | 5,290 / 5,526 | 5,290 / 5,526 |
| W18 P10 / P50 dB | 43.093155 / 47.328292 | 43.093155 / 47.328292 |
| W18 冻结 / 变化 P95 | 0 / 42.635 ms | 0 / 42.635 ms |

统计按条目，保留相同世界在不同分组中的别名。4,688 条无后续源变可计，A3 的 `380cecc2c138e586` 下行出口为零，481 个变化全部未交付。以上两类没有源变 P95。全量 430,530 幅可配对采集未丢失、未降质，发送量均为 5,186,690,913 字节。W18 的 2,431 幅完全相同。不能把保住原画质记成所有场景都达到 43 dB。

5,526 条帧表和阶段表逐字相同，唯一差异是 `user/cd192d2ff9fc7564` 的第 2 幅由 733.451 变成 736.652 ms。第一幅均为 256.907 ms。最大间隔从 476.544 增为 479.745 ms，冻结数未变。此处异步解码计入实耗，详见[交替试验](operation-workers.md#异步换窗)。以首次全量结果为准，未换用其他轮次。逐条程序和汇总判定返回 2，完整验收失败。

A3 的 430 个世界全部与第 10 轮一致。早期 4,035 到 4,033 的减少发生在第 10 轮，本轮没有新增改善。按 22 个阶段逐次重建 4,033 条冻结计数，共 3,900 个不同的世界和等待起点组合。阶段末计入 138 次，另外 580 次到采集已超过 200 ms，剩余中 2,612 次采集后用时超过 200 ms，703 次为前后相加才超线。分类按先到达的门槛归一次，保留事件原数。跨洋仍有 2,472 次，其中 2,204 次所在路径单向传播已超过 200 ms。重算[传播统计](evidence/t20-propagation-before.csv)与基线逐字相同。

从仓库根目录使用[原输入](full.md)与前轮的已校验帧表重跑。全量没有加快时间或缩短场景。复算时省略 --binary 使用已落盘的帧和阶段，按摘要逐份核对。

```sh
d=docs/research/network-planner-p0
python3 -B "$d/replay_suite.py" /workspace/p3/survey /workspace/p8/full \
  --history /workspace/p3/history --population /workspace/p3/population \
  --before /workspace/p4/t4 --binary /workspace/p8/sim \
  --policy scroll,anticipate,next,small-tail,bridge,spacing --jobs 4 --shuffle
python3 -B "$d/suite_summary.py" /workspace/p4/t4 /workspace/p8/full /tmp/measures.csv
python3 -B "$d/a3_waits.py" /workspace/p3/population /workspace/p8/full /tmp/a3.csv
python3 -B "$d/gate60.py" "$d/evidence/t10-paired.csv.gz" "$d/evidence/t20-paired.csv.gz"
```

## 空载独立复跑

全量结束后，确认 `/workspace/p5/t19` 与 followup 二进制哈希相同。两组各用原定时器交替运行 B A A B B A，开关由协商决定，双方启用实验能力。final_default 无绑核和额外的内存分配参数。final_affinity 使用与 followup 相同的诊断环境。[逐轮结果](evidence/t21-runs.csv)与[逐笔数据](evidence/t21-pixels.csv)保留所有轮次。

| 环境 | 合计 A → B 的 P95 ms | B 各轮 P95 ms | B 超 60 ms | 比 A 最大间隔更长的轮次 |
|---|---:|---|---:|---|
| 默认进程 | 69.298 → 62.513 | 60.106、65.697、60.247 | 18 / 216 | 2、3 |
| 限定 CPU 与分配器 | 68.218 → 61.820 | 61.808、62.232、61.820 | 28 / 216 | 3 |

默认进程 B 的操作中位数为 53.449 ms，RTT 42.483–42.740 ms。两组每轮均交付 76 幅，均无坏帧、过期、操作缺漏或倒序，B 组逐幅不降质。但默认进程第 3 轮最大首图间隔增加 21.498 ms。两组门槛都返回 2。不能以平均改善代替逐轮、逐项达标，实验能力继续默认关闭。

## 独立复算与 A3 关键帧

全量合并源变化的 P50 / P95 仍为 57.807 / 287.359 ms，A3 仍为 68.105 / 403.189 ms。再次从逐帧和阶段文件复算，5,527 条索引与首轮逐字相同。gate60.py 比较原始与归档数据的输出也逐字相同。suite_summary.py 原只接受未配对的 all-scores.csv。前次本身是配对试验，新增对 all-paired.csv 当前结果列的支持，检查基线程序、重复条目与原有帧表摘要，拒绝把更早历史当作基线。

在 `d0d6c5f5947fd5ed` 复验开编机会、逐帧、到达、节奏器四个表和前次相同后，针对有冻结的全部 337 个世界，用相同策略的 trace（SHA256 `bd3a15f407239e61342319b8a635fb1a7bbe8007cc8237d19e95f4a31bf60d16`）运行 `--temporal --departures --encode 世界文件 输出目录`。与桌面仿真逐个核对实显帧号、采集时刻、显示时刻和亮度 PSNR，149,811 幅一致。

[额外分段](evidence/t21-a3-stages.csv.gz)由 `python3 -B a3_stages.py evidence/t20-a3.csv.gz /workspace/p8/full /workspace/p8/parts-a3` 导出。逐条核对世界、阶段、起点和响应帧号。考虑最终显示前可能已有首次尝试。580 条到成功响应帧的采集时刻超过 200 ms，其中 418 条有之前已发布但未显示的帧。真正到第一幅已发布画面的采集就超过 200 ms 的有 180 条，18 条与前述 418 条重叠。这 180 条共 69 个世界，142 条在跨洋路径，每一次可见的开编检查都是 key_pending。未显示不能直接定性为丢包。阶段末计入的 138 条没有响应帧，不补零，不做因果拆分。

例如 `333933ddb4e253db`，#2 在 666.660 ms 采集，757.603 ms 已显示。确认在 760 ms 产生，1,339.392 ms 才处理。打字源变发生在 1,066.656 ms。#2 在 1,333.320 ms 按超时结算，#3 同时采集，为新的关键帧，1,432.065 ms 才显示。不能在发送端提前假定 #2 成功。下一步分别核对确认晚到、超时和仍未显示的数量，再考虑保护参考链的单场实验。

## 休眠与实际解码

[9337822 的 Mac 检查](https://github.com/wmkrfjnwvb-svg/PeerDesk/actions/runs/51770778154/job/160047389237) 10 项中 6 项未过，包含新增的协商 B。对失败输出拆分得到[207 次调用](evidence/t21-mac-service.csv)，共 8 场含对照组。B 的首幅休眠 190.204 ms，之后解码调用 0.836 ms。整场休眠 P95 190.204 ms、实际解码 P95 1.670 ms，发 78 幅交付 30 幅。未协商的 40 ms 压力打开反馈时，休眠 P95 184.100 ms、解码 P95 1.489 ms，发 51 幅交付 31 幅。所有记录中 H264 调用最长 3.281 ms。原来把休眠和解码合成服务时长无法定位。该测试有显式休眠，生产解码器不含这段压力，不能据此证明实机慢因。Windows 及三平台 live 通过，Linux 覆盖率与 e2e 仍失败。

仅为控制压力的模拟精度，在 Mac 压力测试及协商 B 的独立对照中，由原会话定时器通知解码工作线程。按同一个单调时钟整段占用线程，早醒补足，逐次断言 21 / 40 ms 的下限。原超时、交付、参考链、队列阈值和测量时钟不变。不改产品线程，也不把测试精度改善算作操作优化。Linux 10 项、严格 Clippy 和格式通过。新增 B 场交付 47/47，排队 P95 101.209 ms。本轮归档后待远端验证。研究目录 13 项与实机日志分析 3 项测试通过。
