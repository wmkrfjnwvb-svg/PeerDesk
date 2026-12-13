# H.264 无新回执时主动恢复原尺寸

**实验拒绝。** `a67c734` 在 ms-09235 / 12 的提前报告中洞反例里，不等判丢重建就恢复了丢失的 8 个静止段。稍后视频尾新增一次冻结。普通回报顺序下与 v1 持平，原来三个缺失的静止段仍缺失。只测了同一世界的四种组合，不能由此认定普通路径其余世界也持平。

## 回执和作业错开

[原世界](../../crates/e2e/bench/ms144/worlds/4470478e18e2e176.world)不变。先前 `58a812c` 的两组记录表明，同一时刻的细化帧，在原回报顺序下是第 169 帧，在提前报告中洞后是第 170 帧。第 169 帧已显示，但 193、194 两份确认未见送达。11,033,223 µs 误超时后，连续两张关键帧让估计器重新看到了足够的实际交付。195 在超时后才生成，不能解释之前的等待。

在提前报告的路径上，第 170 帧的第 198 份回报于 10,265,545 µs 成功抵达。此时距最后一次画面变化仅 298,978 µs，还未满 500 ms。原有静止判断只在反馈处理时运行。本次停顿没有下一份反馈，编码器也不再请求细化。没有超时重建时，首张关键帧留下的 539,297 bps 一直低于 720p 的 599,040 bps 像素预算。

|回执中的量|计算|用途|
|---|---|---|
|调速样本|第 170 帧 `Capacity` 为 8,424,000 bps，目标变为 8,284,783 bps|原控制器照常更新，不用这个目标证明实际完成|
|已交网的原片|5/5，共 5,406 B，包含分片头|只核对齐全与帧身份|
|实际视频交付|5,246 B × 8,000,000 / (10,265,545 − 10,199,898) = 639,298 bps|满足像素预算。分母从首次发布到发送端得到回执，保留完整等待|

