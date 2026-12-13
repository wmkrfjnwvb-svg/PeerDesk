# 00　H.264 首组探测交接实验与恢复时钟

2026-12-13。实验 `e7c7ecb` **拒绝合入**。由[五组回放](00-ms144-causality.md)发现，主对照中 18 个新增首探插入关键帧的世界，有 17 个世界两片之间恰隔 34928 微秒。该现象可以复现。改变插入位置仍未守住两套逐项门槛。

## 两次失败共享的前提

**假设只要在起探前筛掉风险，即可同时减少关键帧等待、维持后续交付和画面恢复。** 两次实验在不同时间、按不同证据撤去首探资格。

1. [此前的乱序实验](00-reorder-factor.md) `a5c2354` 在领头包被超越且有缺失的批次阻止新增探测。ms-02560/6 从 2 次冻结降至 0 次，却仅剩 525 帧，仍有 16 项退步。依据为仓内实验记录。
2. 本次保留全部到达和帧结算结果。当首组已获准但尚未移交，且 H.264 逐包报告模式下又有关键帧待确认时，撤回该组，等待新帧的送达证据。保留原起步门槛、会话起点和已测容量。未改变后续探测轮、已移交组、静止组、旧反馈格式、估计器或 H.264 编码器。ms-02560/6 同样得到 0 次冻结、525 帧、最长等待 191.6 ms、P95 87 ms 和 16 项退步。相同摘要不能证明两条完整轨迹逐包一致。

后续不再把整条链路的发包密度和恢复成败交给一次探测准入决定。失败代码只在实验分支保留。没有把任何一条分支上的抑制条件并入主线，也未增加第三个筛选条件。

## 谁决定发包密度

以下按 `6facea3` 追源码。**发包出口只有一个，影响同时发出多少字节的主体有四类。**

|主体|掌握的事实与决定|界限|
|---|---|---|
|开编和编码供给|[Governor](../../crates/core/src/governor.rs) 根据开编间隔、编码耗时、超预算及 QP 控制帧率。[MediaSender](../../crates/core/src/media.rs) 的 `frame_gate` 检查是否需要、关键帧、在途量及节奏器忙。帧[预算](../../crates/core/src/media/budget.rs)从码率和发布帧间隔扣纠错、画像与排队余量。编码器决定实际字节、QP、关键帧或空编。|预算、已发布整帧、已发原片分别计量。发布一帧会写入 `unacked`，即使某些分片还在队列。|
|链路测量|[FrameCc](../../crates/core/src/framecc.rs) 的 `on_sent` 在新帧原片实际发出后推进节奏，`on_report` 对账并更新容量、样本和下界。`rate_bps` 和 `pacing_bps` 从同一容量分别给出预算码率和普通队列速度。|一次闭合可以同时影响预算、媒体节奏和首探资格。仅从收到报告推不出某一组已发。|
|额外流量与优先级|[MediaSender](../../crates/core/src/media.rs) 的 `start_cluster` 选组速、包数，`on_tick` 还可产生静止组。纠错随发布排队。接收端按缺片请求重传，发送端按已发记录、往返、排队及上限筛选后插入普通队首。|原片、纠错和重传共用普通队列。首探与静止探测走单独的组队列。协调器的 `sent_at` 在计划组时写入，`start_probe_settled` 据它计时。估计器记的是实际 `on_sent`，收齐并等待实际末包结算。|
|实际出队|[Pacer](../../crates/core/src/pacer.rs) 的 `pop_ready` 先给普通队列回填令牌，`pop_probes` 按独立组速率发到期探测包，组未结束时阻塞普通包。组结束可同刻继续发普通包。产品 [host](../../crates/net/src/host.rs) 和[仿真](../../crates/e2e/src/session.rs) 都在控制节拍移交组，再按各自唤醒时刻调用出队。|普通令牌上限约束单次突发。探测包不扣普通令牌，`busy` 用的 `queued_bytes` 也只统计普通队列。阻塞时长与实际末片延迟需要分开量。|

