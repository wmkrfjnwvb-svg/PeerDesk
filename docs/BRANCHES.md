# PeerDesk 分支总表

2026-12-13 · 开发主线 `v1-codex` · [交接与手测](roadmap/integration.md) · [按 0–12 项查设计和研究](roadmap/README.md) · [兼容约定](compat.md)

**桌面、仿真数据及工具已分别合入。** [离线回放入口](../crates/e2e/traces/mmsys24/README.md)。[历史观察与复验](../crates/e2e/bench/mmsys-startup/README.md)。本次以 `c2dcacc5` 的代码树为准，覆盖 PeerDesk 的 188 个远端分支，含主线本身。此表用固定提交留存快照，文档提交不会改变功能验收状态。分支名可在本页直接搜索。点击提交进入对应版本，查当时文件用 GitHub 的 Browse files。

|范围|分支数|合入关系|
|---|---:|---|
|开发主线|1|本表的核验起点|
|桌面及同系列分支|131|`v1-codex-desktop`、`v1-codex-mmsys` 已合入，其余 129 个分支头待逐项验收|
|历史分支及独立规划|56|8 个分支头在主线历史中，48 个未合入。保留溯源，未自动加入开发队列|

“已合入”以该分支头是基准提交的祖先为准。移植部分改动、同补丁、被后续改写、收录设计或在别的试验树跑过测试，都不能据此认定整支合入。“未合入”也不排除某些前置提交已存在。分支数包含基于其他分支再开发的快照，不能当成独立功能数。

“设计与研究”指向可用于复核的专题。早期分支缺少独立设计文档时，表中给出提交体现的做法和相关研究，原始依据以固定提交的内容为准。进度里的数字只适用于对应实验条件。合入关系、测试通过和产品可用分别判断。历史记录中的调试、备份和退步候选不默认启用。

## 2026-12-13 验收分支补记

以下分支单列于此前的 188 个分支快照之外。01、08 已合并，历史修复仍独立。最新功能进度见[00–12 验收表](roadmap/integration.md)。各分支保留供复现。表中的代码提交与后续文档提交分开标注。

