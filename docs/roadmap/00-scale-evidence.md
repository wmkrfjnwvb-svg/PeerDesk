# P0.3 软件 H.264 升档实验记录

2026-12-13。**候选 `6af2b38` 未通过，不合入。** 继承的五项失败测试全部转绿，五场配对却在 ms-09235 / 12 相对 v1 退化 6 项。首次打字、滚动、拖动后的静止段仍未恢复，第四段从 456 ms 变成 844 ms，额外越过 500 ms 门槛。

## 这次改变了什么

[历史修复](00-network-policy.md)定位到两个相反的错误。慢 ACK 能把后续真实证据挡住，快 ACK 也能让缺乏证据的平滑目标被采信。历史 `231e92b` 在 ms-09235 / 12 用独立后继帧解除首帧限制，第 5 帧立即从 12,558 B 细化帧变成 32,918 B 关键帧，虽恢复清晰却有 7 项退化。[早期事件复核](00-ms144-causality.md)也表明，直接恢复旧测量时机可能连后八段都失守。

这次只检验一个假设。关键帧在途时报告损失后，独立媒体下界达到原尺寸像素需求，可以将它留给既有的静止补清晰窗口，避免抢先打断细化。反馈损失不能精确归因到该关键帧，实验只把这段时间视为有风险。

- [FrameCc](../../crates/core/src/framecc.rs) 只记最新采纳的原始媒体样本，区分瓶颈、原片全到且发送跨度可测的下界，以及缺片或依赖计划节奏的下界。用已确认原片最后交网时刻排序和计龄，报告首次到达发送端才可用。空反馈、探测和读取日志都不能续期。
- [Network](../../crates/core/src/media/network.rs) 将本次新样本和原有起探最大值分别交给发送端。新样本先撤销旧资格，再处理同份 ACK 触发的静止升档。独立下界在这次处理之后才能授予后续资格。探测仍等 ACK 和丢失处理完。
- [MediaSender](../../crates/core/src/media.rs) 只在 H.264 消费升档证据。已知前次采纳的样本比当前关键帧早时，动态升档预算不超过样本和当前目标中较小者。样本过期或不独立则暂不授权。旧端和无历史样本沿用原判断。
- [ScalePolicy](../../crates/core/src/scale.rs) 只记本幅关键帧通过像素门槛的截止时间。只有独立后继实测能反证慢 ACK，且有损期间的关键帧只能在静止时借用这项资格。更换关键帧清空资格和风险记录。原有传输时限、720p 的 599,040 bps 门槛、短暂停顿 500 ms 和证据有效期均未修改。

## 五场配对

[主线 v1](evidence/2026-12-13/scale-evidence/v1.csv)（`7ebd23e5`）、[实验起点](evidence/2026-12-13/scale-evidence/acdc58b.csv) 与[候选](evidence/2026-12-13/scale-evidence/6af2b38.csv)均在 Linux x86_64 本地运行软件 H.264。另用[冻结结果](../../crates/e2e/bench/ms144/baseline.csv)独立比较。起点和 v1 除墙钟外逐列相同。表内按严格比较器的单项失败数计，静止按段计，禁止跨场或跨指标抵消。

|场景 / 种子|v1 对冻结|候选对 v1|候选对冻结|
|---|---:|---:|---:|
|ms-09235 / 12|13|6|13|
|ms-02683 / 4|16|0|16|
|ms-05729 / 11|18|0|18|
|ms-09235 / 5|9|0|9|
|ms-02626 / 5|3|0|3|
|合计|59|6|59|

只有 ms-09235 / 12 的非墙钟字段变化。该场相对主线的六项失败如下。

|指标|冻结|v1|候选|
|---|---:|---:|---:|
|探测字节|0|0|9,600|
|降码率次数|25|19|30|
|画面延迟 P50（ms）|29.3|28.7|28.9|
|画面延迟 P95（ms）|102.4|87.6|98.6|
|发送帧数|557|557|540|
|第 4 段恢复清晰（ms）|243|456|844|

候选的实显亮度 PSNR P10 阶段均值从 30.60 提到 32.60 dB，累计模糊仅减少 84 ms（12,063 → 11,979），冻结为 1,717 ms。发送量从 6,975,304 降到 6,656,881 B，最长等待从 139.8 降到 119.1 ms。以上改善不能抵扣逐项退步。

## 首次分歧

[按帧摘录](evidence/2026-12-13/scale-evidence/ms09235-12.csv)由两边分别调用 `run_recorded` 后解析 `Recording` 取得，指纹与各自批量结果一致（v1 `e299031495f6db1f`，候选 `fee008777ae43857`）。`frames()` 只取非空产物，`measures()` 排除探测后按帧号配对，`feedbacks()` 取首次水位等于该帧号的记录。空列表示未找到该次反馈。水位不证明实际显示，过期结算也不能提前用于控制。

