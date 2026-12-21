# 报告缺口前短暂等待，避免把微小乱序报告成丢包

两轮各 24 个相同任务。局域网 F1 两轮均为 6/6，微软、4G 和 5G 两轮均各 0/6。**仅保留为试验。** 保留 [O 的上轮证据](ORDER.md)，产品基准仍为 8ccd2a3038ee45ce6e55ceb09c90a7dd506deba8。

|代号|分支|提交与范围|
|---|---|---|
|F0|experiment/webrtc-feedback-observer|28315928602165f6175d77842597da52b43ab344，在 O 上为仿真增加反馈位图、丢包控制目标与延迟检测观测|
|F1|experiment/webrtc-coalesce-feedback|be9355b0b5f662a4ea7d13c8dc8a13ed262d98bc，在 F0 上只对观看端 RFC 8888 首报缺口做短暂等待|

F1 仅在带帧尾标记的反馈已到发送时间、仍有新缺口且超时前有余量时启用。所有流共用一次期限，补齐立即发，缺口持续则按期报告，不延长重试。原接收时间、反馈频率约束、已有缺号的更正逻辑不变。1 ms 是逻辑期限，实机线程调度可能晚醒。切换到 TWCC 或销毁时取消待处理任务。保留 M159 源文件及应用补丁后的指纹检查，升级须复核两个补丁。五位复审通过实验实现。两版各有 61 项 Rust 测试通过。F1 [原生单测](native-feedback.log.zst)通过 39 项，包含 28 项原有和 11 项新增测试。

## 逐包结果

在直连局域网交互 a56f121b，第 57 帧的 2611 号包先于 2609 和 2610 到达。F0 在 5,511,314 µs 发出 2608 起始的 1001，发送侧 5,511,663 µs 记录目标 2,929,727 bps。5,537,027 µs 更正为 2609 起始的 111。5,537,414 µs 的发送目标短暂回到 30 Mbps 又降至 2.93 Mbps。F1 在 5,511,396 µs 一次发出 1111，等待 82 µs，没有同一窗口的降速。RTC 时钟含 10 ms 预热。丢包控制日志记录最终目标及最近一次报告值，单独不能推断内部历史加权丢包比例。

|试验|局域网先报缺口且 1 ms 内到达的包|目标减半次数|直连滚动最大新图间隔|中继滚动最大新图间隔|
|---|---:|---:|---:|---:|
|F0 首轮|2,424|7|133–150 ms|167–183 ms|
|F1 首轮|0|0|33.334 ms|33.334 ms|
|F0 复跑|2,427|6|133–150 ms|167–183 ms|
|F1 复跑|0|0|33.334 ms|33.334 ms|

每次统计 6 条局域网传输。先按流号及包序号记录首次发送的反馈，再匹配对应原包的接收时间。发送序号重复或状态解析失败即中止。减半是相邻发送目标日志中后值不超过前值的一半。滚动间隔取 5–7 秒窗口内 16 个刷新相位的范围。两轮 F1 交互直连和中继各 2,416/2,416 按时，输入到可见 P95 都为 17.709 ms，预算约 80.6 ms，稳态新图均为 30 FPS，间隔 P99 为 33.334 ms，发送均值 3.689 和 3.750 Mbps。F0 首轮 P95 和 P99 也很低，漏图和少量长停顿要由完整覆盖率与局部最大间隔揭示。

## 广域网的代价

|试验|总通过 / 24|按时可见 / 8,640|最终可见 / 8,640|1 秒关键数字错误 / 可评分|
|---|---:|---:|---:|---:|
|F0 首轮|4|6,099|6,765|5,280 / 18,432|
|F1 首轮|6|6,003|6,785|5,264 / 17,664|
|F0 复跑|4|6,111|6,750|5,328 / 18,432|
|F1 复跑|6|6,122|6,678|6,976 / 18,432|

广域网各 6 条 marker 传输，各 90 个动作乘 16 个共享传输的显示相位，仅以像素可见计数。首轮 F1 微软中继 P95 为 363.5 ms，复跑 251.0 ms，均超 188.1 ms。4G 直连 294.8 和 293.8 ms，均超 169.4 ms。5G 直连 201.0 和 221.9 ms，均超 151.6 ms。P95 仅限可见样本。文字用独立 text 任务，分母变化不能视为改善。仿真未计入物理编解码耗时，未验证与 v1 像素等价。下一步分别检查丢包恢复额外填充和重传等待。

## 复核

以下命令在仓库根目录运行。原始目录包括全部成功和失败结果，复跑使用同一二进制并单列，不并入产品基准。TSV 文件中的 tx 和 rx 分别以接收端发出报告与发送端收到报告的时间为参照。未配对的发送报告可能在途或丢失。

```bash
set -euo pipefail
d=benchmarks/office/webrtc-8ccd2a3
root=$(mktemp -d)
mkdir "$root/first24" "$root/bits-repeat"
for name in logs reporting-logs coalesce-logs reporting-repeat-logs coalesce-repeat-logs; do
  python3 -IB scripts/webrtc/archive.py "$d/$name"
  target="$root"
  if [ "$name" = logs ]; then target="$root/first24"; fi
  if [[ "$name" == *-repeat-logs ]]; then target="$root/bits-repeat"; fi
  cat "$d/$name"/logs.tar.zst.part* | tar --zstd -xf - -C "$target"
done
cp "$d"/{four_way,change_pair,startup_pair,transport_trials,wire_trials,ccfb_trials,feedback_study,scroll_delivery,protection_study,burst_study,rtx_cost,shared_path,order_study,probe_gaps,feedback_bits}.py "$root/"
python3 -IB "$root/feedback_bits.py"
for file in "$d"/feedback-bits-*.tsv; do cmp "$file" "$root/${file##*/}"; done
```
