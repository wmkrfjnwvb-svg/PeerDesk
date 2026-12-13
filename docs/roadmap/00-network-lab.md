# H.264 网络实验记录

2026-12-13。开发入口 `codex/h264-lab`，对照 `v1-codex@7ebd23e5`。只测软件 H.264 和网络。启动、传输、恢复、显示各自保留对照，不改原世界、计时起点和失败断言。实验版本只用于开发与回放。下文所有时间都是仿真时间，CPU 微测单列。
[网络控制架构与迁移顺序](00-network-control.md)按首图、交互、运动和静止划分职责。开编准入已统一为同一次判断，默认八场逐帧、指纹、事件与同源实验八场逐帧均保持不变。核心库 567 通过，保留五项原失败。


[H.264 算法图和逐帧调试](00-h264-debug-map.md)覆盖从采集准入到确认和实显的判断。可用实际帧号导出逐事件日志和 Mermaid 时序图。

## 先读结论

- [最新复验](#复查增量帧修正与三个场景集)在 144 场对主对照零退化，对冻结仍退 779 项，13 段静止恢复尚未追回。交互与缺测门槛仍未通过。

- [逐帧观测](00-frame-quality.md)可以重放七个异常和一个相近正常样本。显示端按真正输出的帧号匹配源图。284 次显示里有 44 次由另一帧的包触发解码。仅用触发包号会归错图。
- [同源修复](00-h264-temporal.md)在八场静止回放中消除七次回落。七帧全部为同源、原尺寸、量化变粗的 H.264 关键帧。发送端四次判丢时，接收端已显示相应帧。另三次为确认窗口越过了缺口。
- 45 场操作对照仍阻止合入。清晰的旧桌面遇到更新中的桌面时，最后一帧与当前桌面的差距可能更大。按帧配对改善不能代替阶段末画质。保留原时间窗和缺测状态。
- 新信号先记录。产品默认继续使用原估计、原预算、原协议。实验显示须两端都显式开启 `--temporal`，尚缺真实能力协商、撤权和锁屏时清缓存、硬件解码及多屏验证。
- 切换任何控制决策前，按[交接门槛](../HANDOFF.md#怎么判通过)对比本轮主对照和历史冻结基准，逐阶段检查清晰恢复。任一项退步都保留首份失败，停止合入。新候选应先重放这些反例。

- [首图软件核验与发包节奏](00-h264-first-clear.md)使原启动测试 3/3 通过。八场媒体首图 3 秒内达 36 dB 有 8 场，1 秒内达 38 dB 仅 1 场。静止 104 格仍退 33 格，切换后 500 ms 恢复 38 dB 由 1/3 降至 0/3。未合入。
- [首图后的细化与回执](00-h264-post-start.md)以首张独立帧的原片收据约束下一次真实细化。八场实显增到 17 帧，退步减到 19 格。首图核验仍有 CPU 代价，切窗后 500 ms 恢复 38 dB 仍为 0/3。未合入。
- [首图尚未发布时换源](00-h264-replace-start.md)、[编码成本](00-h264-first-cost.md)和[首批原片分段采样](00-h264-first-sample.md)分开验证。960、1000、1100、1250 kbps 的切窗首图均为 38.60 dB，3 秒内实显从 0/4 到 3/4。500 kbps 截短仍无图，原切窗三项仍未过。
- [初始编码器复用](00-h264-first-warm.md)把每次首图需要的计算和链路时间分开。20 Mbps 早切窗要满足停手后 500 ms，必须在首次处理原片反馈之前交网，复用一次初始化没有解决这个约束。
- [独立分辨率控制](00-scale-control.md)在 420162c 上复现原 5 项失败，移植后核心 599 项全过。默认和同源各自的八场静态、45 场操作阶段和逐帧表不变。组合只测了两个历史反例，未合入。
- [逐片重传核对](00-h264-debug-map.md#补发请求为什么没有出队)在 18 场找到 1,510 个晚于显示才出队的补片。实显时钟不在现有补片判定的输入中。`363e834` 的脚本测试含离屏 EGL 共通过 175 项。
- [延长组的补片与纠错](00-h264-repair-experiments.md#延长观察后缺的是补片还是有效反馈)区分空反馈和实际零丢包，停手后 500 ms 内清晰从 0/6 到 3/6，静态退 19 项。缩短生效时间后静态恢复，停手又降至 0/6。
- [完整后继和参考等待](00-h264-held-chain.md)将 02683/4 的冻结由 16 减到 2，最长等待由 906.2 降至 208.6 ms。八场相对主对照仍退 4 项，历史仍退 55 项，独立试验未合入。
- [原片缺口和残差估价](00-h264-repair-experiments.md#从原片报告到下一帧的成本)分别隔离纠错和细化。独立残差估价保住静态和短窗，延长六场都达清晰但流量增加，拒绝。
- [静止参考重建 fd43f04](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/fd43f04)从 e16b425 提取静止图实验，重建首幅独立帧须先核验比特相同，预算足够才试一次高复杂度细化。两项原像素测试和 306 项媒体测试通过。默认[144 场表](evidence/2026-12-13/h264/fd43f04-ms144.csv)对主对照零退步，冻结仍退 798 项，1,584 段中原有 [15 段](evidence/2026-12-13/h264/fd43f04-idle.csv)仍失守。未合入。

## 一项决定由谁负责

|模块|可用输入与输出|不得跨越的边界和最小反例|
|---|---|---|
|[原包送达](../../crates/core/src/cc/delivery.rs)和 [FrameCc](../../crates/core/src/framecc.rs)|逐包发送历史和接收跨度给出原片送达速率、年龄、是否供给受限。估计器另持目标速率、探测和排队状态|不把补发、探测、冗余和重复确认算成新增原片。q-0635 帧 22 收到反馈才 6.788 ms，最新确认原包的发送时间已经过去 520.176 ms|
|[帧预算](../../crates/core/src/media/budget.rs)|目标速率与实际开编间隔换算成字节，拆开 FEC、画像余量、排队折扣。另记扣除未发积压的建议值|不根据上次空闲长度直接放大下一帧。03598 帧 30 有 19,490 B 积压，重复计费会进一步压低画质|
|[帧率](../../crates/core/src/governor.rs)和[分辨率](../../crates/core/src/scale.rs)|分别处理帧供给、编解码吞吐、目标码率、画面压力和最近可证实的链路能力|只有新容量证据才允许恢复高档。弱下界不能证明更高的先验，编码忙不能当成带宽骤降|
|[发送](../../crates/core/src/pacer.rs)和[重传](../../crates/core/src/media.rs)|真实交网时刻、分片号、发送类型、排队历史和反馈位图。先按发送历史排除重复排队，再决定是否补发|帧已发布不表示尾片已发。发出新 IDR 前后到达的旧丢失通知应分开核对|
|[接收](../../crates/core/src/transport.rs)和[阶段反馈](../../crates/core/src/stage_feedback.rs)|明确区分收到、可解码、已解码、已显示。无扩展的会话保留未知|补包请求可以重复，不足以证明接收有新增分片。显示完成也不能反写仿真里的发送决策|
|[实显](../../crates/core/src/temporal.rs)和[验证](../../scripts/paired_frame_display.py)|渲染只使用已解码的图和连续同源证明。验证器另用原始源图、呈现时刻和帧号|渲染不读 PSNR、世界标签、未来网络或动作类型。普通 P 帧量化变粗仍可修好细节，不能触发参考恢复|

[控制边界审计](00-h264-control-audit.md)列出参数和上游依据。先区分协议上限、资源安全上限和可替换的经验策略。对后者逐项找出可用信号、有效时间和证据消失时的回退行为。变更一项即复跑，不一次性改写全部上下限。

## 已排除的方案

|实验和复现入口|看到的改善|拒绝原因|
|---|---|---|
|[尾帧、恢复 QP、重组期限和提前放行](00-h264-temporal.md)|单独扩大恢复帧能消除七次回落|静止对照退 20 项。提前放行只在六场中四场赶上操作，六场发量都升高|
|[新 IDR 发布后丢弃旧通知](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/51b2ae88012a511e1bfb4ad3dfb246ef9a03a2ac)|08923 帧 36 发布后不再重复修复帧 34，末帧 34.46 → 38.64 dB，多显示四帧|同一窗口多发 38,790 B。07304 少发 8,923 B 不能抵消这项失败|
|[分辨率证据](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/231e92b2a2033df3407e59684597eaacc963c0ff/docs/roadmap/00-scale-successor-experiment.md)|五个升档单测通过。09235 / 12 模糊期 12.063 → 1.194 s|后继证据实验相对主对照退七项|
|[在途报头](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/e33878a860df3eb5b001e899036680c4211e324f/docs/roadmap/00-frame-clock-experiment.md)|05729 / 11 最长等待 575.8 → 292.6 ms，02683 / 4 冻结 16 → 4|五个世界相对主对照退 24 项。当前上限与收费口径必须一起研究|
|[完整高清首图](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/26baf38c40a0dc9f9d0ac7a463c17f9e05e2b90b/docs/roadmap/02-first-frame-experiments.md)|原启动门槛六项通过，75 场中 34 场能在三秒内看到 38 dB 首图|20 场全程无图。其中 13 场在十秒内即使无丢包和传播耗时也送不完 227,442 B|
|[高刷固定内容](03-motion-controlled.md)和[预算候选](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/8e3c61cd22ed45386cb6811c88d06c9d057e1fe5/docs/roadmap/03-motion-budget.md)|统一内容后 144、240、360 fps 分别发出 18.070、14.164、18.983 Mbps。预算候选在 144 fps 省 19,748 B|三档画质 P10 降 0.171–0.176 dB。240 fps 第 63 帧预算 8,752 B，QP 从 30 变 29 后载荷从 5,229 B 跳到 16,005 B|

## 首轮全量回放和反例

[原始 144 场](evidence/2026-12-13/h264/e60a0e5-ms144.csv)使用 `e60a0e5 --temporal`。相对主对照退一项，历史冻结退 779 项。原对照相对冻结退 798 项。去掉每场开场，1,584 段静止中严格小于 500 ms 的数量依次为冻结 478、主对照 497、候选 499。[逐段复核](evidence/2026-12-13/h264/e60a0e5-idle.csv)显示 15 段失守中恢复 2 段，均为 09235 / 9，对应静止索引 4、6，先前用时 579、648 ms。另 13 段没有恢复，新增失守 0。两类失败分开计。

相对主对照，144 场可配对汇总表的差异只在清晰时间、实显 P10、模糊时长、指纹和机器耗时。26 个指纹变化，指纹含阶段末图与清晰时间。首个严格失败是 05729 / 2 的运动 P10 均值 30.11 → 30.10 dB。按同一世界回查第 13 段打字，触发解码的是 212，实际显示的是 213。帧 213、214、217 的 PSNR 分别下降约 0.236、0.273、0.002 dB。三帧都是普通增量帧。

旧前提是整帧 QP 上升就意味着同源图变差。P 帧只更新一部分块，局部改进可能被整帧融合抹掉。测试 `higher_qp_on_a_delta_is_not_a_reference_reset` 的灰度应为 100，旧版返回 103。修复 `12dd6dd` 只让独立帧开始恢复；随后的增量帧可以继续处理尚未补好的块。反例的 828 条事件和 22 段指标逐字节回到对照，静止八场、操作 45 场与上一轮同源实验一致，保留原六段末帧退步。

`60c0def` 让只读参考和未合成的显示共用像素，1440×900 时少复制 5,184,000 B。`57b300b` 把 RGB 放进同一整数的三个 20 位区域同时做定点插值。每通道 65,536 组输入乘 51 种非零 QP 差与逐色公式全部相同。八场的阶段表和逐帧表保持不变。合成像素微测每组运行 5 次，每次 63 帧，以进程 CPU 时间中位数计。普通路径 0.96 → 0.48 ms，重复修复 9.46 → 5.99 ms。测试包含初始化与拷贝，使用两幅不同的 RGB 解码图、同一不可变采集源、QP 21 和 43。多任务共享四核，仅用于识别热点，不代表实际编解码或终端时延。

### 复核

以下从仓库根目录执行。保留原版和候选的输出目录。原比较器对退步返回 1，对证据不全返回 2。先读具体原因，再运行其余独立检查。

```sh
e=docs/roadmap/evidence/2026-12-13/h264
v=crates/e2e/bench/mmsys-startup/observations/replay-4fc78650
f=crates/e2e/bench/ms144
python3 -I scripts/paired-compare.py "$v/ms144.csv" "$e/e60a0e5-ms144.csv" --strict
python3 -I scripts/paired-compare.py "$f/baseline.csv" "$e/e60a0e5-ms144.csv" --strict
python3 -I scripts/ms144_origins.py idle "$f/baseline.csv" "$e/e60a0e5-ms144.csv" --previous "$v/ms144.csv"
python3 -I scripts/paired_frame_display.py "$e/6facea3-05729-2-frames.csv.gz" "$e/6facea3-temporal-05729-2-frames.csv.gz"
python3 -I scripts/paired_frame_display.py "$e/6facea3-05729-2-frames.csv.gz" "$e/12dd6dd-05729-2-frames.csv.gz"
cargo test --locked --release -p peerdesk-core --lib temporal::tests
cargo build --locked --release -p peerdesk-e2e --example desktop_metrics --example batch --example trace
out=$(mktemp -d)
bin=target/release/examples
"$bin/desktop_metrics" --temporal --frames "$out/frames.csv" "$f/worlds/93f84b7c8b3abb9b.world" >"$out/05729.csv"
"$bin/batch" --temporal --jobs 2 --out "$out/ms144.csv" "$f/worlds"
```

八场和 45 场沿用[原复验步骤](00-h264-temporal.md#复验)。八场原始对照和六个交互反例均可由仓库输入重建。本文所列微软网络轨迹沿用[原署名与修改说明](../../crates/e2e/traces/mmsys24/README.md)。

## 复查增量帧修正与三个场景集

[12dd6dd 的 144 场](evidence/2026-12-13/h264/12dd6dd-ms144.csv)开启同源显示。对 `v1-codex@7ebd23e5` 严格比较 144 场逐项零退化。25 场指纹变化，另 119 场不变。发送帧数、关键帧数、重传、冻结和等待等指标与主对照一致。对冻结表还有 779 项退步，原主对照退 798 项。[1,584 个静止段](evidence/2026-12-13/h264/12dd6dd-idle.csv)中，在 500 ms 内恢复的段数依次为冻结 478、主对照 497、候选 499。原先失守的 15 段追回 2 段，仍差 13 段。未新增失守段。两项验收分别计数。

[场景集归档](evidence/2026-12-13/h264)使用同一个 `12dd6dd` 可执行文件和默认 H.264 存档 `default-3820988b` 作对照。另对 `e60a0e5 --temporal` 的 190 行汇总、57,756 行逐帧记录，三组 CSV 均逐字节相同。它只证明这两次显示实现跑这三组世界的结果相同。

|场景|世界 / 阶段|逐帧行|对默认归档的结果|
|---|---:|---:|---|
|WAN|75 / 75|1,957|可配对项 15 项改善，62 项缺测，严格比较退出 2|
|办公|20 / 80|13,346|可配对项 2 项改善，72 项缺测。另有相同的 4 场共 8 段无显示，严格比较退出 2|
|帧率|35 / 35|42,453|35 场严格相对比较通过|

```sh
e=docs/roadmap/evidence/2026-12-13/h264
s=crates/e2e/bench/mmsys-startup/observations
f=crates/e2e/bench/ms144
python3 -I scripts/paired-compare.py "$s/replay-4fc78650/ms144.csv" "$e/12dd6dd-ms144.csv" --strict
python3 -I scripts/paired-compare.py "$f/baseline.csv" "$e/12dd6dd-ms144.csv" --strict
python3 -I scripts/ms144_origins.py idle "$f/baseline.csv" "$e/12dd6dd-ms144.csv" --previous "$s/replay-4fc78650/ms144.csv"
out=$(mktemp -d)
python3 -I scripts/mmsys_suite.py "$out/worlds"
for group in wan office fps; do
  target/release/examples/desktop_metrics --temporal --frames "$out/$group-frames.csv" "$out/worlds/$group"/*.world > "$out/$group.csv"
  gzip -dc "$e/12dd6dd-$group.csv.gz" | cmp - "$out/$group.csv"
  gzip -dc "$e/12dd6dd-$group-frames.csv.gz" | cmp - "$out/$group-frames.csv"
  python3 -I scripts/compare_desktop_metrics.py "$s/default-3820988b/$group.csv" "$out/$group.csv"
  python3 -I scripts/phase_diagnostics.py "$s/default-3820988b/$group.csv" "$out/$group.csv" > "$out/$group-details.csv"
done
```

## 控制边界的回放

- [连接事件与时钟](00-network-control.md)已把发包历史、包反馈对账、原片观测和估计器时效归到 [Network](../../crates/core/src/media/network.rs)。一份到达报告只对账一次，读目标速率不触发探测。定时结算不消耗帧下界。八场默认与同源逐帧、默认指纹和事件都与拆分前一致。
- [首探交接](00-ms144-probe-boundary.md)能避免 21 次首探在关键帧中间插入，仍有 40 项低于主对照。[首图预览](00-h264-bootstrap.md)在极弱网提前见图但画质或字节失守。两版只保留诊断，策略均未接入。
- [高刷供给与开编](03-motion-supply.md)记录 CPU、编码预算和传输限制能否单独解释降速。合入观察后对 `a3d393fdd1da5f41` 复核汇总、1,440 个采集时点、1,440 行限制、187 帧和 824 行采样，共有字段无差异。帧表多出在途进度和请求的四列，机器墙钟单列。
- `trace --departures <世界文件> <目录>` 在 H.264 回放增加 `pacing.csv`。每个实际发包一行。批次号按非空出队递增，同刻可能有多批。普通队列按载荷记账，线上字节包含数据报头。回填前、回填后和整批结束余额在同批各行重复，只结算一次。开关只记录行为。

## 回程与实发复验

[26 场逐包核对](00-pacer-departures.md)覆盖 128,396 个包与 44,547 批。两场在同一批发出末探和五片画面共 7,170 B。全场最大同刻发量却来自纯重传，不能只靠探测准入控制发包密度。[八场的确认时间线](00-ack-evidence.md)里五次超时前已实际显示，另 28 次跳过收到明确否定。静默补报和按需询问分别剩 2 和 4 次超时，仍有独立退步，两版均未合并。

[解码回执](00-decode-receipt.md)单列实际可知的末帧状态，原先的 `peer_stage` 保持原义。合并后的真实 QUIC 本机回环与静默场景共 18 项通过。媒体核心、仿真和 CLI 复验保留原有五项核心失败。未做异机、跨版本或硬件验收。

### 结构调整的验收记录

- `6cf9923` 运行交接要求的覆盖率任务，核心测试 576 通过、5 项既有失败，其他目标未报失败。任务退出 101。用同一批数据和原排除式单独生成报告，93,246 行中未覆盖 888 行，行覆盖率 99.05%。覆盖率达标仍保留整项失败。
- `3ee0c8f` 统一画面需求之后，核心 578 通过，5 项既有失败相同。E2E 库通过 118 项，忽略 3 项。八场逐帧、默认事件、正反向包表和指纹保持一致，实显实验八场也与拆分前一致。[每拍需求与阻塞](00-network-control.md#一拍里可以有多项工作)增加独立文件，默认不写。

- `204aa8e` 的发行模式 E2E 默认测试保留原四项失败，即微软轨迹、两种 WAN 首图和静止文字边缘。单独运行 Wi-Fi 轻交互通过，本机 QUIC 的阶段、静默与输入响应 5 + 13 + 1 项通过。Python 170 项通过。新增调试和编码日志的复验单列。
- [输入与修复交错](00-h264-repair-experiments.md)复现编码途中旧参考回执错误归还新任务额度，已在实验分支修正。45 场仍有一项可比退步且有缺测。追加三秒静止后有 38 项可比退步，未合入。
- `16c7428` 将 [FrameCc 测量和采用](00-delivery-control.md)分开，给[补片选择](../../crates/core/src/media/repair.rs)补上[逐片原因和时序图](00-h264-debug-map.md#补发请求为什么没有出队)。[首份缺片请求](00-first-nack.md)的 3 项证据测试与逐帧工具 4 项测试通过。核心 580 通过，原 5 项失败不变。E2E 库 120 通过，3 项忽略，trace 示例 3 项通过。格式与指定目标 Clippy 通过。
- 对 8 个静止、6 个动作、4 个历史世界，`16c7428` 相对 `28c9e4e` 的逐帧、反馈、节奏、调试等所有 CSV 与 TXT 逐字节相同。前 14 场对照增加逐片原因前的运行，调试表移除新增的 retry 行后旧文件也全部相同。18 场中 5,732 份已处理反馈的 22,773 个请求逐一对账。16,189 个未等满、5,775 个获准入队、12 个重传排队、3 个原片排队，另有 173 次截断共 794 个未逐片判定。获准入队不等于已发送。

### 参考链和原尺寸恢复

[提前报告内部缺口](00-h264-early-holes.md)的实验在五场中相对主对照退 27 项，相对历史表退 55 项，未合入。在 09235/12，看似有利的提前补片使原来的超时消失，也消除了恢复原尺寸所需的关键帧测量。用[同采集时刻的双臂复验](evidence/2026-12-13/scale-trigger/README.md)区分测量不足和到期后没有反馈触发。按 `16c7428` 生成基准、`3c864f0` 开实验生成另一组，核对脚本通过。基准和试验的编码器开编时间均取逐帧记录，控制台打印时间另列。
