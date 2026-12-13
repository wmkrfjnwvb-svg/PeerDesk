# H.264 同源修复后的拖动和滚动

2026-12-13。核心对照为 `v1-codex@7ebd23e5`。这是从[区域恢复](00-h264-regions.md)分出的 H.264 单屏同步 RGB 实验。开启 `--temporal` 才使用同一实验格式。未上线，未增加其他编解码路径。不同实验格式不能混用。产品集成前还须验证双方能力协商、每个屏幕的权限代、遮挡、撤权和切换时的同步清理。仿真时钟未计入新增计算耗时。

## 采集与线上的证据

[0bb8d7a](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/0bb8d7a) 在人工矩形上通过四个方向和单个污染像素反例。对 00309 拖动的首次真实采集却找不到完整匹配。前景遮挡破坏了整体平移。两端都没有理由用相似度代替逐像素相等。

[c7d96a6](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/c7d96a6) 只从变化最多的行和列提出单轴候选。对每个候选逐像素检查整个重合区，把所有不匹配点包在排除矩形内。00309 的八对相邻采集覆盖拖动和滚动，各按 1、7、4、3 次变化取图。重用前的位置、平移后的位置、必须取新像素的部分分别计数。相同和可移用合计 96.69% 至 99.31%。动作类型、发生时刻、源版本和未发送图像都不参与收发决策。

```mermaid
flowchart TD
    A["已发布的相邻两次 RGB 采集"] --> B{"同尺寸、同源关键帧修复后有新动作？"}
    B -->|否| C["沿用整屏跨度或撤销证明"]
    B -->|是| D["为变化矩形提出水平、垂直位移"]
    D --> E["逐像素核验重合区，排除所有不匹配点"]
    E --> F{"有可核验的位移？"}
    F -->|否| G["回退到网格或整图更新"]
    F -->|是| H["记录帧内证据并分片，连同纠错与补发计费"]
    H --> I["重组、复原 H.264 码流、按参考顺序解码"]
    I --> J{"前一份重建证据相邻、尺寸相同且有输出？"}
    J -->|否| K["整图用本次原始解码"]
    J -->|是| L["变化区外按原坐标，核验区内按反向位移寻找原像素"]
    L --> M["新露出、遮挡、无可靠基准的像素只用本次原始解码"]
    M --> N["保留未混合的原始基准，按量化差合成显示"]
```

[18f31ae](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/18f31ae) 将位移与可选的排除矩形编码为 10 或 18 字节，分片前写入。00309 的第 43 帧，拖动从整屏失效时的 25.04 提至 41.39 dB，滚动从 25.33 提至 41.57 dB。四向和异常证明由 [748e6e3](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/748e6e3) 补测。45 场比原区域版本多发 3,695 B。与主对照逐项比较退步 120 格，其中 59 格为流量，按同一阶段的字节与每秒比特只计一次。阶段算分还包括到达时刻与等待，不能把代价只按新增的头部字节估算。

## 谁更新重建，谁更新实显

05604 滚动第 46 帧补齐时也释放了等它的 47。先前只向重建器提交 47，上一张图是 45，正确地拒绝了跨两帧应用相邻证明，结果连可验证的 46 也丢了。[06212be](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/06212be) 将逐张有效输出和单次显示分开。单测在修复前只看见 1、3，修复后核对 1、2、3 各自的像素，显示仍只有 1、3。解码失败后跳过依赖帧，解码器无像素输出时不推进重建器。

```mermaid
sequenceDiagram
    participant A as 分片重组
    participant D as H.264 解码
    participant R as 画面重建
    participant V as 实际显示
    A->>D: 补片释放第 46 和 47 帧
    D->>R: 46 的原始像素与位移证据
    R->>R: 推进原始基准，不计显示
    D->>R: 47 的原始像素与位移证据
    R->>R: 从 46 核实 47 的来源
    D->>V: 本批最后有输出的帧号 47
    R->>V: 在 10,484,485 微秒提交一次
```

