# 发送端吞吐估计窗口

保留 [试用版](PREVIEW.md) 当前设置。把 M159 发送端吞吐估计的时间窗口缩短到 500 或 300 毫秒，在本组 4G 输入中增加了等待。两项变体都未进入打包提交。五名审查者在试验前分别核对了发送端开关、默认参数、同一输入、显示时钟和反馈方向。两次变更各自只加了两行，没有改动反向 QUIC、视频时钟或验收规则。

|代号|提交|发送端 window_duration|广域网按时 / 8,640|广域网可见 / 8,640|总通过数|
|---|---|---:|---:|---:|---:|
|P1|[fb6fb2e](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/fb6fb2ed7460e2b37d2f092fc789a84661cd2f36)|默认 1,000 ms|5,959|6,543|6/24|
|W5|[0874bf8](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/0874bf8c0030659ed99f036e8aa32bf9103c4f2d)|500 ms|5,157|6,185|6/24|
|W3|[1543037](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/15430378dbcebdd474f506f582158e46c59447c6)|300 ms|5,426|6,461|6/24|

每组仅局域网通过。微软、4G、5G 各 0/6。两个试验的 48 项数据独立归档，不增加产品基准数。P1 的同版复跑 5,954 次按时可见。W5 和 W3 各跑一轮，结果用于筛掉这两项候选。窗口是 M159 的时间参数，保留原生的最少包数等约束，实际样本跨度可以更长。未插桩直接读取每个估计点的窗口长度。

## 4G 直连输入标记

|指标|P1|W5|W3|
|---|---:|---:|---:|
|90 个动作的输入注入 P95，毫秒|51|183|132|
|90 个动作的确认 P95，毫秒|141|499|427|
|被控端至控制端控制包交付 P95，毫秒|77|410|359|
|被控端至控制端媒体包交付 P95，毫秒|156|409|380|
|预算内像素可见 / 1,440|723|440|487|
|三组共同可见 511 对的像素延迟 P95，毫秒|338|411|413|
|新图 FPS|17.64|15.82|15.50|
|可识别帧间隔 P99，毫秒|250|717|450|

按输入顺序对齐的 90 个动作在三组均注入并获确认。16 个显示相位共用网络，确认时间只记一次。4 至 6 秒中，半尺寸帧数从 52/59 降到 20/37 和 34/50，但实际替换次数也从 807 次降到 552 次和 759 次。仅看半尺寸帧减少会漏掉排队、晚到及可见率损失。4G 文字直连 111 次输入中的超时注入数为 8、11、21。后续应先检查下行填充和确认延迟是否同时上升。当前证据不足以单独归因给填充。

[逐项结果](ack-window-trials.tsv) · [输入与显示](ack-window-inputs.tsv) · [逐链路](ack-window-hops.tsv) · [事件](ack-window-events.tsv) · [反馈](ack-window-bits.tsv) · [探测](ack-window-probes.tsv)

## 复算

在仓库根执行。只用已有日志。

```bash
set -euo pipefail
d=benchmarks/office/webrtc-8ccd2a3
root=$(mktemp -d)
cp "$d"/*.py "$d/baseline-index.tsv" "$root/"
for n in logs preview-logs halfack-logs shortack-logs; do
  python3 -IB scripts/webrtc/archive.py "$d/$n"
  mkdir "$root/$n"
  cat "$d/$n"/logs.tar.zst.part* | tar --zstd -xf - -C "$root/$n"
done
ln -s "$root/logs" "$root/first24"
for n in preview halfack shortack; do ln -s "$root/$n-logs/$n-24" "$root/$n-24"; done
python3 -IB "$root/ack_window.py"
for file in "$d"/ack-window-*.tsv; do cmp "$file" "$root/${file##*/}"; done
```