例子来自 ms-02560/6、ms-05719/1 的 `S` 行。新版在 109275 微秒同刻交出末个探测包和 5 个原片，第二关键帧的末原片均为 112942。冻结版末原片各为 109149 和 109145。两片间隔 34928 微秒，整帧末原片只比冻结版晚 3793 和 3797 微秒。两个版本的普通队列速率也不同，无法用两片间隔直接估算探测的净成本。这是仿真发送时间，尚未量到真机网卡离开时刻。

## 谁决定恢复时间

|阶段|时钟和触发点|可以证明什么|
|---|---|---|
|源变化与调度|产品和仿真在观察到变化时调用 `screen_changed`，即使本次无法开编也会更新 `Scale::last_change`。下一次开编仍要通过 `wants_frame`、帧率、在途量和普通队列检查。|内容已经停下与下一帧获准开编可能相隔多个采集周期。|
|补清晰|[H.264 编码器](../../crates/media/src/lib.rs) 的 `stopped` 用传入的帧时刻和编码器自己记录的变化时刻判断 200 ms，缺时刻才退回帧数。`wants_refine` 还包含判丢后强制关键帧、变尺寸和硬件排空。`refine_step` 控制单次字节量。|编码器能决定这一次是否细化与用多少预算，无法判断接收端已经显示。空编也不能当一帧完成。|
|升回原尺寸|[Scale](../../crates/core/src/scale.rs) 的 `decide` 可在开编前升档。`on_idle_with_receipt` 由反馈处理驱动，从最近源变化算 500 ms 或 3 秒，并核对关键帧、容量、预计时间和适用的本次送达记录。|两个入口共用升档状态。若只等静止满 500 ms 后反馈才开始恢复，能否达到静止后小于 500 ms 本就受前一阶段画面状态制约。|
|传输恢复|接收端 `nacks` 从首片到达开始等缺片，发送端 `resend_after_us` 从实际发送和反馈排队判断重传。超时和未确认状态还会经 `on_lost` 触发后继关键帧。|缺片、对账、整帧确认与解码结果各自有证据，不能相互替代。|
|真实显示与验收|仿真 `begin_phase` 在阶段起点检查当前画面，其后只在实际显示时首次命中清晰标准才写 `sharp_at`。H.264 像素模式用当前显示对当前源的亮度 PSNR。|0 ms 包括进入静止时就清晰，缺失表示该段未观察到恢复。只在离线评估使用阶段边界和清晰标准。|

**归属结论。** 由估计器给出测量事实，编码器表达要发的内容和细化需求，发送端汇总关键帧与重传依赖，节奏器统一核对每次出队的普通字节和探测字节。分析应从每次发包前后的排队、令牌、组号和首末实发时刻出发，再用相同源版本对齐显示。不能让首探授权代替这一核对，也不能让一个模块直接用另一个模块的等待时长当作完成证据。本轮把这些职责从下一轮准入条件里剔除，未调整参数。

## 验证与拒绝理由

`cb8a662` 在首帧测量已放行、原尺寸关键帧已有 7 片发出、下一控制节拍移交时复现了一次实际探测出队，断言应为零而得到 1。合成载荷只验证传输协议。实验 `e7c7ecb` 恢复等待后，第二关键帧收到真实回执，下一拍可再次出探测。定向 `probe` 35 项通过，`cargo clippy --release --locked -j1 -p peerdesk-core --tests -- -D warnings` 通过。

**短回放修正了插入顺序。** [26 场交接记录](evidence/2026-12-13/causality/handoff.csv)含所有 21 场主对照首探插入和下述 5 个对照。`6facea3` 的 26 份观测日志与 `7ebd23e5` 同窗逐行相同。实验分支恰好在 21 场原首探包处首次分开，5 个对照全窗逐行一致。跟踪同一帧号，20 次为第二帧，ms-02560/10 是第三帧。首探插入从 21 次变为 0 次，关键帧首片时刻不变，末原片提前 10697–14656 微秒，中位 14482 微秒。12 场在窗内再次起探，另外 9 场未在窗内观察到首探。

