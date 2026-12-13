# 首图之后再次修复参考链

## 失败假设

两种尝试都假设接收端只需比较整幅重建差的能量与名义量化噪声，就知道何时可以结束同源融合。

[原始切窗实验](00-h264-first-clocks.md)的 a2bc98a 同时重放 4,016 个静止输入。65 个先清晰后回落、1 个首显即模糊的世界单独纳入逐帧回归。三方各有一部分事实。

- 发送端能判断原始采集是否逐像素相同。66 场首次低清全部来自失帧后修复的原尺寸 IDR，1 场此前没有成功显示过原图。
- 编码器报告本次编码的 QP。修复后的 P 帧可能仍沿用旧块。启用原同源融合后还有 17 场在 P 帧回落，另 1 场仍然没有可用的先前重建。
- 接收端持有锚帧和新解码画面，无法仅凭这两幅图知道哪个更接近原始桌面。两种尝试都相对同源融合对齐 1,513 幅实显画面。取两幅名义量化方差之和，16 幅提升且无下降，仍有 8 场回落。只取锚帧方差，65 场回落全消除，但 104 幅下降，12 场末帧下降，最差 5.786 dB。两者都不通过。另 1 场首显低清仍单列。

## 4,016 场静止启动

[主对照数据](../../crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/README.md)来自 4fc78650。到 v1-codex 的 7ebd23e5，核心、媒体和 E2E 的 src 目录均无差异。只取原来的开发集，未用独立留出。静止输入皆为 1440×900、种子 1、30 fps、双向传播共 180 ms、模拟编码中位 150 ms。用 a2bc98a 的软件 H.264 Main 实验，显式开启原尺寸首图。这里没有首图期间切窗。首图交网、等待补发和解码仍占用原窗口。

|版本|场数|无图|首显达到 36 dB|三秒内有一幅达到 36 dB|一秒内有一幅达到 38 dB|曾达 36 后回落|
|---|---:|---:|---:|---:|---:|---:|
|v1 对照|4016|0|0|10|0|见原归档|
|[起始组](evidence/2026-12-13/h264-start-full/start400.csv.gz)|400|123|277|164|24|7|
|[扩展组](evidence/2026-12-13/h264-start-full/extra.csv.gz)|3616|826|2789|1839|352|58|
|[实验合计](evidence/2026-12-13/h264-start-full/per-world.csv.gz)|4016|949|3066|2003|376|65|

实验中首显达到 36 dB 的 3,066 场也全部达到 38 dB。其余有图的 1 场首显只有 18.34 dB。实际有图的 3,067 场首显中位数为 2,300.389 ms。按世界哈希核对[逐项退步](evidence/2026-12-13/h264-start-full/strict-regressions.csv.gz)，4,016 场首显均更迟或缺失，1,267 场发送量增加。首次达标提前仍不能通过逐项门槛。可从[起始](evidence/2026-12-13/h264-start-full/start400-frames.csv.gz)和[扩展](evidence/2026-12-13/h264-start-full/extra-frames.csv.gz)逐帧事件重算。

### 无图的约束

[949 场全部单独重放](evidence/2026-12-13/h264-start-full/missing.csv.gz)，每场首个 IDR 载荷都是 204,586 B。接收端完整组装次数均为零，928 场首帧没有结算，14 场超时，7 场跳过。全部有队列丢包，748 场还有链路丢包。首图累计交网字节均已达到载荷大小，副本和重传不等于有效新数据。

[分段容量积分](evidence/2026-12-13/h264-start-full/service.csv.gz)从零点开始，忽略编码、传播、包头、丢包、其他流量和解码。按固定 204,586 B 载荷，1 秒内有 3,181 场容量不足，3 秒内有 1,899 场不足。三秒理想条件容得下该载荷的 2,117 场中有 2,003 场实际达标。十秒内仍有 796 场不足，全部无图。余下 153 个无图输入即使容量积分足够，也未必能按时交付。这些数字只针对这张完整 IDR，不是任意 H.264 编码的下界，也不用于实时决策。

### 复验

先在 a2bc98a 构建 `cargo build --release --locked -p peerdesk-e2e --features h264-main-lab --example desktop_metrics --example trace`。在记录分支将 METRICS 与 TRACE 指向这两个二进制，保留输出目录。

