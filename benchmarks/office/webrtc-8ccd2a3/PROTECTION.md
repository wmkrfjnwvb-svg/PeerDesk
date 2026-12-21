# 按反馈选择纠错和发包突发上限

**试验均未通过，不替换产品 A。** 共同起点为 [W](FEEDBACK.md) 的 RFC 8888 反馈与 H.26x 组帧。每次改动经五位评审复核。两端与仿真 SDK 独立构建，未改 WebRTC M159 源文件。各版 RTC 相关 Rust 库测试均通过 59 项。按产品 A 的首批 24 个任务做封存对照，含直连与中继。重复测量单独封存，不加到产品通过数。

|分支 experiment/ 下|提交|变化|
|---|---|---|
|webrtc-ccfb-flex · Z0|845498308c1b5d1d849fec4bddc624b08d0270b8|W 加原生 FlexFEC 协商及生成|
|webrtc-ccfb-loss-window · Z1|cd818aed92e07d79a53270d31207da25608fe025|Z0 按近期反馈与可用额度切换保护，仍由 WebRTC 计算保护强度、重传并计费|
|webrtc-burst-eight · B8|839a160f68a528f18d5e7e1e8aea97e5aea86f1d|只把 Z1 发送端 pacer_burst_interval 从默认 40 ms 设为 8 ms|
|webrtc-burst-sixteen · B16|1d3a8f89d51b6a8e5d2c4c63c565307fa08306a4|只把 Z1 发送端同一参数设为 16 ms|

Z1 最多保留 128 条反馈，按回调时刻过期。至少 40 条、至少 3 条缺失且比例达到 5%，同时保护前每帧额度足以容纳两个净荷上限才允许纠错。退出使用独立下界。重复报告与迟到更正可能重复计入，缺失比例不能视作去重物理丢包率。日志中的开关是许可，实际发出多少需看逐秒 PT 35。

## 核心结果

交互指标只用三组广域网的六条 marker 任务，每轮 8,640 个输入相位样本。按时要求真实像素可见且耗时在初始路径 RTT + 80 ms 内。16 个相位共用一次传输。关键数字为 text 任务停动 1 秒时的识别错误，分母会变化。固定字库不足以证明 v1 画质等价。

|版本|通过 / 失败|按时可见|最终可见|关键数字错误 / 评分数|
|---|---:|---:|---:|---:|
|W|6 / 18|4,907|6,165|3,776 / 17,664|
|Z0|4 / 20|5,780|6,326|5,136 / 16,896|
|Z1|4 / 20|5,728|6,604|4,384 / 18,432|
|Z1 复跑|4 / 20|5,723|6,500|4,575 / 18,432|
|B8|2 / 22|5,733|6,282|5,312 / 18,432|
|B16|4 / 20|5,965|6,547|5,184 / 17,664|

微软、4G、5G 在以上每轮均各 0/6。B16 总按时数最高，但 4G 直连稳态新图仅 7.447 FPS，P99 间隔 400 ms。B8 在同一场景为 16.006 FPS，P99 间隔 666.667 ms。不能只按总分排序。

下表为 Z1 直连 marker 的首轮 → 同一二进制独立复跑。可见 P95 仅统计已确认像素变化的动作。每行每次 1,440 个样本。虚拟时间不含物理编解码耗时。

|网络|可见 P95 / 预算 ms|按时可见|最终可见|稳态新图 FPS|帧间隔 P99 ms|发送 Mbps|
|---|---|---|---|---|---|---|
|微软|258.33 → 336.46 / 188.12|1011 → 1021|1207 → 1187|24.60 → 26.28|150 → 133|1.200 → 1.605|
|4G|157.29 → 405.21 / 169.41|840 → 636|879 → 715|19.11 → 16.72|283 → 483|0.333 → 0.302|
|5G|184.38 → 200.00 / 151.58|1200 → 1144|1269 → 1244|26.58 → 26.56|133 → 133|3.283 → 3.150|

## 从包到可见帧

4G 直连 8731a30e 的两次输入时间表一致，第 6 键注入从 546,834 变为 545,792 µs。前 38 帧的尺寸、类别和 QP 一致，第 39 帧分别为补清帧和下一次内容变化。复跑中媒体序号 2086 的尾包未按时到达，约 247 ms 后才发出 NACK，后一个媒体包此前空缺约 200 ms。两次 4G 直连均未开启保护。尚不能从这些日志归因于某一种控制流量或某个随机源。

局域网直连 text 中，Z1、B8、B16 各有 1,058、1,111、1,127 个被请求的不同序号，全部能在首个 NACK 发出后 1 ms 内找到同一原包的两路接收事件。这是乱序线索。统计要求同一时刻媒体接收器和纠错接收器的成对记录，排除同时有可识别 RTX 还原的事件，仍不能作为真实丢包或因果判定。B8 首键从 1/16 提到 13/16 按时，但后续不合格。发包参数不能约束所有同刻突发，探测、排队和回调合并需要单列。

[主表](protection-trials.tsv) · [逐秒发送](protection-traffic.tsv) · [保护状态](protection-stats.tsv) · [补清与滚动](protection-scroll.tsv) · [独立复跑](window-repeat-trials.tsv) · [突发主表](burst-trials.tsv) · [逐包汇总](burst-packets.tsv)

## 离线复核

在仓库根目录执行，保留原始日志。无需重跑基准或生成新会话。

```bash
set -euo pipefail
d=benchmarks/office/webrtc-8ccd2a3
root=$(mktemp -d)
mkdir "$root/first24" "$root/window-repeat"
for name in logs ccfb-logs combo-logs window-logs window-repeat-logs eight-logs sixteen-logs; do
  python3 -IB scripts/webrtc/archive.py "$d/$name"
  target="$root"
  if [ "$name" = logs ]; then target="$root/first24"; fi
  if [ "$name" = window-repeat-logs ]; then target="$root/window-repeat"; fi
  cat "$d/$name"/logs.tar.zst.part* | tar --zstd -xf - -C "$target"
done
cp "$d"/{four_way,change_pair,startup_pair,transport_trials,wire_trials,ccfb_trials,feedback_study,scroll_delivery,protection_study,burst_study}.py "$root/"
python3 -IB "$root/protection_study.py"
python3 -IB "$root/burst_study.py"
for file in protection-{feedback,traffic,stats,scroll,trials}.tsv {window-repeat,burst}-{packets,trials}.tsv; do
  cmp "$root/$file" "$d/$file"
done
```
