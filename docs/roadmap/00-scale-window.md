# 完整原片能否在本次停顿恢复 H.264 原尺寸

**证明可以，严格验收失败。** 在 ms-09235 / 12 分离前帧校验片丢失和本帧完整交付，`6d3530e` 让打字、滚动、拖动结束时最新内容已经清晰。普通路径累计模糊从 12,063 ms 降到 1,558 ms，但对照 `acafbeb` 有 10 项退化，对冻结有 9 项。ms-09235 / 4 保持原值。未推广到 144 场。

## 哪一份回执能够作决定

原世界 `4470478e18e2e176`。当前时钟均用发送端 µs。首张 5,148 B 关键帧确认于 127,366，扣 51,000 往返后估计 539,297 bps，低于 720p 所需 599,040 bps。三倍大小预计 229,098 µs，传输时限已经满足。第 4 帧的独立下界在 405,437 才可用，尚未停够 500 ms。505,308 第 5 帧出现更新的原片缺口，旧下界失效。

第 16 帧得到的证据不同。见[交网摘录](evidence/2026-12-13/scale-window/6d3530e-pacing.csv.gz)、[反馈摘录](evidence/2026-12-13/scale-window/6d3530e-feedback.csv.gz)与[测量摘录](evidence/2026-12-13/scale-window/6d3530e-measures.txt)。

- 799,992 发布。865,634 的第 24 份反馈带有序号 134–143，损失 100‰。134 是第 15 帧的校验片。135–141 是第 16 帧的 7 个原片，全部到达。142、143 是校验片。帧水位也刚刚肯定了第 16 帧。
- 调速判为 `Capacity` 6,187,000 bps，新目标 6,200,450 bps。本帧原片在同一时刻交网，不能凭计划发包速率证明链路宽度。采用完整交付窗口，7,157 B 编码载荷乘 8,000,000 再除以 65,642 µs，得到 872,246 bps。未扣往返、未计 224 B 分片开销、冗余和重传。
- 这次只在最新画面已经没有细化或修复请求，实际交网、新肯定 ACK 和同一回执对账原片全部齐全时，允许视频交付速率单次反证首图的像素限制。画面仍须停够，实际关键帧估时和当前目标仍须过原门槛。没有改变码率、丢包统计、补片、探测、定时器，也不把收齐当作显示。分批报告即使合计收齐也不走新分支。
- [Network](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/b62c9b5d918e169864fded2b2b522a6025cf26fa/crates/core/src/media/network.rs) 将已去重的对账结果留到本次反馈用完，按本地原片帧号核数。[MediaSender](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/b62c9b5d918e169864fded2b2b522a6025cf26fa/crates/core/src/media.rs) 只在 H.264 计算有效载荷速率。[ScalePolicy](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/b62c9b5d918e169864fded2b2b522a6025cf26fa/crates/core/src/scale.rs) 不保留这次像素资格。旧的小关键帧耗时反证仍要求整份反馈无损。

若错过这次机会，原对照[帧表](evidence/2026-12-13/scale-window/acafbeb-frames.csv.gz)和[反馈](evidence/2026-12-13/scale-window/acafbeb-feedback.csv.gz)显示了后面三段为什么很难补救。

|停顿前动作|最后的可见证据|卡点|
|---|---|---|
|打字|第 46 帧 674 B，59,204 µs 完成|91,074 bps。4,025,831 时才停 59,204 µs，下一份回执到达时又有操作|
|滚动|第 107 帧原片 4/4，第 108 帧 4/5|前者有效交付 535,321 bps。后者有原片缺口 374，回执到达时只停了 341,015 µs|
|拖动|第 169、170 帧都已有显示，但 193、194 两份回执未送到|发送端当时无法知道已显示。11,033,223 第 169 帧超时触发第 172 帧关键帧，195 到此之后才生成。11,166,762 关键帧确认，第 173 帧才升档|

