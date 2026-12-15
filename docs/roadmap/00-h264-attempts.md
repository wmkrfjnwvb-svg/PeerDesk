# H.264 补发审批实际知道什么

P0.3，分支 `codex/h264-p03-link-evidence`。沿用 [bb56287 的单包复验](00-h264-retry-evidence.md)。当时靠离线表推断审批时可见的报告。现在从同一条发送链记录每次审批实际能读到的包号与逐包报告覆盖，先验证读数，不让观察器控制策略。

## 所有权

- [交网回调](../../crates/core/src/media.rs)只在实际交网后把帧号、分片号、交网包号和时刻交给网络模块。原片和它的补发各有一个包号，校验片的分组编号不能冒充原片编号。
- [网络模块](../../crates/core/src/media/network/attempts.rs)只保留每片最近一次发送及其待对账索引，寿命跟随现有重传缓存。只有 SendHistory 已匹配的报告能推进覆盖位置。按 u32 序号比较，乱序报告不让覆盖位置倒退。迟到的原包报告不能标记后发的补片。
- [审批模块](../../crates/core/src/media/repair.rs)在提交计划前按现有决定读证据。只有存在上次交网时刻的决定才记录。排队、撤销、额度与带宽估计仍由原模块处理。无新消息、无新定时器。仅 network-trace 构建中显式打开 H.264 交付观察才分配索引。默认产品无此空间和计算开销。

|repair.evidence 的 coverage|含义|
|---|---|
|BeforeFirst|尚未对上任何报告|
|Ahead|该包号在已核实的最高包号之后|
|Unreported|已越过此包号，没收到该包的报告|
|Gap|该包在报告中明确标为当时未到|
|Received|该包在报告中有接收时间|

high 包含已匹配的校验片和探测包。reported_us 是发送端处理包含该包的报告的时刻。Gap 和 Ahead 都不代表最终丢失。未在报告里看到包不能当作零速率样本。

## 12 个种子的对照

[逐种子核对](evidence/2026-12-15/05719/attempts/checks.csv)匹配 6,677 个批准、3,741 个等待。逐次核对批准关联的旧包号、种类、发送时刻、报告位置、反馈号、处理时刻和实际出队。每个种子原有 12 份日志全部相同，只排除编码器机器耗时。种子 11 的反馈 186 审批时原片 1050 为 Gap，反馈 189 审批时上次补发 1061 为 Ahead，最高只到 1060。观察器保留了这次必要的再次补发。

按同一场景、同一反馈、同一帧、上次是原片还是重传分组，5,032 次 Ahead 批准组成 847 组。284 组同时有回程期间已到的包和全程丢失的包。其中回程到 2,092 个，真丢 414 个，之后才到 50 个。也就是 466 个 Ahead 真丢里有 414 个与迟到包同组。按组一律禁止补发会误伤这些真丢，按组全部补原片会浪费部分发送机会。此结论只排除了按上述字段做整组二选一，不排除更细的证据。

## 复验

仓库根目录，软件 H.264，固定同一 Rust 和依赖。base 为 [bb56287 的 12 个 s1 至 s12 目录](00-h264-function-trace.md#对照重放与自动定位)，使用 --temporal --encode --departures。用新目录收集本次追踪。普通 --network 已含审批事件，无需全函数插桩。

~~~bash
set -eu
proof=docs/roadmap/evidence/2026-12-15/05719/attempts
flags=h264-link-service,h264-batch-confidence,h264-stationary-band
run=$(mktemp -d)
cargo test --locked --release -p peerdesk-core --lib --features network-trace,h264-link-service,h264-batch-confidence
cargo build --locked --release -p peerdesk-e2e --example trace --features "$flags"
awk -F, 'NR>1 && $3=="ms-05719" {print $1,$38}' crates/e2e/bench/ms144/baseline.csv |
while read -r key seed; do
  "${CARGO_TARGET_DIR:-target}/release/examples/trace" --network --temporal \
    "crates/e2e/bench/ms144/worlds/$key.world" "$run/s$seed"
done
python3 -B "$proof/verify.py" "$base" "$run" "$run/checks.csv"
python3 -I scripts/network-trace.py "$run/s11" --frame 152 --function repair.evidence
~~~

原测试在真实审批 3 次时只收到了 0 条证据。新增测试覆盖相同交网时刻的不同分片、重传换号、回绕、乱序、迟到、重复、截断、缓存淘汰及校验片。核心库带追踪及双开关 690 项通过，默认 686 项通过。修正两个追踪测试的类型复杂度警告。未改协议、产品决策或验收门槛。回退点 bb56287。后续已完成[独立校验片、准入分账与接收报告恢复实验](00-h264-quiet-evidence.md)。固定轨迹复算不能计入正式跑分。
