# 00　H.264 第 79 帧提速后，哪一次放行改变了包序

2026-12-13。ms-05729 / 11，原始世界 `c8699f6bd667384b`，软件 H.264，虚拟时钟。用两份历史源码实跑同一输入。观测补丁在临时副本里打印数据报、逐包报告、帧测量和编码器实收的任务，不读仿真真值。两版指纹分别与冻结表、主线归档相符。

|源码与原始记录|指纹|冻结|最长等待|
|---|---|---:|---:|
|[93aaefc](evidence/2026-12-13/frame-clock/93aaefc.txt)|`9e3c819b1d1da0f1`|3|318.4 ms|
|[336b054](evidence/2026-12-13/frame-clock/336b054.txt)|`8ab2ff7826d58bb4`|6|575.8 ms|

## 首个编码时刻分歧

19 个链路阶段始终为 1 Mbps，7.14 s 起随机丢包概率上升，8.16 s 达到 20%。以下按帧号对齐有载荷的编码任务。若编码器跳过，后续会复用帧号，不能把每一次任务都当作新的输出帧。时间单位 µs，预算与载荷单位 B，箭头由冻结版指向主线。

|帧|开始编码|目标 bps|预算|QP|载荷|
|---|---|---|---|---|---|
|2|133332|700000 → 702777|1197 → 1202|51|14685|
|79|6999930|764327|3917|33|2424|
|80|7233261|764327 → 825064|1659 → 1791|32|7957|
|81|7333260 → 7299927|825064|2197 → 1791|31|9830|
|82|7533258|825064 → 686265|2703 → 1143|30|6836|
|86|8133252 → 8199918|825064 → 686265|1375 → 1143|51|454 → 522|
|99|8999910 → 9066576|825064 → 834114|4763 → 3361|32 → 37|2401 → 1728|

- 第 1 帧在 165938 → 108227 结算，随后第 2 帧预算首次不同。直到第 80 帧，有输出的任务开始时刻、QP 和载荷长度都相同。逐包发送时刻更早已有差别，例如序号 13 从 138228 变成 138807。
- 两版第 79 帧的三个原包均于 6999930 发出。报告确认首包在 7037250 到达，末包在 7046250 到达，7085839 已全部对账。扣首包后用 1326 B 和 9000 µs 得到下界 1178664 bps。主线知道原片总数，此时就提高目标。冻结版还要等第 80 帧原片发出后下一份报告，到 7307047 才提高目标。第 80 帧在 7099929 就已收到不同的预算，但这次没有载荷，真正输出在 7233261。
- 第 80 帧分成原片 392–398 和校验片 399–400。7 个原片共 8181 B，2 个校验片共 2400 B，合计 10581 B。`MediaSender::finish_frame` 原来只把主体 10401 B 记入在途，少算 9 × 20 B 的 PeerDesk 协议头。`on_packet_sent` 的速率测量已经含头。这里的字节数不含 IP、UDP 或 QUIC 封装。
- 7299927 时第 80 帧尚未确认，最后一个校验片最迟已在 7254914 发完。按现有 RTT 51 ms 加 50 ms，两个版本的在途上限分别是 `floor(764327 × 101000 / 8000000) = 9649` 和 `10416`，两帧预算下限更小。10401 B 在冻结版被拦，在主线只余 15 B 却获准放行。第 81 帧因此早一个采集周期。到 7307047 收到下一份报告，冻结版也升至相同目标。
- 首次改变包类型的是序号 401。冻结版先重传，再于 7333260 发第 81 帧。主线在 7299927 先发该帧。冻结版 81 的 406–414 中，411、412 没有逐包结果，整场未形成这帧的容量样本。缺结果不能直接断言两个原片都在链路上丢失。主线 9 个原片都有到达时间，发包跨度 47489，收包跨度 117250，样本 608880 bps。在 7506585 降至容量 980379、目标 686265 bps。第 82 帧的预算改变了，实际编码仍相同。首次载荷长度差异在第 86 帧，首次 QP 差异在第 99 帧。

