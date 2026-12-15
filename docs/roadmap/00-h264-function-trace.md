# H.264 单场网络算法追踪与第 392 帧复核

**目标**　从原片交网开始，在一次仿真中看到哪个函数先收到了什么、按什么规则做出了决定，以及这个决定改变了哪些后续事件。仅用于单线程软件 H.264 仿真。分支 `codex/h264-p03-link-evidence`，未合入主线。

## 一次采集

在仓库根目录使用项目固定的 Rust 版本和与对照相同的软件 H.264 依赖。下面使用横带实验。复核默认版时一并去掉 `--features` 和 `--temporal`。构建目录用新的空目录，保留生成的源码和清单。

~~~bash
set -eu
run=$(mktemp -d)
world=crates/e2e/bench/ms144/worlds/c2f111ab04790e8f.world
bash scripts/build-network-trace.sh "$run/bin" \
  --features h264-link-service,h264-batch-confidence,h264-stationary-band
"$run/bin/trace" --network --temporal "$world" "$run/normal"
python3 -I scripts/network-trace.py "$run/normal" --frame 392
python3 -I scripts/network-trace.py "$run/normal" --frame 392 --chain --calls --function control_limit
python3 -I scripts/network-trace.py "$run/normal" --media 4128
python3 -I scripts/network-trace.py "$run/normal" --feedback 536 --function framecc
~~~

`--network` 同时开启已有的 `--encode` 和 `--departures`。常规 trace 只有显式标注的模块边界和决策。上面的[构建脚本](../../scripts/build-network-trace.sh)在临时副本用 Rust 语法树给普通函数、方法和 trait 默认实现插入调用作用域。函数名中保留文件和原行号，清单在 `bin/functions.csv`，构建版本和选项分别在 `bin/revision` 和 `bin/build-options`。禁止将这个副本用于打包。

## 十倍慢速执行与首差

~~~bash
"$run/bin/trace" --slow --temporal "$world" "$run/slow"
python3 -I scripts/network-trace.py "$run/normal" --compare "$run/slow" --calls
~~~

`--slow` 包含 `--network`。调度器按同一起点等待到仿真时间的 10 倍再继续，进度落后时不补加等待。慢速时推进时钟前刷新输出，可用 `tail -f "$run/slow/network.csv"` 实时看。传输、反馈、丢包、重传、解码及各种截止时间都保持原仿真时钟。发生在同一微秒的调用按实际顺序记录，不在函数之间人为插入网络延迟。

[查询器](../../scripts/network-trace.py)默认比较决策的仿真时刻、模块、对象和数值。加 `--calls` 后也比较每一次进入、退出、调用编号、父调用、参数和标量返回值。用 `--start`、`--end` 指定左闭右开的仿真微秒区间。比较返回 0 表示一致，1 表示首差或输入错误，错误会单独说明。日志缺行、父调用错配、时间倒退、调用栈未闭合都会报错。仅查看前几条时可用 `--limit`，这时不校验后续事件。跨版本函数移动会改变源码行号，优先看决策差异。

|字段|含义与边界|
|---|---|
|trace_id|复用核心库 TraceId，用世界哈希关联同一输入的重复运行。不同构建分目录存放|
|step、call_id、parent_id|严格递增的事件序号、当前调用入口序号、直接父调用入口序号。提前返回也有退出记录|
|at_us、elapsed_ns|仿真微秒和从开始记录到当前的实际纳秒。后者包含等待、记录与机器负载，不参与可复现比较|
|phase、function、detail|进入、退出、决策，源文件与函数或模块事件，基本标量和显式选择的判断依据。含 Instant 的计时函数保留进出时刻，墙钟耗时留给 encode.log|
|frame_id、media_seq、feedback_seq|帧、正向包和反向包各有独立编号，缺少关联时为 NA。--chain 用 pacing.csv 与 feedback.csv 补充关联，同一反馈可以涉及多帧|

作用域覆盖清单中的发送、接收、分片、重组、拥塞估计、帧率、缩放、预算、修复、仿真链路以及部分软件编码调用。编译期函数、异步函数、宏展开、第三方库内部和其他线程不在自动插桩范围。程序只对标量记录通用参数与返回值，复杂结构通过模块显式摘要。不会自动打印 self、图像或报文内容。每次仿真单独持有观察器，关闭时不格式化事件。仿真抽签与真实队列只供观察，不进入发送端。

## 职责与因果关系

