# 首图质量与显示时的源版本

## 先看时间和版本

[48 个固定输入](evidence/2026-12-13/h264-first-clocks/worlds)由[十二条原路径](00-h264-first-envelope.md)交叉 7、150 ms 软件编码模型中位数和 50、180 ms 往返传播时间得到。只替换编码时间与每段双向传播时延。仿真从媒体时钟零点量到首次实际显示，不含鉴权、权限申请、选路和真实合成。没有整机结论。

[203444f](evidence/2026-12-13/h264-first-clocks/203444f-captures.csv.gz)在 v1-codex 上只加逐帧观察，48 场均显示过画面，44 场首显时桌面已经变化，首帧最高 16.68 dB。原始 v1 的基础日志没有逐帧列，保留其[原始可测列](evidence/2026-12-13/h264-first-clocks/matrix.csv)，缺测项用 NA 标记。不能把第一个编码任务等同于真正显示的第一幅画面。

|版本|首显前桌面已变|无图|同源 36 dB 且 3 秒内|其中仍是当前源|同源 38 dB 且 1 秒内|其中仍是当前源|
|---|---:|---:|---:|---:|---:|---:|
|[10d7578 普通](evidence/2026-12-13/h264-first-clocks/10d7578-default.csv)|44|0|0|0|0|0|
|[10d7578 原尺寸](evidence/2026-12-13/h264-first-clocks/10d7578-native.csv)|22|2|33|13|11|6|
|[5a64075 额外试发](evidence/2026-12-13/h264-first-clocks/5a64075.csv)|22|2|33|13|11|6|
|[9b19680 提前重采](evidence/2026-12-13/h264-first-clocks/9b19680.csv)|22|2|33|13|11|6|
|[a2bc98a 替换未发齐的旧图](evidence/2026-12-13/h264-first-clocks/a2bc98a.csv)|0|4|24|24|9|9|
|[3ad5797 仅加调速跟踪](evidence/2026-12-13/h264-first-clocks/3ad5797.csv)|0|4|27|27|11|11|

**替换前 22 个旧首图全部在 7 ms 组。** 例如 early 的 180 ms 往返组合，首帧采集于零点、5.257 ms 已交网、33.333 ms 切窗、867.600 ms 显示。按旧采集算 38.04 dB，实际已经过期。150 ms 组能在发布前看到变化，撤销一次旧任务，仍要消耗完整的旧任务服务时间。不能靠屏蔽实显或重置截止时间通过。

## 能证明旧图还不可能完整时才替换

从 5a64075 单独分支，不叠加 9b19680。a2bc98a 只处理一次启动切换。发送端不靠未收到反馈来推断未显示。原片、修复和冗余都算入已交网符号的保守上界，网络记录和已用时间、流量、节奏器欠账保留。旧图的迟到回执可以进入路径统计，不能为新图的原片窗口加分。

```mermaid
flowchart TD
    change[首图期间源版本变化] --> pending{旧编码任务已发布}
    pending -->|否| discard[耗尽已占的编码时间后作废]
    pending -->|是| possible{已交网符号数可能足够重建}
    possible -->|是或未知| keep[保留原传输和显示结果]
    possible -->|否且首次替换| stop[撤回未发旧片和重传并废弃旧参考]
    discard --> capture[采集当前桌面并编码独立 IDR]
    stop --> capture
    capture --> pace[按原时钟继续交网]
    pace --> receive[按原规则解码并实际显示]
    keep --> receive
    receive --> inspect[按帧号找采集版本并核对显示时桌面]
```

- [modest](evidence/2026-12-13/h264-first-clocks/a2bc98a-modest-frames.csv.gz) 的 7 ms 编码、180 ms 往返实验中，旧图已发 8,358 B，33.333 ms 切窗。新图 40.725 ms 发布，含头 278,278 B，首次显示 2,994.134 ms，38.604 dB。
- [weak](evidence/2026-12-13/h264-first-clocks/a2bc98a-weak-frames.csv.gz) 的 0.5 Mbps 在 3 秒里最多传 187,500 B，在整个 4 秒窗口也只有 250,000 B，未扣其他开销。当前新图超过两者。原本显示旧图的两场转为无图，另两场仍无图。旧图减少不能抵消无图的恶化。
- 3ad5797 的 48 场逐包核对到首显帧，含作废旧图。交网序列与 a2bc98a 相同。两次运行有 3 场跨过 3 秒、2 场跨过 1 秒，受实际解码耗时影响，不能计为调速收益。核心 628 项、媒体 312 项通过，端到端 120 项通过，另有 3 项原有忽略。

