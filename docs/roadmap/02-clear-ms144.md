# 02　首帧验证开启后的整场成本

2026-12-12。使用 `v1-codex-desktop-round2` 的 `8d0a725` 与固定 144 场输入。仅显式开启 `clear-start`。参考见[软件验证方案](02-clear-start.md)与[既有基线](00-baseline-history.md)。

## 复现方式

```bash
bench=crates/e2e/bench/ms144
cargo test --release --locked -p peerdesk-e2e --features clear-start --test startup_blur_gate
cargo run --release --locked -p peerdesk-e2e --example batch -- --jobs 2 --out plain.csv "$bench/worlds"
cargo run --release --locked -p peerdesk-e2e --features clear-start --example batch -- --jobs 2 --out clear.csv "$bench/worlds"
python3 -IB scripts/paired-compare.py --strict plain.csv clear.csv
python3 -IB scripts/paired-compare.py --strict "$bench/baseline.csv" clear.csv
```

144 个世界沿用原有微软轨迹和 12 个种子，1280×720 源，22 个阶段，33 秒。服务时间为零以隔离网络，编解码执行真实 OpenH264。不同于[75 场慢软编](02-rows-replay.md)。首图定义为首次显示，不从中扣除等待。发送方核验独立 IDR 的亮度，batch 表未单列观看端首幅的像素值，需用逐阶段导出复核。

## 观察

三项首图定向测试通过。144 场均运行完毕。首图从 233.9 到 6516.3 ms，48 场在 1 秒内、96 场在 3 秒内，4 条轨迹的全部种子超过 3 秒，分别为 ms-02626、ms-02683、ms-09217 和 ms-09261。没有把可见模糊时间和连接后等待时间混为同一个量。

|量|默认中位数|开启中位数|改善场数|退步场数|
|---|---:|---:|---:|---:|
|首图 ms|69.7|1335.05|0|144|
|冻结 次|1|2|33|73|
|最长等待 ms|269.9|384.8|41|103|
|帧数|376|481|82|62|
|按时间码率中位 kbps|842|748|52|92|
|变化期间模糊累计 ms|12119|4978|142|2|
|画面延迟 P95 ms|98.7|86.7|89|55|
|发送 B|1738035|1784540.5|51|93|
|最差阶段 PSNR P10 dB|17.18|19.29|137|6|

与默认相比 1443 项退步，与冻结表相比 1438 项退步。队列丢包 108 场增加，冻结总数 265 → 414。即使不看首图本身，单独检查后续表现也不合格。保持关闭。继续拆分首图字节、丢包补偿、实际回解和后续场景代价。开关不能用来宣传所有会话已满足目标。