~~~mermaid
flowchart TD
  A[帧准入和预算] --> B[编码器选 QP 与细化]
  B --> P[节奏器按实际令牌出队]
  P -->|序号与交网时刻| H[发送历史]
  P --> L[仿真链路排队和丢失]
  L --> R[接收端重组、纠错与超时]
  R --> D[解码和显示]
  R --> F[到达报告、确认和缺片请求]
  F -->|回程| V[反馈校验]
  V -->|逐包报告| H
  H --> M[原片收发窗口]
  M -->|收包速率和跨度| C[FrameCc 调速]
  T[后续试发上限] --> C
  M -->|独立证据| S[像素预算验证]
  C -->|编码目标| A
  S --> A
  V -->|送达覆盖范围| X[在途结算与参考状态]
  V -->|缺片| N[修复审批]
  X --> J[队列仲裁]
  N --> J
  J --> P
~~~

[687e9fd](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/687e9fd24997b91386975a6ca48a833fe626f54f)修正测量来源。节奏器出队时锁存批次速率，交网成功后才记账。后续试发上限留给控制器。原片窗口独立计算收发速率，先发后丢的包不能拉长已确认原片的发送跨度。单批可触发调速，不能凭此给像素预算授予独立下界。两帧之间核对接收速率时依然允许单独的接收侧证据。

|第 392 帧，种子 11|复算结果|
|---|---|
|24,499,755 µs，首包 4027|首批出队上限 16,578,087 bit/s，随后选出的试发上限 2,294,560 B/s|
|24,529,128 µs，包 4029 触发显示|显示等待 29,373 µs。显示早于本次反馈|
|24,567,268 µs，反馈 536|三个原片同时交网，接收跨度 500 µs。排除首到的 1,194 B，剩余 1,686 B 对应 26,976,000 bit/s。发送跨度为零，无法证明独立下界|
|调速决定|控制上限 18,356,480 bit/s，按既有规则把估计从 12,180,814 调至 18,271,221 bit/s，编码目标为 12,789,854 bit/s|

第 387 帧有跨批次证据，收包速率 8,016,216 bit/s。另一个[排序对照](00-h264-rs-order.md)中，种子 5 第 464 帧的 5,112,000 bit/s 来自同一批，只能证明接收速率。新单测还覆盖早一批全失、后一批同发及反馈乱序。控制器改动只影响试发值的单测验证了同一组收发时刻的证据不变。

[12 场核对](evidence/2026-12-15/05719/causes/windows.csv)共 6,544 帧、6,143 次实显、6,422 条非探测测量。原来 6,365 条的节奏字段与实际首批不同。新记录逐一匹配。发布了 28 条独立容量、11 条独立下界、312 条单批接收证据和 498 条未证实上调，其余 5,573 条无新发布。旧二进制记录保留字段布局，历史 pace 可能是后续计划。新记录无出队信息时写 0，CSV 写 NA。Rust 的 FrameMeasure 字段和 FrameEvidence 枚举发生变化，读取者要区分单位和证据类型。

## 六项退步为什么同时出现

重放[原单点干预](00-h264-rs-order.md)，只让第 392 帧的控制比较使用实际出队上限。对应[三组结果](evidence/2026-12-15/05719/causes/effects.csv)和[分阶段账目](evidence/2026-12-15/05719/causes/stages.csv)。

|严格项|原对照|单点干预|职责分开后|
|---|---:|---:|---:|
|帧数|547|546|547|
|探测字节|50,400|60,000|50,400|
|总发送字节|7,136,797|7,303,103|7,136,797|
|批准重传|672|702|672|
|双向网络丢失|575|578|575|
|画面等待 P95，毫秒|78.4|81.5|78.4|

1. 控制上限改小导致编码目标降至 11,604,656 bit/s。第 395 帧预算已经改变，但输出仍是 46,273 B。第 396 帧预算从 43,592 降到 39,552 B，QP 从 24 变 25，载荷从 969 变 629 B。
2. 前后向共用这条世界的随机序列。第 8,960 次抽签是 29，丢失门槛为 102‰。原来轮到视频包 4128，单点干预后轮到反馈 542。两个方向合计逐包核对，正向少丢 3 个，反向多丢 6 个。随机序列未改，包身份和顺序发生变化。
3. 两边最后一次细化均到 QP 12，末帧从 460 变为 459。后者在 26,966,397 µs 开始编码最后一帧，后续不再请求细化。2 秒期限在视频恢复前到达，28,975,000 µs 的检查触发 8 个探测包。原对照从 27,099,729 µs 计时，视频先恢复。
4. 视频前少批准 6 次重传，视频阶段多批准 36 次。总流量增加 166,306 B，分为原片 118,787、校验 2,309、重传 35,610、探测 9,600。不能把所有差额都归给探测。
5. 两边各有 359 次非首幅等待，P95 都取从零起的第 341 项。视频恢复后超过原来 78,359 µs 的等待从 4 次增至 6 次。分位点从第 485 帧换到了更早的第 249 帧，后者自己的等待时间未变。

