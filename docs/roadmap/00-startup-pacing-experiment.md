# 00　H.264 起步节奏与原片测量次数

2026-12-13。在 `336b054` 上单独核对 ms-05729 / 11。测试 `2be9a74`，实现 `a65f276`。产品和回放都走 `FrameCc::apply_sample`。网络配置只用来事后解释，不进入决策。

## 首次分歧

[原有对照](00-frame-timeline.md)把首个码率分歧定位到 108 ms。原片数已知后，末片报告到齐即可测量，旧版还要等下一帧。新录的 `336b054` 指纹为 `8ab2ff7826d58bb4`，匹配主线归档。本场 19 段链路始终 1 Mbps，延时 25 ms，抖动上限 3 ms。7.14 s 起随机丢包概率从 0 上升，到 8.16 s 达 20%，整场排队丢包为零。

- 首帧 5 个原片共 5304 B，首包 1194 B，发送跨度为零。接收跨度报告为 32750 µs，得到 `floor(4110 × 1000000 / 32750) × 8 = 1003968` bps。108227 µs 结算时，目标取容量的 70%，从 700000 提到 702777 bps。报告首尾各按 250 µs 向下取整，真实跨度可以是 32880 µs，此时恰为 1 Mbps。仅凭报告无法确认这次提速。首帧媒体字节、纠错 1200 B 与重传 1722 B 分开计算，最后一次发送时间包含重传，不能用来反推原片跨度。
- 1280×720 的动态升档门槛为 599040 bps，且要求上个关键帧已确认、原尺寸关键帧按载荷三倍和目标与送达速度较小者估算能在 650 ms 内送完。两个目标均高过像素门槛。133332 µs 已采集第 2 帧，165 ms 日志记录 500‰ → 1000‰。885 ms 内容超预算，帧率 30 → 20。内联编码路径的 QP 与预算列为 NA。
- 估计容量上下限为 100 kbps 和 30 Mbps，媒体帧提速至少收齐三个包且一次最多增半。降速须接收跨度至少 4 ms、拉长至少三倍抖动、接收速率低于估计的 70% 且发送足够快。第 9 帧估计到 1069312 bps，第 12 帧接收样本 654040 bps，平滑后降至 931026 bps。第 79 帧 7085839 µs 再升到 1178664 bps，仍早于丢包阶段。第 81 帧 7506585 µs 以 608880 bps 的样本降到 980379 bps。均未触碰上下限。
- 最长冻结前，第 136、137 帧未显示。变化到第 138 帧采集已过 399996 µs，直到 13975633 µs 才显示，合计 575767 µs。首处分歧与这次停顿相隔十多秒，单靠时间次序不能归因。

## 单因素

精度实验 `04819a5` 把首帧提速压到零，350 帧的载荷、显示时刻和亮度 PSNR 仍全部相同。它与主线都立即计一次容量样本。`FrameCc::samples` 同时影响两处行为，容量下降的平滑权重和何时从起步上限切换到随机发送节奏。旧版本等后继帧才测第 1 帧，因而第 2 帧仍用 1750‰。当前版本在 108227 µs 就测完第 1 帧，第 2 帧用伪随机序列中的 1559‰。两个版本都在首个原片通知时取下一个随机数。

本次从 `336b054` 独立验证第二个因素，所有样本按原值照常入账。`Span` 判断下界样本是否来自同批发送且未达计划节奏，`FrameCc` 单独记录是否还在验证起步节奏。起步中只有这种下界不足以结束验证。收到容量样本、独立探测结果或已有实际发送跨度、达到计划节奏的下界都会结束验证。发送跨度沿用节奏器 2 ms 周期，不增加场景阈值。之后即使再遇到同批下界也不会重新起步。

## 结果

[五场原始结果](evidence/2026-12-13/startup-pace/a65f276.csv)对主线三目标、两对照均为零退化，亦无指标改善。对冻结表严格比较分别退 47 和 5 项。拒绝采用。

|世界 / 种子|冻结次数|最长等待 ms|帧数|时间码率中位 kbps|相对主线归档|
|---|---:|---:|---:|---:|---|
|ms-05729 / 11|6|575.8|350|834|仅指纹变|
|ms-02683 / 4|16|906.2|237|322|相同|
|ms-09235 / 12|0|139.8|557|6364|相同|
|ms-02703 / 11|2|264.7|363|762|仅指纹变|
|ms-05729 / 2|9|535.7|391|736|仅指纹变|

