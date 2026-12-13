# 00 · 首图原片的第一份可用回执

## 先撤去共同前提

[保留预热](00-h264-first-warm.md)和[编码时另发一组探测](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a6402cb9646e12a0d2845d8397966138968e966b/docs/roadmap/00-h264-prepublish-clock.md)均未过早切窗门槛。**共同前提是已发布原片必须等满一组主动探测的发送跨度，提速只能靠在发布前另找时间或带宽证据。** 两次都保留了同一处额外等待。

涉及四方。节奏器知道同刻交网的首批和后续原片，接收方报告真实到达跨度，发送历史把正反向时钟按序号配对。只有首图控制器额外要求 30 ms 的主动探测跨度。撤去它对已满足测量条件的完整开头的等待，不改变采集、编码任务、首次出队和报告节拍。举证责任留在发送端。未收到证据前不提速。

## 截止先于回执

以软件 H.264 在 291.732 ms 发布的实际原尺寸 IDR 为条件。按最短单向传播 90 ms 和解码下限 50.013 ms 扣除尾部。理想串行耗时按原片交网字节数 × 8 除以固定线路速率计算，忽略竞争、排队、丢包、额外抖动和重传。每个时刻从媒体起点起算。

- 早切窗原片 308,152 B。在 700 kbps 最早显示 3953.483 ms，超过原响应截止 721.327 ms 和首图 3 s。沿用[软件实测离散档](00-h264-first-cost.md)，即使只要求 36 dB，也要 265,941 B，3 秒最低 828,395 bps。这两个不足无法由节奏弥补，结论只限这组图像、表示和发布时间。
- 同一幅在 20 Mbps 最早显示 555.006 ms，物理上能赶上停手 500 ms 的 566.666 ms 截止。最后原片最迟须于 426.653 ms 交网。单字 233,759 B 截止 599.999 ms，最迟交网 459.986 ms。两者第一份反馈都到 490.315 ms 才处理，固定首批与出队策略后，单靠这份回执已来不及。
- 早切窗原响应门槛比停手门槛宽。操作开始 33.333 ms 加 719.674 ms 得 753.007 ms。首份反馈前已交网 27,462 B，原片余 280,690 B，最乐观仍需在 122.679 ms 内达到 18,304,030 bps。原片实收并未证明如此高的速度。旧门槛保留，未把更接近算作通过。

## 只改变首次出队后的速度

从 `codex/h264-first-warm@e0a027c` 分出，未合入。[原片收据窗](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/60ee22598a2ee7a08703f2f40340442cde8a39e8/crates/core/src/cc/delivery.rs)继续负责核对覆盖范围与速率。[首图控制器](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/60ee22598a2ee7a08703f2f40340442cde8a39e8/crates/core/src/media/first_delivery.rs)只决定还在等待交网的同一张首图是否使用这份证据。原来先等探测组的 30 ms 跨度，随后在允许探高时最多加倍。现在另允许一次完整开头直接按观测速率出队，不额外乘倍数，不写后续编码预算。仍走原有整帧确认、判丢和首图后细化。

```mermaid
flowchart TD
  A["首图 IDR 已发布 · 实际交网序号和本地时间"] --> B["逐包回报按序号配对 · 保留远端到达时间"]
  B --> C{"首图原片且属于新一轮交网？"}
  C -- 否 --> X["不参与本轮定速"]
  C -- 是 --> D["Window.snapshot 按交网时刻判龄并计算双端跨度"]
  D -- "不足、陈旧或同刻" --> W["原速等待证据"]
  D -- "达到测量条件" --> E{"发送跨度至少 30 ms？"}
  E -- 是 --> R["原整窗决策 · 检查积压、缺片和实收上限"]
  E -- 否 --> F{"首次且无丢失，完整首批后还有独立原片？"}
  F -- 否 --> W
  F -- 是 --> G{"双端跨度接近且实测速率更高？"}
  G -- 否 --> W
  G -- 是 --> H["只提至实测与首图上限较低值"]
  H --> I["消费本窗 · 之后只接受决策后交网的新原片"]
  R --> I
  I --> J["节奏器释放未发送分片"]
  J --> B
```

`complete_opening` 要求未裁切的单帧实收从首个原片序号开始连续，首批同刻交网至少达到原测量所需的三包，接收时间无重复。允许批内乱序，后续原片必须按序晚于整批。两端跨度之差的绝对值不能超过已有的 4 ms 计量边界。短窗不满足条件就继续积累。接收时钟与发送时钟各自求差，迟到的反馈不能续期。高交付只能证明这一小段，无法保证未来容量。

按早切窗核对一次。pacing.csv 的原片 0 至 4 在 291.732 ms 同刻交网，5 在 301.527 ms。feedback.csv 第一份报告由发送方在 490.315 ms 处理，接收时间最早 382.750、最晚 394.250 ms。按原算法在两个方向各扣除一个端点包后计 5970 B。发送跨度 9795 µs，接收跨度 11500 µs 加时间戳量化误差 250 µs。取两个速率中较低的 4,064,680 bps。原版首调直到 514.733 ms 以 1,750,000 bps 交网，新版在 491.299 ms 已使用实测值。定向测试先复现仍为 875,000 bps，改动后通过，保留重复回执、缺号、缺报、聚合、过度压缩和积压增长的反例。