第 47 帧实显从 28.695 升至 38.629 dB。停手后首次达到 38 dB 从 2,968.525 缩至 484.585 ms。末帧从 38.225 升至 43.421 dB。以下比较只改变重建顺序，逐条核验时间、帧号、源版本和实显次数。阶段退步和缺测另与主版比较。

|组别|改善 / 持平 / 下降帧数|06212be 对主版退步 / 缺测|未通过的源版本|总发出字节|
|---|---:|---:|---:|---:|
|静态 8|0 / 284 / 0|0 / 0|0|13,444,539|
|短窗 6|0 / 200 / 0|0 / 0|6|9,858,392|
|动作 45|50 / 1,585 / 0|123 / 33|10|74,746,924|
|移时 24|3 / 786 / 0|6 / 60|24|39,741,805|
|延长 6|12 / 260 / 0|23 / 1|0|13,084,939|

延长 6 场按拖动、滚动、切窗排列。00309 停手恢复用时 624.056、624.469、2,203.359 ms，05604 为 431.566、484.585、2,056.477 ms。68 个源版本均无回落或未通过，只有两场达到 500 ms。主版 05604 滚动末段缺清晰时间，严格比较仍拒绝。

动作 45 场中，逐帧按采集时的源比较。阶段末则按当时的最新桌面比较。03598 和 07304 各一场拖动、一场滚动，动作结束时界面还在显示较早的位置。旧位置更清晰也可能离最新画面更远。四个阶段末态下降约 0.07 至 0.08 dB，03598 拖动末段的模糊时间恢复，净增三格退步。四个反例的世界哈希为 `b2a9ba47654f11f6`、`f18bed1e83d96656`、`6cbafe453172a12e`、`923e24a3686b39c6`，均在原动作集中保留。不能用逐帧结果抵消响应或末态退化。

## 复验