## 对照重放与自动定位

[函数摘录](evidence/2026-12-15/05719/causes/trace.csv)保留了本次记录的调用号、仿真时刻、两方向的序号和决策。对照的前 2,517,321 条记录一致。第 2,517,322 条在反馈 536 处理期间首次出现不同，位于 `FrameCc::bound → control_limit` 的返回处，分别为 2,294,560 和 2,072,260 B/s。

同一函数在这份反馈里有两个调用方。第 2,517,322 条只生成起探候选。第 2,517,329 条是 `classify` 再取一次上限，随后 `adjust` 才改写估计。第 2,517,369 条分别输出 12,789,854 和 11,604,656 bit/s 的编码目标。两次运行都进入 `probe_on_bound`，都没有进入 `on_frame_bound` 或 `confirm_pixels`。第 2,517,601 条返回的出队节奏分别是 24,958,487 和 22,645,657 bit/s。可据此区分首次读到不同值的位置和首次影响后续行为的位置。干预只改离线副本的控制上限，绝不改发送端的原始测量。

第一次比较在第 688 条报告差异，源头是软件编码器的 `micros_since(Instant)` 返回了不同的机器耗时。加入失败用例，按输入类型区分系统计时与算法标量。系统计时函数仍保留两条调用事件，计时值由原有编码日志保存。比较器逐列核对，只有实际经过的纳秒数不要求相同。

接上面的 `run` 目录。在只有一份插桩副本的目录执行。单点实验专用脚本只复制该副本，保留正常构建。预期返回 1 且打印出 control_limit 的两个返回值。

~~~bash
proof=docs/roadmap/evidence/2026-12-15/05719/causes
bash "$proof/trace_counter.sh" "$run"/bin/source.*/ "$run/counter"
python3 -I scripts/network-trace.py "$run/normal" --compare "$run/counter/cap" --calls >"$run/first" || test "$?" -eq 1
grep 'control_limit.*return=2294560' "$run/first"
grep 'control_limit.*return=2072260' "$run/first"
python3 -I "$proof/trace_sample.py" "$run/normal" "$run/counter/cap" "$run/extract.csv"
~~~

用修正前的 25e903a 复跑 12 场，核对全部原片记录。排除编码器的三种机器耗时，控制事件仅允许两处诊断文字变化，原测量表仅允许修正首批节奏并追加明细列。其余 10 份文件包含发包、到达、反馈、画面和编码等信息。六个严格项还会从独立的逐包记录重建。下面两个世界目录的种子编号从 1 开始。

~~~bash
mkdir "$run/before"
git archive 25e903a3efbc894f1ddc0e124dd35a9e42c83148 | tar -xf - -C "$run/before"
(
  cd "$run/before"
  CARGO_TARGET_DIR="$run/old-build" cargo build --locked --release -p peerdesk-e2e --example trace \
    --features h264-link-service,h264-batch-confidence,h264-stationary-band
)
awk -F, 'NR>1 && $3=="ms-05719" {print $1,$38}' crates/e2e/bench/ms144/baseline.csv |
while read -r key seed; do
  file="crates/e2e/bench/ms144/worlds/$key.world"
  "$run/old-build/release/examples/trace" --temporal --encode --departures "$file" "$run/base/s$seed"
  "$run/bin/trace" --temporal --encode --departures "$file" "$run/current/s$seed"
done
python3 -B "$proof/windows.py" "$run/base" "$run/current" "$run/windows.csv"
python3 -B "$proof/causes.py" "$run/base/s11" "$run/counter/cap" "$run/normal" "$run/rebuilt"
~~~

