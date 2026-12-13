# H.264 关键帧修复等待和升档证据

2026-12-13。两个独立结果。只提取[历史候选](00-historical-acceptance.md)的升档修复后，原有五项回归通过，所测三场及两个对照相对主线归档都保持不变。进一步调整受损关键帧之后的升档条件，另作单因素实验。

## 单独提取升档修复

`7ebd23e5` 与候选分叉点 `dcc89f41` 的 estimator、framecc、media、scale 四个核心文件完全相同。先在前者重放[升档筛查](00-network-policy.md)，13 项通过、5 项失败。`aaa60b7` 只引入后者到 `6b15ddd` 这四个文件的差异，包含 `f060425` 的帧样本、`f3c4205` 的修复等待、`7dca966` 的瓶颈后实发服务量和 `6b15ddd` 的边界测试。没有引入首图、参考帧重传或权限改动。复验筛查 20 项、完整核心库 555 项通过。

对照相同世界哈希，三个目标和两个历史反例分别比较。修复后五场的所有字段与主线归档相同，只排除 wall_ms。三个目标对冻结仍有 47 项下降，两个对照仍有 12 项下降。只验证了软件 H.264 固定回放和核心库。

## ms-09235 / 12 到底在等什么

从 `run_recorded` 读取同一次会话的 `Recording::frames()`、`feedbacks()` 和 `measures()`，按帧号和本地时刻配对。发送测量含数据报头，编码产物单列。模拟时间单位为微秒。

|帧|编码产物 B|原片到达 / 发送|发送跨度|逐包结算时刻|同帧确认的证据|
|---|---:|---:|---:|---:|---|
|1|5148|4 / 5|0|67708|到 127366 才完成，反馈损失 500‰。扣 51000 往返后仅 539297 bps，低于原尺寸门槛 599040 bps|
|2|4691|3 / 5|0|307534|有损，计划节奏不足以独立反证|
|4|10316|9 / 9|9459|405437|同刻确认且本轮无损。从发布到确认 72107，包含排队、往返和反馈等待|

候选把首帧损失保留到下一个关键帧。第 4 帧已经在真实发包跨度上测到 7169520 bps，编码产物按完整交付时长计算也有 1144521 bps，仍无法解除首帧限制。第 172 帧在 11033223 µs 才出现下一幅关键帧。

## 单因素实验

`6c1e7f4` 在复现前缀中先看到完整交付后仍是 500‰，缺片、小帧、慢回执、单批对照均保持半尺寸。`8cba0f9` 只调整受损关键帧的后续证据资格。需同时满足以下条件。

- 后继帧的原片全部发送且原片逐包报告全部到达。确认水位对应最新帧，完成位为真，反馈没有报告损失。
- 实际发送跨度可测，本次采纳的原始测量与确认指向同一帧且本地时刻相同。若当前关键帧起有真实逐包瓶颈，仍不授权。
- 编码产物至少有受损关键帧那么大。按完整交付时间算，速率达到原尺寸门槛，且在原有时限内。

授权按原包发送时间过期。旧关键帧包含修复等待的交付时间仍约束大帧时限。未改估计器提降速、传输预算、重传或轨迹。

## 结果与停止原因

**实验拒绝合入。** [单独升档候选](evidence/2026-12-13/scale-successor/aaa60b7.csv)与[完整后继帧实验](evidence/2026-12-13/scale-successor/8cba0f9.csv)分别保留。目标三场为 ms-09235 / 12、ms-02683 / 4、ms-05729 / 11。实验相对主线和升档候选均退 7 项，相对冻结退 42 项。另测 ms-09235 / 5、ms-02626 / 5，两个对照相对主线和升档候选都持平，对冻结仍有 12 项下降。

五场里只有 ms-09235 / 12 的结果改变。前四帧编码量和已有逐包结论保持一致。第 5 帧在 433329 µs 从 12558 B 的细化帧变为 32918 B 的关键帧。指纹从 `e299031495f6db1f` 变为 `d11492c1bed4cb2f`。打字、滚动、拖动后三段静止恢复从未达标变为 0 ms，累计模糊 12063 → 1194 ms，显示亮度 PSNR P10 阶段均值 30.60 → 40.75 dB，重传 622 → 498 片，总量 6975304 → 6584269 B。

|相对主线下降项|主线与升档候选|后继帧实验|
|---|---:|---:|
|探测 B|0|9600|
|画面延迟 P50 ms|28.7|29.5|
|画面延迟 P95 ms|87.6|93.4|
|码率 P5 kbps|4926|4837|
|时间加权码率 P5 kbps|4926|4837|
|发送帧数|557|535|
|静止下标 9 恢复 ms|0|35|

本实验与[此前按实际交付量解除限制的实验](../research/2026-12-12-h264-log-replay.md)在这一场得到相同的模糊、延迟 P95、帧数和字节数。共同假设是证明后续送达足够快即可提前升档并保住延迟。换证据仍退在相同指标，停止继续调证据门槛。下一步分别核对三处行为，缩放决定何时升档，编码器决定原尺寸关键帧大小，节奏器和发送端决定在途等待及静止探测。优先跟踪第 5 帧后的逐帧预算、未确认量和首次探测。

实验 release 筛查 24 项通过，包括原始五项和缺片等反例。完整核心库 557 项通过，核心库测试目标 Clippy 按警告即失败通过，四个 Rust 文件通过格式检查。没有运行全量 144 场、软硬件跨平台验收和覆盖率。

## 复核命令

Linux x86_64，Rust 1.97.0。两次实验分别在 `aaa60b7` 和 `8cba0f9` 上运行，独立保存输出。对照表只选同样的三行或两行，不替换归档。主线归档来自 `4fc78650`，与 `7ebd23e5` 的批运行器和所查网络代码一致，未重新测量整套主线。

```bash
unset PEERDESK_ESTIMATOR
export CARGO_TARGET_DIR="$PWD/target" CARGO_INCREMENTAL=0
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
d=$(mktemp -d)
mkdir "$d/worlds"
for h in 4470478e18e2e176 513f2901ec789db8 c8699f6bd667384b 5cdfea0e6a434c1a eb599363bd93d654
do
  cp "crates/e2e/bench/ms144/worlds/$h.world" "$d/worlds/"
done
cargo test --release --locked -p peerdesk-core --lib -- media::tests::ownership_ media::tests::packet_ scale::tests
cargo test --release --locked -p peerdesk-core --lib --no-fail-fast
cargo build --release --locked -p peerdesk-e2e --example batch
"$CARGO_TARGET_DIR/release/examples/batch" --jobs 3 --out "$d/run.csv" "$d/worlds"
for cases in '4470478e18e2e176|513f2901ec789db8|c8699f6bd667384b' '5cdfea0e6a434c1a|eb599363bd93d654'
do
  for ref in crates/e2e/bench/ms144/baseline.csv crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/ms144.csv
  do
    grep -E "^(world_hash|$cases)," "$ref" > "$d/before.csv"
    grep -E "^(world_hash|$cases)," "$d/run.csv" > "$d/after.csv"
    python3 -IB scripts/paired-compare.py --strict "$d/before.csv" "$d/after.csv"
  done
done
```

精确时间由链接同一 release 库的临时读取器导出。按 `crates/e2e/examples/byclass.rs` 的 `run_one` 载入 world 和 `Recording`。在 `frames()` 中筛选 `sent_bytes().is_some()`，在 `measures()` 中按 `!probe` 排除填充包，最后用 `feedbacks()` 的 `floor` 和本地时刻交叉检查。两次都核对 `peerdesk_e2e::fingerprint(&outcome)` 与各自批量结果一致。
