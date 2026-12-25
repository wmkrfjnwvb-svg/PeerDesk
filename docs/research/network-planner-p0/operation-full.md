# 全链路复核与取图耗时

接续 [工作线程复核](operation-workers.md) 与 `d50dbb9`。操作在 RTT 35–45 ms 每轮 P95 ≤60 ms。另核对全量每一条的源变、采集到显示、画质和冻结。W18 的显示亮度 PSNR P10 基线 43.093155 dB。逐场保留原有更高的质量要求，另列低于 43 dB 的条目。不得把一条链路的目标或结果套给另一条，也不从计时中减去网络、应用或线程等待。

## 取图定位

[readstage 的 72 次原始分段](evidence/t20-read.csv)使用 input-trace 才启用的线程 CPU 与缺页计数。Linux 受控端用合成桌面绘制与读出 640×360 RGB。逐笔先相加再取最近秩，以下各行只用于定位，不是可替代验收的计时方式。

| 累计纳入的阶段 | P95 ms | 超过 60 ms 的笔数 |
| --- | ---: | ---: |
| 上行、模拟应用重绘等待、回传 | 59.108 | 3 |
| 再计取图 | 62.185 | 8 |
| 再计编解码 | 62.305 | 8 |
| 完整输入到首图 | 63.313 | 9 |

取图单段 P95 3.356 ms，线程 CPU P95 也是 3.356 ms。20 次超过 1 ms，6 次出现次缺页。最大 6.810 ms 中线程 CPU 占 6.699 ms。编码和解码单段 P95 为 0.224 和 0.939 ms。#38 单上行 68.472 ms，全程 111.682 ms。#61 上行 42.270 ms。此处取图包含生成合成画面，不能解释为 Mac 采集 API 开销。时间戳和测试图保持原样。

## 编译配置对照

[逐次结果](evidence/t20-pixels.csv)与[逐轮结果](evidence/t20-runs.csv)都保留失败场。仍为 B A A B B A，原网络定时器，两端设置 PEERDESK_LOSSLESS_INPUT=1，按协商分组。仅构建 office_latency 测试程序，不打安装包。原始日志在 /workspace/p8/{packaged,compute,readstage}。

- packaged 使用 `cargo test --release --locked -p peerdesk-net --test office_latency --no-run`，原配置。前两轮 A / B 的 P95 为 93.231 / 67.818 和 74.699 / 59.732 ms。最大间隔分别为 202.533 / 228.813 和 246.477 / 190.554 ms。第三轮 B 的 #25 与 #26 只隔 1.577 ms 发出并出现倒序，中止。B 每幅达到测量上限 99 dB 也不能补偿倒序或间隔增加。
- compute 仅额外设置 `--config 'profile.release.package.peerdesk-core.opt-level=3' --config 'profile.release.package.peerdesk-net.opt-level=3'`。合计 66.922 / 62.339 ms，B 的三轮 P95 分别是 62.339、60.098、63.249 ms。第 2、3 轮最大间隔增加 3.318 和 6.784 ms，第 3 轮出现一次超过 200 ms 的间隔。拒绝调整发布配置。

## 验证方法

`scripts/latency_ab.py` 仅对完整会话导出 60 ms 内比例、超线笔数、P95 判定以及与其他输入共用显示帧的笔数。旧版无 le60 汇总时仍核验既有字段。新汇总与明细冲突则标 partial。共帧输入只能用作定位，需按实际画面判断。input_stages.py 对原日志导出与此前一致。分析脚本 3 项、研究目录 8 项测试、Rust 格式和带 input-trace 的 office_latency 严格 Clippy 通过。

全量使用 [上一轮桌面索引](evidence/t10-paired.csv.gz)和单列的[布里斯班派生记录](evidence/t10-by-sa/paired.csv)。gate60.py 检查 5,527 条目、5,517 个独立世界的输入、二进制和帧与阶段摘要。静态无后续变化、源存在变化但没有响应、无画面分别统计。全量期间首个差异已在[异步换窗](operation-workers.md#异步换窗)单场复核。下一步保留该失败，用一套固定程序跑完并比对全部结果和九组多流报告。