## 交网与调速日志

在 3ad5797 使用下方命令打开 `--departures`。[rise 调速记录](evidence/2026-12-13/h264-first-clocks/3ad5797-rise-debug.csv.gz) 中 `first_delivery` 以反馈序号和首图帧号关联。发送与到达跨度、包数、样本年龄和明确缺口是这次判断的输入。输出包括节奏、窗界、积压增长、是否等待独立复核和剩余试发字节。跟踪不重复计算决策。

```mermaid
flowchart LR
    sent[真实交网时间和字节] --> history[发送历史]
    receipt[到达报告] --> unique[按序号去重对账]
    history --> unique
    unique --> frame{属于当前首图的原片}
    frame -->|是| span[比较两端各自的时间跨度]
    span --> grow{交付跨度显著增加}
    grow -->|是| limit[按增长约束首图节奏]
    grow -->|否| proof{先前有限速}
    proof -->|否| clean[无缺片才探下一档]
    proof -->|是| shrink[检查排队消退的证据]
    shrink --> review[等一整窗新原片独立确认]
    review --> credit[限时限量试发]
    credit --> sent
    clean --> sent
    limit --> sent
    unique --> path[独立更新路径统计]
```

7 ms 编码、180 ms 往返时，第二幅首图在 376 ms 降到 702,352 bps，之后一直没有复核。对齐[反馈序号 61](evidence/2026-12-13/h264-first-clocks/3ad5797-rise-feedback.csv.gz)和[交网记录](evidence/2026-12-13/h264-first-clocks/3ad5797-rise-pacing.csv.gz)，包 89 至 105 压在一份回执中，包含多个接收序号逆序和同时到达。既有跨窗算法拒绝用这段数据推高速率。150 ms 组在 1,373 ms 看到当前窗口压缩，1,613 ms 独立复核成功。两个组合都保留原始时钟。

## 实验边界

- d63f34a 在两次速率决策之间用持续送达的旧在途原片提前启动复核。跨窗样本必须连续、两端严格有序。提高速度仍要独立确认。eac6286 接入 7c224fe 的像素证据，重新通过五项继承失败。核心 623 项通过。
- eac6286 直接开启实验时，两个切窗测试在原时间窗没有显示，另一个 150 kbps 运动测试缺画面。10d7578 在仿真显式增加 `--native-start`，对照组 119 项通过、3 项原有忽略。实验 12 场的首图发包序列与切开关前一致。三项实验反例仍未通过。
- 5a64075 只在独立确认后复用连续交付超过一个原探测窗口的部分，额外时长不超过先前增长。核心 625 项通过。9b19680 只在撤销时尝试立即获取最新画面，不新增源变化，也不改编码时间。端到端 120 项通过、3 项原有忽略。骤降场景排队丢包 50 → 208，拒绝启用。

## 复验

在对应提交构建。选择 10d7578、5a64075、9b19680、a2bc98a、3ad5797 的软件 Main 档次进行实验，不带 `--native-start` 则走原始 H.264 入口。产品默认不变。另在 203444f 构建 desktop_metrics 示例，用 `--frames` 输出[主对照阶段结果](evidence/2026-12-13/h264-first-clocks/203444f-metrics.csv.gz)对应的逐帧事件。

```sh
cargo build --release --locked -p peerdesk-e2e --features h264-main-lab --example trace
```

在实验记录分支指定对应的 trace 二进制。命令以新输出目录运行。脚本按实显时刻排序，核对 debug 的首次 display，再查采集与实显之间的源变化。若变化和显示同刻应单查事件顺序。首次显示时钟包含运行机实际解码超过模拟下限的部分。[六次交替重复](evidence/2026-12-13/h264-first-clocks/modest-repeats.csv)中，旧在途复核把 modest 的末片抵达由 3064.947 降至 2993.273 ms，发包时刻各自可重复，实际显示受机器负载影响。末片抵达早于 3 秒仍可能超时。

```sh
d=docs/roadmap/evidence/2026-12-13/h264-first-clocks
(cd "$d" && sha256sum -c SHA256SUMS)
out=$(mktemp -d)
for w in "$d"/worlds/*.world
do
    name=$(basename "$w" .world)
    "$TRACE" --native-start --departures --encode "$w" "$out/$name"
done
python3 -B scripts/first_freshness.py "$out"/*
```
