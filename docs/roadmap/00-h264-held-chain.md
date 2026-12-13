# 已完整的后继是否在等只差一个符号的参考

从 `28c9e4e` 起独立验证。上轮 `394c161` 的条件是参考帧已经有直接后继，且首次将阻塞它的缺片写入反馈。02683/4 的 130 和 132 得以显示，02683/2 和 /6 却出现更长的等待，八场对主对照退 25 项。已看到后继并不表示后继已可解码。

## 决策时能看到的状态

按主对照将 `pacing.csv`、`arrivals.csv` 以包序号对应，按帧区分原片和校验的互异位置。下表为旧作废时刻的状态。缺口等于 RS 的原片数减去互异符号数，最少为零。第 4 和第 2 种子已经完整等待的帧分别以 `debug.csv` 的接收事件 397、381 确认。

|02683 种子|旧作废 µs|待作废参考|其直接后继|再下一帧|
|---|---|---|---|---|
|4|12060000|130 缺 1|131 缺 2|132 已齐|
|2|12280000|126 缺 2|127 已齐|128 缺 1|
|6|12280000|130 缺 1|131 缺 4|132 缺 2|
|3|12080000|127 缺 1|128 缺 1|129 缺 5|

这些差异都来自接收端。直接后继收齐并不足够，且多个未齐帧可能依赖同一个更早参考。前一列缺口为一，意味着下一份新的有效符号可使本参考收齐，不能保证整条链已可显示。

本试验保留第一次把有关缺片装入反馈的本地时刻和原期限。只在原定作废时检查有无已完整等待的画面，沿实际引用穿过仍在重组的中间帧找到目标，并要求本参考的 RS 缺口为一。其他无关帧、等待中的多个副本都不算证据。普通帧总寿命、整帧缺失、关键帧、重复请求和发送端保持原状。

## 八场结果

**拒绝默认启用**。两条新断言先失败，启用后定向 65 项通过，默认重组与新用例 21 项通过。扩至 media、transport、framecc、cc::report、pacer，默认和启用均为 152 通过，5 项既有估计断言失败。核心库含测试的 Clippy 和本次修改的 Rust 文件格式检查均过。

|世界/种子|冻结|最长等待 ms|帧数|补发|对主退|原主对历史退|实验对历史退|
|---|---|---|---|---|---|---|---|
|02683/4|16→2|906.2→208.6|237→331|226→141|2|16|5|
|05729/2|9→7|535.7→385.4|391→403|348→326|2|0|2|
|02683/2|3|345.7|271|183|0|4|4|
|02683/3|4|720.6|292|224|0|4|4|
|02683/6|4|670.1|251|223|0|4|4|
|05729/11|6|575.8|350|395|0|18|18|
|09235/12|0|139.8|557|622|0|13|13|
|02703/11|2|264.7|363|266|0|5|5|
|合计|||||4|64|55|

箭头从主对照指向本实验。没有箭头的六场，除墙钟外全列与主对照相同。与先前仅要求有后继的独立试验相比，对主退步数从 25 减至 4，历史表仍退 55 项。全部四项主表退步如下。

- 02683/4 按帧的码率中位 350→193 kbps，按时间的码率中位 322→132 kbps。
- 05729/2 画面延迟 P95 从 158.9 到 173.0 ms，stalls 从 6 到 7。

## 首个分歧与后续预算

**02683/4**。回报 303 于 12060000 µs 生成，原版作废 130 后 floor=130，试验 floor=129。报文 58→70 B，处理时间 12090449→12090965，码率均为 127355 bps。多留的 130.1 暂时未获准，双方实发序号 409 都是 131.2，晚 516 µs。回报 305 均为 636 B 的额度。原版发 131.3，试验先批 130.1，包体 708 B 用完额度，截断两处缺口。序号 410 因而从 774 B 变为 728 B。实际恢复 130 的是更早的序号 400，于 12109255 到达。试验由 131 触发 132 在 12507547 显示。

第 133 帧两边编码目标同为 318 B，允许 800 B，原版 12433209 强制关键帧，试验 12566541 普通变化帧。两边早在 12030 ms 就把容量从 392 降至 181 kbps。后续试验在 13608 ms 提至 189，直到 27106 ms 才再上调。主对照在 21587、22507、22766 ms 等已多次上调。升速轨迹不同，不能将后续低估全部归给某个迟到补片。

**05729/2**。回报 343 于 9860000 生成，原版 floor 进到 160 并否定 156–160。试验保留 156，进度 2/3、缺口 0。实则此前序号 676 的 156.0 在 9865335 到达，触发 160 显示。回报 343 处理时间从 9886779 变成 9886875。此时试验还没有这次交付的回执，按前次实发 9808309、等待 71222 和额度 3680 B 批准了序号 680 的 156.0。回报 344 在 9907904 才肯定结算到 160。

两边当时估计均为 736108 bps。9899901 的机会，原版在途 2995 B，试验在途 10755 B，决定从 start 变为 in_flight。第 162 帧的编码从 9899901 强制关键帧推迟到 9933234 普通变化帧。`frames.csv` 的 encoder_budget_bytes 从 1460 变为 1355，`encode.log` 中目标 2097→1946 B、上限 4380→4065 B。不能把在途未结算或重发本身直接当作已降低容量。

两场试验的结果指纹为 beb51451f1a8ac94、2e6cb1ec092a14c6，均与同开关的 `trace --departures --encode` 一致。第二场复验将下方 world 改为 `93f84b7c8b3abb9b.world`。

## 复验

从[独立候选 36ebfef](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/36ebfef) 在仓库根目录执行。默认关闭实验，先跑默认版本的局部用例及目标世界，再打开实验。两个新增断言的红灯可在 `3ce0a2c` 打开开关复现。

```bash
tmp=$(mktemp -d)
mkdir "$tmp/worlds"
cp crates/e2e/bench/ms144/worlds/{4470478e18e2e176,513f2901ec789db8,585ee80ec37407b8,5591320589438eb6,b27c975a770c74fa,14527fbe1837c0d5,93f84b7c8b3abb9b,c8699f6bd667384b}.world "$tmp/worlds/"
world="$tmp/worlds/513f2901ec789db8.world"
cargo test --release --locked -p peerdesk-core --lib -- held_chain transport::
cargo run --release --locked -p peerdesk-e2e --example trace -- --departures --encode "$world" "$tmp/base"
cargo test --release --locked -p peerdesk-core --features h264-held-chain --lib -- \
  held_chain transport:: media::repair pacer:: media::admission media::flight framecc lost_fragments progress_marks a_whole_frame
cargo build --release --locked -p peerdesk-e2e --features peerdesk-core/h264-held-chain --example batch --example trace
bin="${CARGO_TARGET_DIR:-target}/release/examples"
"$bin/trace" --departures --encode "$world" "$tmp/dependent"
"$bin/batch" --jobs 1 --out "$tmp/experiment.csv" "$tmp/worlds"
```

参考帧试验[八行原表](evidence/2026-12-13/held-chain/experiment.csv)可直接复查。按这八个原世界的哈希和两份完整对照配对。所有指标与逐段门槛保持原样。

```bash
trial=docs/roadmap/evidence/2026-12-13/held-chain/experiment.csv
tmp=$(mktemp -d)
python3 -IB - "$trial" "$tmp" <<'PY'
import csv, runpy, sys
from pathlib import Path
m = runpy.run_path("scripts/ms144_origins.py")
load = m["COMPARE"]["load_strict"]
trial = load(sys.argv[1])
assert len(trial) == 8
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
