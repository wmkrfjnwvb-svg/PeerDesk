# 00　微软网络样本与接收端解码压力交叉回放

2026-12-12。使用 `v1-codex-peer-budget` 的 `3b862e7`，同一提交上仅改变 `peerdesk-core/receiver-budget`。两侧都打开解码完成回传，算入反向链路。参见[反馈回传](00-receiver-loop.md)和[主表与附表校验](00-queue-evidence.md)。

## 来源和边界

来自 Microsoft MMSys 2024 Bandwidth Estimation Challenge 的 emulated 数据，Khairy 等人，arXiv:2403.06324，CC BY 4.0。使用仓库中[已派生的开发集](00-network.md)，保持容量与丢包时间序列配对，未使用保留集。报告中的分辨率、延迟、工作负载和解码时钟是实验设置。

单场 4 秒，320×240，合成持续滚动，144 fps 目标，真实软件 H.264 编码和解码。无额外编码时钟，接收端单线程每帧按 20 ms 建模，理论吞吐约 50 fps。固定基础往返 180 ms，加原有仿真抖动。低分辨率便于单独观察解码积压，不能作为大屏体验或真机结论。

## 复验

```sh
cases=$(awk -F, 'NR>1 && $8=="dev" {print $1}' crates/e2e/traces/mmsys24/cases.csv | paste -sd,)
python3 -IB scripts/mmsys_worlds.py --cases "$cases" --fps 144 --target-fps 144 \
  --decode-us 20000 --sizes 320x240 --rtt-ms 180 --seconds 4 --workload scroll --out rxwan
cargo run --release --locked -p peerdesk-e2e --example desktop_metrics -- \
  --receiver-reports rs-dev-peers.csv rxwan/*.world >rs-dev.csv
cargo run --release --locked -p peerdesk-e2e --features peerdesk-core/receiver-budget \
  --example desktop_metrics -- --receiver-reports rs-phase-peers.csv rxwan/*.world >rs-phase.csv
```

附表文件应为新路径，避免重复追加。比较器见 `3ac0401`，使用下列四份输入复验。

```sh
python3 -IB scripts/compare_desktop_metrics.py rs-dev.csv rs-phase.csv \
  --receiver-reports rs-dev-peers.csv rs-phase-peers.csv
```

[对照显示](rs-dev.csv) · [对照回报](rs-dev-peers.csv) · [候选显示](rs-phase.csv) · [候选回报](rs-phase-peers.csv)

## 结果

**整批未通过**。两边共用的 00859、02806、04305、04694 四个世界均无显示。四份轨迹前四秒均为 2,000 bps，丢包真值为零，扣除最短单程传播后、忽略全部其他开销也最多能交付 977 B。没有任何解码任务入队，不能用零等待或零错误判作过线。比较器列出无显示的世界哈希，返回 2。

其余 71 场仅用于定位。全量附表仍包含 75 个世界。下列为同世界内逐项比较的场数，没有跨场抵消。

|指标|改善|退步|
|---|---:|---:|
|采集至显示 P95|43|10|
|最长等待|46|6|
|显示帧数|8|19|
|冻结次数|14|13|
|显示画质 P10|27|10|
|末帧画质|34|22|
|发送字节|32|24|
|解码未完成帧|39|10|
|已开始解码的最大排队时间|45|8|
|反向链路总字节|38|18|
|其中额外反馈字节|24|25|

第一版看到持续排队后只降低发帧频率，无法及时消化反馈抵达前已经交给网络的后继帧。旧报告又可能随着解码排队时间增加被判为超时。后续独立试验先按已提交的连续参考链估计需消化的工作量，再区分真实排队和反馈过期。两项均不得改变旧世界或降低验收门槛。
