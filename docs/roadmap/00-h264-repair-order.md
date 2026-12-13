# 已选补片与正在发送的原片怎样排队

基于 `28c9e4e` 的独立 H.264 实验，默认关闭。前两次直接压掉补发的试验都假设进度能排除真缺片。原片也可能真的丢了，接收端进度只表示已收数量。因此这次保留完整的选片过程和实际交网回调，只改选中后的排队位置。

## 先固定旧行为

局部反例取自 `1f7f7cd` 的 ms-02703/11，逐包过程见 `85e6bec:docs/roadmap/00-first-nack.md`。反馈到达发送端时，82 帧已报 2/6，要求补 2–5，83 帧已交网 0–5，仍排着 6、7。旧行为先发四个补片，全部到晚了。这个输入形状来自已拒绝实验，不能假设原世界从 `28c9e4e` 重放也会在第 82 帧出现。

- 默认先补 82 的四片再发 83 的两片。打开实验时，允许先发完已开始的 83 原片，再补 82。
- 只在同一待结算帧的进度刚推进、选中序列正好覆盖从该进度起的完整后缀时尝试让位。等待中有中洞、后缀只补一部分或后帧从未起发时仍让补片在前。
- 两种顺序均检查选中数量、排队总字节、入队没有伪造时间、实际交网才写入补发时间。后续的正常结算仍可撤销失效的排队包。

## 结果与取舍

**拒绝启用。** 局部新顺序先失败，默认两例通过。加上后帧校验片边界，打开实验后定向 47 项通过。再查 media、framecc、cc::report、pacer，默认 133 过 5 败，打开 134 过 5 败。失败均为既有五项估计证据断言，之前压掉补片会破坏的半分辨率保护断言本次通过。核心库含测试的 Clippy 两种配置均通过。

五场按主对照和历史表分别退 23 和 49 项。原主对照在这五场对历史退 52 项。表内箭头均为主对照到实验，重发按入队统计，最后三列按原逐项规则统计。

|世界/种子|冻结|最长等待 ms|补发|对主退|原主对历史退|实验对历史退|
|---|---|---|---|---|---|---|
|02683/4|16→16|906.2→906.2|226→226|0|16|16|
|05729/11|6→7|575.8→321.4|395→341|3|18|8|
|02703/11|2→2|264.7→313.6|266→305|5|5|5|
|05729/2|9→4|535.7→395.9|348→379|6|0|6|
|09235/12|0→0|139.8→161.4|622→637|9|13|14|

05729/11 仍高于历史 318.4 ms，05729/2 多耗流量且模糊时间变长。09235/12 原先错失的三个静止段仍未恢复。02683/4 除墙钟外全列相同。02703/11 的拖动从 205 ms 改善到 165 ms，滚动却从 73 ms 变成 222 ms，最长等待仍在视频段。

## 02703/11 的第一次变序与额外补发

在 `28c9e4e` 和 `44398e5` 的同一原世界核对，以下时间单位为 µs。

1. `pacing.csv` 序号 0–99 全列相同。反馈 39 于 948577 处理，11 帧进度 2/6，2–5 片均获准补发。12 帧只剩 7 号原片和两片校验。序号 100 的出队时刻仍为 949565，原来的 11.2 补片（1194 B）换成 12.7 原片（194 B）。四个补片全部保留，后面仍是两片校验。
2. `frames.csv` 显示 11 帧两边均于 944571 显示，反馈 41 的到达时间从 987367 变为 985848。两边当前都不知道 11 已经显示。12.7 的交网从 968342 提前到 949565，12 帧从 1059410 提前到 1029726 显示。
3. `debug.csv` 的反馈 43 两边均于 1025980 处理，报告进度 4/8 和缺口 4–7。12.7 的原片年龄由 57638 变为 76415，跨越同一等待线 72487。决定从 too_early 变为 schedule。新补片序号 112 于 1025980 出队，按 `arrivals.csv` 于 1128007 到达，比 12 帧显示晚 98281。
4. 第 12 帧结算从反馈 46 提前到 45。默认版本在反馈 46 降码率 748518→651718 bps，实验仍为 748518。后续已不共享控制状态，不能把整场的退步都算在那一个补片上。

调序影响了下一轮判断。保留真实时钟时，提前发原片也可能使旧的接收进度触发额外补片。已收到多少片和已证实存在几个中洞需要分开观察。

## 复验

从本分支 `44398e5` 在仓库根目录执行。默认关闭实验，先跑默认版本的局部用例及目标世界，再打开实验。第一个测试的红灯可在 `b60f0e7` 打开开关复现。

```bash
tmp=$(mktemp -d)
mkdir "$tmp/worlds"
cp crates/e2e/bench/ms144/worlds/{4470478e18e2e176,513f2901ec789db8,585ee80ec37407b8,93f84b7c8b3abb9b,c8699f6bd667384b}.world "$tmp/worlds/"
world="$tmp/worlds/585ee80ec37407b8.world"
cargo test --release --locked -p peerdesk-core --lib -- repair_order
cargo run --release --locked -p peerdesk-e2e --example trace -- --departures "$world" "$tmp/base"
cargo test --release --locked -p peerdesk-core --features h264-repair-order --lib -- \
  repair_order media::repair pacer:: media::admission media::flight framecc lost_fragments progress_marks a_whole_frame
cargo build --release --locked -p peerdesk-e2e --features peerdesk-core/h264-repair-order --example batch --example trace
bin="${CARGO_TARGET_DIR:-target}/release/examples"
"$bin/trace" --departures "$world" "$tmp/order"
"$bin/batch" --jobs 1 --out "$tmp/experiment.csv" "$tmp/worlds"
```

调序实验[五行原表](evidence/2026-12-13/repair-order/experiment.csv)可直接复查。按这五个原世界的哈希和两份完整对照配对。所有指标与逐段门槛保持原样。

```bash
trial=docs/roadmap/evidence/2026-12-13/repair-order/experiment.csv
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
