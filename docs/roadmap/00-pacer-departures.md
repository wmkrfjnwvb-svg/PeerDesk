# 00　26 场 H.264 实际出队核查

2026-12-13。沿用[首探交接实验](00-ms144-probe-boundary.md)的 21 个首探切入关键帧样本和 5 个对照。使用 `f933f6c` 编译的真实 H.264 软件回放，每场 33 秒，未调整策略。样本按已有现象选取，不能估算全体的出现率。

[逐场摘要](evidence/2026-12-13/causality/pacing-summary.csv)和[逐组对照](evidence/2026-12-13/causality/pacing-groups.csv)共覆盖 128396 包、44547 批。各场指纹、总发量和探测量与主对照逐一相同。每批普通令牌扣减等于所有非探测包的线上字节减每包 20 字节头，按批只结算一次。首探位置、受影响帧号和两片间隔均与 [handoff.csv](evidence/2026-12-13/causality/handoff.csv) 的原始观察窗一致。

|66 个组尾|组数|同批原片|同刻合计字节|
|---|---:|---:|---:|
|前后原片同帧，同批恢复|21|5|7170|
|前后原片跨帧，同批恢复|10|12–14|15528–17916|
|后续时刻才发原片|35|0|1200|

31 次同批恢复后普通令牌均为负。ms-02560/6 和 ms-05719/1 的第一组都在 109275 微秒、第 21 批一起发出末探与 5 个原片，令牌从回填后的 4800 减去 5870 到 −1070。两场混发峰值分别为 7170、16722 字节，整场峰值为 22392、23880 字节。仅 ms-02605 的 2、6、12 三个种子混发峰值等于全程峰值。26 场最大突发在 ms-05719/11 的 24208085 微秒，33 个重传包共 39402 字节。只限制探测无法覆盖这种突发。

## 复验

从仓库根运行，使用包含 `f933f6c` 的未改调度版本构建 `trace`。下例固定该提交并把输出放入空目录。原始逐包表留在本地，归档只含轻量摘要。

```bash
set -euo pipefail
unset PEERDESK_ESTIMATOR
ev="$PWD/docs/roadmap/evidence/2026-12-13/causality"
out=$(mktemp -d)
mkdir "$out/src"
git archive f933f6c -- Cargo.toml Cargo.lock rust-toolchain.toml .cargo crates third_party config |
  tar -x -C "$out/src"
(cd "$out/src"
 CARGO_TARGET_DIR="$out/target" cargo build --release --locked -j1 -p peerdesk-e2e --example trace)
while IFS=, read -r h rest; do
  if [[ "$h" == world_hash ]]; then continue; fi
  "$out/target/release/examples/trace" --departures "crates/e2e/bench/ms144/worlds/$h.world" "$out/$h"
done < "$ev/handoff.csv"
export LC_ALL=C
python3 -IB scripts/test_pacing.py
python3 -IB scripts/pacing.py "$out"/*/pacing.csv > "$out/pacing-summary.csv"
python3 -IB scripts/pacing.py --groups "$out"/*/pacing.csv > "$out/pacing-groups.csv"
for file in pacing-summary.csv pacing-groups.csv; do diff -u "$ev/$file" "$out/$file"; done
```

`peak_wire` 汇总同一微秒的所有出队批次，`peak_batch_wire` 只取最大单批。`mixed_ticks` 是同刻含探测和原片的时刻数，`peak_mixed_wire` 取这些时刻总字节峰值，并列时记录最早时刻。`probe_wire` 在逐组表为该组累计字节，`tail_wire` 等字段统计末探所在整个时刻。`tokens_*` 与 `queued_packets` 只属于末探所在批次，不按包累加。同刻若有多组，不能把逐组的时刻总量再次相加。

`split_frame` 要求组前后紧邻的原片属于同一帧，且组内没有原片。`gap_us` 是这两片的发送间隔，包含正常节奏。`resume` 只看末探之后首个原片，`batch` 为同批，`same_us` 为同刻另一批，`later` 为后续时刻，`unseen` 为未观察到。若有连续探测组，中间等待不能直接分摊给某组。纠错和重传计入发量，不算作原片恢复。所有时刻均为仿真交给网络的时间。
