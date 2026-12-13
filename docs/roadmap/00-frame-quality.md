# 00 · H.264 逐帧质量回归

2026-12-13。主对照为 `v1-codex@7ebd23e5`，开发分支 `codex/frame-quality-p01`。先固定输入和首次失败，再按帧号追因。后续每项修复用相同世界、种子、编码后端、时钟与显示窗口重放。逐项比主对照，并单列冻结基准，保留缺测与退步。不得替换先前的期望。未合入、未打包。

## 从原始输入复验

Linux x86_64，Rust 1.97.0，软件 OpenH264。容量轨迹来自[已归档的微软数据与合成压力世界](../../crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/README.md)。只生成稳定对照，其余七个世界使用归档原文件。输出目录必须是新的。

```sh
unset PEERDESK_ESTIMATOR
src=crates/e2e/bench/mmsys-startup/observations/replay-4fc78650
out=$(mktemp -d)
bin="${CARGO_TARGET_DIR:-target}/release/examples"
cargo build --locked --release -p peerdesk-e2e --example desktop_metrics
python3 -I scripts/mmsys_worlds.py --catalog crates/e2e/traces/mmsys24/dev \
  --cases ms24-09002 --out "$out/control" --workload startup --rtt-ms 180 \
  --sizes 1440x900 --seconds 10 --fps 30 --encode-us 150000
python3 -I scripts/test_frame_quality.py
python3 -I scripts/check_frame_trace.py "$bin/desktop_metrics" "$out/replay" \
  "$src"/*.world "$src"/drops/*.world "$out"/control/*.world
python3 -I scripts/frame_quality.py "$out/replay/frames.csv" "$out/quality"
```

`check_frame_trace.py` 各跑一次默认和跟踪路径，旧 CSV 与指纹逐字节相同，显示事件数须与旧表相符。日常单次导出用 `desktop_metrics --frames 新明细.csv 输入.world ... > 旧表.csv`。事件按源变化、实际呈现和结束的发生顺序写出。当前单世界只模拟一个会话和一块屏幕，换路不改变身份。多屏切换和断连在离线测试中注入，未声称设备已实测。

每次源变化另起统计。按实际显示区间积分，同刻多帧只结算最后占用时间的画面。采集与显示之间有内容变化时，在途旧图不算新图达标。回退到已过期版本、错源、终场无图或未达标独立报告。连续运动中被下一次变化取代的版本不强求达标，运动和停手仍按原测试验收。

`summary.csv` 中首达时刻为会话绝对微秒。最低画质、累计和最长低清时长从同源首次达到 36 dB 起计算，未达时保留 NA。`drops.csv` 每次回落一行，截断只记已观测时长和截断原因，恢复时刻保留 NA。退出码 0 为本项通过，1 为画质失败，2 为无效输入或文件错误。

## 首次失败

原版没有 `--frames` 参数。加观测后首次执行最后一条命令返回 1。300 帧的窗口实际结束于 9,999,900 µs。八场共 284 次呈现，时刻与亮度 PSNR 同归档逐条一致，原版和开启、关闭跟踪的旧 CSV 及指纹一致。旧表按阶段抽样仍沿用原算法。

|场景|首次跌破 36 的帧号|跌破时刻 µs|恢复帧号|已观测低清 µs|
|---|---:|---:|---:|---:|
|q-0635|22|1952942|42|720565|
|ms24-00309|42|9506455|截断|493445|
|ms24-03598|30|6591737|43|2572019|
|ms24-05604|43|9511693|截断|488207|
|ms24-07304|34|7015941|截断|2983959|
|ms24-08303|35|7655075|截断|2344825|
|ms24-08923|36|7325095|截断|2674805|
|ms24-09002|无|无|不适用|0|

该检查只验证同源保持。原首图、停手、交互延迟和动态画质门槛继续单独判定。下一步按首个错误显示帧关联编码、判丢、发送和解码，保留参考链修复能力。

## 清晰后的真实操作

固定归档的首次 36 dB 后一拍和首次回落前一拍。七个异常各有两个触发点，正常对照只有第一个。每个触发点分别滚动、拖动、切窗一秒，保留原 300 拍及网络种子。6 个场景因窗口结束而截短。候选版本不能用自己的达标时刻重选动作。

```sh
python3 -I scripts/test_frame_interactions.py
python3 -I scripts/frame_interactions.py "$out/actions"
"$bin/desktop_metrics" --frames "$out/events.csv" "$out/actions"/*.world > "$out/actions.csv"
python3 -I scripts/frame_quality.py "$out/events.csv" "$out/action-report"
```

`summary.csv` 按实际源变化记录首次覆盖时刻和等待微秒。一张新采集可以覆盖多次变化，每次分别计时。之前采集、后来才显示的图不能结束等待。换屏、断开或窗口结束时未显示的变化保留等待下界，不从下一会话借用结果。`responses.csv` 按世界、种子、会话和屏幕汇总，首图另计。P95、P99、最大值只对已覆盖样本取最近秩，必须同时读未送达数和最长未送达下界。它与原按等待轮次结算的冻结计数口径不同。

`7ebd23e5` 原始 45 场、129 段与观测版指标逐字节一致。共 855 次变化，62 次到期未覆盖，发生在 6 个截短场景。4 次同源回落、17 个源画面未通过质量检查。该对照本身有失败，保留为反例。

## 相同输入的响应时间

[逐次变化配对](../../scripts/paired_input.py)从两份原始逐帧表重新计算响应时间，接受普通 CSV 和 gzip。逐一匹配世界、种子、会话、屏幕、源版本及其观察起止时间。重复版本或更改任一时间都会中止。首图由原有门槛独立判断。

```sh
python3 -IB scripts/paired_input.py before/frames.csv after/frames.csv > inputs.csv
python3 -IB -m unittest discover -s scripts -p 'test_paired_input.py'
```

每行代表一次会话中的一个屏幕。变化总数等于两次都覆盖、新增覆盖、失去覆盖、两次都没覆盖这四列之和。两次都覆盖的变化再按等待时间缩短、相同或增加分列，分别给出相同样本的 P95、P99 和最大值。一帧显示可以同时覆盖多个版本。只在新版覆盖的变化不能混入旧版分位数。两版没有共同样本时写 `NA`，两次都没有覆盖也不能说延迟持平。工具只做诊断，旧版统计和缺测判定不变。
