# 00　单片 H.264 参考帧的校验发送时机

默认关闭。实验开关为 `peerdesk-core/reference-repair`。对照来自 [91bf80d 的逐包回放](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/91bf80d50dbda23fa42bb6c2a67f770af177e29c/scripts/frame_waits.py)，Microsoft ms-02560 种子 6，世界 `00f9a3aeb2f4423d`，布局 1，软件 H.264，指纹 `2b029efb55c6b8ce`。以下微秒均相对同一次会话起点。

## 研究记录

按帧号关联 frames.csv 和 packets.csv，去掉重传后，69 个非关键帧恰有一份数据和一份校验，共 70472 B。这 69 对都在同一微秒发出。57 对都有到达记录，6 对只有数据到，4 对只有校验到，2 对都没有到达记录。最后两对正好对应 trace.txt 与 phases.txt 中的两次冻结。对照 features.csv，在第二次变化前后，9965 和 10007 ms 均为跟踪，估计码率 8530565 bps，观测排队分别为 771、2470 µs。

|变化帧|首发包号|首发时刻|下一帧发出|重传发出|重传触发的显示|显示时刻|等待|
|---|---|---:|---:|---:|---|---:|---:|
|37|514、515|2366643|2466642|2546334|包 518 触发帧 38|2573969|207326|
|184|1138、1139|9966567|10199898|10266252|包 1151 触发帧 186|10293610|327043|

第二次变化在拖动结束前，冻结记入随后的静止阶段。帧 185 有四个原片及校验 1145 到达，帧 186 四个原片到齐于 10263288，仍要等 30322 µs 才能交付。接收端缺少 184 的全部分片，直到 10227193 才从 185 的首包知道这幅变化。仅等到 185 发出就耗时 233331 µs，已超过 200 ms。

[前两轮补发](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/62b4183b7f40f98b956c3c7790e46aa42358da54/docs/roadmap/00-tail-confirm.md)都需要先判断一幅未确认的画面是否应当再传。未见反馈可能由前向数据丢失或反向报告丢失造成。前一版额外补发的 3 包中有 2 包在对端已有画面。接收端提前请求也要有后继帧。另发填充包索取到达报告会增加探测流量，本轮排除了这条路径。

## 设计与判伪

同一采集周期内，原片和校验各自足以恢复该帧，却共享一次发包时机。[RFC 6015 第 1.1 节](https://www.rfc-editor.org/rfc/rfc6015#section-1.1)说明，交错发送能对抗一定宽度的连续丢失，随机丢失仍可能同时击中数据与校验。这里只试验已有包的发送时机，沿用本项目的帧内纠错格式。

**本轨迹不能证明丢失有时间相关性。** [仿真网络](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/91bf80d50dbda23fa42bb6c2a67f770af177e29c/crates/core/src/sim.rs#L296-L329)逐包抽样。若丢失概率保持 81‰ 且独立，两次都丢的概率仍为 0.6561%。双向共享随机序列，改变时序也会改变随机数分配。按原到达顺序静态核对，42、127、150、151 四帧只有校验到达，另有 19 帧校验早于原片。延后校验可能增加这些帧的等待，或触发更多反向反馈。完整回放必须检查每场、每阶段、每个指标，任何退步均拒绝启用。

在 `b32dd4b` 上，原片从节奏器出队时，若只剩同帧校验，且帧头指向其他非零帧、原片总数为 1，就让校验留在队内等一个常规反馈周期（20 ms）。令牌欠账和探测组仍生效，可能晚于这个时间发出。新帧或重传排入队列时解除等待。已有确认使这包失效时，沿用 `MediaSender::wanted` 与 `Pacer::retain` 撤销。没有新增报文、修改送达判断或改动统计口径。默认构建不含等待状态。

按 `scripts/frame_waits.py` 的口径，同一基线中另有 11 次变化等待超过 100 ms 但未达到冻结线，触发帧各有 3 至 24 个原发包（含校验）。例如帧 375 等待 126003 µs，由帧 373 的重传 3641 释放，帧 373 发出 5 个原发包，有 3 个可见到达。此次设计不直接处理这类多片帧。

## 复核命令

单场输入 SHA-256 为 `5505a05ce51e98606178a82dd21f16ec65ba278dbd40068ec8cc5d0f5709c13b`。在候选提交处分别省略或添加开关，输出各自写入新目录，保持估计器和原始 world 不变。

```sh
cargo test --locked --release -p peerdesk-core --features reference-repair --lib --no-fail-fast
world=crates/e2e/bench/ms144/worlds/00f9a3aeb2f4423d.world
cargo run --locked --release -p peerdesk-e2e --example trace -- "$world" target/before
cargo run --locked --release -p peerdesk-e2e --features peerdesk-core/reference-repair --example trace -- "$world" target/after
python3 -IB scripts/frame_waits.py target/before --top 4
python3 -IB scripts/frame_waits.py target/after --top 4
cargo run --locked --release -p peerdesk-e2e --example batch -- --jobs 1 --out target/before.csv "$world"
cargo run --locked --release -p peerdesk-e2e --features peerdesk-core/reference-repair --example batch -- --jobs 1 --out target/after.csv "$world"
python3 -IB scripts/paired-compare.py --strict target/before.csv target/after.csv
```

## 工作记录

- 用 Python 按帧、分片及触发序号复核基础五份输出，又用 `frame_waits.py` 检查两个最长等待。定向测试 `b5270ef` 在单个发送批次全部丢失时失败，首次取出 2 包，期望为 1。
- 加入节奏器等待及对照，验证校验独立恢复出的解码任务、后续帧和重传的优先级、撤销、多片帧、关键帧及令牌限制。测试使用模拟编码载荷，画质需看真实软件 H.264 回放。修改文件通过 `rustfmt --check` 及 `git diff --check`。
- 在独立验证工作树对 `b32dd4b` 启用开关运行整个核心库单元测试，607 项通过，含新增 4 项，无跳过或失败。尚未据此接受任何端到端指标。