表中忽略墙钟，指纹单列。ms-05729 / 11 新指纹 `b34fd4629f7c8a42`，第 2 帧原片发送跨度从 47497 到 42311 µs，接收跨度从 111750 到 111250 µs，仍落在不采纳区。350 帧中仅第 2 帧显示提前了 438 µs。第 9 帧确认从 747055 到 745725 µs。760 行反馈与 328 行测量里，最后一项不同为 865 ms 的排队观察。此后相同，不能把后续长冻结归到第 2 帧节奏上。

## 进一步定位

对 `336b054` 的容量变化逐项核对 `measures.at_us < frames[下一帧].first_send_us`。这筛出旧版须等后继帧才可测量的候选。排除首帧后，在本场首次出现历史字节差异的 6 至 8 秒窗口内，只有第 79 和 81 帧满足条件。第 67 帧测量时，第 68 帧已发出 18875 µs。

|帧|测量 µs|目标 bps 前 → 后|后继帧首发 µs|领先 µs|后继载荷 / 重传 B|
|---|---:|---:|---:|---:|---:|
|79|7085839|764327 → 825064|7233261|147422|7957 / 5793|
|81|7506585|825064 → 686265|7533258|26673|6836 / 4640|

第 79 帧 3 个原片同批发完，接收跨度仅 9000 µs。第 80 帧在开始随机丢包后才发出，未观测到丢失，重传依然有开销。第 81 帧 9 个原片全到，发送跨度 47489 µs，接收跨度 117250 µs。原片之外的丢失与原片速率测量要分开。建议配对冻结版和主线的第 80、82 帧，查首个编码载荷与发包顺序变化，并补记内联路径实际消费的编码预算。现有结果仅缩小排查范围，无法确认是哪一帧引起后续冻结。

## 复核

使用 Rust 1.97.0 release、LTO 关闭、16 个代码生成单元。测试提交上新增用例 1 个失败（期望 1768410，实得 1575400 bps）、1 个通过。实验提交上按帧估计、报告与原片边界定向用例共 43 个通过。以下在仓库根目录运行。对 `336b054` 另跑相同 trace 到独立目录可比较两版时间线。原片跨度与容量值可通过 `peerdesk_e2e::run_recorded` 返回的字节、`peerdesk_core::record::Recording::parse` 和 `measures()` 查看，复核指纹后按帧号配对。

```bash
unset PEERDESK_ESTIMATOR
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
export CARGO_TARGET_DIR="$PWD/target"
cargo test --release --locked -p peerdesk-core --lib -- framecc::tests cc::report::tests \
    a_sent_and_reported_frame_is_measured_without_a_future_frame \
    a_report_for_only_the_sent_prefix_does_not_close_a_larger_frame \
    parity_and_retransmission_do_not_extend_or_reopen_the_original_frame_span
cargo build --release --locked -p peerdesk-e2e --example batch --example trace -j2
d=$(mktemp -d "$CARGO_TARGET_DIR/startup-pace.XXXXXX")
mkdir "$d/worlds"
src=crates/e2e/bench/ms144/worlds
for h in 4470478e18e2e176 513f2901ec789db8 c8699f6bd667384b 585ee80ec37407b8 93f84b7c8b3abb9b; do
    cp "$src/$h.world" "$d/worlds/"
done
target/release/examples/batch --jobs 2 --out "$d/result.csv" "$d/worlds"
target/release/examples/trace "$src/c8699f6bd667384b.world" "$d/trace"
```

以下只读本次归档的五行结果。若复跑，将 `result` 改为上一步的 `"$d/result.csv"`。每个集合两次比较，保留所有指标。

```bash
result=docs/roadmap/evidence/2026-12-13/startup-pace/a65f276.csv
for group in '4470478e18e2e176|513f2901ec789db8|c8699f6bd667384b' '585ee80ec37407b8|93f84b7c8b3abb9b'; do
    for base in crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/ms144.csv crates/e2e/bench/ms144/baseline.csv; do
        python3 -IB scripts/paired-compare.py --strict \
            <(grep -E "^(world_hash|$group)," "$base") <(grep -E "^(world_hash|$group)," "$result") || echo "严格比较未通过"
    done
done
```