```sh
out=$(mktemp -d)
d=docs/roadmap/evidence/2026-12-13/h264-start-full
python3 -I scripts/mmsys_start400.py "$out/start400"
python3 -I scripts/mmsys_worlds.py --catalog crates/e2e/traces/mmsys24/dev \
    --cases "$(paste -sd, "$d/extra-cases.txt")" --out "$out/extra" \
    --workload startup --rtt-ms 180 --sizes 1440x900 --seconds 10 --fps 30 --encode-us 150000
for group in start400 extra
do
    "$METRICS" --native-start --frames "$out/$group-frames.csv" \
        "$out/$group"/*.world > "$out/$group.csv"
done
python3 -B scripts/start_capacity.py "$out/start400" "$out/extra"
w=$(find "$out/start400" -name 'ms24-01237*.world')
"$TRACE" --native-start --temporal --departures --encode "$w" "$out/repair"
python3 -B scripts/first_transfer.py "$out/repair"
```

## 首图已清晰后怎样判断细节追上来

量化步长反映本帧编码选择，未重编的块仍可能继承此前粗糙的参考。3fd039f 在量化已经追平的恢复期，比较两幅同源重建的四邻域亮度拉普拉斯绝对值之和。新重建仍缺细节时继续融合，细节增加则释放。相等时再用锚帧的名义量化噪声判别均匀色块差距。独立关键帧不受这一新增条件限制。只影响实显，不把融合结果送回解码参考。不能由高频能量直接推导清晰度，噪声、振铃、纹理变化仍需反例。

```mermaid
flowchart TD
    current[本次原始解码] --> eligible{同源证据连续且尺寸相同}
    eligible -->|否| replace[显示并更新锚帧]
    eligible -->|是| repair{独立参考重建或正在恢复}
    repair -->|否| replace
    repair -->|是| coarse{帧级量化更粗}
    coarse -->|是| blend[按参考量化差融合同源两幅重建]
    coarse -->|否| key{当前是独立帧}
    key -->|是| replace
    key -->|否| detail{新图边缘细节}
    detail -->|减少| blend
    detail -->|增加| replace
    detail -->|持平| noise{重建差超过锚帧量化噪声估计}
    noise -->|是| blend
    noise -->|否| replace
```

[66 场逐帧对照](evidence/2026-12-13/h264-start-full/quality-drops.csv.gz)按世界、帧号、实显时刻、关键帧标记和 QP 配对。首两组在 a2bc98a 构建，分别只加 `--native-start` 和再加 `--temporal`。后面三组同时使用两开关。两次噪声实验是开发过程的中间结果。3fd039f 还包含首图调速复核，在这组输入与原同源组的首图发送摘要、收齐和首显时刻都相同。

|方案|低于 36 dB 的实显帧|清晰后回落场数|相对原同源提升帧|下降帧|
|---|---:|---:|---:|---:|
|[只改首图](evidence/2026-12-13/h264-start-full/supersede-static-drops.csv.gz)|1200|65|—|—|
|[加原同源恢复](evidence/2026-12-13/h264-start-full/supersede-temporal-drops.csv.gz)|29|17|0|0|
|[合并量化方差](evidence/2026-12-13/h264-start-full/repair-residual-temporal-drops.csv.gz)|13|8|16|0|
|[只看锚帧方差](evidence/2026-12-13/h264-start-full/anchor-noise-temporal-drops.csv.gz)|4|0|68|104|
|[细节核对](evidence/2026-12-13/h264-start-full/detail.csv.gz)|4|0|32|0|

初始 65 场回落都已解决。剩余 4 幅低清全在 ms24-03731，首个 IDR 没能交付，8,360.159 ms 实显的是 QP 51 的第二幅修复图。没有清晰锚帧可用，归为首显故障。此组专门从失败中挑选，不能作为总体通过率。

独立核对未使用原尺寸开关的原八场，对 v1 和前一个同源实现的逐项比较均通过。核心 633 项、媒体 312 项通过，端到端 120 项通过另有 3 项原有忽略，记录分支脚本 240 项通过。尚待全组与操作场景验证。产品默认关闭。

### 操作反例