## 反例与回退

独立实验 `codex/h264-first-receipt@9b50d3c`。[十六对轨迹](evidence/2026-12-13/h264-first-receipt/receipts.csv)中 warm 是 e0a027c，first-receipt 是候选。**未通过。** 保留为诊断证据，下一步从 e0a027c 单独查弱网恢复。

- 20 Mbps 早切窗组齐 1201.396 → 966.643 ms，单字 1113.738 → 892.553 ms。早切窗总前向字节仍为 329,516，单字从 648,814 增至 774,861 B。晚切窗发生在 1999.980 ms，静态细化已于 1933.314 ms 开编，到 2117.514 ms 才释放任务，新窗口在 2133.312 ms 被采集。操作到新图首显从 497.516 退至 541.523 ms，首张达 38 dB 从 1861.412 改善至 541.523 ms。后者超过原门槛 16.364 ms。
- 原切窗断言晚切、早切、700 kbps 分别等 541.523、983.323、3921.172 ms。原响应门槛 0/3，停手 500 ms 内 38 dB 也是 0/3。960 kbps 至 1.25 Mbps 四条临界轨迹组齐不变，3 秒内达到 38 dB 为 3/4。500 kbps 固定 4 秒仍无图。[静态八场](00-h264-post-start.md)的 17 帧与 104 指标逐字节同原候选，对主对照仍有首显等退步。
- 在 0.5 秒设为 700 kbps，1.5 秒恢复 20 Mbps，首图排队丢包从 28 增至 195，重传从 33,432 增至 231,736 B，实显 2 → 1 帧。若不恢复，排队丢包 56 → 249，重传 65,770 → 296,212 B。布局一在下一帧边界执行更新，0.5 秒更新于 533.328 ms 生效。到 716.006 ms 仍收到 23 至 39 的旧数据实收报告，716.925 ms 反而升至 8,129,360 bps。若从 700 kbps 恢复至 20 Mbps，两版都锁在 700,146 bps，3767.416 ms 首显。调快第一步不能解决后续的证据时效。
- [单核总 CPU](evidence/2026-12-13/h264-first-receipt/cpu.csv)为 desktop_metrics 的用户加系统时间。轮次 0 预热，后五轮交替，早切窗中位数 458 → 608 ms，单字 690 → 952 ms，晚切窗 1107 → 929 ms。包括后续实显和编码工作，机器负载有波动。

## 复验

```sh
cargo test --offline --locked --release -p peerdesk-core --lib media::first_delivery::tests
cargo test --offline --locked --release -p peerdesk-e2e --test startup_blur_gate --test startup_idr_cost -- --test-threads 1
cargo test --offline --locked --release -p peerdesk-e2e --test startup_idr_cost first_idr_must -- --ignored --nocapture
cargo build --offline --locked --release -p peerdesk-e2e --example trace --example desktop_metrics --example batch
```

定向 15/15，默认启动 3/3、专项 7/7，单列的切窗门槛失败。沿用[先探实验](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/a6402cb9646e12a0d2845d8397966138968e966b/docs/roadmap/00-h264-prepublish-clock.md)的输入和[首批实收实验](00-h264-first-sample.md)的四条临界链路。scroll 为 idle 1、scrolling 89。fall、dip 在 early 上追加 0.5 秒降为 700 kbps，dip 再在 1.5 秒恢复。rise、climb 以 700、500 kbps 开始，均在 1 秒回复 20 Mbps。其余链路参数复制初始行。分别运行 `trace --departures --encode 输入.world 新目录`。收据表取 frames.csv 首行、feedback.csv 最早处理时刻、pacing.csv 首图原片变速行和 debug.csv 首次组齐。response 与 clear 的起点为动作开始，post_stop 从动作结束算，scroll 持续运动无停手样本。wire_bytes 为 pacing.csv 全程含头字节。

[三场历史子集](evidence/2026-12-13/h264-first-receipt/dual.csv)只跑 ms-02560/6、ms-02683/4 和 ms-05729/11。用 `batch --temporal --jobs 1 --out 新表.csv` 后接 [worlds](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/60ee22598a2ee7a08703f2f40340442cde8a39e8/crates/e2e/bench/ms144/worlds) 内的 00f9a3aeb2f4423d、513f2901ec789db8、c8699f6bd667384b 三个 .world 文件。从[主对照](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/60ee22598a2ee7a08703f2f40340442cde8a39e8/crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/ms144.csv)和[历史冻结](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/60ee22598a2ee7a08703f2f40340442cde8a39e8/crates/e2e/bench/ms144/baseline.csv)按相同 world_hash 各筛三行，保留表头，用 `python3 -I scripts/paired-compare.py 对照.csv 新表.csv --strict` 各自比较，分别退 27、37 项。数目包含继承退步，没有跑全量 144。