1. 第 4 帧的 9 个原片全部到达，发送跨度 9,459 µs，405,437 µs 时采纳 7,169,520 bps。候选没有在第 5 帧提前抢发大关键帧，两边仍是 12,558 B 细化。静止窗口到达后的首份反馈在 505,308 µs，第 5 帧只到 10/11 片，新样本在检查静止条件前已撤销第 4 帧的资格。此次静止策略没能挽回首三段。
2. 已发的前 172 帧按帧号、时刻、类别和编码大小逐行相同。第 172 帧关键帧为 42,015 B，11,166,762 µs 收到水位和 33/37 原片测量，收包速率 7,636,712 bps 落在估计器的保持区间 `Unused(Band)`。它未被采纳为新调速样本。上次采纳仍是第 47 帧，5,067,424 µs 可用，原片同批发出且早已超过 2 秒有效期。
3. 候选因此没有动态升档资格。v1 的第 173 帧在 11,199,888 µs 送出 67,143 B 关键帧。候选第 173 帧在 11,266,554 µs 送出 13,878 B 细化帧，直到第 181 帧（11,533,218 µs）才出现 67,143 B 关键帧，相差 333,330 µs。不能从长度推断载荷完全相同，也不能把所有后续退步都归因于这个时间差。

**需要保留的反例**是新关键帧有真实原片反馈、但估计器无需调速的情况。仅查询最近采纳的调速样本，会把它与只有控制 ACK 的新关键帧混为一谈。历史 `aaa60b7` 还检查当前关键帧已确认服务的归属。后续要分别验证当前帧已完成的服务和可持续的独立下界，不能直接拿 `Unused(Band)` 的收包速率放行。

## 复验

`acdc58b` 原筛查 13 项通过、5 项失败。新增[构造的协议用例](../../crates/core/src/media/tests/scale_evidence.rs)先复现乱序覆盖和受损首图无法在停顿后升级，第一版实现又暴露同一反馈已测得瓶颈仍借旧资格升级。处理顺序修正后，定向 23 项通过，完整核心库 586 项通过，无失败或忽略，核心 Clippy 与改动文件格式检查通过。单独执行的 2880×1800 Wi-Fi 轻操作 E2E 通过。未执行完整 144 场、默认全套 E2E、全仓覆盖率及平台手测。环境没有 crapper、dryer、mutator，未作相应自动检查。构建回放时 `peerdesk-net` 报告四项既有未使用代码警告。未改老断言、世界、指标、探测策略或协议。

下列测试针对候选提交。三组配对在各自工作区使用相同世界和 `batch` 参数，主线复用该工作区已有的 release 可执行文件。编译仅一项并发，回放仅一个线程。

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
cargo test --release --locked --offline -p peerdesk-core --lib -- media::tests::ownership_ media::tests::packet_ media::tests::scale_evidence scale::tests --test-threads 1
cargo test --release --locked --offline -p peerdesk-core --lib -- --test-threads 1
cargo --config 'profile.release.package.peerdesk-core.opt-level=0' clippy --offline --locked --release -p peerdesk-core --lib --tests --no-deps -- -D warnings
cargo --config 'profile.release.package.peerdesk-e2e.opt-level=3' test --release --locked --offline -p peerdesk-e2e --test e2e light_activity_on_wifi_keeps_the_rate -- --ignored --test-threads 1
mkdir -p target/scale-worlds
for h in 4470478e18e2e176 513f2901ec789db8 c8699f6bd667384b 5cdfea0e6a434c1a eb599363bd93d654
do
  cp "crates/e2e/bench/ms144/worlds/$h.world" target/scale-worlds/
done
cargo --config 'profile.release.package.peerdesk-e2e.opt-level=3' build --offline --locked --release -p peerdesk-e2e --example batch
target/release/examples/batch --jobs 1 --out target/run.csv target/scale-worlds
```

在文档提交复核归档结果。三次严格比较均应返回 1。

```sh
d=docs/roadmap/evidence/2026-12-13/scale-evidence
mkdir -p target
grep -E '^(world_hash|4470478e18e2e176|513f2901ec789db8|c8699f6bd667384b|5cdfea0e6a434c1a|eb599363bd93d654),' crates/e2e/bench/ms144/baseline.csv >target/scale-frozen.csv
for ref in "$d/v1.csv" "$d/acdc58b.csv" target/scale-frozen.csv
do
  python3 -IB scripts/paired-compare.py --strict "$ref" "$d/6af2b38.csv"
done
python3 -IB scripts/ms144_origins.py idle target/scale-frozen.csv "$d/6af2b38.csv" --previous "$d/v1.csv"
```