## 0 ms 对应哪一帧

[阶段与源身份](evidence/2026-12-13/scale-window/idle.csv)按阶段长度累加定位边界，入段画质取前阶段结束时的当前源快照。检查实际显示记录中的 `source`、`captured_source`、`captured_us` 与下一次源变化。下表在普通和同源模式下相同。

|动作后|最新源号|源变化 µs|入段前显示帧|显示 µs|源变化到实显 µs|提前于停顿 µs|入段 / 停顿内最低实显 / 末幅 dB|
|---|---:|---:|---:|---:|---:|---:|---|
|打字|31|3,966,627|47|3,993,199|26,572|6,761|39.26 / 39.52 / 41.87|
|滚动|91|6,966,597|116|6,995,167|28,570|4,763|42.49 / 42.57 / 43.04|
|拖动|151|9,966,567|185|9,992,893|26,326|7,007|42.91 / 43.11 / 43.90|

三段入段前已显示最新内容，整个停顿没有旧源显示或低于 36 dB 的已显示帧。[阶段起点](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/b62c9b5d918e169864fded2b2b522a6025cf26fa/crates/e2e/src/session.rs#L627)检查当时桌面是否已清晰，因此记作 0 ms。原对照对应三段入段为 19.30、19.28、19.46 dB。

两版、两模式的首图都是 96.358 ms、17.17 dB。候选第 17 帧在 967,390 显示，仅 29.41 dB，开场停顿仍未达标。首次实显同一当前源并达到 36 dB 在打字期间第 38 帧，3,141,255，源 22。原对照首次达到该条件是 11,808,597。上述画质核查使用软件 H.264 的实际源和解码显示，未将仿真真值传给发送端。

## 首次分歧、等待与探测

[开编机会](evidence/2026-12-13/scale-window/6d3530e-opportunities.csv)、[画面记录](evidence/2026-12-13/scale-window/6d3530e-frames.csv.gz)、[补片与显示](evidence/2026-12-13/scale-window/6d3530e-debug.csv.gz)、[反馈特征](evidence/2026-12-13/scale-window/6d3530e-features.csv)。

1. 第一处开编差异在 866,658，`unchanged` 变成原尺寸恢复。第 17 帧实际编码载荷为 71,767 B，编码日志的 `allowed` 为 53,700 B。初始节奏 14,748,215 bps。原片线上 73,751 B、校验 22,800 B、重传 34,349 B。下一拍仍有 16,520 B 排队。未结算包体 94,931 B，高于速率窗口 78,280 B。后四拍均等待关键帧，当时还没有新源。1,007,530 确认，该阶段反馈记录的队列估计已到 38,289 µs。1,066,656 首个打字变化正常开编。
2. 最长等待是后面的拖动。24,766,419 开编第 394 帧，原片 3786、3787 和校验 3788 未达。首次补发 3799 到达，3800 未达。395–398 都已开编，接收端依赖未补齐的 394。3811 在 24,934,757 到达，一次解出 5 帧，显示 398。等待 168,338 µs。这里不由在途准入拦截。跨越许多反馈后不能把这一项直接归因于第 17 帧的节奏。
3. 唯一探测发生在 28,750,000，晚于上述等待。第 447 帧于 26,733,066 交网，26,806,098 原片 3/3 确认。`AtLeast` 样本依赖计划节奏，实发跨度 0，完整有效载荷仅 2,739 B。上一次 `Capacity` 是更早的第 442 帧。27,806,890 空回执没有新的原片证据。探测时距最近原片交网 2,016,934 µs，超过 2 s 计龄边界，不能说重复验证了尚新鲜的独立下界。
4. 8 个探测包共 9,600 B，序号 4015–4022。前 3 包所在的反馈 637 未见送达，后 5 包所在的反馈 638 到达。没有闭合的探测测量。28,999,710 出现新画面，探测中止。7,804,792 bps 的目标在第 447 帧确认时就已形成，不是此次探测带来的。原对照直到 28,533,048 仍在发细化帧，没有这样的静止探测窗口。

## 严格对照

同一模式按世界哈希配对。两模式中，ms-09235 / 4 除墙钟外逐列与 `acafbeb` 一致，对冻结仍退 8 项。ms-09235 / 12 的新候选两种模式指纹均为 `5d05a609b7179c38`，前三段均恢复为 0 ms，后八段为 0、13、0、0、0、34、0、12 ms。按原始单项判据仍拒绝。

|ms-09235 / 12|冻结|普通对照|同源对照|候选两模式|
|---|---:|---:|---:|---:|
|发送 B|8,035,918|6,975,304|6,975,304|6,544,229|
|模糊 ms|1,717|12,063|11,547|1,558|
|实显亮度 PSNR P10 阶段均值 dB|37.63|30.60|32.96|39.04|
|最长等待 ms|175.1|139.8|139.8|168.3|
|画面延迟 P95 ms|102.4|87.6|87.6|109.2|
|冻结次数|0|0|0|0|

[普通对当前退 10 项](evidence/2026-12-13/scale-window/6d3530e-default-vs-current.txt)，[同源对当前退 10 项](evidence/2026-12-13/scale-window/6d3530e-temporal-vs-current.txt)。[普通对冻结](evidence/2026-12-13/scale-window/6d3530e-default-vs-frozen.txt)和[同源对冻结](evidence/2026-12-13/scale-window/6d3530e-temporal-vs-frozen.txt)在第 12 种子各退 9 项，两场合计各退 17 项。相对冻结使用同一份历史表。

## 复验

[构造测试](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/b62c9b5d918e169864fded2b2b522a6025cf26fa/crates/core/src/media/tests/scale_window.rs)先复现前帧校验片缺口误拒，加入同等汇总损失下当前原片缺失、报告不全、帧否认、预算不足、仍在细化与画面变化对照。定向 41 项、完整核心 602 项、格式及核心 Clippy 通过。没有改历史断言、E2E、协议或默认分支。未跑全表、平台或实机。

在 `acafbeb`、`6d3530e` 分别构建，保留两个新目录。逐帧和阶段压缩表及默认模式的局部摘录存放在[证据目录](evidence/2026-12-13/scale-window)。测量摘录来自同一世界的 `run_recorded`，以逐场指纹核对，其中顺序为时刻、记录种类、帧号、判定、到达/发出、发送和接收跨度、样本、目标、首片交网时刻及是否探测。特征摘录省去仿真真值列。

```bash
unset PEERDESK_ESTIMATOR
export LC_ALL=C CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_TARGET_DIR="$PWD/target"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
cargo test --release --locked -p peerdesk-core --lib -- --test-threads 1
cargo --config 'profile.release.package.peerdesk-e2e.opt-level=3' build --release --locked -p peerdesk-e2e --example batch --example desktop_metrics --example trace
d=$(mktemp -d)
b="$CARGO_TARGET_DIR/release/examples"
m=crates/e2e/bench/ms144/worlds
for mode in default temporal; do
  opts=()
  if [ "$mode" = temporal ]; then opts=(--temporal); fi
  "$b/batch" --jobs 1 "${opts[@]}" "$m"/{4470478e18e2e176,31dbc47f8f2e8a24}.world >"$d/$mode.csv"
  "$b/desktop_metrics" "${opts[@]}" --frames "$d/$mode-events.csv" "$m/4470478e18e2e176.world" >"$d/$mode-phases.csv"
done
"$b/trace" --departures --encode "$m/4470478e18e2e176.world" "$d/trace"
```

将冻结表按这两个哈希截取两行，用 `python3 -IB scripts/paired-compare.py --strict` 分别以同模式对照和冻结子表作前表、候选作后表。四次比较退出码均为 1。
