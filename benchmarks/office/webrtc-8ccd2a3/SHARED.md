# 共享链路与反馈格式

**两组都未通过广域网验收。** 本轮仅比较反馈格式。产品仍为 8ccd2a3。C 与 D15 均通过相关 Rust 库测试 61 项，代码与设计均经五位评审核对。每次试验封存 24 个原任务，复跑独立封存。指标和时钟沿用[上轮口径](PROTECTION.md)，未增加产品通过数。

|试验分支|提交|改动|
|---|---|---|
|C · experiment/webrtc-shared-path|5aee52a60807d29848f4bbdb5e05448b89e163d3|在 Z1 上只加逐跳仿真记录，复用 Z1 原生 SDK|
|D15 · experiment/webrtc-twcc-loss-window|af9843c68d5f487f14109a564a91ae3b09b67341|C 的两端保留原生试验设置，仅停止主动提议 RFC 8888，协商 TWCC|

每个任务都核对了 SDP 的提议与应答，C 收发 RTCP FMT 11，D15 收发 FMT 15，均无另一种反馈。保留双方 H.264、接收端 H.26x 组帧、原生纠错与反馈计费。反馈时机和包头预算也会随格式变化。

|版本|通过 / 失败|广域网按时可见 / 8,640|广域网可见 / 8,640|停动 1 秒关键数字错误 / 17,664|
|---|---|---:|---:|---:|
|C|4 / 20|6,085|6,702|5,120|
|C 独立复跑|4 / 20|5,805|6,462|4,368|
|D15|6 / 18|5,068|6,421|5,232|
|D15 独立复跑|6 / 18|5,694|6,467|5,278|

微软、4G、5G 每轮均各 0/6。D15 两轮均通过 6/6 局域网，C 通过 4/6。广域网按时可见首轮相差 1,017，复跑相差 111。仅凭这两次无法推断反馈格式的普遍收益。数字错误率仍高，不能声称画质已等同 v1。

|直连 marker|可见 P95 ms，两次|预算 ms|按时数 / 1,440，两次|新图 FPS，两次|间隔 P99 ms，两次|发送 Mbps，两次|
|---|---|---:|---|---|---|---|
|C 微软|253 / 336|188|1158 / 964|25.43 / 24.76|100 / 167|1.35 / 1.48|
|D15 微软|358 / 293|188|725 / 846|24.98 / 23.26|133 / 167|1.41 / 1.38|
|C 4G|294 / 295|169|709 / 699|17.27 / 19.17|383 / 467|0.349 / 0.248|
|D15 4G|271 / 163|169|718 / 728|19.05 / 16.28|250 / 500|0.261 / 0.397|
|C 5G|200 / 200|152|1144 / 1144|26.56 / 26.56|133 / 133|3.15 / 3.15|
|D15 5G|192 / 366|152|1161 / 999|25.90 / 25.21|133 / 333|3.02 / 3.37|

## 为什么零丢包仍有重传

C 局域网直连文字，主机到观看端共 8,095 个媒体数据报，丢弃 0 个。其中 4,740 个比至少一个较早发出的数据报先到。针对 1,056 个不同序号发了 NACK。六个局域网任务共 15,525 个被请求序号，全部可在首次请求后 1 ms 内找到对应媒体原包的成对事件。D15 为 16,662 个。中继分别记录每一跳，不能相加当作发送端包数。

C 直连文字的 PT 96 载荷为 1,511,429 B，PT 97 有效载荷为 6,152,719 B，其中 936,567 B 可关联至发送端已收到的 NACK，其余 5,216,152 B 没有此前请求。D15 同任务 PT 97 为 1,208,288 B，995,593 B 与此前请求关联。PT 97 包括填充中的冗余载荷及可能的主动重发，不能认为全都是误重传。这里通过接收事件的原始序号、时间戳和发送端包号匹配，丢失的副本无法提取原始序号，单列 no_osn。仅报告相关性。

C 4G 直连 marker，正向媒体物理链路耗时 P95 为 152.46 ms，反向控制为 110.33 ms。控制包抵达至仿真消费 P95 为 0.94 ms。分位数不能相加，也不能代替逐次输入的像素可见时延。控制包括保活和注册。

## 数据口径与复算

datagrams.tsv 每跳一行，seq 为全局提交次序，ordinal 为阶段内每路提交次序。measured 为 0 的握手包不计入正式测量。媒体 ID 为仿真句柄，不能映射成 RTP 序号。send_us 为提交模型的时间，observed_us 为最后一段送达时刻或发现丢失的时刻。后者无法定位内部丢失环节。retired_us 是出队或处理时刻，空值可能仍在途或该跳无需端点处理。每条链路均已和 network.tsv 对账。时序日志只存元数据，无数据包正文。

[首轮主表](shared-trials.tsv) · [逐跳汇总](shared-hops.tsv) · [发送和反馈](shared-events.tsv) · [复跑主表](shared-repeat-trials.tsv)

```bash
set -euo pipefail
d=benchmarks/office/webrtc-8ccd2a3
root=$(mktemp -d)
mkdir "$root/first24" "$root/shared-repeat"
for name in logs path-logs twcc-logs path-repeat-logs twcc-repeat-logs; do
  python3 -IB scripts/webrtc/archive.py "$d/$name"
  target="$root"
  if [ "$name" = logs ]; then target="$root/first24"; fi
  if [[ "$name" == *-repeat-logs ]]; then target="$root/shared-repeat"; fi
  cat "$d/$name"/logs.tar.zst.part* | tar --zstd -xf - -C "$target"
done
cp "$d"/{four_way,change_pair,startup_pair,transport_trials,wire_trials,ccfb_trials,feedback_study,scroll_delivery,protection_study,burst_study,rtx_cost,shared_path}.py "$root/"
python3 -IB "$root/shared_path.py"
for file in {shared,shared-repeat}-{trials,hops,events}.tsv; do
  cmp "$root/$file" "$d/$file"
done
```