|分支|固定提交与用途|
|---|---|
|`v1-codex-sim-replay`|[00 完整回放](../crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/README.md)已归档。包含 4,016 种启动输入、默认 130 场、外部 654+8 场与冻结 144 场。保留失败，不更新门槛|
|`v1-codex-sim-data`|[00 新数据交接](roadmap/00-network.md#新数据交接)。微软可选启动 400 场 `21cb8291` 与外部 7 组实测 `4afa445a` 已合并。仅含数据、工具、测试与文档，算法验收另行安排|
|`v1-codex-accept-green-combined`|代码 `908b0e90`，文档 [1feda995](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/1feda9951b297fbe418b0352fa372be64b50e1b9)。[主线历史修复、门槛和复验](roadmap/00-historical-acceptance.md)|
|`v1-codex-accept-green`、`v1-codex-accept-green-reference`、`v1-codex-accept-green-timeout`、`v1-codex-accept-green-coverage`|依次为 `cf5c6d35`、`01f57c20`、`a054ea9b`、`3d552ee3`，分别处理升档与首图、参考帧顺序、修复时限、通用回归。均已包含在上面的候选内|
|`v1-codex-accept-green-probe`|`5a347691` 探测实验，逐项比较失败，未纳入候选|
|`v1-codex-accept-view`|代码 `fc284b47`，文档 [3b64377a](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/3b64377a2d308bf61aeb7e989b115f5ce1388b92)。[08 仅观看交接](roadmap/08-acceptance.md)，**已合并**，待跨版本及真机验收|
|`v1-codex-accept-recovery`|来源 [18401c95](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/18401c954e44fbc7ff324a37e5db9fa6687d589c)，在 `95a1819d` 上**已合并**。合并时增加 4 项修复。见 [01 看门狗、崩溃摘要与锁屏恢复](roadmap/01-acceptance.md)，待三端真机验收|

## 按主题查找

- [主线与桌面集成](#group-01)（8）
- [00 · 数据、量尺与历史对照](#group-02)（12）
- [00 · 估计、探测与补发](#group-03)（17）
- [00 · 接收端、计算和音频](#group-04)（12）
- [01 · 服务恢复与锁屏](#group-05)（4）
- [02 · 连接、首图和显示证据](#group-06)（20）
- [02 · 首图编码与链路实验](#group-07)（7）
- [03–05、09 · 逐设备显示策略](#group-08)（14）
- [06–08 · 多屏、壁纸、观看与手机](#group-09)（11）
- [10–12 · 授权工具、隔离桌面与窗口](#group-10)（11）
- [文件、剪贴板与专项测试](#group-11)（16）
- [历史 · 版本、服务与终端](#group-12)（24）
- [历史 · 传输、测量与数据](#group-13)（23）
- [历史 · 编解码和桌面语料](#group-14)（9）

<a id="group-01"></a>

## 主线与桌面集成

|分支与固定提交|合入关系|用途和设计|设计与研究|进度及下一步|
|---|---|---|---|---|
|`v1-codex`<br>[`c2dcacc51`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/c2dcacc51faf915eb7ccc39a1b0a8a722c310942)|基准|**开发与手测基准**。按功能独立验收、顺序合并，保留原分支和基准提交|[接手说明](HANDOFF.md)|桌面和仿真输入已合入，其他实验查合并记录|
|`v1-codex-desktop`<br>[`730d97018`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/730d97018f10275833344903a673b853c7b543d9)|已合入|**桌面界面与研究归档**。对齐设备行和权限开关，保存成功才更新，删除前核对影响|[界面设计](design/peerdesk/MASTER.md)<br>[网络仿真和传输策略](roadmap/00-network.md)|单独合入，桌面源码与界面包一致。核对窄窗、长名、深浅色和保存失败|
|`v1-codex-desktop-integration`<br>[`cbc737cd5`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/cbc737cd5171209e9a4995698260e37fa6fda43f)|未合入|**首次跨模块集成**。把独立桌面、网络和手机改动放进同一工作区检查接口|[首图与稳态交叉回放](roadmap/00-round-check.md)|已调整移动模块顺序，格式通过。按来源拆开验收|
|`v1-codex-validation`<br>[`b2f80844c`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/b2f80844c94e276ec7c93edac24c41ac732b462f)|未合入|**升档保护回归**。关键帧瓶颈只接受同量级交付证据解除|[分辨率升档中的容量证据](roadmap/00-network-policy.md)|有低带宽突升复现。对照窄带恢复和首次探测|
|`v1-codex-coverage`<br>[`e0ce2e40a`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/e0ce2e40a2b24f30f272de917229e77a219de632)|未合入|**跨功能覆盖率集成**。补终止半流、单次授权、错误阶段和解码恢复的负路径|[桌面集成复验与尾帧补发](roadmap/00-round6.md)<br>[桌面集成、反馈计时和历史回放](roadmap/00-round8.md)|历史覆盖率只认对应快照，合并后重跑原门槛|
|`v1-codex-desktop-review`<br>[`dc4a719fc`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/dc4a719fc85028fedbefa91e80292b4dc82a32ef)|未合入|**桌面回归审查**。逐世界比较全部字段，排除实验名称，支持 stall24|[手机显示和多屏集成回归](roadmap/00-round11.md)<br>[逐包跟踪器集成、重传时机和带宽回升](roadmap/00-round12.md)|已有比较工具，需核对缺行、错配及退出码|
|`v1-codex-desktop-check`<br>[`d5f896818`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/d5f896818ca896c1df602b47494fb2427551ae71)|未合入|**跨阶段首图故障**。固定 ms24-01694 的首图在途与静止探测竞争|[首图与稳态交叉回放](roadmap/00-round-check.md)<br>[首幅原图核验与首包反馈](roadmap/02-clear-start.md)|已有失败回放，复验默认路径与显式开关|
|`v1-codex-desktop-round2`<br>[`9948cc4e9`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/9948cc4e991687c96d12248b83f10b30841a92b5)|未合入|**第二轮集成与浮动助手**。以认证设备为键保存画面偏好，拆开源峰值与自适应目标|[桌面浮动助手按被控设备记忆](roadmap/03-desktop-per-peer.md)<br>[桌面集成回归与首图实验的区别](roadmap/00-round15.md)|聚合快照，含首图输入保护。高刷供给与历史回归未过，不能整支放行|

<a id="group-02"></a>

## 00 · 数据、量尺与历史对照

|分支与固定提交|合入关系|用途和设计|设计与研究|进度及下一步|
|---|---|---|---|---|
|`v1-codex-mmsys`<br>[`d8f70ed3a`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/d8f70ed3a5e370faecd0fd4cbd1fa64a0c22b8d7)|已合入|**微软仿真真值**。从 9405 通分层抽取 75 段，分离留出集、合成压力和逐阶段对照|[网络仿真和传输策略](roadmap/00-network.md)<br>[将桌面发送档位带入 MMSys 回放](roadmap/00-mode-matrix.md)|已收录 6716 个开发窗口、130 场输入和 190 行 H.264 观察。传输策略单验|
|`v1-codex-mode-matrix`<br>[`e9afba6b0`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/e9afba6b074301076fe400533d44630b96ae0432)|未合入|**显示模式矩阵**。把源帧率、分辨率、计算延迟和链路分层，区分首图与后续帧|[将桌面发送档位带入 MMSys 回放](roadmap/00-mode-matrix.md)<br>[秒首图预算](roadmap/00-startup-budget.md)|已有静态量尺。逐设备发送档位的世界格式仍在独立分支|
|`v1-codex-baseline-study`<br>[`1bddf8ea5`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/1bddf8ea55830c2f7c3300990f76fdfb24a8b5c2)|未合入|**追查历史差异**。还原冻结版整帧采样时机，分开版本差与采样差|[ms144 的 798 项回退从何时…](roadmap/00-baseline-history.md)<br>[ms144 历史基线溯源](roadmap/00-historical-baseline.md)|已定位早期分叉，798 项历史退步仍逐项保留|
|`v1-codex-phase-compare`<br>[`21cae3122`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/21cae31220ff626b60962daa1ff108c1f0411f2f)|未合入|**首图容量核算**。按源相位、旧速率排队和固定载荷求离线上界|[固定首图的离线传输上界](roadmap/00-first-envelope.md)<br>[逐世界、种子、指标和阶段的证据核对](roadmap/00-phase-integrity.md)|已单取首图上界等离线工具和输入，分支内实验代码未整支合入|
|`v1-codex-phase-diagnostics`<br>[`32b8d60f3`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/32b8d60f377bb0119638f6141388fd0f8c192575)|未合入|**分阶段诊断**。缺测后继续列其余阶段，同时保留严格失败退出码|[逐世界、种子、指标和阶段的证据核对](roadmap/00-phase-integrity.md)<br>[不同首图实验的 22 阶段对照](roadmap/02-flight-phases.md)|比较器已单独移植到主线，分支内其他依赖未合入|
|`v1-codex-cold-clock`<br>[`f7e6a7a6b`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/f7e6a7a6bf687680a8e722c22be13713f203a38a)|未合入|**首帧冷编码**。首任务单列冷启动，其余保持稳态分位和各路随机序列|[首个编码任务和后续成本分开建模](roadmap/00-cold-clock.md)|需同时测零计算和慢软编，检查同种子配对|
|`v1-codex-decoder-clock`<br>[`ccecbd260`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/ccecbd260746475c26df74be256ad640a942970b)|未合入|**解码服务时钟**。区分解码排队、真实处理下界和完成通知，避免重复计费|[接收端解码服务时间的独立对照](roadmap/00-model-decode.md)<br>[接收端解码预算的逐场严格比较](roadmap/00-receiver-compare.md)|有队列证据，需与冷启动同步校验|
|`v1-codex-frame-timeline`<br>[`91bf80d50`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/91bf80d50dbda23fa42bb6c2a67f770af177e29c)|未合入|**逐帧八段耗时**。配对包、帧与首次可见事件，区分在途、到达和未观测|[弱网停顿的帧与分片证据](roadmap/00-frame-timeline.md)|可定位瓶颈，继续核对阶段边界与截尾|
|`v1-codex-display-clock`<br>[`663eee23a`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/663eee23a7395c0a09f0ca5387304668c9275f0c)|未合入|**显示等待拆解**。记录画面变化经历的五段等待，串行完成只归属当前任务|[一次桌面变化实际等了多久](roadmap/00-response-waits.md)<br>[软件 H.264 解码完成、反馈回传…](roadmap/00-receiver-loop.md)|已有分段数据，需核对排队和无显示样本|
|`v1-codex-input-clock`<br>[`3dc78cdf2`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/3dc78cdf2c0b4a8ef4a71ebcedf28d9d2d2721ce)|未合入|**输入到像素耗时**。纳入前端和会话两级输入队列，用按键和文字像素回环验证|[输入响应从本机交给队列时算起](roadmap/00-input-clock.md)|已覆盖输入排队，需对照跨端回显和时钟反转|
|`v1-codex-serialization`<br>[`6242e4635`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/6242e46356e14bbb284a305d15187d8161028499)|未合入|**包的发送时间线**。区分期末释放、在途及丢尾包，固定反馈随机序列|[微软网络样本与接收端解码压力交叉回放](roadmap/00-queue-replay.md)<br>[弱网停顿的帧与分片证据](roadmap/00-frame-timeline.md)|边界回放已建，需复查线上发送和仿真时钟一致|
|`v1-codex-fluid-link`<br>[`15604723c`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/15604723ca574d3ed7ff4ef04570f79a4eb5a91f)|未合入|**串行链路仿真**。按容量变化分段消耗在途负载，保留离散模型作对照|[跨变速点的单向串行链路](roadmap/00-fluid-link.md)<br>[限速恢复时如何处理仍在传输的数据报](roadmap/00-fluid-replay.md)|已有逐段回放，不能用新模型替换旧基线|

<a id="group-03"></a>

## 00 · 估计、探测与补发

|分支与固定提交|合入关系|用途和设计|设计与研究|进度及下一步|
|---|---|---|---|---|
|`v1-codex-cc-boundaries`<br>[`b9bb88ba5`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/b9bb88ba5d459a58e7d798e06442e1d5df66e336)|未合入|**容量控制分工**。分开交付样本、容量推断与探测许可，限制跨层读写|[容量估计与帧反馈的边界](roadmap/00-capacity-components.md)|拆分候选，先验默认输出逐项一致|
|`v1-codex-network-policy`<br>[`26602a258`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/26602a258a41162933ec14a5d9fc851887254c4d)|未合入|**网络升降档**。用交付规模约束升档，避免小包突发误判整帧容量|[分辨率升档中的容量证据](roadmap/00-network-policy.md)|已复现关键帧瓶颈，重跑恢复速度与冻结|
|`v1-codex-transport-audit`<br>[`ca6a5c4cc`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/ca6a5c4cc331e166b23eac1f8d4d86a05a798fbc)|未合入|**首批乱序和缺片**。允许保留速率测量，原片缺失时独立拒绝起步探测|[首次报告与提前探测](roadmap/00-reorder-factor.md)<br>[分辨率升档中的容量证据](roadmap/00-network-policy.md)|复验 ms-02560、完整乱序及校验片|
|`v1-codex-origin-audit`<br>[`a5c235459`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/a5c235459a19bf8fa335a2af73074948acd2e8cc)|未合入|**短跨度证据**。拆开保留测量和延迟探测，隔离两者影响|[首次报告与提前探测](roadmap/00-reorder-factor.md)|有独立对照，核验缺片与连续到达|
|`v1-codex-sample-clock`<br>[`18dc16f82`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/18dc16f828b1c0c62ca344259457621f4dcae8d0)|未合入|**历史采样时钟**。仅后移整帧采样，保持逐包记录与已发片数检查|[ms144 的 798 项回退从何时…](roadmap/00-baseline-history.md)|用于归因，不能把实验时钟当成新基线|
|`v1-codex-one-batch`<br>[`2c05242a8`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/2c05242a85b7a17cca3c0bef89de9c1058f8a03f)|未合入|**单批速率核对**。按原片计划节奏约束同批上调，区分实收与纠错|[单批发送的帧能否同时提高码率和在途上限](roadmap/00-one-batch.md)|保留候选，检查批量反馈和带宽突降|
|`v1-codex-batch-pairs`<br>[`26939eab8`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/26939eab8609c0a60dbcbae26d1f48382af75c19)|未合入|**单片与双片交替**。连续三组原片和校验均有有序实收才核对交付速率|[单批发送的帧能否同时提高码率和在途上限](roadmap/00-one-batch.md)<br>[排队时保留在途预算，链路恢复后如何升…](roadmap/00-flight-horizon.md)|需配对检查短包、突发和缺片|
|`v1-codex-flight-horizon`<br>[`2cddee631`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/2cddee631d4bc2ae2b8052679585bb0c4c27b28d)|未合入|**在途观测窗口**。按飞行窗口约束样本，单独切换交付速率证据|[排队时保留在途预算，链路恢复后如何升…](roadmap/00-flight-horizon.md)|已做候选对照，检查吞吐与排队单项代价|
|`v1-codex-retry-sample`<br>[`54e7f57e6`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/54e7f57e6dd51f5f111ed39b3a4639e4d8f88b27)|未合入|**重传采样**。多片同轮重传遇空反馈预留一轮往返，单片沿用旧时钟|[空反馈、排队和重复重传](roadmap/00-retry-sample.md)<br>[按世界核对接收队列和回报流量](roadmap/00-queue-evidence.md)|需分离重传改善和估速偏差|
|`v1-codex-sparse-probe`<br>[`52b19ff8e`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/52b19ff8ef8c2fe12a411ca13993a5f28c1a6b12)|未合入|**稀疏长往返链路**。连续画面回执后用短组探测原尺寸，限制短样本外推|[持续打字时缺少可测速画面](roadmap/00-sparse-probe.md)<br>[跨境延时下持续打字的原尺寸恢复实验](roadmap/00-sparse-wan.md)|有真实软件编码失败样本，复验持续交互和静止恢复|
|`v1-codex-adaptive-start`<br>[`044fd4707`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/044fd4707f5324842d7e5d02691db6d5fbf6cd9b)|未合入|**启动探测限额**。用已发字节限制首个往返额外探测，待实收到达有跨度后再放行|[秒首图预算](roadmap/00-startup-budget.md)<br>[区分正在送达的首图尾片和已经丢失的分片](roadmap/02-progress-clock.md)|实验候选，须核对窄带成本及首图时效|
|`v1-codex-startup-audit`<br>[`446a63804`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/446a63804fc19e4b55a3fca274dfcd3741802eca)|未合入|**启动丢包审计**。按包核验首批缺失、反馈和补发先后|[首图为什么超过三秒](roadmap/00-startup-loss.md)|已单取丢包成本诊断。仍需补查迟到确认与空反馈|
|`v1-codex-startup-bounds`<br>[`faf03b338`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/faf03b338249b52680f047c15c1ccfdf45ab493a)|未合入|**首图上下界**。同一世界按启动策略比较首图、缺测和超时|[逐世界复核首图实验](roadmap/00-first-compare.md)<br>[固定首图的离线传输上界](roadmap/00-first-envelope.md)|已单取预算与配对工具，保留失败场景，真实载荷按实验组核对|
|`v1-codex-startup-loss-control`<br>[`8b3503114`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/8b350311414909e33711bd06744cae1fe16974f6)|未合入|**起步丢包探测**。当前名义速率也将超时时才追加探测|[首图为什么超过三秒](roadmap/00-startup-loss.md)<br>[首幅图丢包和回执时钟](roadmap/02-cold-loss.md)|有 75 条轨迹对照，复验新增字节和超时|
|`v1-codex-progress-guard`<br>[`d9a039cee`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/d9a039ceec370f1681cb70af65cf3382b7c5f268)|未合入|**前缀补发时机**。按真实出队时差约束延期，同一突发保持原补发次序|[区分在途尾片和真正丢失的片](roadmap/00-progress-guard.md)<br>[给首图尾片补发预留一次往返](roadmap/02-repair-budget.md)|需保留窄带及阶段退步，禁止只看首秒|
|`v1-codex-reference-repair`<br>[`2b1e2b1d9`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/2b1e2b1d951a3b8d53283a4e1df0159789b2c08f)|未合入|**单片参考帧修复**。错开原片和校验片，核对恢复、抢占与撤销|[单片 H.264 参考帧的校验发送时机](roadmap/00-reference-repair.md)|三场有 28 项退步，拒绝启用|
|`v1-codex-tail-repair`<br>[`62b4183b7`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/62b4183b7f40f98b956c3c7790e46aa42358da54)|未合入|**稀疏变化尾片**。按产帧间隔和确认状态安排主动补发|[单原片尾帧的一次提前重传实验](roadmap/00-tail-repair.md)<br>[把主动补发和收到后继时的整帧请求分开…](roadmap/00-tail-confirm.md)|保留丢确认与连续变化反例，复验带宽代价|

<a id="group-04"></a>

## 00 · 接收端、计算和音频

|分支与固定提交|合入关系|用途和设计|设计与研究|进度及下一步|
|---|---|---|---|---|
|`v1-codex-cpu-feedback`<br>[`d25a8c3ba`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/d25a8c3bac0fb4725b3b352263220a5ef7e9c6a7)|未合入|**CPU 首样偏差**。排除起步首帧确认阻塞，保留稳态和后续关键帧调节|[等待首帧确认时的 CPU 采样](roadmap/00-cpu-feedback.md)|实验对照，需核对真实编码耗时与降帧时刻|
|`v1-codex-peer-budget`<br>[`3b862e737`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/3b862e737e1464538c91761cd61badee5222b2f1)|未合入|**解码反馈成本**。单列解码队列和回传字节，按会话关联显示记录|[软件 H.264 解码完成、反馈回传…](roadmap/00-receiver-loop.md)|已测反馈开销，自动调速尚未放行|
|`v1-codex-receiver-cpu`<br>[`88a849e2e`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/88a849e2e978af4270731d9a2516a75936d821ed)|未合入|**解码节拍**。持续积压才限帧，保留未错过整拍的相位|[按接收端实际解码积压约束发帧](roadmap/00-receiver-cpu.md)<br>[接收端解码预算的采集节拍误差](roadmap/00-receiver-cadence.md)|已有近档和停顿实验，复核撤限|
|`v1-codex-receiver-drain`<br>[`2343020ed`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/2343020ed5855d8a680af579a2779f248c60699d)|未合入|**一次性解码等待**。按当前参考链完整提交数估计等待，并限制反馈时效|[接收端解码预算的逐场严格比较](roadmap/00-receiver-compare.md)|需对比一次扣除与持续限速|
|`v1-codex-receiver-work`<br>[`559da72c4`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/559da72c4b2d0f98ea5549ed41f8dfb8acfeb78d)|未合入|**积压工作量**。仅在连续积压时扣排队时间，过期或失联撤限|[接收端解码预算的逐场严格比较](roadmap/00-receiver-compare.md)|已有候选，核对误限帧与失联恢复|
|`v1-codex-receiver-fresh`<br>[`61ce9077f`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/61ce9077f5eaf96ba8b432352f01fc72a348b95d)|未合入|**反馈新鲜度**。正交切换队列时钟和一次性等待|[接收端解码预算的逐场严格比较](roadmap/00-receiver-compare.md)|分离两因素，逐场检查低帧率和尾延迟|
|`v1-codex-receiver-confirmed`<br>[`f5f35dec4`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/f5f35dec48f50db0f826f5147bc4e83e9e00be2f)|未合入|**积压可信度**。只计有连续组帧确认的后继，保留提交、确认和判丢时刻|[接收端解码预算的逐场严格比较](roadmap/00-receiver-compare.md)|复验乱序确认、缺帧和误判|
|`v1-codex-receiver-progress`<br>[`91394a273`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/91394a273e97d987165c8cc71f880a249270ea04)|未合入|**迟到进度**。同速积压时用迟到组帧证据校正同一放行时刻|[接收端解码预算的逐场严格比较](roadmap/00-receiver-compare.md)|观察到的收益需与失联、解码和网络反例一起核对|
|`v1-codex-audio-check`<br>[`7e9bf7e56`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/7e9bf7e565cbb92b899731fd2ddbdab6f902e30e)|未合入|**音频断供基准**。真实 Opus 模拟交付停顿，标记恢复、原始欠载和静音|[音频偶发静音：用固定交包时序复现和对照](roadmap/00-audio-timing.md)|能复现八帧静音，原偶发故障来源未证实|
|`v1-codex-audio-observe`<br>[`3a089a9f2`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/3a089a9f2d8c6446e8e89a54e6d766d4679152bd)|未合入|**音频观测**。在合成音源、QUIC 和播放处追加可选时序观测|[音频偶发静音的按会话时序观测](roadmap/00-audio-observe.md)|有观测入口，复跑默认关闭和开启两组|
|`v1-codex-audio-replay`<br>[`e08477976`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/e08477976d0052a7a8083c2921eb61102ebb966d)|未合入|**连续性反例**。回放五包延迟，核对三拍静音和起声时间|[音频偶发静音的按会话时序观测](roadmap/00-audio-observe.md)|与观测分支有同补丁，按差异避免重复引入|
|`v1-codex-audio-plc-candidate`<br>[`926f8e92d`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/926f8e92de54ca76a30743e6bae70d3148e7027b)|未合入|**等待期间音频补偿**。再缓冲时用有时限的 Opus 丢包补偿，保留原欠载统计|[音频偶发静音：用固定交包时序复现和对照](roadmap/00-audio-timing.md)|未放行，需保证真实静音、停源尾音和恢复延迟|

<a id="group-05"></a>

## 01 · 服务恢复与锁屏

**01 已合并**。主线通过 `v1-codex-accept-recovery` 收录了下面四条实验线的改动。下表保留早期分支头与 `c2dcacc5` 的祖先关系。当前实现、额外修复及真机清单见 [01 合并记录](roadmap/01-acceptance.md)。

|分支与固定提交|合入关系|用途和设计|设计与研究|进度及下一步|
|---|---|---|---|---|
|`v1-codex-host-health`<br>[`300ab1029`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/300ab102901fd0d09b5b024b5d581791c4fc4eb2)|未合入|**被控服务健康**。Linux 用户服务限制重启频率，桌面错误报告沿用诊断授权|[桌面崩溃恢复与诊断](roadmap/01-host-health.md)|有检测和恢复基础，崩溃上报与各系统实机待测|
|`v1-codex-session-recovery`<br>[`52a40969c`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/52a40969c2d4f742f3c5cc5dca1b8cbc1a161a60)|未合入|**会话恢复**。Windows 已授权服务监管会话代理，区分切换与崩溃|[锁屏期间的会话切换与代理崩溃恢复](roadmap/01-session-recovery.md)|有生命周期回归，需验证代理异常和锁屏切换|
|`v1-codex-lock-session`<br>[`ca64905d9`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/ca64905d90b9dc804fa740883c14d4dd1a28f8de)|未合入|**锁屏状态**。按平台识别采集与会话可用性，失败时禁止沿用旧画面|[锁屏前后的画面恢复与连接状态](roadmap/01-lock-session.md)|须分别验证锁定、解锁及系统授权边界|
|`v1-codex-mac-recovery`<br>[`a0a1fa33c`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/a0a1fa33c43e97a797b080e9e92f1611cc8839f3)|未合入|**登录后恢复**。用系统支持的登录启动机制，兼容升级与注销|[macOS 登录启动与异常退出恢复](roadmap/01-mac-recovery.md)|七项离线验收，待真实重登和升级|

<a id="group-06"></a>

## 02 · 连接、首图和显示证据

|分支与固定提交|合入关系|用途和设计|设计与研究|进度及下一步|
|---|---|---|---|---|
|`v1-codex-connecting`<br>[`b177fa96e`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/b177fa96eb1c7fdceede15587b2f49ae7af7de7d)|未合入|**连接等待界面**。按直连探测、路径建立和等待画面展示状态，可取消并减弱动效|[观看窗口的连接进度](roadmap/02-connecting.md)|有交互回归，需核查失败、重连与输入保护|
|`v1-codex-first-frame`<br>[`2e24bf942`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/2e24bf94240158239676ae047ca2cea8c6203a67)|未合入|**首图探索**。拆开前置窗口、首幅像素和补清晰时间|[第一次看到桌面就清晰](roadmap/02-first-frame.md)<br>[首图清晰度与传输实验](roadmap/02-first-frame-experiments.md)|基线与实验均保留，未满足全部世界|
|`v1-codex-startup-measure`<br>[`ad9766f8f`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/ad9766f8fd62d17cdf418d828a0fbce2f9ef2264)|未合入|**起步测量**。用真实解码像素区分缩放、编码失真和首图字节|[首帧亮度核验](roadmap/02-first-frame-verification.md)|有重复试验，需保留运动与低带宽反例|
|`v1-codex-first-timing`<br>[`2a708ff77`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/2a708ff770d82d6e76f3f40659e38c08f73c6f09)|未合入|**首幅阶段计时**。按同一幅关联采集、编码、首包和解码，禁止跨帧代填|[首帧从采集到解码反馈](roadmap/02-first-timing.md)|待校验缺失阶段和换路清零|
|`v1-codex-first-submit`<br>[`712baf3c4`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/712baf3c4a0e6d3a36191a65b9618ad2a86f699e)|未合入|**界面首幅提交**。关联解码序号、帧槽等待和实际提交，丢弃旧确认|[从用户发起观看到首幅提交](roadmap/02-first-submit.md)|界面提交可测，物理屏幕仍需实测|
|`v1-codex-first-view`<br>[`3db3a91e5`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/3db3a91e5fd4f801279c24b31889452f8d2967ab)|未合入|**重传后首次显示**。只用实际交付的重传确认进度，拒绝重复计数|[第一幅画面到达时，桌面已经变化了吗](roadmap/02-first-visible.md)<br>[区分正在送达的首图尾片和已经丢失的分片](roadmap/02-progress-clock.md)|有 00098 回放，复查丢尾片与计时|
|`v1-codex-first-live`<br>[`7cb076081`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/7cb0760814b1a5a04ffead01d04680ffe126dfce)|未合入|**首图是否过时**。首次显示同时比较原采集帧和当前桌面，记录最近变化|[首次实际显示的配对检查](roadmap/02-visible-check.md)<br>[第一幅画面到达时，桌面已经变化了吗](roadmap/02-first-visible.md)|有时效量尺，静止原稿高分不能代替当前桌面|
|`v1-codex-visible-check`<br>[`8662248ea`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/8662248ea7fad4b1a264cb5ffb3be6c46cc21016)|未合入|**首显严格比较**。同场配对首次实际显示、原稿时效和无图记录|[首次实际显示的配对检查](roadmap/02-visible-check.md)<br>[不同首图实验的 22 阶段对照](roadmap/02-flight-phases.md)|可检查缺测及过期，需和全程成本合看|
|`v1-codex-first-train`<br>[`fdd66c369`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/fdd66c3693af52c0f3aed393e856ff6e362885b6)|未合入|**首批发包策略**。比较首批包数、确认节奏与启动恢复，保留后续阶段|[不同首图实验的 22 阶段对照](roadmap/02-flight-phases.md)<br>[给首图尾片补发预留一次往返](roadmap/02-repair-budget.md)|首秒改善仍有整场退步，暂缓|
|`v1-codex-first-bytes`<br>[`b1fb04233`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/b1fb0423335fcfa0d2ce9489bb5b7a68776afb91)|未合入|**首图载荷诊断**。逐层拆算像素、编码与传输开销，对照首秒链路容量|[kbps 下首图的字节去向](roadmap/02-first-bytes.md)<br>[给首图尾片补发预留一次往返](roadmap/02-repair-budget.md)|186 kbps 下原片已超首秒预算，补发优化不够|
|`v1-codex-clear-start`<br>[`781fcfafd`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/781fcfafd205f4c49608aed347298df2d544709c)|未合入|**清晰首图实验**。显式开启验证路径，跟踪丢包、迟到纠正与退出|[首幅原图核验与首包反馈](roadmap/02-clear-start.md)<br>[首帧验证开启后的整场成本](roadmap/02-clear-ms144.md)|保留默认对照，真实 H.264 全场门槛未过|
|`v1-codex-first-compat`<br>[`f4b771f1e`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/f4b771f1e95c3d54a045e4e9f54da557e8e939f1)|未合入|**新旧端首图兼容**。能力协商决定是否启用，老端保持原有解码链|[首帧兼容性与重试](roadmap/02-first-compat.md)|需交叉测试两个方向及未知能力回退|
|`v1-codex-startup-host`<br>[`9071bafc3`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/9071bafc3ca7f37f4ecfd50fbdbcc951d277bf59)|未合入|**主机起步**。跟踪主机首图生成和调度，分开探测与首图路径|[回环实发与首图验收](roadmap/02-startup-host.md)|需同时验证软编、硬编及对端不支持|
|`v1-codex-verified-idr`<br>[`cc86e02f3`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/cc86e02f3e20bcd0bfcb8fbbcf406ff4b9dd05f4)|未合入|**关键帧核验**。解码实际发出的 H.264 IDR 并核验像素和参考身份|[首帧原尺寸 RGB 核验接口](roadmap/02-verified-idr.md)|已有软件验证，需核对失败回退和引用连续性|
|`v1-codex-gpu-first`<br>[`2ebb80a01`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/2ebb80a0149b7987d9328ac8598b389ad41158a9)|未合入|**GPU 首图读回**。区分硬件表面读回、可用像素与软件路径|[软件首图核验复用 GPU 读回](roadmap/02-readback.md)|有离线证据，显卡同步与读回需上机|
|`v1-codex-hw-proof`<br>[`baf357498`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/baf35749823f9879006bb099ed6e334c953fbfe5)|未合入|**硬件首图证据**。只提交一次并就地核对已完成输出，禁止借下一帧|[硬件首图核验能覆盖到哪里](roadmap/02-hardware-proof.md)|没有及时结果时须回退，真实硬编待验|
|`v1-codex-low-budget`<br>[`50f3638de`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/50f3638de5b813ba276e7ada8a11a2de70e741a0)|未合入|**低预算无图**。固定零帧和跨阶段超时场景，保留原时限与质量断言|[极低预算和小画面延后完成的首图诊断](roadmap/02-low-budget.md)|失败样本已定位，不能剔除慢网络|
|`v1-codex-static-detail`<br>[`b836e77b9`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/b836e77b95e46a5b8ade6f47286836ac2f57c60c)|未合入|**静态细节补偿**。按实际 IDR 匹配重建参考，校验补帧超限回退|[静止桌面文字边缘复现与修复试验](roadmap/02-static-detail.md)<br>[静止文字补清晰的真实 H.264 与…](roadmap/02-static-wire.md)|待对照静态文字、码量与陈旧引用|
|`v1-codex-static-visible`<br>[`5d7fc8bb6`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/5d7fc8bb60811d1f0df4b88b49693ee69d43ee80)|未合入|**静态跳块实验**。独立切换场景检测，检查跳块和重建参考|[静止桌面文字边缘复现与修复试验](roadmap/02-static-detail.md)|对照用途，确认运动画面不损失|
|`v1-codex-nv12-rows`<br>[`4c03182cc`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/4c03182cc3490ffc78a96aa95391e6d26cb786bc)|未合入|**像素转换**。完整行复用色度和输出缓冲，短平面与奇数宽度保留原结果|[NV12 解码画面转 RGB 的成本](roadmap/02-nv12-rows.md)|已有逐位比较，重跑边界和实际耗时|

<a id="group-07"></a>

## 02 · 首图编码与链路实验

|分支与固定提交|合入关系|用途和设计|设计与研究|进度及下一步|
|---|---|---|---|---|
|`v1-codex-h264-entropy`<br>[`f61cce021`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/f61cce021b740c82010e84ac32cccf815d6e6256)|未合入|**码流熵分析**。区分画面信息量、量化与封装开销|[H.264 首幅熵编码实验](roadmap/02-h264-entropy.md)|已有测量，理论上界不能当作节省量|
|`v1-codex-idr-envelope`<br>[`4e6993675`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/4e6993675aebba63146db53d1e576463275d58ae)|未合入|**可逆外封**。测量核验后关键帧的压缩和真实发送成本|[已核验 H.264 首图还能无损缩小…](roadmap/02-idr-envelope.md)|离线实验，需计解封和额外协议成本|
|`v1-codex-index-experiment`<br>[`673ca0204`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/673ca02049f27d48ec8a47fea6fc893c457d7b73)|未合入|**索引和边缘**。用独立夹具分离背景缩放、低通、边缘与下一帧误差|[首图重复色索引的无损编码实验](roadmap/02-index-coding.md)<br>[首幅 H.264 背景的码量与清晰度](roadmap/02-picture-budget.md)|需核对彩边和下一帧参考一致|
|`v1-codex-matte`<br>[`83979cc89`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/83979cc89ebfa9ff40cc208a04b7bb634603f010)|未合入|**底色与遮罩**。分离高对比放大下界与真实编解码损失|[首屏精确底色、遮罩延拓与半尺寸放大的…](roadmap/02-matte.md)<br>[色表索引的滚动差分实验](roadmap/02-mask-motion.md)|有双帧结果，边缘失真仍需逐图验收|
|`v1-codex-palette-start`<br>[`a40ddaaf6`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/a40ddaaf655f47abd5bc63f3134a34c752e49683)|未合入|**颜色索引首图**。稀疏上下文编码，逐图核对重建亮度|[将屏幕重复颜色从第一幅 H.264 …](roadmap/02-palette-start.md)|42 组亮度一致，仍需检查色度和总字节|
|`v1-codex-palette-motion`<br>[`3a66b8cab`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/3a66b8cab034f7148858aad8cbe274a84dcb711d)|未合入|**运动切换**。固定五条队满超时链，真实 H.264 双策略回放|[首图之后的静止丢包和滚动](roadmap/02-palette-motion.md)|保留 38 dB 和三秒断言，核验静转动|
|`v1-codex-row-startup`<br>[`b28cd949f`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/b28cd949fe8fa8c4cc0da80eadaf4c981c98377c)|未合入|**首图行复制**。同一 H.264 首图独立试验行间复用，回解核对下一帧|[首幅索引的行间复制实验](roadmap/02-mask-rows.md)<br>[首幅行间复制的 75 条微软开发轨迹…](roadmap/02-rows-replay.md)|逐像素验证与整场网络验收分开，未启用|

<a id="group-08"></a>

## 03–05、09 · 逐设备显示策略

|分支与固定提交|合入关系|用途和设计|设计与研究|进度及下一步|
|---|---|---|---|---|
|`v1-codex-display-options`<br>[`fcd32e0f7`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/fcd32e0f71f17325feeef287c1180c570901fefc)|未合入|**被控端帧率上限**。自动或指定上限交给源调度，网络和 CPU 仍可降档|[桌面被控端目标帧率](roadmap/03-display-options.md)|早期全局入口待替代，逐设备设置优先|
|`v1-codex-display-panel`<br>[`766c3ac6e`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/766c3ac6e3356cbe71a0cc0750d60da745655fd2)|未合入|**会话显示面板**。在会话内集中放置帧率、尺寸及画面选项|[观看窗口中的调节面板](roadmap/03-display-panel.md)|与浮动助手统一后检查窄窗和键盘操作|
|`v1-codex-display-ux`<br>[`4a1daeeee`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/4a1daeeeee2917a544600ff602beb15c0633fd1a)|未合入|**助手交互**。按会话状态显示可用选项，明确选中与不可用反馈|[观看面板的定位、键盘和帧率读数](roadmap/03-display-ux.md)|独立面板复测 24 组，需整合后再测|
|`v1-codex-viewer-preferences`<br>[`44c3f3a3c`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/44c3f3a3c5b4e7a22151da3712bf48e4d582f8d6)|未合入|**对端画面偏好**。由控制端请求目标，能力协商后由被控端限幅|[观看窗口的会话帧率上限](roadmap/03-viewer-preferences.md)<br>[桌面浮动助手按被控设备记忆](roadmap/03-desktop-per-peer.md)|需核验切换设备、换路以及旧端不支持|
|`v1-codex-frame-telemetry`<br>[`bcea118f7`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/bcea118f79922de284e96a334710048845dd8776)|未合入|**帧率证据**。分开采集、发送和显示，关联帧时间与限制来源|[观看端的接收与提交帧率](roadmap/03-frame-telemetry.md)|有统计实现，需对照源帧与实际提交|
|`v1-codex-rate-readout`<br>[`dd3e5554c`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/dd3e5554ccd1492aa33a55dddd133a08e0796d74)|未合入|**速率展示**。区分请求上限与实际速率，识别不可用样本|[观看端的帧率目标和画质回报](roadmap/03-rate-readout.md)|手测静止、断流、换屏后旧值清理|
|`v1-codex-frame-replay`<br>[`9f69a149b`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/9f69a149b03970e00038135ee29e021c0355e1a7)|未合入|**高刷时钟**。固定源保留周期余数，手选高刷保留纳秒周期|[高帧率源与固定发送目标的时钟复现](roadmap/03-frame-replay.md)|有 54 场回放，仍需检查真实唤醒、硬编和网络约束|
|`v1-codex-small-flight`<br>[`93784e762`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/93784e7626dca2ecc11447b5d82af6f0e7c263d8)|未合入|**固定帧率相位**。保持计划起点和跨拍余数，避免周期截断累积|[高帧率源与固定发送目标的时钟复现](roadmap/03-frame-replay.md)<br>[区分正在送达的首图尾片和已经丢失的分片](roadmap/02-progress-clock.md)|与高刷回放有交叠，复验 144、240 和 360 档|
|`v1-codex-quality`<br>[`209424e68`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/209424e68e53b27d41c3e4ca30ae62e2292e167d)|未合入|**画质和模式基线**。拆开清晰度偏好与日常、设计取舍，自动保留自适应|[本机发送画质](roadmap/04-quality.md)<br>[日常与设计模式](roadmap/09-design-mode.md)|旧版全局实现须和会话方案区分|
|`v1-codex-viewer-quality`<br>[`57797077c`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/57797077c1bda97c53bdbee16f4ffc7a6cecc9de)|未合入|**每次会话的画质**。协商流畅、高清、超清、原画、自动及设计偏好|[观看窗口的画质和设计模式](roadmap/04-viewer-quality.md)<br>[日常与设计模式](roadmap/09-design-mode.md)|检查助手逐设备记忆，设计模式帧率上限 30|
|`v1-codex-resolution`<br>[`8c2a8b297`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/8c2a8b2972d1756cfdf38ee6bed59bd242786105)|未合入|**分辨率选择**。跟随源屏、适应观看窗口或按约定尺寸约束画面|[会话中的传输分辨率上限](roadmap/05-resolution.md)|复验长宽比、缩放和旧端兼容|
|`v1-codex-limit-sim`<br>[`ce7dcf820`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/ce7dcf82038b4df0cecdaf3fe2423e9dcd3d5af7)|未合入|**尺寸限制仿真**。同一夹具对照受限与未受限源，检查缩放和网络影响|[持续打字时恢复到固定 720p](roadmap/05-limit-sim.md)|已有仿真，须对照输入坐标与动态切换|
|`v1-codex-design-pixels`<br>[`34bb9d77a`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/34bb9d77a0017cfa36b0fcf228ee84f28abcbbe8)|未合入|**设计稿质量**。测文字、灰阶与彩边，关联真实切片 QP 和编码搜索成本|[设计稿的 H.264 像素验收](roadmap/09-design-pixels.md)|首轮六场过三，第二轮过四，尚未放行|
|`v1-codex-design-audit`<br>[`cc5504532`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/cc5504532d77602c3f523db55a71a54e6d69a72e)|未合入|**设计模式低码率**。逐级核对预算、亮度色度残差、滚动和恢复|[从本地回解残差预补偿静止设计稿](roadmap/09-feedback.md)<br>[Mbps 下设计稿文字为什么补不清](roadmap/09-low-rate.md)|两场 3 Mbps 未恢复参考细节，保留失败|

<a id="group-09"></a>

## 06–08 · 多屏、壁纸、观看与手机

**08 已合并**。见 [08 合并记录](roadmap/08-acceptance.md)。下表仍是早期分支快照。06、07 待单独验收。

|分支与固定提交|合入关系|用途和设计|设计与研究|进度及下一步|
|---|---|---|---|---|
|`v1-codex-monitor`<br>[`a850ef7d7`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/a850ef7d7f4b1676a4520f86a7cbb39785b61589)|未合入|**多屏选择**。枚举显示屏并将采集和输入绑定同一目标|[从控制端切换远程显示器](roadmap/06-monitors.md)|先验选屏，再测断开、拔屏和跨屏坐标|
|`v1-codex-monitor-lifecycle`<br>[`9ddfa5f88`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/9ddfa5f88db44e0751ede06bcf4f120ed43c494f)|未合入|**切屏生命周期**。切换时清理旧输入与帧，隔离重连会话|[切屏、重连和拔屏时的键鼠交接](roadmap/06-monitor-lifecycle.md)|有状态回归，需真实热插拔和按键释放|
|`v1-codex-display-map`<br>[`ff7a0676c`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/ff7a0676c0ab7364e00b5df8855c63f07a3ec3f2)|未合入|**显示器布局**。按屏幕几何位置映射选屏操作，保留选择反馈|[多屏选择的位置示意与编号](roadmap/06-display-map.md)|验负坐标、主屏变更和不同缩放率|
|`v1-codex-wallpaper`<br>[`f4bbd0c0e`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/f4bbd0c0ef0165f6eb334adba7691b6623546a7e)|未合入|**隐藏壁纸**。按平台能力管理会话期间的临时修改和恢复|[在分享画面中隐藏 X11 根窗口壁纸](roadmap/07-wallpaper.md)|需检查多会话、退出和用户期间自行修改|
|`v1-codex-wallpaper-mac`<br>[`3b895c7c0`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/3b895c7c05d94a2b580b34aed4ec873dc9d0446b)|未合入|**macOS 壁纸**。区分显示器与原壁纸，按会话恢复|[macOS 共享画面隐藏壁纸的边界与…](roadmap/07-wallpaper-mac.md)|已有离线核对，需多桌面和实际权限复验|
|`v1-codex-wallpaper-windows`<br>[`8c35a97b2`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/8c35a97b2fc85d642d6cec4d4d5861d58a9bd082)|未合入|**Windows 壁纸**。保存环境并在终止时按持有状态恢复|[Windows 共享画面隐藏部分壁纸](roadmap/07-wallpaper-windows.md)|需真实多屏、多会话和异常断开验收|
|`v1-codex-view-only`<br>[`59d1d3a15`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/59d1d3a153d1158098b5137b0052eade6739ce03)|已随 08 合入|**只观看入口**。停止转发控制输入，切换时释放已按下的键鼠|[桌面远控窗口的仅观看开关](roadmap/08-view-only.md)|控制端本地暂停不提供被控端强制隔离|
|`v1-codex-host-view-only`<br>[`4b7ce101f`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/4b7ce101f988b66bbe079682c745b631bacdabcb)|未合入|**强制观看**。被控端按本机策略拒绝输入、文件和工具旁路|[被控端强制仅观看](roadmap/08-host-view-only.md)|有拒绝用例，需核查独立服务与新旧客户端|
|`v1-codex-mobile-view`<br>[`20d96f8b7`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/20d96f8b73c9a27a6c16a8630abf7c98d792be74)|未合入|**手机内核**。在 Rust 会话层处理选屏、观看和解码缓冲代际|[手机端显示偏好和仅观看的端到端接线](roadmap/03-mobile-core.md)<br>[手机切屏的连接、权限与画面交接](roadmap/06-mobile.md)|旧缓冲只归还，待原生端连通和掉线复测|
|`v1-codex-android-view`<br>[`2c3265cbf`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/2c3265cbf1b29b85311e4aa8fea7b2e2d40f402f)|未合入|**Android 会话助手**。设备偏好、切屏和观看共用会话状态，首画面前保护输入|[Android 浮动助手按被控设备记忆](roadmap/03-android-per-peer.md)<br>[Android 首次画面和重连](roadmap/02-android-first.md)<br>[Android 切换远程屏幕](roadmap/06-android-view.md)<br>[Android 仅观看](roadmap/08-android-view.md)|离线回归已有记录，真机验旋转、重连和触屏|
|`v1-codex-ios-view`<br>[`dff7c9bc6`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/dff7c9bc6a8887b27537df89b5e230a34844a02f)|未合入|**iOS 会话助手**。按设备恢复画面偏好，隔离旧帧，显示只读状态|[iOS 按远端设备记住显示偏好](roadmap/03-ios-per-peer.md)<br>[iOS 首帧等待与输入保护](roadmap/02-ios-first.md)<br>[iOS 多屏切换](roadmap/06-ios-view.md)<br>[iOS 仅观看](roadmap/08-ios-view.md)|离线回归已有记录，需真机切屏、前后台和触控|

<a id="group-10"></a>

## 10–12 · 授权工具、隔离桌面与窗口

|分支与固定提交|合入关系|用途和设计|设计与研究|进度及下一步|
|---|---|---|---|---|
|`v1-codex-agent-tools`<br>[`6d301a728`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/6d301a728e3e6e408293ac6634e6142aea6f2609)|未合入|**命令与工具接口**。限制截图区域和输出，MCP 复用本机受限授权|[本地协作工具 · 第一步：指定屏幕和…](roadmap/10-agent-tools.md)<br>[本地 MCP · 一次授权，一张远端…](roadmap/10-mcp.md)|已有命令及单次截图，未开放任意控制|
|`v1-codex-agent-transfer`<br>[`3a2599fbc`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/3a2599fbc89377586c8508cc09c8e0b5b43a742d)|未合入|**受限文件传输**。单文件、明确方向和路径，校验目标与授权|[本地协作工具 · 单次授权上传与下载](roadmap/10-agent-transfer.md)|Linux 有受限上传下载，待真实双端与撤权|
|`v1-codex-agent-actions`<br>[`52af45453`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/52af4545333b190d7c0ec14e2f428244c17fab61)|未合入|**单步操作**。只允许经本机确认的指定文档滚动，校验窗口和图像|[本地协作工具 · 双方批准后滚动一格](roadmap/10-agent-actions.md)|有受控回放，待 Windows 实机核对|
|`v1-codex-mcp-process`<br>[`2fcaff883`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/2fcaff883d55dbec7695bcc46a1cea13c5925480)|未合入|**工具子进程**。隔离协议、标准流和授权生命周期|[客户端 MCP 子进程回归](roadmap/10-process.md)|已有子进程测试，复验错误输入与断管|
|`v1-codex-virtual-desktop`<br>[`9254271e4`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/9254271e4cb8fa191cc72158768f85ebb325f242)|未合入|**隔离桌面探索**。在 Linux 预检隔离条件，界定资源、磁盘和授权范围|[临时隔离桌面](roadmap/11-virtual-desktop.md)|未验容器、分享及 GPU，不能宣称隔离完成|
|`v1-codex-local-desktop`<br>[`04a66a67d`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/04a66a67d4b8b8183651c9a4416fda878c4d967a)|未合入|**本机实例生命周期**。以模板、配额和过期清理约束短时实例|[本地隔离桌面的应用模板与到期回收](roadmap/11-local-lifecycle.md)|35 项离线验证，实际运行环境待测|
|`v1-codex-sandbox-admin`<br>[`9d67621b9`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/9d67621b976a5f1a2c4b6afd988c87e4ff352262)|未合入|**实例管理**。限制管理员操作范围，按实例创建、查询和清理|[本地临时桌面管理实验](roadmap/11-sandbox-admin.md)|需在有 Podman 的环境验证权限与回收|
|`v1-codex-sandbox-view`<br>[`d971b833b`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/d971b833b07740fdf6fbeec87496d8c20e97e72f)|未合入|**来宾预览**。只读快照提供可见性，和真实输入通道分开|[本机只读查看来宾桌面的一帧](roadmap/11-guest-preview.md)|仅本机预览，待真实来宾和授权分享|
|`v1-codex-app-share`<br>[`6bcdcc4f5`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/6bcdcc4f5a024ce46238da31378031f706794077)|未合入|**应用级共享**。通过 Wayland 门户只选单窗口，拒绝整屏混入|[单应用共享：Linux 单窗口只读实验](roadmap/12-app-share.md)|只读实验，待真实门户核验|
|`v1-codex-window-share`<br>[`bb03db58b`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/bb03db58b94de00513d86f90056eaef0d312e0b0)|未合入|**窗口观看授权**。本地确认、指定观看端与停止，传播撤权|[单窗口共享：本机确认、仅观看和停止](roadmap/12-window-share.md)|需测试误选屏幕、撤权、重连和关闭|
|`v1-codex-window-limits`<br>[`feed35db6`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/feed35db6403a56859ac4a5cf1deb0fcb2fda452)|未合入|**窗口管道生命周期**。监听关闭与拥塞，终止采集和过期画面|[单窗共享的授权寿命与本地停止](roadmap/12-window-lifecycle.md)|离线回归已有，待管道实测，未开放窗口输入|

<a id="group-11"></a>

## 文件、剪贴板与专项测试

|分支与固定提交|合入关系|用途和设计|设计与研究|进度及下一步|
|---|---|---|---|---|
|`v1-codex-clipboard-replay`<br>[`153fa8f4f`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/153fa8f4f33a1c9ce9e5f6b106b25549dc2e6643)|未合入|**跨端按需粘贴**。按清单和内容分离的路径回放跨端复制粘贴|[X11 交替复制时保留本机新内容](roadmap/clipboard-replay.md)|保留 Linux、Windows 和 macOS 互操作复现|
|`v1-codex-paste-activity`<br>[`30347cb35`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/30347cb3578fed317b327b3027e0be183eab3280)|未合入|**粘贴传输进度**。小窗保留文件数、速率和取消，约束长错误提示|[多批粘贴进度与小窗口](roadmap/clipboard-activity.md)|需实测多文件、进度展开、取消和重试|
|`v1-codex-paste-queue-check`<br>[`e003cd869`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/e003cd8695fe6f7bb4e624ae8f4ad7e988a2b629)|未合入|**并发粘贴队列**。核查清单撤销、取消和并发重试次序|[桌面剪贴板按需粘贴与取消复核](roadmap/clipboard-queue-check.md)|已有并发检查，需真实双向同时粘贴|
|`v1-codex-paste-refresh`<br>[`b81abd178`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/b81abd1788ab646e9bfba0492bfa05de4d0d7eb2)|未合入|**重复复制同一路径**。按 X11 所有权事件刷新内容，保留旧端兼容|[X11 同路径文件重新复制](roadmap/clipboard-refresh.md)|有同路径复现，需桌面文件管理器联调|
|`v1-codex-cover-clipboard`<br>[`bf67f07ec`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/bf67f07ec4519d53c9556b7b6a90f4c638981c46)|未合入|**剪贴板异常**。覆盖默认能力、符号链接、通道超时和批次结果|[X11 交替复制时保留本机新内容](roadmap/clipboard-replay.md)<br>[桌面剪贴板按需粘贴与取消复核](roadmap/clipboard-queue-check.md)|补充负路径，和实现一起复跑|
|`v1-codex-cover-files`<br>[`c0bd9f52d`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/c0bd9f52dc815ee99d00c2edf026da3dfd05e94f)|未合入|**文件失败隔离**。覆盖空目录限额、错误回执和父目录失败后续传|[桌面剪贴板按需粘贴与取消复核](roadmap/clipboard-queue-check.md)<br>[F1：文件传输的失败原因对照表](research/F1-file-errors.md)|验证失败不会吞掉同批其他文件|
|`v1-codex-cover-gui`<br>[`10891dfd4`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/10891dfd4df3e5a3fe056b538201a3eb94620b8a)|未合入|**界面交互测试**。检查凭据纹理、按钮定位、传输图标及真实点击|[观看面板的定位、键盘和帧率读数](roadmap/03-display-ux.md)<br>[界面设计](design/peerdesk/MASTER.md)|与后续布局测试重叠，保留新增断言|
|`v1-codex-cover-net`<br>[`cada459c3`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/cada459c320a87f41b7739baef40696cf6c7769c)|未合入|**协议回环**。在 QUIC 中验证观看、工具授权、选屏和异常收尾|[被控端强制仅观看](roadmap/08-host-view-only.md)<br>[从控制端切换远程显示器](roadmap/06-monitors.md)|需和各能力实现一起跑，保留旧端|
|`v1-codex-cover-sessions`<br>[`28e11b33f`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/28e11b33f341e09eaf1a651276883ef3bc734711)|未合入|**会话切换负例**。旧键鼠未释放时让切屏重连超时拒绝|[切屏、重连和拔屏时的键鼠交接](roadmap/06-monitor-lifecycle.md)|复验超时后重试与键鼠释放|
|`v1-codex-cover-tools`<br>[`425223219`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/425223219163c787495aa057b753ee7edc329768)|未合入|**本机授权负例**。模拟窗口、文档和双端回环，验证一次授权|[本地协作工具 · 双方批准后滚动一格](roadmap/10-agent-actions.md)|离线断言不能代替桌面权限实测|
|`v1-codex-cover-window`<br>[`327a4fe5b`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/327a4fe5bc457281be9e148c395ed6150ff6128d)|未合入|**窗口共享失败**。覆盖启动失败、管道中断和监听关闭|[单窗共享的授权寿命与本地停止](roadmap/12-window-lifecycle.md)|局部 14 项验证，待门户联调|
|`v1-codex-cli2`<br>[`4d7ff68cb`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/4d7ff68cbe14fa47dd111f0efd197cbda64078bf)|未合入|**命令兼容性**。复验服务器换证、上传链接、授权误连和断管|[客户端 MCP 子进程回归](roadmap/10-process.md)<br>[本地协作工具 · 单次授权上传与下载](roadmap/10-agent-transfer.md)|以拒绝路径为重点，配套实现核验|
|`v1-codex-files2`<br>[`5c2f429b2`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/5c2f429b2cbb1cbe59155c4159f8d7251fd8ed4d)|未合入|**传输回执**。复验缺失回执、老端整批拒绝和冲突恢复|[桌面剪贴板按需粘贴与取消复核](roadmap/clipboard-queue-check.md)<br>[F1：文件传输的失败原因对照表](research/F1-file-errors.md)|补齐协议异常，需与真实系统粘贴合测|
|`v1-codex-net2`<br>[`764eff033`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/764eff03388d4a2c9ddf752e51809ecb4a5a6e45)|未合入|**网络异常覆盖**。隔离回环复验半流终止、单次授权和阶段反馈|[桌面集成、反馈计时和历史回放](roadmap/00-round8.md)<br>[客户端 MCP 子进程回归](roadmap/10-process.md)|与覆盖率集成有重叠，按新增断言选取|
|`v1-codex-system2`<br>[`926293d4c`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/926293d4c5025e02049278ed0764bb2ef888fd54)|未合入|**系统配置回归**。检查无人值守写入失败、通知和服务器回退|[锁屏期间的会话切换与代理崩溃恢复](roadmap/01-session-recovery.md)<br>[桌面崩溃恢复与诊断](roadmap/01-host-health.md)|需真实桌面启动及权限失败验证|
|`v1-codex-visuals2`<br>[`d23b9a3d4`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/d23b9a3d49c3b12d098dd796b52c97ee3565f810)|未合入|**访问模式保护**。无效模式拒绝降级、禁止覆盖用户凭据|[界面设计](design/peerdesk/MASTER.md)<br>[桌面集成、反馈计时和历史回放](roadmap/00-round8.md)|复验安全密码、临时密码和无效配置|

<a id="group-12"></a>

## 历史 · 版本、服务与终端

|分支与固定提交|合入关系|用途和设计|设计与研究|进度及下一步|
|---|---|---|---|---|
|`main`<br>[`c25845f66`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/c25845f6691211be65d8f34ccdf848112092337b)|已合入|**仓库起点**。初始化代码树，供追溯共同历史|[接手说明](HANDOFF.md)|只作源头记录，开发跟随 v1-codex|
|`v1`<br>[`633312708`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/633312708fb9e7d734da5ec869cf49f8cfe87b87)|已合入|**早期交付主线**。承载桌面、协议和自建服务，保留当时工作约定|[接手说明](HANDOFF.md)<br>[版本与协议](compat.md)|已有共同历史，后续改动另验|
|`plan/peerdesk-hd-and-services`<br>[`3c93dfdab`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/3c93dfdabe1827abcdbf011131251fb93517a402)|未合入|**高清、客户端与服务规划**。拆分首图、身份、托管和自建边界，区分产品及协议版本|[C · 桌面与移动端](roadmap/clients.md)<br>[H · 第一眼就是清晰桌面](roadmap/first-picture.md)<br>[S · 自建服务兼容与可选扩展](roadmap/service-boundary.md)<br>[版本与协议](compat.md)|规划文档已收录，未据此启用线上服务|
|`dev`<br>[`88134f695`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/88134f695a527c25c514722b97a5590679822feb)|未合入|**早期交付研究**。整理清晰度和延迟历史及单窗口方案|[PeerDesk 清晰度与延迟：方案…](research/HISTORY-clarity-latency.md)<br>[单窗口 / 单应用 / 无缝](research/R-window-mode.md)|研究存档，结论按当前量尺复核|
|`devices`<br>[`8f2696075`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/8f2696075298be8d0633815eaef91d654a0583ff)|未合入|**设备骨干试作**。账户和设备命令行验证身份到设备的映射|[版本与协议](compat.md)<br>[O. 账户和订阅技术调研：Supab…](research/O-accounts-research.md)|当时未跑测试，不能用于正式登录|
|`devices-s1`<br>[`4acff3a9a`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/4acff3a9a6ad9ae87f007cf44b175163c0a6a7d3)|未合入|**设备骨干第一阶段**。统一在线时长语义、满天边界与兼容协议|[版本与协议](compat.md)<br>[O. 账户和订阅技术调研：Supab…](research/O-accounts-research.md)|有边界修订，需与当前身份方案对齐|
|`presence`<br>[`785260cf5`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/785260cf57956aa53f939e905318d4249b98d07a)|未合入|**设备在线状态**。信令端限制查询频率，客户端按需查询|[版本与协议](compat.md)<br>[O. 账户和订阅技术调研：Supab…](research/O-accounts-research.md)|试作，需验证隐私与限流|
|`panel`<br>[`245a68be9`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/245a68be9c084e6b80b691b925f3244e6a1099b6)|未合入|**旧管理面板**。展示集群、中继用量和管理操作|[S · 自建服务兼容与可选扩展](roadmap/service-boundary.md)|历史原型，计费与托管业务另行验收|
|`ui-stage3`<br>[`b17b4afba`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/b17b4afbab1eb0f7277585b79aa933a97c13af4e)|未合入|**紧凑桌面**。缩小主窗口并收拢远程工具栏|[C · 桌面与移动端](roadmap/clients.md)<br>[界面设计](design/peerdesk/MASTER.md)|早期试作，按最新界面复核|
|`term-t2a-wip`<br>[`bcfdaf1cc`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/bcfdaf1cc986194d068cc21ebea4f4973c23f17c)|未合入|**终端开发备份**。记录终端阶段性改动与工作区现场|[N：终端、文件管理、界面的打磨计划](research/N-terminal-files-ui-plan.md)|未完成，查尾提交的父提交及差异|
|`wip/flow`<br>[`e1026c87a`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/e1026c87a68cc48ba5b0043fdcdd036e405b234b)|未合入|**流控备份**。保留流量控制现场及兼容设计|[F4：画面、终端、文件三条连接之间的…](research/F4-flow-control.md)|未完成，不作当前实现依据|
|`wip/mobile-narrow`<br>[`fdf0b5051`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/fdf0b5051c258eff0030eb8a774f2ff5a44848e8)|未合入|**手机窄带备份**。保存移动链路限速实验现场|[一次桌面变化实际等了多久](roadmap/00-response-waits.md)|未完成，核对后续分段计时|
|`wip/relay`<br>[`5d643aaf6`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/5d643aaf619371b7aa6d48edd9d230982040ab6f)|未合入|**中继备份**。预览期中继路径和服务配置现场|[S · 自建服务兼容与可选扩展](roadmap/service-boundary.md)|未完成，需复核配置与升级路径|
|`claude/android-release`<br>[`505797190`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/505797190e1a2228f5e9dd52cfaa658771c646f4)|已合入|**Android 预览发布**。固定签名身份，预览保留诊断级别|[Android 签名](android-signing.md)|历史发布路径，正式版另验日志级别|
|`claude/fm-tweaks`<br>[`29922bc66`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/29922bc6612aa154985468b09ec7a231cf8b401d)|已合入|**文件管理交互**。标题识别对端、处理空目录并记忆路径|[N：终端、文件管理、界面的打磨计划](research/N-terminal-files-ui-plan.md)|历史功能，跨端文件仍需回归|
|`claude/file-cancel-flaky`<br>[`c56cc5e78`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/c56cc5e7890d98370b97fde396eb6cc4fab497ef)|未合入|**取消和回执竞态**。先回收已发完文件的结果，区分已写与取消|[F1：文件传输的失败原因对照表](research/F1-file-errors.md)|独立修复，核查部分完成时的结果|
|`claude/nat-probe-role`<br>[`2bdbca9d1`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/2bdbca9d1b8c3a58d4834a30c337381e1f567220)|已合入|**穿透探测与交接**。记录信令角色、探测与交接状态|[F. NAT 穿透](research/F-nat.md)<br>[接手说明](HANDOFF.md)|历史接手点，按当时协议追查|
|`claude/notes-1207`<br>[`4f6a7a296`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/4f6a7a29683a203b9a9ee78909eadc242c210a4e)|已合入|**延迟诊断需求**。记录拆分两端耗时的需求|[接手说明](HANDOFF.md)<br>[弱网停顿的帧与分片证据](roadmap/00-frame-timeline.md)|历史待办，逐帧研究见后续记录|
|`claude/preview-ops`<br>[`6335e0fca`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/6335e0fca01f2cf7bba58e228c7f4ad355de993a)|已合入|**会话诊断上传**。会话记录过大时验证省略路径|[匿名指标报告：每次远程结束后把指标发…](research/O-metrics-report.md)|历史上传链路，需保持脱敏和失败回退|
|`claude/preview-update`<br>[`f5ce8bc88`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/f5ce8bc8817c962d088ae08d5c2ea58a4dff5769)|已合入|**预览更新**。会话日志与更新分配独立流类型|[版本与协议](compat.md)<br>[I. 硬件编解码](research/I-release.md)|历史更新路径，发布仍需版本兼容矩阵|
|`claude/shared-chrome`<br>[`c706f005f`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/c706f005fb550d684123fb4df187f2787d0665cd)|未合入|**专属浏览器**。独立浏览器会话，研究登录和隔离风险|[专属 Chrome：在 Mac mi…](research/S-shared-chrome.md)|停在早期验证，不能作为隔离交付|
|`worktree-agent-aa350fb390850f11b`<br>[`e48925d60`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/e48925d60a1851831662371d0b018c140c8d1af0)|未合入|**延迟提供剪贴板**。在系统请求时提供跨端内容|[F：远程剪贴板虚拟文件](research/F-clipboard-files.md)<br>[X11 交替复制时保留本机新内容](roadmap/clipboard-replay.md)|历史按需路线，复验系统预读与撤销|
|`worktree-agent-a8b1b3f174e8aa283`<br>[`4a0cc3309`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/4a0cc33094169235ba437774fc4fccba980da0da)|未合入|**端口映射和网关**。覆盖没有 IPv6 的探测与回退|[F. NAT 穿透](research/F-nat.md)|旧环境覆盖率记录，需真实网络复验|
|`worktree-agent-a5dace8a1cc798296`<br>[`f47089141`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/f47089141e5b9c11b029811e494baf9228fdf302)|未合入|**音画同步**。控制端播放缓冲配合电影模式|[PeerDesk 远程音频调研：Ne…](research/H-audio.md)|旧播放候选，核验交互时延|

<a id="group-13"></a>

## 历史 · 传输、测量与数据

|分支与固定提交|合入关系|用途和设计|设计与研究|进度及下一步|
|---|---|---|---|---|
|`a1-s5`<br>[`070a950f1`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/070a950f1ba08847648020189bfa5e54bb11402c)|未合入|**仿真结果核算**。扩展结果字段、扰动口径与对账脚本|[A1：全模型仿真](research/Q-redesign/a1-plan.md)|未审快照，核对字段单位|
|`a2-path`<br>[`d5c6974ea`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/d5c6974eac3199ebc0c3d9e731e162d29311c3d2)|未合入|**路径模型**。在内核拆分链路各层|[PeerDesk 传输层调研：实时交…](research/A-transport.md)|未完成，以当前世界模型复核|
|`analysis`<br>[`5c2e7fa95`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/5c2e7fa95cbd12d578ace73897dcf8207ada0f13)|未合入|**帧率和码率分析**。比较无线和局域网下的帧率维持问题|[帧率和码率为什么保持不住](research/P-fps-bitrate.md)|旧日志研究，仅引用归纳结论|
|`data-4g-1128`<br>[`14a1e80d5`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/14a1e80d5b8ab81d168903e8daef21b47b7ae20d)|未合入|**手机蜂窝直连**。被控端逐秒统计观察 IPv6 直连|[帧率和码率为什么保持不住](research/P-fps-bitrate.md)|单次观测，不能用作网络真值|
|`encfix`<br>[`30802d6f5`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/30802d6f541aef56bcc8722270a32d08f5546cfc)|未合入|**大变化帧预算**。按变化面积估算大帧能否赶上时限|[L. 传输与画质控制的总框架](research/L-framework.md)|实验未交付，检查码量峰值|
|`fpsfix`<br>[`e6ee2ad3c`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/e6ee2ad3c12b77c3f2609c274dc050c6a09cd95e)|未合入|**帧率控制试作**。保留第二阶段码率控制中间状态|[帧率和码率为什么保持不住](research/P-fps-bitrate.md)|未完成，不作默认方案|
|`jitter-rca`<br>[`aea668636`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/aea668636dfcfeee5e88c6713db674bbc9449700)|未合入|**停止交互后的恢复**。按最近大帧交付估算原尺寸关键帧代价|[控制端显示：放大时字不能被抹软](research/V1-display.md)|旧原型，待验证运动到静止切换|
|`lab`<br>[`236083a6d`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/236083a6de055555cd9d057a9f4064ff35e26b12)|未合入|**双端联调环境**。连接预检、控制端超时与被控端等待分离|[PeerDesk E2E 仿真与真实…](research/E-e2e.md)|历史实验配置，未调度运行器|
|`lan-replica`<br>[`89d61486b`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/89d61486b49496396e097d61f85985b9ed761f51)|未合入|**局域网重放**。按参数切换估计器以比较 GCC|[L. 传输与画质控制的总框架](research/L-framework.md)|旧量尺，需固定输入和控制器身份|
|`latency`<br>[`ad603d05e`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/ad603d05ef1d4fe3b748d41838522b08f4cad929)|未合入|**两端记录配对**。按帧号和大小比较相对最快帧的附加延迟|[弱网停顿的帧与分片证据](roadmap/00-frame-timeline.md)|相对时延分析，不能直接代替绝对时延|
|`queue-head`<br>[`6e516e2d8`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/6e516e2d866e823595a268bfb8f57eeb9579bf8f)|未合入|**发送与接收框架**。对照 WebRTC 分工，核对仿真乱序和实际差距|[L. 传输与画质控制的总框架](research/L-framework.md)<br>[首次报告与提前探测](roadmap/00-reorder-factor.md)|历史调研，部分方案另行保留|
|`rate2`<br>[`b6e4385e0`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/b6e4385e0388b67a8a4235c0a4af424476e24908)|未合入|**速率基准**。实测首图时限并整理固定回放基准|[微软轨迹 12 条 × 12 个种子…](research/data/ms-traces-baseline-2026-11-28.md)|用于追溯，不能据此放宽当前指标|
|`v1-squeeze`<br>[`6bcf5d5c1`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/6bcf5d5c136df01421f08727d855764a461f7234)|未合入|**帧压缩时间量尺**。按送达是否跟得上区分观测与下界|[frame-v1：按帧测量的码率控制](research/V1-framecc.md)|候选，需核对小帧和发送空闲|
|`claude/estimator-v1`<br>[`87e777518`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/87e777518a57f004848300def513a896c30b1815)|未合入|**估计器对称规则**。最少三包作为测量条件，比较无线与固定世界|[ms144 的 798 项回退从何时…](roadmap/00-baseline-history.md)|两道门槛未过，未交付|
|`claude/mobile-narrow`<br>[`15e158f52`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/15e158f526251df645cf4afa348827a37985a649)|未合入|**移动窄带延迟**。分段统计输入等待、发出时刻和硬编丢帧|[一次桌面变化实际等了多久](roadmap/00-response-waits.md)|量尺研究，需和当前采集阶段对齐|
|`claude/scale-up-107`<br>[`d1a1f90cc`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/d1a1f90cc9aafaab2d34bf62bc39975bec2c772e)|未合入|**升分辨率诊断**。记录尺寸恢复、帧控和瓶颈测量|[控制端显示：放大时字不能被抹软](research/V1-display.md)<br>[frame-v1：按帧测量的码率控制](research/V1-framecc.md)|历史调试状态，需重新复现|
|`claude/send-gate-wip`<br>[`8c0bf88b3`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/8c0bf88b3fd6c951560e8f2cd961659f359cdf3b)|未合入|**发送闸门备份**。保留发送等待与纹理耗时排查现场|[实测：Windows 被控端的 10…](research/V1-sendgate.md)|中间状态，未通过交付验收|
|`claude/sim-pdsr-wip`<br>[`e1be089a0`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/e1be089a0b18334e56f1c4d5c510b56ec8c18c96)|未合入|**仿真逐帧导出**。以真机小帧为对照导出仿真记录|[弱网停顿的帧与分片证据](roadmap/00-frame-timeline.md)|中间量尺，核对缺测和字段含义|
|`claude/v1-scale-debug`<br>[`751321600`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/751321600f3d476084e21b76eb488c12726f9c6b)|未合入|**升尺寸调试一**。增加回环不升档诊断|[控制端显示：放大时字不能被抹软](research/V1-display.md)|临时输出，只作复现|
|`claude/v1-scale-debug-2`<br>[`ca38d4685`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/ca38d46859c5705ebef0e850812a4e2fb02f5259)|未合入|**升尺寸调试二**。第二个回环诊断快照，和第一版配对|[控制端显示：放大时字不能被抹软](research/V1-display.md)|临时输出，只作复现|
|`claude/wifi-txop`<br>[`76bd90c80`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/76bd90c801dd087267a6138c5c02e14840ecb67d)|未合入|**无线突发观测**。分析 TXOP 造成的容量高估和对称规则|[frame-v1：按帧测量的码率控制](research/V1-framecc.md)<br>[ms144 的 798 项回退从何时…](roadmap/00-baseline-history.md)|历史待审方案，需逐包对照|
|`claude/wifi-txop-estimator-wip`<br>[`e0a4e6849`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/e0a4e684978b130802b0299627248b22bb447dbc)|未合入|**无线估计器备份**。保存两份修复补丁和变体比较|[ms144 的 798 项回退从何时…](roadmap/00-baseline-history.md)|未交付，按固定提交复查|
|`claude/wifi-txop-wip`<br>[`09e2d5d68`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/09e2d5d6846a0e5ed044025bb4f9dca063d8470e)|未合入|**无线试验备份**。保存无线突发问题的早期实验状态|[frame-v1：按帧测量的码率控制](research/V1-framecc.md)|未审快照，不混入默认分支|

<a id="group-14"></a>

## 历史 · 编解码和桌面语料

|分支与固定提交|合入关系|用途和设计|设计与研究|进度及下一步|
|---|---|---|---|---|
|`claude/chrome-port`<br>[`9e900e953`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/9e900e953e90292b930fc9ee24e8199f0fbbec19)|未合入|**硬编码接入**。参考硬件输入路径，校验 SPS 与 Windows 解码兼容|[Chrome 怎么让硬件编解码在各家…](research/R-hw-codec-chrome.md)|需复核真机解码和回退|
|`claude/folio-stage0`<br>[`8cc18d3e5`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/8cc18d3e5d68b04fdcd3b0c8540069cf20012d95)|未合入|**桌面语料采集**。为 macOS 和 Windows 准备采集工具|[PeerDesk E2E 仿真与真实…](research/E-e2e.md)|当时尚未接入自动化|
|`claude/folio-stage0-save`<br>[`c1dd5c5fc`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/c1dd5c5fc8df6b0a680b67ef5eb869d36f0c8f47)|未合入|**语料分析备份**。保存分析代码和结果，未包含无损语料|[PeerDesk E2E 仿真与真实…](research/E-e2e.md)|重放前确认输入来源|
|`claude/hw-codec-research`<br>[`26f4c3682`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/26f4c368284a339fa6f0935bfaacbad645ec6529)|未合入|**硬编输入调研**。比较输入格式、零拷贝、帧率和码率控制|[Chrome 怎么让硬件编解码在各家…](research/R-hw-codec-chrome.md)|调研记录，先做单平台验证|
|`claude/mf-texture-v1`<br>[`047ac796c`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/047ac796cc7a599278167d9f1426359f36a94496)|未合入|**Windows 纹理编码**。分析显卡取帧状态机和实机数据|[W：Windows 被控端采集慢、切…](research/W-win-capture.md)<br>[软件首图核验复用 GPU 读回](roadmap/02-readback.md)|历史研究，按驱动与设备复测|
|`claude/mf-texture-v1-save`<br>[`b7dbae394`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/b7dbae394e814b933c6bd66d47f2cd73a09877ab)|未合入|**GPU 路径备份**。保存进行中的纹理编码改动|[W：Windows 被控端采集慢、切…](research/W-win-capture.md)|中间状态，未通过交付验收|
|`claude/vt-floor`<br>[`5ced6f0a3`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/5ced6f0a32b58e85848aae2baab4f6a330112d55)|未合入|**硬编码率下界**。按输入帧当时的码率评估下界变化|[硬件编码器的画质：为什么 Quick…](research/H-hw-encoder-quality.md)|候选，复验连续送帧和重配|
|`claude/win-decode-wip`<br>[`ca9850b5a`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/ca9850b5ab86b63af2079213c176bc3ea1b6d139)|未合入|**Windows 解码备份**。保留系统解码路径当时进度|[P-win-d3d11-decode…](research/P-win-d3d11-decoder.md)|未审快照，待真实设备验证|
|`mf-texture`<br>[`2638eafe1`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/2638eafe187210c15e12ed916d01476e90db06d4)|未合入|**纹理测量**。拆开纹理路径与测试自身等待|[W：Windows 被控端采集慢、切…](research/W-win-capture.md)<br>[硬件首图核验能覆盖到哪里](roadmap/02-hardware-proof.md)|量尺变更，复验异步输出归属|

---

每次单项验收后，更新对应行、顶部计数和[验收记录](roadmap/integration.md)。分支继续开发时先保存上一版的提交、失败场景和判定。不要删分支，也不要以当前分支头冒充当时的手测版本。
