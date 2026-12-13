# 00　H.264 用最近确认帧的开编目标限制扩窗，拒绝

仅用于复核 `codex/h264-confirmed-window`。`2a12d87` 已把原帧结算与控制采用拆开，保留原时机。本实验不延后容量样本，仅改变在途速率窗。两个最差等待缩短，但五场合计相对主表退 36 项，相对历史退 53 项，**不能采用**。

## 假设和单因素

两场首次开编分叉都发生在一次提速之后。当时一个按新目标编码的非空帧已交网，尚未正向确认。若新预算首先服务下一帧，在它交付后才允许在途速率窗同步增长，能否保留短等待并抑制额外重传？

`007b8a5` 先固定一份跨两帧的回执。`floor = 2` 且 `delivered = 0b10` 只确认帧 1，帧 2 被跳过。旧逻辑窗口 8750 B，测试预期 4375 B，红。`0f7978a` 为每帧保存任务开编时的链路目标，结算时仅采信刚获正向确认的最新帧。只对 H.264 以当前目标和这份任务目标中较小者计算速率窗。无历史确认沿用当前目标。下调即时生效，重复结算不解锁。两帧下限、开编预算、采样和探测规则原样保留，无新的时限或阈值。定向 36 测和 core clippy 均通过。

[原轨迹只读筛选](evidence/2026-12-13/delivery-control/window-gates.csv)按 `acdc58b` 事件顺序读取非空 `E` 的帧号和链路目标，每逢 `A,时间,帧号,ack` 更新最近确认。只取 `G` 中无关键帧和节奏器阻塞、原本可开编、代入上述速率窗后不再可开的行。02683/4 仅 4733286 µs 一行，05729/11 为 7299927 和 9066576 µs 两行。计算时保留原轨迹的在途、两帧下限与 RTT。第一次分叉之后状态就会改变，三行不能当作候选回放实际拦截次数。

## 五个原世界闭环回放

[实验输出](evidence/2026-12-13/delivery-control/window.csv)各 33 秒。表中箭头均从 `pre-fix.csv` 到实验。历史退步列按相同 `ms144/baseline.csv` 对两版分别统计。

|世界|冻结次数|最长等待 ms|重传片数|历史退步项|相对主表退步项|
|---|---:|---:|---:|---:|---:|
|02683/4|16 → 15|906.2 → 654.0|226 → 222|16 → 13|7|
|05729/11|6 → 4|575.8 → 292.6|395 → 326|18 → 9|2|
|09235/12|0 → 1|139.8 → 267.9|622 → 104|13 → 20|16|
|02703/11|2 → 2|264.7 → 249.7|266 → 272|5 → 6|6|
|05729/2|9 → 9|535.7 → 535.7|348 → 354|0 → 5|5|
|合计||||52 → 53|36|

02683/4 的画面时延 p95 从 207.5 增到 221.9 ms，05729/11 的码率中位从 834 降到 742 kbps。09235/12 的 `sharp_ms[4..11]` 八段全部新增失守，模糊从 12063 增到 32903 ms。该场重传数减少同时发送字节从 6975304 降到 3429247，不能把重传减少单独算作恢复成功。

此前按单批提速后的往返时长暂缓扩窗、此次按真实帧确认约束扩窗，都把最近一次提速与是否容许再发一帧直接绑定。确认只能证明该帧曾被正向结算，开编目标不能证明实际出队密度，也不能保证下一帧的交付时间。尤其在一个很小的帧确认之后，目标值、实发字节、队列余时仍是三项不同的记录。不要把此次结果解释为需要更长或更短的等待。

## 复验

在实验分支根目录用 Bash 运行。两次严格比较均应退出 1。

```bash
cargo test --release --locked -j1 -p peerdesk-core --lib -- \
  media::tests::h264_window framecc media::admission media::flight --test-threads=1
lab=$(mktemp -d)
mkdir "$lab/worlds"
sample=docs/roadmap/evidence/2026-12-13/delivery-control/window.csv
for key in $(tail -n +2 "$sample" | cut -d, -f1); do
  cp "crates/e2e/bench/ms144/worlds/$key.world" "$lab/worlds/"
done
cargo run --release --locked -j1 -p peerdesk-e2e --example batch -- \
  --jobs 1 --out "$lab/result.csv" "$lab/worlds"
for ref in docs/roadmap/evidence/2026-12-13/pre-fix.csv crates/e2e/bench/ms144/baseline.csv; do
  awk -F, 'NR==FNR {ids[$1]=1;next} $1 in ids' "$lab/result.csv" "$ref" > "$lab/ref.csv"
  python3 -IB scripts/paired-compare.py --strict "$lab/ref.csv" "$lab/result.csv"
done
```
