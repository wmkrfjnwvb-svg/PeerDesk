# P0.3 H.264 关键帧已完成服务与调速依据

**保留实验，不合入。** `1800e89` 解决了[第一版](00-scale-evidence.md)把保持区间误判成只有 ACK 的问题。五场筛查对主线逐列相同，扩大到 144 场后，在 ms-09235 / 4 发现静止升档沿用了更新的丢包反馈之前的授权。

## 两个相反的反例

|世界|当前反馈|只看调速结果会漏掉什么|
|---|---|---|
|ms-09235 / 12|第 172 帧实测 33/37 原片，速率在保持区间，估计器无需调速|本次关键帧已有实际交付。只查上一次采纳的样本，会退回已过期的第 47 帧，耽误升档|
|ms-09235 / 4|第 9 帧只到 2/3，反馈损失 250‰，剩余字节不足一次调速测量|最新传输出现损失。第 8 帧的升档资格仍在，静止时提前升档|

第二版只改前一种情形。[发送端](../../crates/core/src/media.rs#L942)在 H.264 逐包路径上发现最近采纳样本比当前关键帧早，先向[网络模块](../../crates/core/src/media/network.rs#L178)查询已有的已确认服务。估计器依原规则选出一条有效历史事实。只有归属恰为当前画面关键帧，才按下式给原目标封顶。

```text
交付速率 bps = 已确认到达的原片线上字节 × 8,000,000 / (报告可用时刻 − 该帧首原片交网时刻)
```

[分母](../../crates/core/src/estimator.rs#L670)用完整本地时间窗，保留队列、往返与反馈等待，不扣 RTT。最后已确认原片交网时刻决定年龄，控制 ACK 不续期。未选择到当前帧时仍走第一版的前次样本判断。没有另缓存容量、重排历史记录或给探测组挑选替代来源。该服务不能抬高目标、不能宣布后继独立下界成立。保持区间的原始收包速率没有送进升档判断。

**局限。** 当前仍由最近一次采纳的样本决定何时查服务。既有服务查询只返回排序第一条，不能保证返回当前关键帧。动态入口补齐了已交付证据，静止入口的撤销时机仍与调速采纳耦合。

## ms-09235 / 4 的首个分歧

[事件摘录](evidence/2026-12-13/scale-evidence/ms09235-4-events.csv)来自相同世界 `31dbc47f8f2e8a24`。两端分别用 `run_recorded` 复验，得到的 `fingerprint` 与各自批量结果一致，主线 `9f84ca7b37ab14ba`，候选 `33781b22ddb710b7`。将 `Recording` 的 `frames()`、`measures()` 和 `feedbacks()` 依次拼接，按本地微秒时刻稳定排序。同刻先列测量再列反馈，仅用于对齐。前 30 条摘录字段一致，未比对每个像素和全部线路字节。

1. 首图 5,283 B，187,198 µs 时水位到第 1 帧，反馈损失 500‰。按 51,000 µs 往返和[原规则](../../crates/core/src/scale.rs)复算，完成速率 310,312 bps，低于 720p 的 599,040 bps 像素需求。按三倍大小预计 408,595 µs，在 500 ms 静止时限内。这里卡住的是变化帧预算。
2. 第 8 帧为 6,516 B 细化帧。607,384 µs 对账，原片 6/6，实际发送跨度 3,913 µs，接收跨度 5,750 µs。原始下界 7,671,648 bps，目标 1,575,000 bps。本次反馈处理完后，第一版机制允许静止升级借用这个下界。
3. 626,917 µs 第 9 帧只到 2/3，反馈损失 250‰。测量为 `Unused(TooSmall)`。[网络更新](../../crates/core/src/media/network.rs#L69)没有产生新的采纳样本，[撤销条件](../../crates/core/src/media.rs#L976)不成立。静止升档借用旧资格通过。主线与候选的 `trace.txt` 在此首次分开，候选多出“编码分辨率升回原尺寸”。
4. 633,327 µs 第 11 帧从 2,695 B 细化帧变为 14,675 B 关键帧。模拟输出的“大帧”文字包括额外发送字节，不能当作编码产物大小。该次分歧来自第一版静止资格的保留，第二版给已有关键帧交付封顶的分支此时没有触发。

该场原先未恢复的前两段改善为 0 和 36 ms。累计模糊 8,600 → 2,068 ms，实显亮度 PSNR P10 阶段均值 35.36 → 39.38 dB。对应代价列在下表。仅凭这个前缀不能将每一项后续退化都单独归因于这幅关键帧。

## 配对结果

[五场原始输出](evidence/2026-12-13/scale-evidence/1800e89.csv)按第一版相同的五个世界重跑。与 `7ebd23e5`、`acdc58b` 除 `wall_ms` 外全部字段相同。相对冻结仍退 59 项，相对被拒绝的第一版退 14 项。ms-09235 / 12 的第 173 帧恢复在 11,199,888 µs 送出 67,143 B 关键帧，第四段清晰恢复回到 456 ms，头三段仍未达标。

[144 场完整结果](evidence/2026-12-13/scale-evidence/1800e89-ms144.csv)与[主线](evidence/2026-12-13/pre-fix.csv)按世界哈希对齐。143 场除墙钟外的全部字段相同，唯一变化为 ms-09235 / 4。严格对主线退 8 项，对[冻结](../../crates/e2e/bench/ms144/baseline.csv)退 796 项，两次退出码均为 1。主线对冻结本身退 798 项。

|ms-09235 / 4 的全部相对退化|主线|候选|
|---|---:|---:|
|最长等待（ms）|151.4|186.4|
|发送字节|6,786,797|7,469,436|
|重传片数|588|647|
|网络丢失包数|753|830|
|画面延迟 P50（ms）|29.6|29.8|
|画面延迟 P95（ms）|100.5|102.6|
|第 5 段恢复（ms）|11|14|
|第 11 段恢复（ms）|4|26|

全表 1,584 个静止段中，500 ms 内清晰的段数为冻结 478、主线 497、候选 499。新增两段在冻结表里本来就没达标。主线相对冻结失守的 15 段仍全部失守，没有新增失守。第 5 和第 11 段虽然仍在 500 ms 内，耗时变长仍要计入严格退化。

|补充检查|结果|
|---|---|
|[核心回归](../../crates/core/src/media/tests/scale_supply.rs)|新协议用例先复现保持区间和到期边界两处误拒。增加小帧高速突发和同号探测两个反例。定向 30 项、完整核心库 590 项通过，核心 Clippy 和改动文件格式检查通过|
|八场静止|阶段表、逐帧表与[主线归档](evidence/2026-12-13/h264/7ebd23e5-static.csv)解压后的对应文件逐字节相同。284 次显示全部持平。另和本轮默认观测对照逐份比较 8 个会话指纹与各场的 trace、features、frames、phases 四份文件，均无差异|
|45 场交互|129 段和 1,629 次显示与[主线归档](evidence/2026-12-13/h264/7ebd23e5-actions.csv.gz)解压后逐字节相同。逐帧显示对比通过。严格阶段比较返回 2，两侧仍有相同的 33 个静止阶段缺少 sharp_ms|

两版的独立画质检查都返回 1。静止组有 7 次回落，交互组有 4 次回落。交互的 855 次变化中，793 次有对应显示，62 次在窗口内未显示。两版的 `summary.csv`、`drops.csv` 和 `responses.csv` 逐字节相同。相对持平保留了这些问题。

未开同源显示实验，未改变世界、断言、比较器和协议。八场和 45 场沿用主线归档，未重复保存相同文件。冻结表对应另外的 144 个世界，无法作为这两组的逐项对照。第二版没有重跑全仓覆盖率、完整默认 E2E、Wi-Fi 额外场和平台手测。第一版单独运行的 Wi-Fi 检查不计入第二版验收。

## 复验

严格比较、静止失守检查和画质检查保留预期的非零退出码。请逐条核对输出。逐帧和阶段的相对比较不能代替绝对画质检查。

用 `1800e89` 代码，沿用[第一版构建设置](00-scale-evidence.md#复验)。完整表来自先测的五场和随后 139 场，同一可执行文件、同一配置，按世界哈希排序。也可一次运行全部世界。主线归档和 `pre-fix.csv` 的 144 场除墙钟外逐列相同。

```sh
unset PEERDESK_ESTIMATOR
export LC_ALL=C CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_TARGET_DIR="$PWD/target"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
cargo test --locked --release -p peerdesk-core --lib -- --test-threads 1
cargo --config 'profile.release.package.peerdesk-e2e.opt-level=3' build --release --locked -p peerdesk-e2e --example batch --example desktop_metrics --example trace
bin="$CARGO_TARGET_DIR/release/examples"
src=crates/e2e/bench/mmsys-startup/observations/replay-4fc78650
e=docs/roadmap/evidence/2026-12-13
d=$(mktemp -d)
"$bin/batch" --jobs 2 --out "$d/all.csv" crates/e2e/bench/ms144/worlds
"$bin/trace" crates/e2e/bench/ms144/worlds/31dbc47f8f2e8a24.world "$d/seed4"
python3 -IB scripts/paired-compare.py --strict "$e/pre-fix.csv" "$d/all.csv"
python3 -IB scripts/paired-compare.py --strict crates/e2e/bench/ms144/baseline.csv "$d/all.csv"
python3 -IB scripts/ms144_origins.py idle crates/e2e/bench/ms144/baseline.csv "$d/all.csv" --previous "$e/pre-fix.csv"
```

八场和 45 场复核使用相同的 `d`、`src`、`bin`、`e`。操作输入由[仓库脚本](../../scripts/frame_interactions.py)生成，网络轨迹的署名与修改说明见[来源记录](../../crates/e2e/traces/mmsys24/README.md)。

```sh
python3 -IB scripts/mmsys_worlds.py --catalog crates/e2e/traces/mmsys24/dev \
  --cases ms24-09002 --out "$d/control" --workload startup --rtt-ms 180 \
  --sizes 1440x900 --seconds 10 --fps 30 --encode-us 150000
python3 -IB scripts/frame_interactions.py "$d/actions"
PEERDESK_E2E_FINGERPRINTS="$d/static.fp" "$bin/desktop_metrics" --frames "$d/static-frames.csv" \
  "$src"/*.world "$src"/drops/*.world "$d"/control/*.world >"$d/static.csv"
"$bin/desktop_metrics" --frames "$d/actions-frames.csv" "$d"/actions/*.world >"$d/actions.csv"
for w in "$src"/*.world "$src"/drops/*.world "$d"/control/*.world
do
  "$bin/trace" "$w" "$d/$(basename "$w" .world)"
done
gzip -dc "$e/h264/7ebd23e5-actions.csv.gz" >"$d/actions-v1.csv"
cp "$e/h264/7ebd23e5-static.csv" "$d/static-v1.csv"
for group in static actions
do
  gzip -dc "$e/h264/7ebd23e5-$group-frames.csv.gz" >"$d/$group-v1-frames.csv"
  cmp "$d/$group-v1.csv" "$d/$group.csv"
  cmp "$d/$group-v1-frames.csv" "$d/$group-frames.csv"
  python3 -IB scripts/paired_frame_display.py "$d/$group-v1-frames.csv" "$d/$group-frames.csv"
  python3 -IB scripts/frame_quality.py "$d/$group-v1-frames.csv" "$d/$group-v1-quality"
  python3 -IB scripts/frame_quality.py "$d/$group-frames.csv" "$d/$group-quality"
  diff -qr "$d/$group-v1-quality" "$d/$group-quality"
  python3 -IB scripts/compare_desktop_metrics.py "$d/$group-v1.csv" "$d/$group.csv"
done
python3 -IB scripts/phase_diagnostics.py "$d/actions-v1.csv" "$d/actions.csv"
```
