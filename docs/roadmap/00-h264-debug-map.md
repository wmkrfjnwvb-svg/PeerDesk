# H.264 网络算法图和逐帧调试

下面按实验分支 `codex/h264-lab` 的实际调用顺序画图。基点为 `19f5feb`。默认路径沿用 `v1-codex@7ebd23e5` 的网络决策。标有实验的路径需要另行启用。图里的毫秒和微秒都是当前实现的单位和取值，不能直接用作性能目标。

## 从一次输入追到显示

```mermaid
flowchart LR
  D["桌面变化或内部细化"] --> G["准入与帧率"]
  G --> B["编码尺寸和预算"]
  B --> H["软件 H.264 编码"]
  H --> F["分片与纠错"]
  F --> P["节奏器出队"]
  P --> W["网络和包序号"]
  W --> R["重组与参考顺序"]
  R --> V["解码和实显"]
  W --> A["到达报告"]
  R --> A
  A --> C["估计和探测"]
  A --> L["确认、补片、判丢"]
  L -->|补发| P
  L -->|失去参考| H
  L --> G
  C --> P
  C --> B
  C --> G
  V -.-> Q["独立质量验收"]
  D -.-> Q
```

|专项图|覆盖的判断|
|---|---|
|[容量、拥塞与探测](00-h264-estimate-map.md)|逐包对账、帧样本判定、容量上下界、起步和静止探测|
|[帧率、缩放与高刷](00-h264-motion-map.md)|CPU 负载、供给不足、帧预算、降档和恢复原尺寸|
|[软件 H.264 编码](00-h264-encode-map.md)和[可选编码日志](00-h264-encode-log.md)|参考链、首幅画面、QP、重编、停下后的细化|

以帧为单位查排队和画质，以包为单位查实际交网，以反馈报文为单位查发送端何时知道结果。正向和反向序号各自独立。仿真时间统一，真机只在同一端计算时差。没有显示记录的帧保留未知。

