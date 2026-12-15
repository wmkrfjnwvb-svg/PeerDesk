# 在已有反馈中提前报告有到达证据的缺口

从 `28c9e4e` 单独试验，开关 `peerdesk-core/h264-early-holes` 默认关闭。

## 为什么这次看接收端

前面按迟到现象减少补发、按连续进度暂缓尾片（`9d06a08`）、调整补片在原片间的先后（`eaa5f6f`），都假设改变这一轮的服务只影响多余流量。三件事破坏了这个假设。

1. 观察到补片到晚，只能说明这一片在这次回放没赶上。相同的前缀进度可能伴随真正丢失的尾片。
2. 有过进度仍可能从没请求过补片。进度只给出已到的互异原片及校验片之和，无法定位缺口。
3. 挪动顺序让某个原片早发，会改变后续请求的重发资格。02703/11 中第 12 帧早显示了 29684 µs，却多触发一次补发。

[以前按空洞和超时判丢的实验](../research/L-framework.md#69-重传存活信号和重传请求拆开2026-11-26状态机重写的第-3a-步)还记录了大片尾部丢失后变慢的案例。保留原来所有到期请求，这次只试已有反馈还能不能更早暴露中洞。

## 收端能证明到哪一步

- 一帧原片按序排入节奏器，随后才是校验。已到更高号原片时，更低号仍为空的槽位已有发送证据。见到同帧校验时，所有原片均已有发送证据。乱序仍可能发生。
- H.264 逐包模式协商 RS 时，`Partial.arrived` 按原片和校验的互异槽位计数，重复片不增长。只在首片后不足原有 10 ms 且已有反馈要发时，考虑追加上述空槽，最多追加原片总数减去该计数的差额。无校验时不推断尚未观察到发出的后缀。
- 进度、整帧请求及到期请求优先。既有反馈装满则本次不追加。10 ms 到期后仍请求全部缺片，无后续原片也能恢复。发送端原有的交网、等待和额度判定保持不变。

## 首份早报的核对

以下用 `28c9e4e` 和 `3c864f0` 的同一原世界对比，时间均为 µs。按 `feedback.csv` 的生成、处理时刻查 `debug.csv` 的 retry。再用 `pacing.csv` 的序号查 `arrivals.csv`，用 `frames.csv` 验证显示与结算。NA 只表示本次观察窗口内无记录。

**05729/11**。两版回报 0–283 和交网序号 0–586 逐行一致。

1. 114 帧共 4 个原片。回报 284 生成于 10280000，已见 1、2 号，首片年龄 9682。实验仅追加 0，未请求 3。报文 63→69 B，处理时刻 10306432→10306480。0 号原片于 10233231 交网，年龄 73249 超过当轮等待 62364，首个补片序号 587 于 10310318 出队。
2. 10288091 到了同帧校验。回报 285 仍带 0、3 两处缺口。原版都补，实验的 0 因刚出队跳过，3 获准。早补的 0 在窗口内未见到达。实验 10381852 到达的是 3 号补片，序号 591，`debug.csv` 同时记录 recovered=1、assembled=1 与显示。0 再次获准补发时已是 10386989，序号 594 于 10423098 到达。
3. 114 帧显示 10383708→10381852，只提前 1856。115 帧显示 10451165→10461559，反而晚 10394。整场最长等待改善不能归给这次早报。

**09235/12**。回报 9 于 500000 生成。6 帧有 6 个原片，已收 0、2、3、5 和一片校验，追加一个缺口 1 已足够。首个变动包序号 62 从第 8 帧原片变为这次补发。回报 10 如旧请求 1、4。6 帧提前 19351 显示。

更晚出现另一个风险。按采集时刻 10199898 对齐，原版 169 帧于 10230811 显示。该帧 11033223 超时前，回报 193、194 均在掩码中确认，但未见送达。回报 195 也未见送达，生成时已过超时 6777。172、173 为关键帧，173 在 11199888 开编，随后反馈才在 `trace.txt` 的 11266 ms 印出 500‰→1000‰。成对用例在独立提交 `58a812c`。实验同拍为 170 帧，回报 198 于 10265545 到达并结算。整场只有第一张关键帧，没有观察到升档。控制状态早已分叉，这组事件提示需独立核对升档对关键帧样本的依赖，不能认定超时是升档的必要条件。

## 五场拒绝

开关打开前预期两个新增断言失败、两个边界对照通过。实现后定向 66 项通过，默认 22 项通过。扩至 media、transport、framecc、cc::report 和 pacer 两版都 153 过、5 败，均为相同的既有估计断言。核心库含测试 Clippy 两版通过。

箭头从主对照指向实验，最后三列是逐项退步数。总计对主退 27、对历史退 55，原主对历史退 52。**拒绝启用**。

|世界/种子|冻结|最长等待 ms|补发|对主退|原主对历史退|实验对历史退|
|---|---|---|---|---|---|---|
|02683/4|16→16|906.2→906.2|226→226|0|16|16|
|02703/11|2→2|264.7→264.7|266→266|0|5|5|
|05729/11|6→2|575.8→254.5|395→320|3|18|7|
|05729/2|9→11|535.7→481.2|348→419|9|0|8|
|09235/12|0→0|139.8→188.9|622→122|15|13|19|

前两场除墙钟外全列相同。05729/11 的两项中位码率 834→780 kbps、降码次数 5→6。05729/2 多耗流量且模糊时间更长。09235/12 原先未恢复的第 1–3 段仍在，第 4–11 段新增失守，模糊时间 12063→32903 ms。

## 复验

从本分支 `3c864f0` 在仓库根目录执行。默认关闭实验，先跑默认版本的局部用例及目标世界，再打开实验。两个新增断言的红灯可在 `aac03e8` 打开开关复现。

```bash
tmp=$(mktemp -d)
mkdir "$tmp/worlds"
cp crates/e2e/bench/ms144/worlds/{4470478e18e2e176,513f2901ec789db8,585ee80ec37407b8,93f84b7c8b3abb9b,c8699f6bd667384b}.world "$tmp/worlds/"
world="$tmp/worlds/c8699f6bd667384b.world"
cargo test --release --locked -p peerdesk-core --lib -- early_holes transport::
cargo run --release --locked -p peerdesk-e2e --example trace -- --departures "$world" "$tmp/base"
cargo test --release --locked -p peerdesk-core --features h264-early-holes --lib -- \
  early_holes transport:: media::repair pacer:: media::admission media::flight framecc lost_fragments progress_marks a_whole_frame
cargo build --release --locked -p peerdesk-e2e --features peerdesk-core/h264-early-holes --example batch --example trace
bin="${CARGO_TARGET_DIR:-target}/release/examples"
"$bin/trace" --departures "$world" "$tmp/early"
"$bin/batch" --jobs 1 --out "$tmp/experiment.csv" "$tmp/worlds"
```

接收端试验[五行原表](evidence/2026-12-13/early-holes/experiment.csv)可直接复查。按这五个原世界的哈希和两份完整对照配对。所有指标与逐段门槛保持原样。

```bash
trial=docs/roadmap/evidence/2026-12-13/early-holes/experiment.csv
tmp=$(mktemp -d)
python3 -IB - "$trial" "$tmp" <<'PY'
import csv, runpy, sys
from pathlib import Path
m = runpy.run_path("scripts/ms144_origins.py")
load = m["COMPARE"]["load_strict"]
trial = load(sys.argv[1])
assert len(trial) == 5
for key in ("MAIN", "BASE"):
    reference = load(m[key])
    with (Path(sys.argv[2]) / (key + ".csv")).open("w", newline="") as f:
        rows = csv.DictWriter(f, fieldnames=next(iter(reference.values())).keys())
        rows.writeheader()
        rows.writerows(reference[h] for h in trial)
PY
python3 -IB scripts/paired-compare.py --strict "$tmp/MAIN.csv" "$trial"
python3 -IB scripts/paired-compare.py --strict "$tmp/BASE.csv" "$trial"
```
