# 连续小帧有需求时能否补足一次独立测量

从 `36ebfef` 启用 `h264-held-chain` 的八场原对照出发。只验证持续小帧、发送端有预算压力时是否值得发出一个最小探测组。默认关闭。保持参考等待、补发、原片估计、原有静止与起步探测不变。

## 发送端能看见什么

在 02683/4 上，13608130 后到 27106965 前的 128 个估计结果中有 119 个 TooSmall。第 201–269 帧连续 69 个 TooSmall，其中 64 个单包。201–270 最大编码间隔 233331 µs。每次有编码产出，`finish_with_hint` 都把首次静止探测排到两秒后。同期实发探测包为零。第 222–225 帧的目标分别是 744、614、685、751 B，实际负载 707、501、620、1275 B，连续满足已有的八成预算条件。第 226 帧预算 597 B、实出 214 B，单独看此帧会误以为没有需求。原始证据按帧查 `frames.csv`、`encode.log`、`pacing.csv`。

旧版把静止探测提前到一秒曾使 05729 的最长等待从 304 ms 到 496 ms。现有节奏器先发完探测串再处理媒体，且末批可同时释放媒体。此次不缩短静止间隔，不从单包反馈估算瞬时带宽，也不在有待结算视频时主动插队。

## 先固定反例

同一原片流以 100 ms 间隔交网。对照预算有余量、接收时钟集中、硬件编码与其他格式，都不得发出额外组。软件 H.264 预算持续吃紧、原片连续到达时仅允许一组。另一用例明确，同批交网或集中到达不能上调，正常组的上调仍受逐帧限幅。

## 只改变一次测量机会

`c62ac8e` 中第一条用例期望一组，实为零。第二条用例在 200000 bps 下发 3 个等长包，发送间隔 18000 µs、到达间隔 250 µs。长探测的旧处理方式把估计抬至 533328 bps。该组不足以支持这种上调。启用 `4a16455` 后，两例及定向测试共 68 项通过。

```mermaid
flowchart TD
    A[编码产出] --> B{软件 H.264、非关键帧、原片少于三片且支持探测和报告}
    B -->|否| C[清除小帧压力起点]
    B -->|是| D{用掉至少八成预算}
    D -->|是| E[记录压力。距上次满 500 ms 就重新累计]
    D -->|否| F[不刷新压力]
    G[发送端定时器] --> H{压力已累计两秒且距上次未满 500 ms}
    H -->|是| I{无待确认视频、无其他探测且有至少三帧新鲜原片}
    I -->|是| J{跨帧发送和接收窗口可测}
    J -->|是| K{按静止组目标排包，能在一帧间隔内覆盖 30 ms}
    K -->|是| L[交给已有节奏器，重新累计压力]
    L --> M[按每个真实交网时刻和接收端逐包时钟对账]
    M --> N{不少于三包且全到，实际收发跨度各至少 4 ms}
    N -->|否| O[不改估计]
    N -->|是| P[沿用帧分类与逐帧上调限幅]
```

- [短组调度](../../crates/core/src/media/small_frame.rs)沿用 `APP_LIMITED_AFTER_US`、`IDLE_PROBE_FIRST_US` 和 `NEAR_BUDGET_PERMILLE`。不够八成的一帧不会刷新压力。测试和运行都取[原片窗口](../../crates/core/src/cc/delivery.rs)的完整测量状态，窗口速率不直接送入控制器。
- 包长与间隔按[原节奏器](../../crates/core/src/pacer.rs)计算。取覆盖现有起步探测时长的最少包数，至少三包，超过静止组八包就放弃。组号复用既有运行中探测号段，不改变线上格式。
- [FrameCc](../../crates/core/src/framecc.rs)单独结算这个号段。集中收到回报和报告内的接收时钟集中是两件事。只用后者判断收包跨度。短组沿用普通帧的 1.5 倍上调限制，组超时后仍遵循估计器已有结算规则。诊断里的“证实”指测得下界达到目标七成，不能等同于估计数值已升至目标。

## 首组证实有余量，次组成为反例

时间均为 µs。取 `pacing.csv` 的实际出队、`feedback.csv` 的接收时间和发送端处理时刻。这个版本的 [session.rs](../../crates/e2e/src/session.rs) 在处理回报时才把 `take_timed_events()` 输出到 `trace.txt`，且把各行标为处理回报的时间。首组日志的 23647 ms 晚于实际发包。排查发包时钟须用逐包表。

|组号|首末出队|序号|线上 B|处理回报|结果|
|---|---|---|---|---|---|
|536870913|23575000–23611136|674–676|3600|564–566|三包均到，测得 518912 bps|
|536870914|32100000–32133702|962–968|8400|781–786|收到前五包，后两包报告未到，未采用|

第一组之前，第 226 帧于 23528155 确认。预算压力从 21566451 起，发组时累计 2008549。原片窗口有三帧。三包出队时均无普通队列积压，接收端报告的时间分别为 23618250、23636500、23655250。回报 566 于 23686030 将容量从 189752 升至 284628 bps，同一世界的原保留方案要到 27106965 才有下一次升速。相对于它，第 227 帧在两版均于 23699763 编出，链路预算 132826→199239 bps，目标 749→876 B，实出均 1144 B。第 228 帧 23799762→23766429 编出，目标 604→876 B，实出 1226→1620 B。实验在 24527 ms 达到 572 kbps。