## 单一干预

`51d8568` 在旧代码上复现了真实分片长度和仅超窗 1 B 两次错误放行，关键帧过期对照通过。`e9e64f4` 只使 H.264 的新帧放行按原片和校验片的完整数据报大小判断。发布帧时即可知道每个报头的开销，尚未发生的重传不预扣。保留在途记录和过期逻辑既有主体字节口径，保留 Tile 行为、原片即时结算、估计与编码预算。定向 44 项通过。

干预与主线的前 79 行帧记录完全相同。第 80 帧的最后发送时间从 7331160 提前到 7326660。第 81 帧原先在 7299927 被放行，计入报头后等到 7366463 确认上一帧，7366593 才开始编码，较冻结版还多等一个采集周期。首次显示时间差在第 81 帧（7470696 → 7473975），首次载荷长度差在第 86 帧（522 → 424 B）。第 79 帧提速本身不变，原先第 81 帧触发的 7506 ms 下调消失，下一次降速在 7767 ms。由此可以确认窗口字节口径改变了帧放行顺序及后续反馈，不能推断它能解释所有场次和冻结。

**拒绝采用。** [五场原始结果](evidence/2026-12-13/frame-clock/e9e64f4.csv)相对主线归档，三目标严格退 15 项，两对照退 9 项。相对冻结表分别退 23 和 9 项。下表为主线归档 → 干预，按单个世界比较，未复跑全部 144 场。

|世界 / 种子|冻结|最长等待 ms|帧数|码率中位 kbps|按时间中位 kbps|显示延迟 P95 ms|模糊 ms|
|---|---:|---:|---:|---:|---:|---:|---:|
|ms-05729 / 11|6 → 5|575.8 → 292.6|350 → 401|834 → 742|834 → 742|149.7 → 143.9|18138 → 12645|
|ms-02683 / 4|16 → 4|906.2 → 502.7|237 → 332|350 → 384|322 → 227|207.5 → 109.2|32481|
|ms-09235 / 12|0|139.8 → 164.5|557 → 537|6364|6364|87.6 → 90.5|12063 → 12105|
|ms-02703 / 11|2|264.7 → 249.7|363 → 400|762 → 765|762 → 764|97.4 → 83.8|12335 → 12536|
|ms-05729 / 2|9 → 7|535.7 → 316.5|391 → 460|736 → 837|736 → 851|158.9 → 137.5|14383 → 12208|

ms-05729 / 11 的新指纹 `2b91da5ebe2c4eac` 与独立 trace 相同。对主线只有两种码率中位数下降，但对冻结仍有 6 项退步，包括冻结 3 → 5。ms-02683 / 4 对主线多发 19174 B、按时间中位降低 95 kbps、最低 P10 从 14.85 降至 14.72 dB。ms-09235 / 12 退 10 项，含清晰等待 `sharp_ms[8]` 0 → 244 ms。两个对照虽然最长等待都缩短，仍有发送量、丢包或画质等代价。不能以平均收益替代严格比较。

## 复核历史时钟

在本实验分支仓库根目录使用 Bash 和 Rust 1.97.0。为避免日志干扰共享工作树，用 `git archive` 导出，两份补丁均只供临时副本，已在两份干净历史源码上验证能还原本次观察代码。下例在空目录按版本独立构建。实测固定一个 CPU 核，批量回放也用单线程。

