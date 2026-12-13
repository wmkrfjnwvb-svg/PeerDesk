# 00　H.264 单批原片的反馈时间精度实验

2026-12-13。在 `336b054` 上单独核对 ms-05729 / 11。测试 `9267be7`，实现 `04819a5`。产品和回放都走 `FrameCc::classify`。网络配置只用来事后解释，不进入决策。

## 首次分歧

[原有对照](00-frame-timeline.md)把首个码率分歧定位到 108 ms。原片数已知后，末片报告到齐即可测量，旧版还要等下一帧。新录的 `336b054` 指纹为 `8ab2ff7826d58bb4`，匹配主线归档。本场 19 段链路始终 1 Mbps，延时 25 ms，抖动上限 3 ms。7.14 s 起随机丢包概率从 0 上升，到 8.16 s 达 20%，整场排队丢包为零。

- 首帧 5 个原片共 5304 B，首包 1194 B，发送跨度为零。接收跨度报告为 32750 µs，得到 `floor(4110 × 1000000 / 32750) × 8 = 1003968` bps。108227 µs 结算时，目标取容量的 70%，从 700000 提到 702777 bps。报告首尾各按 250 µs 向下取整，真实跨度可以是 32880 µs，此时恰为 1 Mbps。仅凭报告无法确认这次提速。首帧媒体字节、纠错 1200 B 与重传 1722 B 分开计算，最后一次发送时间包含重传，不能用来反推原片跨度。
- 1280×720 的动态升档门槛为 599040 bps，且要求上个关键帧已确认、原尺寸关键帧按载荷三倍和目标与送达速度较小者估算能在 650 ms 内送完。两个目标均高过像素门槛。133332 µs 已采集第 2 帧，165 ms 日志记录 500‰ → 1000‰。885 ms 内容超预算，帧率 30 → 20。内联编码路径的 QP 与预算列为 NA。
- 估计容量上下限为 100 kbps 和 30 Mbps，媒体帧提速至少收齐三个包且一次最多增半。降速须接收跨度至少 4 ms、拉长至少三倍抖动、接收速率低于估计的 70% 且发送足够快。第 9 帧估计到 1069312 bps，第 12 帧接收样本 654040 bps，平滑后降至 931026 bps。第 79 帧 7085839 µs 再升到 1178664 bps，仍早于丢包阶段。第 81 帧 7506585 µs 以 608880 bps 的样本降到 980379 bps。均未触碰上下限。
- 最长冻结前，第 136、137 帧未显示。变化到第 138 帧采集已过 399996 µs，直到 13975633 µs 才显示，合计 575767 µs。首处分歧与这次停顿相隔十多秒，单靠时间次序不能归因。

## 单因素

已知原片总数、发送跨度短于现有 2 ms 节奏器周期且按报告速率会提速时，再把接收跨度加一个报告单位。只有保守下界无法支持提速时才改用该下界。首帧下界 996360 bps，照常记账和关闭该帧，保持下一批节奏和末帧可测。传输协议、独立探测组、降速、分辨率策略和比较规则均不变。

## 结果

[五场原始结果](evidence/2026-12-13/frame-precision/04819a5.csv)相对主线归档，三目标严格退 11 项、两对照退 1 项。相对冻结表分别退 51、6 项。拒绝采用。除指纹、实测墙钟外变化如下。

|世界 / 种子|相对主线归档|
|---|---|
|ms-05729 / 11|整行持平。仍冻结 6 次，最长 575.8 ms，冻结表为 3 次与 318.4 ms|
|ms-02683 / 4|整行持平。仍冻结 16 次，最长 906.2 ms|
|ms-09235 / 12|冻结 0 → 1，最长 139.8 → 207.1 ms，显示延迟 P95 87.6 → 107.9 ms。模糊时间 12063 → 11445 ms，无法抵销其他退步|
|ms-02703 / 11|时间码率 P5 702 → 700 kbps，其他指标持平|
|ms-05729 / 2|整行持平。仍冻结 9 次，最长 535.7 ms|

ms-05729 / 11 的新记录指纹 `e171ebaac7225513`。第 2 帧原片跨度从 47497 到 47691 µs，267 ms 首次出现排队观察差异（46119 → 46074 µs）。第 8 帧最后发送从 655470 到 655557 µs。350 行帧记录的载荷、结算、显示时间和亮度 PSNR 全相同。第 9 帧再次估到 1069312 bps。另有一个独立影响，`on_sample` 会把测量次数从 0 变为 1，使第 2 帧的节奏从起步上限 1750‰ 转为随机序列的 1559‰。本次两版都计入首个样本，因而未检验该因素。

## 复核

使用 Rust 1.97.0 release、LTO 关闭、16 个代码生成单元。测试提交上新增用例 1 个失败（期望 700000，实得 702777 bps）、1 个通过。实验提交上按帧估计、报告与原片边界定向用例共 43 个通过。以下在仓库根目录运行。对 `336b054` 另跑相同 trace 到独立目录可比较两版时间线。原片跨度与容量值可通过 `peerdesk_e2e::run_recorded` 返回的字节、`peerdesk_core::record::Recording::parse` 和 `measures()` 查看，复核指纹后按帧号配对。

```bash
unset PEERDESK_ESTIMATOR
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
export CARGO_TARGET_DIR="$PWD/target"
cargo test --release --locked -p peerdesk-core --lib -- framecc::tests cc::report::tests \
    a_sent_and_reported_frame_is_measured_without_a_future_frame \
    a_report_for_only_the_sent_prefix_does_not_close_a_larger_frame \
    parity_and_retransmission_do_not_extend_or_reopen_the_original_frame_span
cargo build --release --locked -p peerdesk-e2e --example batch --example trace -j2
d=$(mktemp -d "$CARGO_TARGET_DIR/precision.XXXXXX")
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
result=docs/roadmap/evidence/2026-12-13/frame-precision/04819a5.csv
for group in '4470478e18e2e176|513f2901ec789db8|c8699f6bd667384b' '585ee80ec37407b8|93f84b7c8b3abb9b'; do
    for base in crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/ms144.csv crates/e2e/bench/ms144/baseline.csv; do
        python3 -IB scripts/paired-compare.py --strict \
            <(grep -E "^(world_hash|$group)," "$base") <(grep -E "^(world_hash|$group)," "$result") || echo "严格比较未通过"
    done
done
```