第二组之前，第 309–318 帧在排队折扣前的预算都是 2848 B，实出仅 310–912 B。第 317 帧排队读数 39932 使预算打到下限 712 B，实出 735 B 就被记成了预算压力。第 318 帧于 32088600 确认，此时原片窗口仍可测，不能证明带宽有余量。七个探测包出队时也无普通队列积压，但前五包到达跨度已超过 207 ms。第 319 帧首片 32233011 交网，到 32437000 才计入接收报告。第 322 帧读到排队 235456。仅看排队折扣后的预算使用率会把排队收紧误当成画面需求旺盛。

两组分别展示了多发数据可以取得的证据与成本。没有理由从第二组的未采纳结果推断实际速率为零。也不能把同一随机种子下首组之后的所有差异都归给第二组。原世界使用网络事件共用一条随机流的布局 1。

## 八场结果

**拒绝启用**。分组比较的八行结果通过完整性校验。以 `36ebfef` 为起点，箭头指向本实验。无箭头表示该列不变。原保留方案在 02683 的四个种子均无探测字节。

|世界/种子|冻结|最长等待 ms|帧数|新增探测 B|对原保留方案退|对主退|对历史退|
|---|---|---|---|---|---|---|---|
|02683/4|2|208.6|331→324|12000|7|2|5|
|02683/2|3→7|345.7→490.7|271→272|3600|10|10|8|
|02683/3|4|720.6|292→290|3600|6|6|5|
|02683/6|4|670.1|251→264|3600|7|7|7|
|05729/2|7|385.4|403|0|0|2|2|
|05729/11|6|575.8|350|0|0|0|18|
|09235/12|0|139.8|557|0|0|0|13|
|02703/11|2|264.7|363|0|0|0|5|
|合计||||22800|30|27|63|

02683/4 按帧码率中位 193→390 kbps，按时间 132→199 kbps，仍低于主对照 322 kbps。探测字节由 0 到 12000 这一项也已不满足门槛。其余三个同轨迹种子均有新增退步，其中 02683/2 的最长等待增幅最大。其他四场除墙钟外与原保留方案全列相同。

双版本 Clippy 含测试及修改文件格式检查均通过。默认局部 25 项通过。扩及 media、transport、framecc、cc::report 与 pacer 后，默认 153 通过，启用 154 通过，相同五项旧的估计断言失败。没有跑全量或实网。

### 02683/2 的探测确实挡住了下一帧

第 157 帧的原片 471、472 已经由回报 382、383 证实。校验 473 在 15121000 抵达接收端，回报 384 于 15169207 才抵达发送端。补片 474 则于 15188940 才有回报。15125000 判断可以探测时，原片信息不等于本批全包的交付信息。

序号 475–477 的探测组从 15125000 发至 15161970。首包时普通队列空，第二、第三个包时已有两包等待。第 158 帧两次均在 15133182 开编，首片交网 15133182→15161970，实际显示 15174809→15320339。此组只量到 186400 bps。能确认这一帧实际被挡了 28788 µs，不能把所有后续冻结都算作这一次推迟。

## 复验

从本分支 `4a16455` 在仓库根目录执行。先跑默认版本的局部用例。目标世界分别跑原保留方案和本实验。两个新增断言的红灯可在 `c62ac8e` 打开开关复现。

```bash
tmp=$(mktemp -d)
mkdir "$tmp/worlds"
cp crates/e2e/bench/ms144/worlds/{4470478e18e2e176,513f2901ec789db8,585ee80ec37407b8,5591320589438eb6,b27c975a770c74fa,14527fbe1837c0d5,93f84b7c8b3abb9b,c8699f6bd667384b}.world "$tmp/worlds/"
worlds=(513f2901ec789db8 14527fbe1837c0d5)
cargo test --release --locked -p peerdesk-core --lib -- small_frame held_chain transport::
for hash in "${worlds[@]}"; do
  cargo run --release --locked -p peerdesk-e2e --features peerdesk-core/h264-held-chain --example trace -- --departures --encode "$tmp/worlds/$hash.world" "$tmp/base-$hash"
done
cargo test --release --locked -p peerdesk-core --features h264-small-frame-probe --lib -- \
  small_frame held_chain transport:: media::repair pacer:: media::admission media::flight framecc lost_fragments progress_marks a_whole_frame
cargo build --release --locked -p peerdesk-e2e --features peerdesk-core/h264-small-frame-probe --example batch --example trace
bin="${CARGO_TARGET_DIR:-target}/release/examples"
for hash in "${worlds[@]}"; do
  "$bin/trace" --departures --encode "$tmp/worlds/$hash.world" "$tmp/experiment-$hash"
done
"$bin/batch" --jobs 1 --out "$tmp/experiment.csv" "$tmp/worlds"
```

小帧测量试验[八行原表](evidence/2026-12-13/small-frame-probe/experiment.csv)可直接复查。按这八个原世界的哈希和两份完整对照配对。所有指标与逐段门槛保持原样。

```bash
trial=docs/roadmap/evidence/2026-12-13/small-frame-probe/experiment.csv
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
git show bd14874:docs/roadmap/evidence/2026-12-13/held-chain/experiment.csv > "$tmp/held.csv"
python3 -IB scripts/paired-compare.py --strict "$tmp/held.csv" "$trial"
```