45 个操作输入在原同源模式下逐帧结果完全一致。并用原尺寸开关后，[b1efac8](evidence/2026-12-13/h264-start-full/b1efac8-native-actions.csv.gz)和[3fd039f](evidence/2026-12-13/h264-start-full/3fd039f-native-actions.csv.gz)有 9 幅实显不同。7 幅提升，2 幅下降。9b22484ddbecbf52 的帧 25 从 33.60 降到 32.80 dB，帧 26 从 33.97 降到 32.81 dB。场景原本的 sharp_ms 已有缺测，阶段比较无法通过。仍按失败记录。

## 无图输入的首图补发

ms24-01680 最初为 195 kbps，420 ms 起逐步升至 1 Mbps 以上。第一批交网于 112.650 ms，第三片的反馈到达发送端时已经是 465.206 ms，实际消耗 352.556 ms。第四片在 400.582 ms 已到接收端，反馈在路上，发送端于 487.618 ms 又发送副本。接收端时间仅用于事后对照。

```mermaid
flowchart TD
    sent[媒体片实际交网] --> history[记录交网时刻与序号]
    report[到达报告] --> ack[发送历史去重]
    history --> ack
    ack --> original{当前首图原片}
    original -->|是| capacity[可交付速率与缺洞依据]
    original -->|是| clock[路径回报时钟]
    original -->|否| copy{首图开始后送出的重传}
    copy -->|是| clock
    clock --> fresh{一个往返内有新进展}
    fresh -->|是| wait[用发送端刚观测的回报耗时修正等待]
    fresh -->|否| base[保留原等待]
    capacity --> hole{已有更晚原片的回执}
    hole -->|是| base
    hole -->|否| fresh
    wait --> nack[仍需接收端明确请求才安排重发]
    base --> nack
```

2c1135e 只用首图原片，4d39269 允许重传样本更新路径反馈时钟。时间差全在发送端计算。副本不能计入原片带宽，也不能证明某个原片有缺口。旧报告不续期，修正最多额外一轮往返。7537b00 是单独的间距实验。限速依据过期时用三个等长原片形成两个短间隔，随后一个长间隔偿还，检查交付能否跟上。不另加探测包。1dfbc56 将两项并用。

### 153 个十秒理想容量足够却无图的输入

按 a2bc98a 无图且十秒理想容量至少 204,586 B 选取，原样重放。所有组都只开 `--native-start`。下表字节为计入补发和冗余的首图媒体交网量，不代表整场。增加场数均与 b1efac8 比较。

|版本|恢复首显且 ≥36 dB|首显中位数 ms|交网 B|发量增加场数|队列丢包|排队丢包增加场数|
|---|---:|---:|---:|---:|---:|---:|
|[b1efac8](evidence/2026-12-13/h264-start-full/b1efac8-room.csv.gz)|0|无|50909094|0|13885|0|
|[7537b00 间距](evidence/2026-12-13/h264-start-full/7537b00-room.csv.gz)|41|8074.936|53593312|60|14117|24|
|[2c1135e 原片](evidence/2026-12-13/h264-start-full/2c1135e-room.csv.gz)|98|7785.510|50895044|67|13760|42|
|[4d39269 加副本](evidence/2026-12-13/h264-start-full/4d39269-room.csv.gz)|116|7580.882|46235464|15|13267|12|
|[1dfbc56 并用](evidence/2026-12-13/h264-start-full/1dfbc56-room.csv.gz)|123|7617.938|46735048|26|13531|22|

中位数只对有图计算，所有 153 场仍不满足 3 秒要求。最早确定的修复不等于能在截止前完成。

### 原 400 场并用原尺寸与同源开关

|版本|有图|3 秒内 36 dB|1 秒内 38 dB|首显变迟|整场增量场数|末态画质下降|
|---|---:|---:|---:|---:|---:|---:|
|[3fd039f](evidence/2026-12-13/h264-start-full/3fd039f-400.csv.gz)|277|164|24|—|—|—|
|[2c1135e](evidence/2026-12-13/h264-start-full/2c1135e-400.csv.gz)|297|166|24|3|69|5|
|[4d39269](evidence/2026-12-13/h264-start-full/4d39269-400.csv.gz)|302|166|24|3|45|7|
|[1dfbc56](evidence/2026-12-13/h264-start-full/1dfbc56-400.csv.gz)|303|166|24|18|64|6|

三组均保住原先有图的 277 场，逐项仍失败。只用回报时钟时，00746、02802 和 07733 仍要检查第一处交网差异。并用间距变化虽然多救一场，却扩大了首显延迟退步面，暂不采用。
