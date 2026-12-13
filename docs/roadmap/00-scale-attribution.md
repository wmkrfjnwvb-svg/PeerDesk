# 五条原尺寸升档断言分别约束什么

2026-12-13，独立分支 `codex/h264-scale-attribution`，以 [acafbeb](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/acafbeb) 为分析起点。**两条调整各自修复一组互不重叠的断言。** 只准后继下界解除像素限制，恢复 2 项。只给缺乏新测量的动态预算封顶，恢复另外 3 项。五项都绿并不能解释历史三场和七次同源回落。未在产品增加策略、环境开关、日志或新阈值。

## 为什么只拆两个决定

[原始问题](00-network-policy.md)同时涉及对真实供给放行过晚、对平滑目标信任过高。历史 `169c224`、[合体候选](00-historical-acceptance.md)和[独立控制分支](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/c455dc5/docs/roadmap/00-scale-control.md)已验证过整组断言，合体结果不说明两种修正是否抵销。本次只检验这两条依赖能否独立成立。沿用已验证的受损关键帧窗口和缺片撤销，不再尝试主动叫醒、提前探测、降节奏或放宽时间。

- [仅撤销慢 ACK 的像素限制](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/5473d76d8eaae2082fcbafc8ada5bc8cede80cbc/crates/core/src/media.rs#L998)记为 `permit`。保留后继原片下界和时效处理。动态入口改回原来直接用发送目标，不用原始样本封顶。
- [仅给动态预算封顶](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/5473d76d8eaae2082fcbafc8ada5bc8cede80cbc/crates/core/src/media.rs#L941)记为 `cap`。仍收集全部证据，去掉向 `confirm_pixels` 授权的一次调用。原片下界依然参与正常起探。这个导出副本另向标准错误打印只读观察，便于复查。
- `lab` 是 `420162c` 原样。其 `crates/core` 与本次检查的 lab `04380e7` 无差异。`control` 是 `acafbeb` 原样。两条单独实验只在导出的 `acafbeb` 上各去掉一条决策输入。没有手工构造一个不带某个观测的回报。
- [v1 五项所在源码](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/7ebd23e5/crates/core/src/media.rs#L3140)与[实验源码](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/5473d76d8eaae2082fcbafc8ada5bc8cede80cbc/crates/core/src/media.rs#L3237)从第一项到第五项末尾连同中间的反例及测试辅助函数逐行比较。唯一差别是两处 `rate = Box::new(...)` 经网络模块包装为 `network = Network::new(Box::new(...))`。断言和输入未改。复用此前 420162c、acafbeb 的五项红绿记录，本次重新执行两个单独实验。

```mermaid
flowchart TD
    R[本地交网记录与到达报告对账] --> S[已采纳原始样本及其身份和时效]
    R --> D[当前关键帧已确认的服务]
    R --> G[较新的原片明确缺口]
    S --> T[平滑与利用率形成发送目标]
    S --> P{独立后继原片下界达到像素门槛}
    G -->|撤销旧资格| P
    P -->|permit| X[允许绕过旧 ACK 对像素预算的限制]
    S --> C{采纳的样本早于当前关键帧}
    T --> C
    D --> C
    C -->|是且有当前帧服务| M[用本次服务给目标封顶]
    C -->|是且没有本次服务| O[用未过期原始样本封顶或放弃本次动态升档]
    C -->|否| U[沿用原目标]
    M -->|cap| A[动态像素预算及传输时限]
    O -->|cap| A
    U --> A
    X -->|关键帧在途期间没有损失| A
    X --> I[静止恢复检查]
    T --> I
    K[关键帧真实大小及完成时长] --> A
    K --> I
```

图只覆盖启用逐包报告的 H.264 动态路径与相关静止检查。[采纳记录](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/5473d76d8eaae2082fcbafc8ada5bc8cede80cbc/crates/core/src/framecc.rs#L506)保留原始类型、采样值、交网和可见时刻。按计划节奏推算或仅收齐部分原片的下界不能授权。最近一条原始样本和报告里用来起探的最大下界也可能属于不同帧。[实际服务](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/5473d76d8eaae2082fcbafc8ada5bc8cede80cbc/crates/core/src/media/network.rs#L193)只认现有查询选出的当前关键帧，没取到不表示网络没传过。正常调速、起探和后续补片不读取新的像素资格。

## 五条断言原样配对

[完整测试名和结果](evidence/2026-12-13/scale-attribution/tests.csv)。数字为实际采用的千分比，斜线两侧是同一测试里的两个边界输入。

|原用例|lab|permit|cap|control|什么证据改变决定|
|---|---:|---:|---:|---:|---|
|packet_capacity_evidence_releases…|500|1000|500|1000|后继下界 1,750,000 bps，高于原尺寸需求|
|packet_bounds_keep…|500 / 500|500 / 1000|500 / 500|500 / 1000|599,039 不够，599,040 刚好够|
|ownership_a_weak_lower_bound…|1000|1000|500|500|当前目标 21,000,000，原始下界 960,000，1080p 要求 1,347,840|
|ownership_a_raw_narrow…|1000|1000|500|500|目标仍为 2,948,232，最新瓶颈样本仅 240,000|
|ownership_packet_evidence…|1000 / 1000|1000 / 1000|1000 / 500|1000 / 500|交网后 2,000,000 µs 仍可用，再晚 1 µs 不可用|
|通过数|0|2|3|5|五个结果无交叉抵销|

1. **前两条没有重放整张网络。** 测试直接调用 `on_frame_bound`。第一条还向测试估计器给入 `AtLeast`。它们验证授权入口，不能单独证明真实原片完成、后继身份、无新缺口和停顿都成立。旧关键帧为 5,148 B，扣除 51,000 µs 往返，得到 539,297 bps。原尺寸 1280×720 每百万像素需要 650,000 bps，合计 599,040。三倍大小估算约 229 ms，已在 650 ms 时限内。因此正好只需要反证旧的像素限制。实际门槛和[关键帧传输时间检查](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/5473d76d8eaae2082fcbafc8ada5bc8cede80cbc/crates/core/src/scale.rs#L193)都保留。
2. **后三条由实际协议事件建立前缀。** 后发关键帧只收到控制 ACK，不能让先前的原始观测涨到目标值。分别核对独立下界、瓶颈观测和过期。最后一条的原片最晚于 9,120 µs 交网，样本 20 Mbps、目标 14 Mbps。2,009,120 µs 可用，2,009,121 µs 收到新 ACK 也不能续期。没有可靠预算时跳过本次动态升档，不给调速器写入零。
3. **两条入口并没有统一接管所有容量判断。** 新上限只在存在已采纳的更早样本时启用。没有前一条测量时仍有原来的启动路径。直接静止升档也沿用发送目标和自己的时间窗口。后继资格只影响原尺寸像素是否够用，无法绕过关键帧在途、传输时限或完成确认本身。

## 有哪些输入真正传到了尺寸

[每次开编检查](evidence/2026-12-13/scale-attribution/starts.csv)和[后继下界入口](evidence/2026-12-13/scale-attribution/grants.csv)均取自 `cap` 副本。只打印进入检查前仍在半尺寸的调用，含最后没有编码输出的尝试。共 496 次世界内动态检查，34 次升档预算不同于发送目标。其中 16 次有当前关键帧交付服务，18 次不具备可信预算。没有一次因此改变最后尺寸。**两个改变预算的世界恰好各有一次下界到达像素授权入口，八个静止世界都没有。**

`starts.csv` 的 `last_frame` 是上次出帧号，`last_key` 是已有关键帧。数值 0 在 `scale_budget_bps` 列表示没有此次动态预算，在 `service_bps` 列表示历史查询没有返回当前关键帧。采样时间可为 0，是否有观测应读 `sample_kind`。服务列从现有只读查询另取，用于核对事实，即使该检查没用到它也会记录。只有 `sample_frame < last_key` 且确实有原始样本才走封顶路径。`grants.csv` 是调用前的输入，没有表示已通过像素门槛。

|历史世界|动态检查次数|动态预算改变|到达授权入口的下界|v1 退项|冻结退项|
|---|---:|---:|---|---:|---:|
|09235 / 12|188|1|7,169,520 bps|0|13|
|02683 / 4|290|33|565,640 bps|0|16|
|05729 / 11|2|0|无|0|18|
|八个静止世界|各 2|0|无|0|无冻结表|

以下首个历史差异复用[独立五组短回放](evidence/2026-12-13/causality/origins.csv)，涉及 `93aaefc` 与 `7ebd23e5`，不能把历史构建直接等同冻结表。世界中的预算和尺寸由本轮回放确认。

### 09235 / 12，同一场里两种机制都被调用

1. 历史首差在约 67,707 µs 的首报告下界。两项归因还原后 133,332 µs 仍有第二帧尺寸差异。此刻现行路径只有当帧依赖计划节奏的 1.75 Mbps 样本，尚未出现独立后继下界。测试里直接给入的 1.75 Mbps 不能与这里的不可授权测量混为一谈。
2. 405,437 µs，后继 4 的 7,169,520 bps 确实足够，但此前关键帧在途有损，动态不能借用，静止不足 500 ms。505,308 µs 又有原片缺口，[原资格撤销](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/c5c0f4b/docs/roadmap/00-scale-withdraw.md)。窗口内最后一次开编检查为 499,995 µs。无论是否启用授权，首次打字、滚动和拖动后仍未恢复。
3. 第 169 帧已经显示，肯定反馈未及时处理。[误超时](evidence/2026-12-13/scale-trigger/README.md)触发第 172 帧重建。11,199,888 µs，上次采纳仍是第 47 帧，来自 4,999,950 µs 且不具独立下界。当前关键帧 172 本身已有完整本地时间窗内的交付记录，预算由 6,364,797 限至 2,507,305 bps，依然足以按原要求出第 173 帧。若仅查调速采纳，反而会因 47 已过期而错过这次恢复。详细失效例见[保持区间内的服务](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/3a306a3/docs/roadmap/00-scale-supply.md)。
4. [完整原片窗口](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/b62c9b5/docs/roadmap/00-scale-window.md)曾准许第 16 帧独立反证，模糊 12,063→1,558 ms，但对普通对照退 10 项。[限制后台节奏](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/1bbeab0/docs/roadmap/00-scale-pace.md)又令首个恢复关键帧晚显 16,251 µs。两次都假定“这次传得动”可以支撑随后长期原尺寸交互。前一次只解决了一次静止工作能否开始，后一次只改了首次重建节奏。此次没有再做同类放宽。

### 02683 / 4，原预算本来就不够

328,796 µs 第一帧因原片总数已知而先结算，4/5 片，样本 183,984 bps，目标 128,788。首图 548,688 µs 才获确认，首次后继检查 566,661 µs，尚未达到 599,040 bps。有关[结算时序](00-baseline-history.md#两场较晚分叉的隔离对照)的实验能复现冻结指标，但也比主对照多发 32,579 B。

- 最新关键帧 133 时，15 次已有服务，目标 127,355 被限至 88,526。随后 10 次已经不能采信 131 的旧样本。最新关键帧 169 时又有 8 次缺乏可信预算，159 属于未确认样本。三组原目标分别也都低于原门槛。
- 22,766,104 µs 进入像素授权的下界只有 565,640 bps，比门槛低 33,400 bps。它没有获得资格。全场仍为半尺寸，冻结 16 次，最长等待 906.2 ms。修正“弱下界不能被高目标放大”对本来就很低的目标没有改善作用。

### 05729 / 11，早在下一张关键帧之前就已分叉

108,227 µs 由原片总数结算 5/5 片，调速样本 1,003,968 bps，目标 702,777。133,332 µs 的第二次开编就已升档。此时观测属于当前关键帧 1，尚不存在比新关键帧更旧的采纳样本，也没有后继授权。现场查询到当前帧服务 392,064 bps，但两种规则都没有把它当作这一拍的上限。独立调速、实际供给与是否消费证据必须分开看。四臂最长等待均为 575.8 ms，冻结为 318.4 ms。这里最早要查的是测量何时收口及之后的参考修复。

## 八个静止场景逐例核对

[首图、升档、被判损失和重建记录](evidence/2026-12-13/scale-attribution/fallback.csv)。首张均为 4,352 B，按 1,200 B 向上取整仅 4 包，达不到把慢 ACK 解释为链路限制的 5 包条件。1440×900 的像素门槛是 842,400 bps。第二张的发送目标均为 1,050,000 bps，交编码器的是折算后的 840,000 bps。现有策略比较前者。首张曾有采样，但帧号就是当前关键帧，没有“更早的样本给新关键帧背书”这一前提。

q-0635 在 99,999 µs、其余七场在 333,330 µs 采集的第 2 帧均已升至 1000‰。回落时也全是 1000‰。这些世界中，新的授权入口为零次，动态封顶真正改变预算也为零次。

|世界|发送端判定|同源重建帧|QP|实显 µs|
|---|---|---:|---:|---:|
|q-0635|18–21 跳过|22|51|1952942|
|05604|42 超时，已显示|43|44|9511693|
|08303|34 超时，已显示|35|42|7655075|
|08923|31–33 跳过|36|41|7325095|
|07304|33 超时，已显示|34|43|7015941|
|03598|25、26 跳过|30|43|6591737|
|00309|41 超时，已显示|42|43|9506455|
|09002|对照未出现回落|无|无|无|

4 次实显后误超时、3 次确认越过缺口、1 场未回落。均保留原[同源显示研究](00-h264-temporal.md)的观察。只修正像素预算不改变后续参考链重建及 QP，不能解决这七次回落。

## 验证与复现范围

四臂各自与[主对照摘录](evidence/2026-12-13/scale-attribution/v1.csv)配对，历史三场所有非墙钟列及会话指纹逐一相同。与[冻结摘录](evidence/2026-12-13/scale-attribution/frozen.csv)的[47 项严格退步](evidence/2026-12-13/scale-attribution/frozen-comparison.txt)也逐项相同。原始四表分别为 [lab](evidence/2026-12-13/scale-attribution/lab-ms.csv)、[permit](evidence/2026-12-13/scale-attribution/permit-ms.csv)、[cap](evidence/2026-12-13/scale-attribution/cap-ms.csv)、[control](evidence/2026-12-13/scale-attribution/control-ms.csv)。八场普通静止的[阶段与逐帧文件](evidence/2026-12-13/scale-attribution/manifest.csv)各自与原 v1 逐字节相同，284 次实显，仍有[七次回落](evidence/2026-12-13/scale-attribution/drops.csv)。

本轮复用同工作树既有的 420162c 和 acafbeb 两个原始二进制、各自 09235 / 12 的 batch 行及静止表，补跑 02683 / 4、05729 / 11，并用 acafbeb 复核八场逐帧重建。两条拆分实验均重编并跑三场和八场。只用单核、软件 H.264、普通显示，无算法切换环境变量。拆分后未使用的函数有编译告警，E2E 构建另有既有 net 告警。合体版本之前完整核心 599 项通过，本次只为拆分执行原五项，没有重跑全库、同源实验、实机、45 场或 144 场。两条拆分臂故意缺失一部分判断，不单独交付到产品。

从本仓库根目录复验已存证据。历史对 v1 返回 0，对冻结返回 1。画质检查应仍检出七次回落。

```bash
e=docs/roadmap/evidence/2026-12-13/scale-attribution
for arm in lab permit cap control; do
  python3 -IB scripts/paired-compare.py --strict "$e/v1.csv" "$e/$arm-ms.csv"
  python3 -IB scripts/paired-compare.py --strict "$e/frozen.csv" "$e/$arm-ms.csv"
done
d=$(mktemp -d)
gzip -dc "$e/static.csv.gz" >"$d/static.csv"
gzip -dc "$e/static-frames.csv.gz" >"$d/static-frames.csv"
sha256sum "$d"/*.csv
python3 -IB scripts/frame_quality.py "$d/static-frames.csv" "$d/quality"
```

完整复跑用 `bash "$e/replay.sh"`。脚本导出四份独立源码，在本轮专用目录内串行复用依赖，原工作树不动。只对哈希匹配的核心源码应用[两处归因替换](evidence/2026-12-13/scale-attribution/ablate.py)。临时目录下各自的 `tests.log`、`ms.csv`、`static.csv` 和 `static-frames.csv` 为原始结果。`cap` 的 `nocapture.log`、`batch.log`、`static.log` 提供 `scale,start` 与 `scale,grant` 记录。按世界输入顺序、时刻 0 的首次 start 或测试名分组。计数示例只读临时目录输出，不用于控制。

```bash
# out 取 replay.sh 开头打印的临时目录。
awk -F, '$1=="scale" && $2=="start" && $7!=$8 {print $5,$7,$8,$13}' "$out/cap/batch.log" | sort | uniq -c
grep '^scale,grant,' "$out/cap/batch.log"
```