```bash
set -e
unset PEERDESK_ESTIMATOR
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
export CARGO_BUILD_JOBS=1
ev="$PWD/docs/roadmap/evidence/2026-12-13/frame-clock"
d=$(mktemp -d)
for rev in 93aaefc 336b054; do
    mkdir -p "$d/$rev/out"
    git archive "$rev" -- Cargo.toml Cargo.lock rust-toolchain.toml .cargo crates third_party config |
        tar -xf - -C "$d/$rev"
    (
        cd "$d/$rev"
        git apply "$ev/$rev.patch"
        export CARGO_TARGET_DIR="$PWD/target"
        cargo build --release --locked -p peerdesk-e2e --example trace
        target/release/examples/trace crates/e2e/bench/ms144/worlds/c8699f6bd667384b.world out 2>events.csv
        tail -1 out/phases.txt
        awk -F, '($1=="E" || $1=="M") && ($2<=2 || ($2>=79 && $2<=86) || $2==99) ||
                 ($1=="S" || $1=="R") && $2>=386 && $2<=418' events.csv > excerpt.txt
        cmp excerpt.txt "$ev/$rev.txt"
    )
done
```

日志每行按逗号分隔，时间均为微秒。只比较同一端的时钟或跨度。接收时刻为报告时间，已按协议取整。

- E 依次为帧号、开始、结束、预算间隔、链路目标 bps、编码器码率 bps、任务预算 B、比例千分数、速率是否过期、QP、载荷 B、是否关键帧。无输出时 QP 和载荷以 0 标记。
- S 为发送序号、原帧号、发送时间、数据报 B、类型。校验、重传和探测的原帧号记 0。
- R 为报告确认的发送序号、原帧号、处理报告时间、原发送时间、报告的接收时刻。接收时刻缺失记 0，不等同于整行缺失。
- M 为帧号、实际测量时间、发包数、到达数、首末发送、首末接收、扣首包后接收 B、计划节奏 B/s、更新前后估计 bps、更新后目标 bps、累计样本数。只打印正常汇总路径，过期清理不走该路径。

## 复核干预

下列命令使用实验代码，不施加观测补丁。`framecc`、逐包报告、末帧结算、窗口与关键帧过期的 44 项可按下列过滤器复跑。先在 `51d8568` 单跑 `h264_admission` 可见两个放行断言失败。

```bash
unset PEERDESK_ESTIMATOR
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
export CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$PWD/target"
cargo test --release --locked -p peerdesk-core --lib -- h264_admission \
    unacked_keyframe_is_expired_even_when_nothing_new_is_encoded framecc::tests cc::report::tests \
    a_sent_and_reported_frame_is_measured_without_a_future_frame \
    a_report_for_only_the_sent_prefix_does_not_close_a_larger_frame \
    parity_and_retransmission_do_not_extend_or_reopen_the_original_frame_span --test-threads=1
cargo build --release --locked -p peerdesk-e2e --example batch --example trace
src=crates/e2e/bench/ms144/worlds
out=$(mktemp -d "$CARGO_TARGET_DIR/flight.XXXXXX")
mkdir "$out/worlds"
for h in 4470478e18e2e176 513f2901ec789db8 c8699f6bd667384b 585ee80ec37407b8 93f84b7c8b3abb9b; do
    cp "$src/$h.world" "$out/worlds/"
done
target/release/examples/trace "$src/c8699f6bd667384b.world" "$out/trace"
target/release/examples/batch --jobs 1 --out "$out/result.csv" "$out/worlds"
```

以下可直接比较归档。复跑后将 `result` 换为 `"$out/result.csv"`。三个目标和两个对照分开，各与两份原表按相同世界哈希配对。保留脚本非零退出状态。

```bash
result=docs/roadmap/evidence/2026-12-13/frame-clock/e9e64f4.csv
status=0
for group in '4470478e18e2e176|513f2901ec789db8|c8699f6bd667384b' '585ee80ec37407b8|93f84b7c8b3abb9b'; do
    for base in crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/ms144.csv crates/e2e/bench/ms144/baseline.csv; do
        python3 -IB scripts/paired-compare.py --strict \
            <(grep -E "^(world_hash|$group)," "$base") <(grep -E "^(world_hash|$group)," "$result") || status=1
    done
done
test "$status" = 0
```