沿用[生成输入和双表对照命令](00-h264-repair-experiments.md#复验)。在对应实验提交的独立工作树运行以下测试，使用独立 Cargo 目标目录。

```bash
cargo test --locked --release -p peerdesk-e2e --test temporal_motion -- --nocapture
cargo test --locked --release -p peerdesk-core --lib -- temporal:: one_datagram_preserves a_failed_decode
cargo build --locked --release -p peerdesk-e2e --example trace --example desktop_metrics
```

以下在实验室分支根目录运行。将 bin 设为实验构建的 examples 目录，诊断记录包含 46 和 47 的结算及最后一次实显，阶段报告会标出缺测。

```bash
d=docs/roadmap/evidence/2026-12-13/h264
tmp=$(mktemp -d)
for group in early static tail shift actions; do
  python3 -IB scripts/paired_frame_display.py "$d"/{18f31ae,06212be}-$group-frames.csv.gz
done
python3 -IB scripts/frame_interactions.py "$tmp/tail" --observe-tail
"$bin/trace" --temporal --departures --encode "$tmp"/tail/*05604*scrolling.world "$tmp/replay"
python3 -IB scripts/h264_debug.py "$tmp/replay" --frame 47 --mermaid
gzip -dc "$d/06212be-tail.csv.gz" >"$tmp/new.csv"
python3 -IB scripts/phase_diagnostics.py "$d/7ebd23e5-tail.csv" "$tmp/new.csv" >"$tmp/delta.csv"
```

## 等长前缀和贴边的遮挡

[第一版 a1d9ec5](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/a1d9ec5) 只对尺寸与前一帧相同的原始分辨率 H.264 增量帧使用等长前缀。帧头宽高占 4 字节，起始码和非 IDR 切片头占 5 字节。9 字节保存运动信息。接收端从已接纳的紧邻参考取得尺寸，从格式号恢复位移轴、方向和 nal_ref_idc。还原完整前缀后才解析帧头。无参考、缺号或异常字段不能授权复用。发送端无法表达或切片起始格式不支持时保持原码流。接收端不看桌面、动作或质量真值。

```mermaid
flowchart LR
    A["相邻帧尺寸与原采集一致"] --> B{"正常非 IDR Annex B 切片？"}
    B -->|否| C["原帧直发，不使用平移"]
    B -->|是| D["精确记录位置、宽高与位移"]
    D --> E{"剩余空间能表示遮挡？"}
    E -->|否| C
    E -->|是| F["按重合区边界编码遮挡"]
    F --> G["原长度分片及纠错"]
    G --> H{"同一会话和参考链，字段均合法？"}
    H -->|否| I["拒绝应用"]
    H -->|是| J["恢复帧头、起始码与切片头后解码"]
```

00309 滚动第 43 帧真实遮挡为横向 [732,756)、纵向 [446,716)。第一版网格将右、下边界扩大为 765、720。虽未引入不应重用的像素，连续滚动后首张最终位置的图像只有 37.935 dB，达到 38 dB 用时 765.444 ms。

[20e7ad7](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/20e7ad7) 让证据生成与编码使用同一个重合区。贴边区间只记录方向和长度，空间足够时完全恢复边界。内部区间继续向外取整。第 43 帧恢复到 41.567 dB，首次最终位置 38.148 dB，达到 38 dB 用时 624.469 ms。相对第一版等长格式，45 场再改善 107 帧，延长 6 场再改善 53 帧，两组均无逐帧下降。33 项定向通过。

|组别|20e7ad7 相对 ff819f5 实显改善 / 下降|对主表退步 / 缺测|源版本未过|发出字节|
|---|---:|---:|---:|---:|
|静态 8|0 / 0|0 / 0|0|13,444,539|
|短窗 6|8 / 0|0 / 0|6|9,858,158|
|动作 45|154 / 0|6 / 33|10|74,743,229|
|移时 24|21 / 0|0 / 60|24|39,740,901|
|延长 6|80 / 0|23 / 1|0|13,084,529|

五组的实显事件身份和时刻均与 ff819f5 一致。分别用两版 trace 的 `--temporal --departures --encode` 重放六场延长输入，逐场比较 pacing.csv、arrivals.csv、feedback.csv 和 opportunities.csv，四种记录逐字节相同，共 11,182 条发包记录。encode.log 含实际 CPU 耗时，不能据仿真时刻声称计算开销相同。

45 场留下 03598、07304、08303 三条轨迹各一次拖动和滚动的阶段末态退化。其余可比项持平或改善。另有下节详述的一次会话错误。延长组的切窗仍需两秒以上，六场只有两场在 500 ms 内达到 38 dB。拒绝合入。

```bash
d=docs/roadmap/evidence/2026-12-13/h264
for group in early static tail shift actions; do
  python3 -IB scripts/paired_frame_display.py "$d"/{ff819f5,20e7ad7}-$group-frames.csv.gz
  python3 -IB scripts/paired_frame_display.py "$d"/{a1d9ec5,20e7ad7}-$group-frames.csv.gz
done
```

## 核对会话级错误和实显开销

前表的“退步”只计可比阶段指标。a1d9ec5 和 20e7ad7 另有一个会话错误，03598 首次达 36 dB 后一拍切窗（`9c639434f15f1d96`）。session_bad 在三行重复，phase_diagnostics 将它单列为 decode_error。没有新增实显差异也要拒绝。检查报告时须逐项列出 worse、decode_error、no_picture 与 missing，不能只汇总 worse。

[03613ac 暂缓增强](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/03613ac) 将编码过程中又有输入的事实用一位带给接收端。已连续平移且更新被后继采集追过时，继续更新未融合基准，但不对运动区二次增强。在动作 45 场，六个末态分差消失，同时仍有上述错误和 33 项缺值。相对 20e7ad7，动作组 37 张中间帧下降，延长组 7 张全部下降，05604 拖动第 45 帧从 39.179 降至 24.962 dB。延长组对主版退步由 23 增至 25 项。拒绝使用。

等长增强与暂缓增强都假定显示端仅调整旧位置的细节就能兼顾清晰度和时效。三个参与者中，采集端知道源又变了，发送端决定下一幅画面何时能走，接收端只掌握已经送达的像素。撤销让接收端替新采集承担进度的做法。逐帧确认停手后实际显示的采集版本，另查发送时机和编码机会。不得在显示端猜测尚未到达的新位置。

[8d67084 按连续区间重建](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/8d67084) 从 20e7ad7 单独出发。只在矩形、重合区、遮挡或质量变化处分段，连续相等的基准只记一个终点和质量。1440×900 整幅横移 8 像素时，状态由 1,296,000 项减为 1,800 项，逐像素核对结果。五组阶段表和逐帧表都与 20e7ad7 逐字节相同，包括尚未修复的坏帧。多段交错时空间随区间数变化，不能用整条平移的压缩比推算整场内存。

[三轮交错实测](evidence/2026-12-13/h264/8d67084-cpu.csv)在同一台 Linux 云机上固定 CPU 0，nice 10。每次运行合并两场 00309 延长拖动和滚动，依次轮换首跑版本。CPU 为 wait4 的用户加系统时间，接收分段来自 PEERDESK_E2E_PROFILE，含收齐及解码、重建，遇到调度会有噪声。下表为中位数，不能外推真机。

|实验标识|算法提交|进程 CPU 秒|接收解码分段 ms|峰值常驻内存 KiB|
|---|---|---:|---:|---:|
|region3|ff819f5|6.379|1,625|160,060|
|edge1|20e7ad7|6.328|1,697|169,124|
|spans1|8d67084|6.065|1,169|166,560|

[3f91fa9 失败回放](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/3f91fa9)加载相同 03598 世界，300 次采集分成静止 170、切窗 30、静止 100。普通路径在没有可接参考时跳过一次。紧凑帧头依赖邻帧提供尺寸，在缺少参考时却把未经展开的前缀交给普通解析器，误记坏帧一次。

[7dc5c01](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/7dc5c01) 先检查紧凑增量标记、长度、QP、参考号和已接受的上一帧。确实缺少紧邻参考时按原路径跳过，不交给解码器、不确认送达。其他不合法的帧头仍走原有错误处理。上面的回放恢复为坏帧 0、跳过 1，发送帧数、关键帧数和恢复次数保持一致。定向核心 34 项、端到端 2 项通过。五组共 89 场、3,182 张实显与 20e7ad7 的逐帧表逐字节一致，所有会话坏帧为 0。动作组仍退 6 项、缺 33 项。移时组有 12 个无实显阶段和 60 项缺值。延长组退 23 项、缺 1 项。未通过双重门槛。

```mermaid
flowchart TD
    A["重组后按参考顺序处理"] --> B{"合法紧凑增量标记且参考号紧邻？"}
    B -->|否| C["普通帧头校验或拒绝不合法前缀"]
    B -->|是| D{"参考已经接入当前解码链？"}
    D -->|否| E["缺参考，计跳过，不确认送达"]
    D -->|是| F["取邻帧尺寸，核实几何并还原前缀"]
    F --> C
    C -->|错误| G["计坏帧，不确认送达"]
    C -->|可解| H["按序解码，重建和提交分开"]
```

```bash
d=docs/roadmap/evidence/2026-12-13/h264
for group in early static tail shift actions; do
  python3 -IB scripts/paired_frame_display.py "$d"/{20e7ad7,7dc5c01}-$group-frames.csv.gz
done
tmp=$(mktemp -d)
python3 -IB scripts/frame_interactions.py "$tmp/tail" --observe-tail
PEERDESK_E2E_PROFILE=1 taskset -c 0 nice -n 10 "$bin/desktop_metrics" --temporal "$tmp"/tail/*00309*{dragging,scrolling}.world
```