[发送端](../../crates/core/src/media.rs#L2128)先验证确为最新一帧的新肯定回执，汇总损失为零，所有原片已交网，并且 `ClosedService` 归属这帧、已确认线上字节与所有原片总和一致。给发送历史里的这幅画面记一次完成时刻。控制回执、重传和纠错不能增加视频有效载荷或重启计时。原服务查询只返回选中记录，另一个更强的历史样本可能挡住本次证据，仍会保守拒绝。

[现有定时器](../../crates/core/src/media.rs#L839)仅在没有待确认、待细化或修复工作且证据未过期时重查。[缩放策略](../../crates/core/src/scale.rs#L222)只接受同次停顿、回执早于静止期限、视频交付速率达到像素门槛的情形，保留原关键帧传输时限。新确认不能直接改变码率。开编仍过原有准入。停顿的起点、时限和源画面变化均从发送端得到，接收端何时显示只用于复盘。

## 四次真实软件回放

同一 Linux x86_64 构建设置。中洞组临时应用 `3c864f0` 的提前报告实现，不提交该补丁。两份未加静止重查的对照指纹均与历史记录一致。普通组除墙钟外逐列相同。

|回执与重查|指纹|关键帧 / 通知编码器判丢|最长等待 ms|发送 B|模糊 ms|
|---|---|---:|---:|---:|---:|
|[普通](evidence/2026-12-13/scale-pause/withdraw.csv)|e299031495f6db1f|4 / 4|139.8|6,975,304|12,063|
|[普通加重查](evidence/2026-12-13/scale-pause/pause.csv)|e299031495f6db1f|4 / 4|139.8|6,975,304|12,063|
|[提前报告中洞](evidence/2026-12-13/scale-pause/withdraw-early.csv)|858be56351ebd0e3|1 / 0|188.9|3,488,518|32,903|
|[提前报告加重查](evidence/2026-12-13/scale-pause/pause-early.csv)|7a29229ea2e37140|2 / 0|213.8|6,303,599|10,986|

提前报告组加重查后，最后八段恢复为 77、36、0、0、0、36、0、14 ms。相对[未重查组退 9 项](evidence/2026-12-13/scale-pause/to-withdraw-early.txt)，相对[普通组退 10 项](evidence/2026-12-13/scale-pause/to-withdraw.txt)，相对[冻结退 11 项](evidence/2026-12-13/scale-pause/to-frozen.txt)。每项都保留，不能用其他段的改善抵消。

## 第一处分歧与冻结分开看

[逐帧摘录](evidence/2026-12-13/scale-pause/trigger-frames.csv)和[事件摘录](evidence/2026-12-13/scale-pause/trigger-events.txt)均来自提前报告加重查。事件按本地微秒排序，Frame 给任务与产物，Measure 给帧号、结论、到达/发出、收发跨度、样本和目标、首发时刻与探测标记，Ack 给水位、损失千分比、往返和在途。通过 `run_recorded` 的帧、测量、反馈记录重核指纹。

- 静止期于 10,466,567 µs 满足。下一可用采集点 10,499,895 µs，第 171 帧直接发出 54,284 B 原尺寸关键帧，10,583,166 µs 显示，10,625,863 µs 确认。文字日志在后续反馈排空时才打印，不能拿 10,566 ms 当作开编时刻。
- 视频尾 15,299,847 µs 出现变化。已在途的第 279 帧虽然 15,313,073 µs 显示，但采集早于本次变化，不能结束等待。第 276 至 279 帧的在途包体仍占 90,357 B。按 [准入](../../crates/core/src/media/admission.rs) 6,972,952 bps × 101 ms 的窗口为 88,033 B，也超过两帧预算兜底。连续 3 拍在途满。
- 15,367,691 µs 水位才到 279，比第三拍晚 1,178 µs。第 280 帧到 15,399,846 µs 才开编，15,513,657 µs 显示。开编前等待 99,999 µs，开编到显示又用 113,811 µs，合计 213,810 µs，跨入下一静止段，超过 200 ms。冻结在升档数秒后，已不能断言是哪一个更早的包导致。

## 复验

[核心反例](../../crates/core/src/media/tests/scale_pause.rs)先复现无新回执时不会启动补清晰，同时检查只算有效载荷、原片未齐、内容变化、过期和仍在细化。定向 30 项通过，Clippy 和改动文件格式检查通过。未叠加中洞补丁的完整核心库 598 项通过，临时组合仅验证上述世界。

在临时的干净工作树分别使用 `b35df02` 和 `a67c734`，普通组先跑，提前报告组只在此临时副本加开关和实现。每次输出目录单独保留。比较同一世界时用 `python3 -IB scripts/paired-compare.py --strict`，冻结表和主表按同一世界哈希各截取一行。对照返回非零仍保留全部差项。

```bash
unset PEERDESK_ESTIMATOR
export LC_ALL=C CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_TARGET_DIR="$PWD/target"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
cargo test --release --locked -p peerdesk-core --lib -- --test-threads 1
w=crates/e2e/bench/ms144/worlds/4470478e18e2e176.world
d=$(mktemp -d)
cmd=(cargo --config 'profile.release.package.peerdesk-e2e.opt-level=3' build --release --locked -p peerdesk-e2e --example batch --example trace)
"${cmd[@]}"
target/release/examples/batch --jobs 1 "$w" >"$d/plain.csv"
git show aac03e8 --format= -- crates/core/Cargo.toml >"$d/holes.patch"
git show 3c864f0 --format= >>"$d/holes.patch"
git apply "$d/holes.patch"
"${cmd[@]}" --features peerdesk-core/h264-early-holes
git apply -R "$d/holes.patch"
target/release/examples/batch --jobs 1 "$w" >"$d/early.csv"
target/release/examples/trace "$w" "$d/trace"
```
