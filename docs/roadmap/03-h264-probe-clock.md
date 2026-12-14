# H.264 高刷时的探测组与画面排队

沿用 [d923a69 的 18 个会话与命令](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/d923a696b9d5a4e3c0164e6245a1160e1cb6dbc4/docs/roadmap/03-motion-admission.md)。将同一版 motion_metrics 的逐拍日志入口移到 a5f85ac。以这个版本为本次开关对照，并另做历史双表。实验均为软件 H.264，固定内容时间轴和 uniform 时钟。每条会话用 30、60、144、240、360 Hz 重采同一条交付序列，不重复计算发量。理想屏时钟从零相位开始，不代表所有相位。

## 先定位等待

1 Mbps 发送上限、300 Mbps 合成链路、360 fps 采集和目标、零编码时间。发送端按 30 ms 组长估计探测结果何时应当回来。节奏器却保留 16 包下限，每包 1,200 B。首包 75 ms，末包 219 ms，实际相距 144 ms。基准日志 227 ms 宣布没有结果。第一处矛盾发生在探测计划和交网计时之间。它不能解释画质为何下降。

```mermaid
flowchart LR
    A["首个有容量证明的媒体帧"] --> B["起步协调器分配组号、目标、包数"]
    B --> C["按组速率计算填充长度"]
    C --> D["节奏器优先发探测，媒体等待"]
    D --> E["记录实际交网时刻、组号、字节"]
    E --> F["逐包回报与发送历史对账"]
    F --> G{"当前组？"}
    G -->|是| H["只消费本组测量结果"]
    G -->|否| I["不能触发下一轮探测"]
    E --> J["末包交网后再留往返、结算和反馈时间"]
    J --> K["未测得时到期，整轮仍有总上限"]
    D --> L["组尾放行普通队列"]
```

## 同一个用例改变一个条件

|开关|首末包相距|测到的速率|实交付|360 Hz 更新|画质 P10 dB|交网 B|冻结|
|---|---:|---:|---:|---:|---:|---:|---:|
|[默认](evidence/2026-12-14/h264-motion/probe-before-trace.txt.gz)|144 ms|未测到|187|183|18.4182|735286|1|
|[只改结算](evidence/2026-12-14/h264-motion/probe-clock-trace.txt.gz)|144 ms|994 kbps|187|183|18.4182|735286|1|
|[另改填充长度](evidence/2026-12-14/h264-motion/probe-span-trace.txt.gz)|30 ms|1000 kbps|192|187|18.4110|684189|0|

04227bf 的 `--probe-clock` 只允许当前组的逐包结果触发下一组。无结果的等待同时满足原截止时间和实际末包的反馈时间，保留整轮超时。18 场的 90 组显示统计相同，16,782 幅共同交付画质相同。解决了过早宣告失败，尚未改善体验。

541343b 的 `--probe-span` 包含上面的计时处理。保持包数，按组的目标速率与首尾间隔反算线上字节数，限制在最小有效样本、头长和 1,200 B 之间。1 Mbps 时每包 250 B。上例两边共同交付 89 幅，画质 29 升、58 降。在 30 Mbps 上限的同类用例中，1,315 幅共同交付中 1,310 幅画质下降。全部 90 组中刷新次数 17 升、19 降，画质 P10 有 18 升、27 降。**两种策略都不启用。** 填充包缩短也改变了后续分片与估速。下一步把真正挤占画面时间和调速反馈分开检验。

- [逐项核对](evidence/2026-12-14/h264-motion/summary-paired.csv.gz)与[字段计数](evidence/2026-12-14/h264-motion/summary-field-counts.csv.gz)
- [逐场计数](evidence/2026-12-14/h264-motion/capture-frame-case-summary.csv.gz)与[36,000 拍的采集和交付](evidence/2026-12-14/h264-motion/capture-frame-delivery.csv.gz)
- [普通发包](evidence/2026-12-14/h264-motion/probe-before-pacing.csv.gz)、[按末包结算](evidence/2026-12-14/h264-motion/probe-clock-pacing.csv.gz)、[按时长调整](evidence/2026-12-14/h264-motion/probe-span-pacing.csv.gz)

复验可在 541343b 上用 `cargo build --release --locked -p peerdesk-e2e --example motion_metrics`。沿用上述 18 场的 world、目标和 uniform 模式，每组用新输出目录，在 `--departures` 后分别不带附加参数、加 `--probe-clock`、加 `--probe-span`。按模板哈希、种子、源和目标帧率、刷新率配对。逐帧按采集时刻和视频步号对齐，保留未交付行。
