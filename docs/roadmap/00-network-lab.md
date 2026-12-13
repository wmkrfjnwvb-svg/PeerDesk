# H.264 网络实验记录

2026-12-13。开发入口 `codex/h264-lab`，对照 `v1-codex@7ebd23e5`。只测软件 H.264 和网络。启动、传输、恢复、显示各自保留对照，不改原世界、计时起点和失败断言。实验版本只用于开发与回放。下文所有时间都是仿真时间，CPU 微测单列。
[网络控制架构与迁移顺序](00-network-control.md)按首图、交互、运动和静止划分职责。开编准入已统一为同一次判断，默认八场逐帧、指纹、事件与同源实验八场逐帧均保持不变。核心库 567 通过，保留五项原失败。


## 先读结论

- [逐帧观测](00-frame-quality.md)可以重放七个异常和一个相近正常样本。显示端按真正输出的帧号匹配源图。284 次显示里有 44 次由另一帧的包触发解码。仅用触发包号会归错图。
- [同源修复](00-h264-temporal.md)在八场静止回放中消除七次回落。七帧全部为同源、原尺寸、量化变粗的 H.264 关键帧。发送端四次判丢时，接收端已显示相应帧。另三次为确认窗口越过了缺口。
- 45 场操作对照仍阻止合入。清晰的旧桌面遇到更新中的桌面时，最后一帧与当前桌面的差距可能更大。按帧配对改善不能代替阶段末画质。保留原时间窗和缺测状态。
- 新信号先记录。产品默认继续使用原估计、原预算、原协议。实验显示须两端都显式开启 `--temporal`，尚缺真实能力协商、撤权和锁屏时清缓存、硬件解码及多屏验证。
- 切换任何控制决策前，按[交接门槛](../HANDOFF.md#怎么判通过)对比本轮主对照和历史冻结基准，逐阶段检查清晰恢复。任一项退步都保留首份失败，停止合入。新候选应先重放这些反例。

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