**整场未过。** [8 场原表](evidence/2026-12-13/causality/trial.csv)用真实软件 H.264 跑完 33 秒。全表对主对照有 40 项下降，对冻结有 89 项下降，主对照在这 8 场本身有 85 项低于冻结。以下数值为主对照 → 实验。末原片时刻来自配对的短回放，单位微秒。其他时间单位毫秒。批量表的 `frames` 来源于 `tx_stats.frames`，只表明发送端发布帧数。

|场景|末原片|发送端发布帧数|最长等待|延迟 P95|发送字节|对主对照下降项|
|---|---:|---:|---:|---:|---:|---:|
|ms-02560/6|112942 → 98461|534 → 525|327 → 191.6|94.1 → 87|6484851 → 6805896|16|
|ms-05719/1|112942 → 98460|553 → 558|161.2 → 135.3|78.3 → 85.5|7275852 → 7512530|12|
|ms-09235/7|112939 → 98457|544 → 514|141.1 → 187.7|97.6 → 98|7340208 → 6704187|12|

ms-05719/1 第 9 段 517 → 0 ms，但传量和延迟 P95 都变差。ms-09235/7 探测量 28800 → 9600 字节，累计模糊 1218 → 2283 ms。ms-09235/12、ms-02683/4、ms-02703/11、ms-05729/2、ms-05729/11 除墙钟外逐列相同，ms-09235/12 仍有 3 段失守。未跑此实验的 144 场整表，未做真机验收。

### 复验

沿用[历史诊断中的环境、工作目录及比较函数](00-ms144-causality.md)，保留所有分支检查。运行整场实验时使用 `e7c7ecb` 的源码或本研究分支的文档后续提交。短回放仅向归档副本加相同观测点，不启用历史还原开关。

```bash
unset PEERDESK_ESTIMATOR TRACE_PREFIX_US TRACE_NO_COUNT TRACE_FIRST_ARRIVAL
mkdir -p "$work/pilot"
python3 -IB - "$ev" "$work" <<'PY'
import csv, sys
from pathlib import Path
from shutil import copyfile
ev, work = map(Path, sys.argv[1:])
for row in csv.DictReader((ev / 'trial.csv').open()):
    p = Path('crates/e2e/bench/ms144/worlds') / (row['world_hash'] + '.world')
    copyfile(p, work / 'pilot' / p.name)
PY
cargo test --release --locked -j1 -p peerdesk-core --lib -- probe --test-threads=1
cargo build --release --locked -j1 -p peerdesk-e2e --example batch
"${CARGO_TARGET_DIR:-target}/release/examples/batch" --jobs 1 --out "$work/trial.csv" "$work/pilot"

for arm in lab plan; do
  rev=6facea3
  if [[ "$arm" == plan ]]; then rev=e7c7ecb; fi
  mkdir "$work/$arm" "$work/logs/$arm"
  git archive "$rev" -- Cargo.toml Cargo.lock rust-toolchain.toml .cargo crates third_party config |
    tar -x -C "$work/$arm"
  (cd "$work/$arm"
   git apply "$ev/7ebd23e5.patch"
   CARGO_TARGET_DIR="$work/$arm/target" cargo build --release --locked -j1 -p peerdesk-e2e --example trace)
  while IFS=, read -r h name seed end rest; do
    if [[ "$h" == world_hash ]]; then continue; fi
    world="crates/e2e/bench/ms144/worlds/$h.world"
    TRACE_PREFIX_US=$end "$work/$arm/target/release/examples/trace" "$world" "$work/trace" \
      2>"$work/logs/$arm/$h.log"
    if [[ "$arm" == lab ]]; then cmp "$work/logs/lab/$h.log" "$work/logs/v1/$h.log"; fi
  done <"$ev/handoff.csv"
done
python3 -IB scripts/ms144_origins.py handoff "$work/logs" "$work/handoff.csv"
diff -u "$ev/handoff.csv" "$work/handoff.csv"
compare_replay trial
```
