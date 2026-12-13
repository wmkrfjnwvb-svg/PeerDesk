# 保留参考帧时还要不要继续请求补片

从 [已收齐后继试验](00-h264-held-chain.md) 的 `bd14874` 开始，保留该版期限。目的在于区分两件事。接收端保留重组槽等待已请求的缺片，和在额外时间内继续请发送端重发。开关默认关闭，不改变协议、原有作废点之前的请求、后继自身缺口、进度标记或交网回调。

## 先查有无误降

用 `peerdesk_e2e::run_recorded` 复验 `36ebfef` 启用 `h264-held-chain` 的两个原世界，指纹分别为 beb51451f1a8ac94 和 2e6cb1ec092a14c6，与批量记录一致。下文单位为 µs。测量时间来自 `Recording::parse(&bytes)?.measures()`，对应发送端最终处理这一测量的时刻。不能把它当作视频帧的交付时刻。

**02683/4** 的[逐帧估计](evidence/2026-12-13/grace-report/before-513f2901ec789db8.csv)表明，131 帧的 4 个原片只计入 2 个到达，发包跨度 0，收包跨度 52500。12030710 的 Capacity 将 392481 降到 181936 bps，在原版和保留方案的首差 12060000 之前。13608130 由 141 帧升至 189752，27106965 才由 270 帧升至 248384。两次升速之间的 128 条测量中，119 个 TooSmall（113 个单原片）、8 个 Band、1 个 TooFew。没有新的 Capacity 降速，也没有 Expired。

**05729/2** 的[逐帧估计](evidence/2026-12-13/grace-report/before-93f84b7c8b3abb9b.csv)中，9886875 的第一处反馈差异到 22046840 的下一次提速之间，容量维持 1051584 bps。92 条测量包括 39 个 TooSmall、35 个 Expired、16 个 Band、1 个 NotMeasurable、1 个 SentSlow。35 个过期中 11 个来自首差前的帧。例如 165 的原片序号 693 在 10302994 到达。反馈 353 在 10320000 已生成并含该序号，但回程未见送达。165 在 10364558 已显示并于 10408170 确认。其测量仅有 4 个原片到达、1 个未到、1 个未结算，13266534 才被记为 Expired，估计前后相同。

两场不能都解释为“反馈过期后误判拥塞”。第一场缺少能支持升速的原片，第二场有反馈未到却没有因此降速。

### 02683/4 的连续小帧

21 秒附近能找到两条不同的采样轨迹。这里按原世界时钟对照，不把首差以后同帧号的两次编码当作相同输入。

- 主对照第 183 帧细化于 21399786 编出，目标 569 B、允许 800 B，实际负载 3417 B。原片 623–625 同时交网，于 21526297、21543262、21557053 到达。反馈 542 在 21587056 送达，链路预算从 134400 升到 176332 bps。接下来 188、189 帧的目标分别为 2597、4672 B。
- 保留参考的第 200 帧细化于 21033123 编出，目标 221 B、允许 800 B，实际负载 7116 B。原片 598–604 有 5 个计入到达，发送跨度 57604，收包跨度 161500。21349112 的样本 186152 bps 落在 Band，估计不变。第 201 帧于 21566451 编出，目标 187 B、允许 800 B。原片 620、621 均到，测量以原片计共 1677 B，低于 2000 B。直到第 269 帧结束，连续 69 条 TooSmall，其中 64 个单包。第 270 帧的 3 个原片才提供下一次升速。

[FrameCc](../../crates/core/src/framecc.rs) 的 `rates` 需要至少两个原片与足够的到达字节。[会话](../../crates/e2e/src/session.rs)打开了静止探测，[MediaSender::finish_with_hint](../../crates/core/src/media.rs) 每次有编码产出都会将首次静止探测排到两秒后。第 201 至 270 帧间最大编码间隔仅 233331，实际没有探测包。小帧可以连续推迟静止探测，又不能独立给出容量样本。这里没有验证主动增加探测的成本或改善幅度。

## 独立干预

两场都在原期限后的读数上多发了一份补片。02683/4 的序号 410 补 130.1 时，接收端已经显示 130。05729/2 的 680 补 156.0 时，序号 676 已让接收端恢复 156–160。发送端在这两个时刻还没有收到肯定回执。

本试验在生成反馈时查询本地重组槽。仅当普通期限已经结束、对应帧因等待后继的恢复条件仍被保留，才略去此时该帧新增的缺片条目。没有读取后来是否显示，也没有改变其他帧的缺片请求。两个红测分别固定只发进度后的真实补片到达，以及混合请求中另外一帧仍需补发。

## 只省去重新请求后的首差

以下两组均从 `h264-held-chain` 对照到 `h264-grace-report`。按 `feedback.csv` 找到首份改变的报文，再用相同序号核对 `debug.csv` 的补发决策和 `pacing.csv` 的实发，最后读取 `opportunities.csv`、`frames.csv` 与 `encode.log`。八场批量与两场逐包复跑的对应指纹相同。

**02683/4**。反馈 303 在 12060000 生成，仍保留 130 的进度。少了 130.1 请求，反馈 70→64 B。双方都补 131.2，序号 409 提前 258。反馈 305 的额度均为 636 B。上版先准许 130.1 的 708 B 包体，将其余两个缺口截断。本版 131.2 距上次发送不足 51000，改发 131.3。实发序号 410 从 12128064 的 728 B 换成 12127806 的 774 B。