|先看到的问题|先查什么|再查什么|
|---|---|---|
|输入后没有新图|[准入](#开编准入)的第一拍和阻塞期间每一拍|[反馈](#接收端何时回答)何时到发送端，有无旧关键帧依赖|
|画面突然变糊|[显示](#同源画质实验)的实显帧号、源图代次、QP 和尺寸|[预算](#字节预算)和编码原因，是否由超时触发|
|带宽上去了却发得少|[控制职责](00-network-control.md)和 [FrameCc](../../crates/core/src/framecc.rs) 的样本分类|帧率、未发队列、编码占用，排除内容不变|
|重传多或冻结|[出队](#分片和节奏器)的补片批次与 [回程](#发送端如何处理回答)|[组帧](#重组和参考顺序)和 H.264 参考是否吻合|
|日志称已送达但控制端没看到|[解码](#可解码到实显)是同步还是排队|[解码回执](00-decode-receipt.md)和实际呈现，区分解码成功、无画面和显示替换|

## 获取一条可复验的日志

在仓库根目录运行。每次用空目录，避免混入另一次运行的表。输入世界、种子、版本和参数须一起保留。这里不打开显示实验。

```bash
set -eu
out=$(mktemp -d)
replay=crates/e2e/bench/mmsys-startup/observations/replay-4fc78650
world="$replay/drops/d661b768b8e87f29.world"
test -n "$world"
git rev-parse HEAD > "$out/revision"
cargo run --release --locked -p peerdesk-e2e --example trace -- --departures "$world" "$out"
python3 -I scripts/h264_debug.py "$out" --frame 41 > "$out/41.csv"
python3 -I scripts/h264_debug.py "$out" --frame 41 --mermaid > "$out/41.mmd"
printf '%s\n' "$out"
```

[逐帧调试工具](../../scripts/h264_debug.py)只读 [trace](../../crates/e2e/examples/trace.rs) 生成的表。图只保留每类包的首发、第一次实际到达、每种触发原因和确认位的首份报告、首次明确处理及帧级事件。完整 CSV 保留各次发送和回报，`context` 表示该帧观察期间整个发送端的开编条件，不能把每次阻塞都归给该帧。同帧同刻按编码、发布、首片出队排列。其他同时发生的跨表事件没有额外的先后依据。调试输出不传回算法。

需要拆分单次任务的 QP、细化等待、实际编码和重编时，在同一命令加 `--encode` 并查看 [encode.log](00-h264-encode-log.md)。同一个帧号可能对应多次没有产出的任务，必须再核对开编时刻。算法实验中的[提前输入判断](00-h264-repair-experiments.md)单独画图，不属于默认收发流程。

### 查看调试事件

`--departures` 在原有表以外写 [debug.csv](../../crates/e2e/src/frame_path/debug.rs)。旧日志没有这份表时，逐帧工具继续展示原有事实。每行包含 `at_us,event,seq,frame_id,detail`，只含固定事件、枚举、数值与状态。接收端和发送端各自的观察须按方向区分序号。

|事件|关联键|能回答的问题|
|---|---|---|
|`publish`|帧号|发布时的原片数、实际校验片数、当时最新丢包和基础决策比例，以及编码后帧率。同一帧开编时的值另见 `frames.csv`|
|`feedback`|反向序号|处理前后目标速率、参考阻塞和在途字节。每份报文请求了几片，其中未交网或已无缓存、太早、超额、准许排队各几片|
|`retry`|反向序号、帧号、片号|这一片是否仍在缓存、已经交网、尚需等待或成功入队。被截断的后缀只记首片和总数|
|`receive`|正向序号|此包引起的恢复、等待参考、作废、重复、迟到、组帧、解码、跳过及错误计数变化。无变化不写，一次可以影响多帧|
|`decode`|帧号|开启分离解码时钟时，完成时产生画面、没有输出还是失败。普通同步模式看 `receive` 和 `display`|
|`display`|真实帧号|仿真实际呈现及同步触发帧。逐帧日志以 `shown` 记同一事件，不重复统计|

反馈计数是整份回报的增量，不能都算到所查帧。分片明细看 `feedback.csv` 的 `nacks` 和 `scheduled`。程序不自行猜测丢失原因，未观测到的到达、解码与显示不会补零。八场静止默认参数和六场交互开启同源实验，新增调试表前后的原有八个输出文件分别逐字节相同。独立的六场输入核对覆盖 266 帧。

### 补发请求为什么没有出队

[补片选择](../../crates/core/src/media/repair.rs)先把进度和缺片请求分开。进度只更新帧的活跃信息。逐条选择时，`used_bytes` 是检查这一片前已批准的包体字节，`allowance_bytes` 是这一份报告的额度。`sent_us` 是上次真正交网时间，`wait_us` 是这轮要求的间隔。用反向报告的处理时间减去交网时间，等于间隔时可以重传。

|`reason`|含义|
|---|---|
|`unknown_frame`、`unknown_fragment`|缓存里没有这帧或这片|
|`original_queued`、`retry_queued`|原包或前一轮重传仍排队|
|`too_early`|尚未等满一轮|
|`schedule`|本轮批准入队，后续仍需查实际发送|
|`capped`|额度已用尽，`capped` 计数包含这一片及尚未检查的后缀。后缀可能属于其他帧|

用 [retry_evidence.py](../../scripts/retry_evidence.py) 复核一组完整的 `trace --departures` 目录。脚本按处理顺序关联回执，核对调度名单、截断数、时间门槛和每片上次交网时刻。它不会把还在排队的请求当作已发，也不会把未观察到的到达判为丢包。

```bash
python3 -IB scripts/retry_evidence.py "$out" > "$out/retries.csv"
python3 -IB -m unittest discover -s scripts -p 'test_retry_evidence.py'
```

在 [18 场回放](00-network-lab.md#结构调整的验收记录)中，5,775 片获准且实际出队。其中 1,510 片在对应画面显示后才出队，合计 1,679,669 B。它们中有 1,481 片在显示后才作出调度决定。另有 1,369 片在显示前或同刻出队但之后才到，923 片在显示前或同刻到达。剩下 1,321 片所在的帧没有观察到显示，另外 652 片没有观察到到达。这里各类互斥，先判是否出队，再查是否有显示，最后分别比对交网和到达时刻。显示时刻仅供事后复盘，发送端只能依据当时已收到的回执决策。多场会共享相同启动过程，表中次数按重放计。

以下是同一片在两份报告中的两次决定。另见 [02703 首次请求相差 15 微秒的回放](00-first-nack.md)。

### 一个已重放的迟到确认

00309 的帧 41 已显示。第一份肯定回执 246 在观察窗内没有处理时间。发送端随后判丢，下一项 H.264 任务收到了丢失通知。第 247 份回执到达时修复已经开始。图中 `repair` 只表示通知交给了下一项编码任务。是否独立帧和触发原因仍查该任务的 `key` 与 `key_reason`。

```mermaid
sequenceDiagram
    participant TX as 发送端
    participant RX as 接收端
    Note over TX: F41 7766589 us capture budget_bytes=39359
    Note over TX: F41 7912089 us encode key=false payload_bytes=31481 qp=12
    Note over TX: F41 7912089 us publish original=28 parity=5
    Note over TX: F41 7912089 us send seq=1202 kind=original fragment=0
    Note over TX: F41 7917027 us send seq=1230 kind=parity fragment=0
    TX->>RX: F41 8004245 us arrive seq=1203
    Note over RX: F41 8020000 us report seq=235 reason=received bit=NA
    Note over RX: F41 8060000 us report seq=237 reason=settled bit=NA
    Note over RX: F41 8100000 us report seq=239 reason=missing bit=NA
    Note over TX: F41 8131530 us send seq=1266 kind=rtx fragment=0
    Note over TX: F41 8131530 us retry seq=236 fragment=0 reason=schedule
    Note over TX: F41 8151260 us retry seq=237 fragment=0 reason=too_early
    Note over RX: F41 8223849 us shown trigger_frame=41
    Note over RX: F41 8240000 us report seq=246 reason=settled bit=1
    Note over TX: F41 9033243 us timeout
    Note over TX: F41 9033243 us repair next_frame=42 key=true
    Note over RX: F41 9240000 us report seq=247 reason=idle bit=1
    Note over RX: F41 9300000 us report seq=248 reason=received bit=1
    RX-->>TX: F41 9332772 us confirmed seq=247 generated_us=9240000
```

## 开编准入

[媒体准入](../../crates/core/src/media/admission.rs)只读一次决策快照。[会话循环](../../crates/e2e/src/session.rs)与实际发送端共享条件。变化会保留到开编。每轮判丢独立于是否开编。

```mermaid
flowchart TD
  T["采集变化、编码器请求、判丢通知、视口变化、恢复原尺寸"] --> E{"编码忙？"}
  E -->|是| A["encoding"]
  E -->|否| D{"至少一项需求？"}
  D -->|否| B["unchanged"]
  D -->|是| F{"到了下一拍？"}
  F -->|否| C["cadence"]
  F -->|是| K{"关键帧仍未确认？"}
  K -->|是| H["key_pending"]
  K -->|否| I{"近期在途超过两个额度中较大者？"}
  I -->|是| J["in_flight"]
  I -->|否| Q{"节奏器排空时间超过一拍？"}
  Q -->|是| P["pacer"]
  Q -->|否| S["start 取最新画面"]
```

- `opportunities.csv` 保留主因及所有同时成立的约束。`pending_change` 是积压的新画面，无法证明某个输入序号已经反映在其中。
- `recent_bytes` 累加活跃时间距现在小于 RTT 加 100 ms 的未决帧体。速率窗为目标 bps 乘以 RTT 加 50 ms 的时长再折算为字节。下限为上一份单帧预算的两倍。等于额度时仍可开编。
- 节奏器使用尚未发出的媒体包体字节、实际节奏速率及本拍间隔。按帧率上限估算的编码器单帧份额与在途下限分开。

## 字节预算

[预算计算](../../crates/core/src/media/budget.rs)从发送端已知信息计算。原包交付观察值和待发队列扣减建议仅记录。两条支路共用同一份折扣规则。

```mermaid
flowchart TD
  R["目标 bps 和 fps 上限"] --> T["一拍下限为 1000000 / fps 微秒"]
  T --> G["本次与上次已发布帧的开编间隔"]
  G --> M["限制在一拍至 max 一拍与 66667 us"]
  M --> A["从旧间隔往新间隔靠近四分之一并限幅"]
  T --> E["编码器固定按一拍分配"]
  A --> F{"间隔超过一拍？"}
  F -->|是| U["目标乘间隔除 8000000"]
  F -->|否| V["目标除 8 再除 fps"]
  E --> V
  U --> D["按额外冗余扣减"]
  V --> D
  L["最新丢包和画像基础冗余"] --> D
  D --> S["乘画像安全系数"]
  S --> Q["按 50 ms 扣排队 至少保留四分之一"]
  Q --> B["帧支路得到 budget_bytes"]
  Q --> C["编码器支路得到单拍字节再乘 8 和 fps"]
  N["速率证据年龄和内容策略"] --> H["标记过期及大帧期限"]
  B --> J["FrameJob"]
  C --> J
  H --> J
```

查看 `frames.csv` 的 `frame_raw_bytes → after_fec_bytes → after_profile_bytes → budget_bytes`。画像已含基础纠错。丢包低于 10‰ 时沿用基础值，否则把丢包的三倍限制到 100–330‰，与基础值取大。分母仅加超出基础的部分。发布分片时会用更新后的观测重新算纠错，实际比例还受片数取整限制。

## 分片和节奏器

[发送端](../../crates/core/src/media.rs)发布帧后登记在途，缓存原片。[节奏器](../../crates/core/src/pacer.rs)在真实出队时扣除包体字节。[交网时间线](00-pacer-departures.md)单列线上字节。

```mermaid
flowchart TD
  H{"编码有输出？"} -->|否| W["等待下一次任务"]
  H -->|是| D["确定参考号并切原片"]
  D --> F{"协商了 RS？"}
  F -->|是| R["取整并限制校验数不超过原片且总数不超过 256"]
  F -->|否| X["按组异或"]
  R --> Q["原片、校验排队"]
  X --> Q
  N["仍有必要的重传"] -->|队首| Q
  Q --> T["按速率和实际间隔补充额度并封顶"]
  T --> P["先出本刻已到期的探测包"]
  P --> G{"还有未发完的探测组？"}
  G -->|是| W
  G -->|否| C{"额度为正且队列有包？"}
  C -->|是| O["出队一包并减去包体字节"]
  O --> C
  C -->|否| W
  P -.-> S["按实际交网时刻登记发送历史"]
  O --> S
```

`pacing.csv` 的 `tokens_before / tokens_ready / tokens_after` 是同一批的三个状态。上限为 10 ms 预算与 4 × 1200 B 中较大的一项。出队前只检查余额为正，最后一片可以让余额变负。探测走独立间隔，最后一个探测包可以与媒体同批发出。用正向 `seq` 查 `arrivals.csv`，未观察到达的包也可能还在路上。

## 重组和参考顺序

[Reassembler](../../crates/core/src/transport.rs) 维护未收齐、收齐待参考、整帧缺失和可交出的队列。关键帧宽限启用时允许等参考。只要还在等它，后续完整帧可以先留在接收端。

```mermaid
flowchart TD
  P["收到视频包"] --> V{"头、片数和参考号一致？"}
  V -->|否| X["报错"]
  V -->|是| O{"已越过、重复或已在等待队列？"}
  O -->|是| I["忽略并计数"]
  O -->|否| B["必要时淘汰最旧未交出的帧"]
  B --> A["首次见到未知旧参考时登记整帧缺失"]
  A --> D["原片或校验片去重写入"]
  D --> F{"原片收齐或可纠错恢复？"}
  F -->|否| N["等到达、缺片请求或超时"]
  F -->|是| K{"参考仍在收、待交出或已请求？"}
  K -->|是| H["收齐后留在 held"]
  K -->|否| L["交出根帧并推进边界"]
  L --> G["按帧号依次释放依赖本批已交出帧的后继"]
  H -.-> G
  G --> S["清理旧帧和失去参考的分支"]
  N --> U{"截止时间已到？"}
  U -->|否| P
  U -->|是| S
```

普通帧按末次收片距今达到截止间隔或总寿命达到其八倍作废。启用宽限的自引用帧只检查末次收片距今达到八倍间隔。整帧请求一直没有到片则等一个截止间隔。进度包含互异的原片和校验片，分组异或不能仅靠总片数判定收齐。实际触发包所属帧见 `trigger_frame`，可能释放多个后继。

## 可解码到实显

[MediaReceiver](../../crates/core/src/media.rs) 负责从组帧到可解码的判定。[会话仿真](../../crates/e2e/src/session.rs)按所选解码时间模型走同步或排队路径。真实呈现另有视口、合成与设备时钟。

```mermaid
flowchart TD
  A["交出的帧"] --> P{"能解析 H.264 帧头？"}
  P -->|否| B["记录异常并推进边界"]
  P -->|是| R{"独立帧或恰好接在所需参考后？"}
  R -->|否| X["记跳过并使参考失效"]
  R -->|是| J["建立解码任务"]
  J --> Q{"分离解码线程？"}
  Q -->|是| F["先标送达并按序排入解码队列"]
  F --> C{"解码完成且输出画面？"}
  C -->|是| V["仿真记录实显帧号"]
  C -->|否| N["未完成、失败或没有画面"]
  Q -->|否| D{"同步解码成功？"}
  D -->|否| E["清参考并跳过本批余下任务"]
  D -->|是| L["记送达，保留本批最近有输出的帧号"]
  L --> Y{"批末有图且有屏幕像素？"}
  Y -->|是| V
  Y -->|否| N
```

`feedback.csv` 的 `floor` 和 32 位送达掩码描述该路径的送达语义。分离解码可以先确认后失败。真机没有提供实显回执时不能据此推断已经显示。仿真以 `frames.csv` 的 `shown_us` 为准，未出现时保留 `NA`。

## 同源画质实验

[连续源图与显示滤波](../../crates/core/src/temporal.rs)仅在两端显式启用 `--temporal` 时使用。原始解码参考始终保留。这个实验还缺真实协商、授权变化及多屏验证。

```mermaid
flowchart TD
  S{"已编码且 QP 在 0 到 51？"} -->|否| M["无提示"]
  S -->|是| P{"发布号连续且源 RGB 逐点相同？"}
  P -->|是| U["相同跨度加一，上限 127"]
  P -->|否| Z["跨度归零"]
  U --> T["传送跨度和 QP"]
  Z --> T
  T --> Q{"收端读到合法提示？"}
  M --> Q
  Q -->|否| X["清除锚图并显示本次解码"]
  Q -->|是| A{"有同尺寸锚图且跨度覆盖正向帧距？"}
  A -->|否| N["本次解码成为新锚图"]
  A -->|是| R{"关键帧或仍在恢复粗参考？"}
  R -->|否| N
  R -->|是| C{"本帧 QP 比锚图更粗？"}
  C -->|否| N
  C -->|是| B["记录恢复期最粗 QP，按量化步长倒数混合输出"]
```

`qp` 是编码报告值。不能根据 QP 一列断言发生了混合。验收时对照同一世界的默认和显示实验，核对实际帧号、源图变化、逐帧 PSNR、阶段末与当时桌面的差距及输入等待。详见[同源实验](00-h264-temporal.md)。

## 接收端何时回答

[回报调度](../../crates/core/src/media/reports.rs)在每次轮询先推进重组超时，再按下图选原因。包到达与结算可以合并在同一份反馈中。

```mermaid
flowchart TD
  S["settle 清理超时和孤立引用"] --> F{"floor 改变？"}
  F -->|是| A["settled"]
  F -->|否| R{"本轮有媒体、补片或探测到达？"}
  R -->|是| B["received"]
  R -->|否| N{"有达到请求年龄的缺口？"}
  N -->|是| C["missing"]
  N -->|否| I{"上次回报已过 1 秒？"}
  I -->|是| D["idle"]
  I -->|否| W["不发回报"]
  A --> Q["送达位图、排队、丢包和接收速率"]
  B --> Q
  C --> Q
  D --> Q
  Q --> M["按能力带进度与 NACK"]
  M --> G{"逐包报告已协商？"}
  G -->|是| V["携带逐包到达时间"]
  G -->|否| E["兼容反馈扩展"]
```

从第一片或整帧缺失登记起算 10 ms 才请求补片。新格式优先保留最近四个未完成帧的进度，进度与请求合计最多 48 条。`feedback.csv` 中 `generated_us` 属于接收端，`processed_us` 属于发送端。前者不能代替后者。

## 发送端如何处理回答

[Network](../../crates/core/src/media/network.rs) 先解析逐包观测并提取一次性结果。[MediaSender](../../crates/core/src/media.rs) 处理当前回报后才使用容量下界申请探测。单份报告中 [FrameCc](../../crates/core/src/framecc.rs) 用 `collect_report` 结算原片，`finish_probes` 先采用已稳定的探测，再由 `apply_frames` 按帧号采用刚测得的样本。见[两场原帧速率与恢复](00-delivery-control.md)。详细速率估计和探测见 [FrameCc 算法图](00-h264-estimate-map.md)。

```mermaid
flowchart TD
  R["收到回报并按协商版本解析"] --> A["发送历史对账并更新估计"]
  A --> E["消费估计器事件和探测结果"]
  E --> F["更新观测和帧结算"]
  F --> B["若有容量下界，检查探测许可"]
  B --> W["整帧请求展开成缓存原片"]
  W --> P["分开记录进度、请求及活跃时钟"]
  P --> Q{"还有补片请求？"}
  Q -->|否| D["结束"]
  Q -->|是| L{"已达到一轮补发额度？"}
  L -->|是| C["登记网络受限，本轮停止"]
  L -->|否| A1{"有缓存且上次真正交网？"}
  A1 -->|否| Q
  A1 -->|是| T{"距离交网已过 RTT 加最近排队？"}
  T -->|否| Q
  T -->|是| K["安排补片并标记排队中，等待真实出队"]
  K --> Q
```

每轮额度按 40 ms 目标速率折算。检查发生在每片之前，允许末片跨过额度。实际补发间隔至少 1 µs。`scheduled` 只表示选中，必须用 `pacing.csv` 核实 `rtx` 何时出队。

## 发送端何时判丢

[Flight](../../crates/core/src/media/flight.rs) 按发布顺序持有在途状态。反馈推进与超时是两条独立路径。已结算的帧不会因迟来的肯定回执而再次进入在途队列。

```mermaid
flowchart TD
  A["发布并记帧体字节"] --> P["等待反馈或定时检查"]
  P --> F{"回执边界覆盖该帧？"}
  F -->|是| M{"32 位掩码明确肯定？"}
  M -->|是| K["ack 并结清，关键帧提供交付耗时"]
  M -->|否| S["skipped，窗口外也没有肯定证据"]
  F -->|否| L["新进度或重复请求刷新活跃时间"]
  L --> O{"最早未决帧达到等待时长？"}
  O -->|否| P
  O -->|是| T["timeout，移除后检查下一帧"]
  T --> X{"取消对应身份，编号不早于最近关键帧？"}
  S --> X
  X -->|是| R["通知编码器判丢"]
  X -->|否| I["旧链不再触发恢复"]
```

等待时长为重组截止间隔、两倍 RTT、60 ms 和排空本帧所需时间之和。排空速率优先取正的反馈接收速率，否则取当前目标，至少 50 kbps。超时只证明发送端等待到期。明确否定和位图未覆盖由[回执核对工具](00-ack-evidence.md)进一步区分。每次判丢均取消对应身份，旧参考链仅跳过对编码器的通知。
