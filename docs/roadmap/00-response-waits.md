# 00　一次桌面变化实际等了多久

2026-12-12。桌面集成 `49c392f` 只加入计时和回归测试。调节发送的候选在 `v1-codex-receiver-progress`，未合入。参见[前六组对照](00-queue-factors.md)。

## 测量方法

冻结从最早未响应的画面变化开始，到首个真正包含这次变化的显示帧为止。把这个等待分成五段。第一段是变化到采集，包括等待采集机会和限速。第二段从采集到进入解码队列，包含编码、节奏控制、网络和组帧。之后依次是排队、实际扣入逻辑时钟的解码和就绪到仿真显示。真实设备的合成器、GPU、显示器还有额外时延。解码就绪后没有显示的任务不算成功。阶段结束仍在等待的变化继续计入主表原有指标，不会作为完成样本导出。

测试 `350a4e8` 用零编码和中位 7 ms 的编码模型，逐条核对五段与首图和后续实际等待。串行解码完成时只核对当前任务，替换两次遍历。默认、两开关同时打开、继续核对确认三种设置各 6 项回归通过。四份原始表共 9,851 条完整响应，逐行验证分段之和等于结束减起点。没有混入实测墙钟。

## 问题与实验

组帧确认可能在限速开始后才到。单元测试 `6e69268` 先固定 16 帧发送，只有前四帧解码完成，剩余帧确认在 195 ms 才到。下一份反馈到达时，原实现漏掉了新增证据。候选 `91394a2` 在服务时长稳定、持续积压时复核已确认的连续后继。每次从原始提交时刻估算同一批工作的绝对完成时间，避免反复加上同一段等待。核心库 619 项通过，其中阶段回报 25 项。

[两场完整响应](00-response-waits.csv)来自真实 H.264、两秒持续滚动、320×240、无丢包 100 Mbps 和 20 ms 串行解码模型。下表选取每个运行中最长的一次完整响应，单位 ms。就绪至显示均为 0。

|目标 fps / RTT|策略|变化到采集|采集到入队|解码排队|解码|合计|
|---|---|---:|---:|---:|---:|---:|
|144 / 180 ms|window 对照|0|90.066|863.600|20|973.666|
|144 / 180 ms|progress|284.704|90.921|18.041|20|413.666|
|360 / 4 ms|window 对照|0|2.064|1415.513|20|1437.577|
|360 / 4 ms|progress|258.261|2.944|16.372|20|297.577|

减少待解码帧的同时，一部分等待转移到了采集前。144 fps 那场同样显示 77 帧，未完成 144 → 2，采集至显示 P95 从 1,025.890 降至 542.818 ms，冻结均为 3 次。最久响应帧的排队时间和整个运行的 P95 统计口径不同。

## 不通过的原因

[30 组压力表](rb-progress.csv)相对[对照](rb-window.csv)有 10 组共 28 项退步。所有场景均未增加冻结次数，6 组减少。60 fps、单程 2 ms、解码 20 ms 少完成并少显示一帧。画质 P10、P50 和末帧分别在 5、8、5 组下降。8 组额外反馈字节增加，虽然反向总量都没有增加，也不能抵消。

[微软开发主表](rs-progress.csv)与[附表](rs-progress-peers.csv)按[相同世界](00-queue-replay.md)复验。Microsoft MMSys 2024 BWE Challenge emulated，Khairy 等，arXiv:2403.06324，CC BY 4.0，仅派生容量和丢包。75 场中两侧相同 4 场无显示，不能判通过。共同显示的 71 场中，P95 延迟 49 场降低、4 场上升，冻结 37 场减少、12 场增加，43 场少显示帧。继续限制在实验分支。

## 复验

在 `91394a2` 上执行。对照不带 features，另外两组分别使用 `peerdesk-core/receiver-work` 以及 `peerdesk-core/receiver-confirmed,peerdesk-core/receiver-fresh`。rxwan 按[微软开发集](00-queue-replay.md)准备。比较脚本取桌面集成分支。

```sh
flags=peerdesk-core/receiver-progress
cargo test --locked -p peerdesk-core --features receiver-progress --lib
cargo test --locked --release -p peerdesk-e2e --features "$flags" --test receiver_budget
cargo run --locked --release -p peerdesk-e2e --features "$flags" --example receiver_budget -- --waits > waits.csv
cargo run --locked --release -p peerdesk-e2e --features "$flags" --example receiver_budget > rb-new.csv
cargo run --locked --release -p peerdesk-e2e --features "$flags" --example desktop_metrics -- \
  --receiver-reports rs-new-peers.csv rxwan/*.world > rs-new.csv
python3 -IB scripts/compare_receiver_budget.py rb-window.csv rb-new.csv
python3 -IB scripts/compare_desktop_metrics.py rs-dev.csv rs-new.csv --receiver-reports rs-dev-peers.csv rs-new-peers.csv
```