130 均于 12109255 显示。上版 410 是重复补片，本版 410 到达即由 131 触发 132 显示，时刻由 12507547 提前至 12373820。12433209 发送端的近期在途字节从 5456 降为 0，原先等待的编码机会启动。第 133 帧从 12566541 的变化帧变为 12433209 的细化帧，链路同为 127355 bps，目标仍为 318 B，允许 800 B，实出 1061→2193 B。局部确实更早解开了引用，整场补发却从 141 增至 159 次。

**05729/2**。反馈 343 在 9860000 生成，仍报 156 已有两个符号，省去 156.0 请求后 70→64 B。上版有 3680 B 额度，于 9886875 补发序号 680。本版 9886827 收到反馈，无请求。两版均由 344 在 9907904 结算至 160。反馈 345 同在 9900000 生成，上版 9926170 处理，本版未见送达。两版在 9933234 都开始第 162 帧，链路均为 736108 bps。

|第 162 帧|上版|本版|
|---|---|---|
|最近一次处理反馈的距今时间 µs|7064|25330|
|码率证据|有效|有效|
|近期在途 B|0|2995|
|反馈排队 µs|22365|16334|
|按间隔分配且预留后的字节|3522|3522|
|目标 B|1946|2371|
|编码器每帧预算 B|1355|1651|
|允许 B|4065|4953|
|实际负载 B|785|2197|
|原片实发序号|681|680、681|

[预算分配](../../crates/core/src/media/budget.rs)先做预留，再按排队延迟打折。3522 分别乘以 27635/50000 和 33666/50000，向下取整正好得到表中目标。编码器按帧率上限独立分配，再乘本次的三倍余量。这一帧的差别可以由最新处理的排队读数解释，容量没有下调。原世界使用[随机数布局 1](../../crates/e2e/src/world.rs)，网络事件共用一条随机流。两次实发包数已经不同，不能据此推论省一次补片会在真实网络上导致反馈 345 丢失。

## 八场判定

**拒绝默认启用**。按主对照、保留参考、保留期只报进度列出两场。其余六场除墙钟时间外与主对照、上版逐列一致。

|世界|版本|冻结|最长等待 ms|帧数|补发|画面延迟 P95 ms|卡顿|对主退|对历史退|
|---|---|---|---|---|---|---|---|---|---|
|02683/4|主对照|16|906.2|237|226|207.5|4|0|16|
|02683/4|保留参考|2|208.6|331|141|96.6|0|2|5|
|02683/4|只报进度|3|271.9|324|159|88.3|3|2|7|
|05729/2|主对照|9|535.7|391|348|158.9|6|0|0|
|05729/2|保留参考|7|385.4|403|326|173.0|7|2|2|
|05729/2|只报进度|7|306.7|451|313|143.6|3|2|2|

八场对主退 4 项，对历史退 57 项，对上版退 13 项。02683/4 的对主退步仍是码率中位数，按帧 350→200、按时间 322→133 kbps。05729/2 的画面延迟和卡顿改善，但对主新增网络丢包 411→419，降速次数 2→4。局部省掉重复请求和整场减少额外发送是两个不同的判断。两场都要继续检查反馈驱动的帧预算与可测原片何时出现，不能从某一补片迟到就认定后续码率降低。

两例先红。启用后定向 67 项通过，默认定向 23 项通过。扩至 media、transport、framecc、cc::report 和 pacer，两版均为 154 项通过、同样的 5 项估计断言失败。两版核心库含测试的 Clippy、修改文件的格式检查通过。只跑了这八个原世界。

## 复验

从本分支 `fc49d88` 在仓库根目录执行。先跑默认版本的局部用例。两个目标世界分别跑默认版本、原保留方案和本实验。两个新增断言的红灯可在 `0a75afa` 打开开关复现。

```bash
tmp=$(mktemp -d)
mkdir "$tmp/worlds"
cp crates/e2e/bench/ms144/worlds/{4470478e18e2e176,513f2901ec789db8,585ee80ec37407b8,5591320589438eb6,b27c975a770c74fa,14527fbe1837c0d5,93f84b7c8b3abb9b,c8699f6bd667384b}.world "$tmp/worlds/"
worlds=(513f2901ec789db8 93f84b7c8b3abb9b)
cargo test --release --locked -p peerdesk-core --lib -- held_chain transport::
for hash in "${worlds[@]}"; do
  cargo run --release --locked -p peerdesk-e2e --example trace -- --departures --encode "$tmp/worlds/$hash.world" "$tmp/default-$hash"
  cargo run --release --locked -p peerdesk-e2e --features peerdesk-core/h264-held-chain --example trace -- --departures --encode "$tmp/worlds/$hash.world" "$tmp/base-$hash"
done
cargo test --release --locked -p peerdesk-core --features h264-grace-report --lib -- \
  held_chain transport:: media::repair pacer:: media::admission media::flight framecc lost_fragments progress_marks a_whole_frame
cargo build --release --locked -p peerdesk-e2e --features peerdesk-core/h264-grace-report --example batch --example trace
bin="${CARGO_TARGET_DIR:-target}/release/examples"
for hash in "${worlds[@]}"; do
  "$bin/trace" --departures --encode "$tmp/worlds/$hash.world" "$tmp/grace-$hash"
done
"$bin/batch" --jobs 1 --out "$tmp/experiment.csv" "$tmp/worlds"
```

保留期进度试验[八行原表](evidence/2026-12-13/grace-report/experiment.csv)可直接复查。按这八个原世界的哈希和两份完整对照配对。所有指标与逐段门槛保持原样。

```bash
trial=docs/roadmap/evidence/2026-12-13/grace-report/experiment.csv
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
python3 -IB scripts/paired-compare.py --strict docs/roadmap/evidence/2026-12-13/held-chain/experiment.csv "$trial"
```