全量两组复核沿用[原命令和验收脚本](00-h264-rs-order.md#复核)。插桩追踪与总分验收分开，原始 network.csv 保留在本地。函数编号和路径包含版本及行号，源文件后续变动时要在本次固定版本重放上面的归档验证。

## 追踪验收

本次插桩清单标出 910 个可插入作用域的函数定义及 141 个 const 或 async 定义。清单统计源码定义，运行范围还受构建开关和实际路径限制。种子 11 实际进入 460 个函数，连同模块边界共有 1,816,719 对进入和退出、72,569 条决策、644,274 个标量返回值。单份网络日志约 456 MiB。慢速执行 32,999,670 µs 仿真时间，末条记录为 330.078 秒。正常与慢速共 3,706,007 条事件逐条相同，仅排除 elapsed_ns。正常、慢速和不插桩三次会话指纹均为 `2984db1a494d986c`。两种追踪速度和不插桩对照的 12 份原日志分别一致，编码器机器耗时按原规则排除。

~~~bash
cargo test --manifest-path scripts/trace-functions/Cargo.toml --locked
cargo test --locked --release -p peerdesk-core --lib --features network-trace,h264-link-service,h264-batch-confidence
cargo test --locked --release -p peerdesk-e2e --lib --example trace --test e2e --no-fail-fast -- --test-threads=2
cargo test --locked --release -p peerdesk-e2e --test e2e light_activity_on_wifi_keeps_the_rate -- --ignored
python3 -I scripts/test_network_trace.py
~~~

## 报告新鲜度与可用容量

复查[上一轮的五次积压漏判](evidence/2026-12-15/05719/order/capacity-misses.csv)。这五项来自离线模型用编码目标推算剩余发送时间。产品实际使用的是报告中的排队观测，两者要单独核对。例如种子 11 第 398 帧，预算看到 14,899 µs，离线预测为 0，仿真真实积压为 8,844 µs。

[逐帧对时](evidence/2026-12-15/05719/causes/clocks.csv)发现五次对应的最近一次调速都是没有独立发送跨度的上调。其中四次预算仍在有效期。上轮用于替换目标的 Capacity 控制样本中，只有第 387 帧具有已确认的跨批次发送跨度。其余四次来自第 83 或 464 帧，仅能说明接收侧当时拿到了多少字节。

|第 398 帧开编时可见的记录|年龄|已知事实|
|---|---:|---|
|反馈 541|11,728 µs|接收统计为 8,452,800 bit/s，满足刷新预算时钟的条件|
|第 392 帧已确认的最后原片|199,998 µs|本批允许上调，目标 12,789,854 bit/s，独立发送速率未知|
|第 387 帧已确认的最后原片|534,845 µs|收发窗口有独立证据，当时测得 8,016,216 bit/s|

[Network::observe](../../crates/core/src/media/network.rs)在收到探测串或接收统计达到控制目标的一半时更新预算时钟。反馈 541 满足这个判据，却没有证明 12,789,854 bit/s 能持续交付。报告 541 刷新预算、报告 536 触发调速、报告 542 在单点实验中丢失，三者不能互相替代。也不能把 534,845 µs 前的观测当作现在的真值。下一步沿这一条链验证有证据时的有效服务区间及未知状态，保留没有积压的反例，禁止用仿真真值或世界名驱动产品。

复核命令复用本页的 current 目录，以及[原始排序对照](00-h264-rs-order.md#复核)产生的 `$root/results/rs`。

~~~bash
python3 -B "$proof/clocks.py" "$run/current" "$root/results/rs" "$run/clocks.csv"
~~~

## 预算差异如何改变 QP

继续用同一组正常、十倍慢速和第 392 帧单点干预的日志。对照[调用号、编码回写和两份字节预算](evidence/2026-12-15/05719/causes/qp.csv)，逐行从帧率、间隔、额外纠错、安全系数和排队复算 [Inputs::share](../../crates/core/src/media/budget.rs)，再核对 [QP 选择与回写](../../crates/media/src/qp.rs)。第 395–398 帧两边各自的开编时刻、速率年龄、队列延迟和平滑间隔全部相同，八次 rate_stale 都返回 false。

- 第 395 帧预算 45,427 / 41,217 B，最终同为 QP 23。编码器向下一帧回写 46,267 B。封装后是 46,273 B，拿封装长度计算会算错阈值。
- 第 396 帧连续变化，按上一帧编码大小逐级乘 1000 再整除 1104。QP 24 估计 41,908 B，QP 25 估计 37,960 B。正常预算 43,592 B 在第一级停下，干预预算 39,552 B 必须再走一级。两次调用分别是 2,531,557 和 2,531,927。编码器实际输出 963 / 623 B，这时参考画面和给后续帧的大小记录开始分开。
- 第 398 帧反馈 541 只在上述分叉以后到达。两边都按 14,899 µs 排队计费。按平滑的 34,417 µs 算出的选 QP 预算是 30,716 / 27,870 B，按固定 33,333 µs 算出的码率预算是 29,750 / 26,992 B。即便只读对照中把 11,728 µs 换为 534,845 µs，二者都小于 2,000,000 µs。不能据此认定时效判据造成这次分叉。

[同种子更早一次 185.741 ms 等待的双向复验](00-h264-retry-evidence.md)独立核对了反馈、补发和实显。文末命令同时复算本节数据。
