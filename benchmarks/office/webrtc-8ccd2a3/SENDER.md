# 发送端丢包恢复与快速重传

**两种改动都暂不采用。** 仅改变发送端的一个 M159 配置，编码器、接收反馈和判据不变。两轮各版本都只有局域网 6 项通过，微软、4G 和 5G 都是 0/6。产品仍为 8ccd2a3038ee45ce6e55ceb09c90a7dd506deba8。再次使用 [F1 已核验的两轮测量](COALESCE.md)，另新增 96 份试验收据。每轮用相同的 24 个任务，复跑未增加产品通过数。

|代号|试验分支|提交|发送端设置|
|---|---|---|---|
|F1|experiment/webrtc-coalesce-feedback|be9355b0b5f662a4ea7d13c8dc8a13ed262d98bc|保持原有 GCC 和节奏控制|
|N|experiment/webrtc-loss-recovery-padding|92c340b8a10dff578bcd753f67c8640305643c05|WebRTC-Bwe-LossBasedBweV2 的 PaddingDuration 从 2 秒改到 0 ms|
|R|experiment/webrtc-fast-retransmissions|2e0ad4ee7c57355ce68107cd39cf0e848d92ff53|WebRTC-Pacer-FastRetransmissions 启用|

N 关闭丢包受限后的额外填充增长状态，同时影响低发送量阶段的 ACK 候选和探测条件。保留基础填充及常规探测。R 使 WebRTC 标记为重传的包可以越过当前拥塞和节奏等待，仍计入后续发送预算。带有旧媒体内容的填充包不会自动获得此优先级。

## 输入到画面可见

每格分别给出首轮和复跑按时可见次数。每组交互 marker 共有 2,880 次观测，文字 text 共有 3,552 次。每项包含直连和中继，两者各 16 个相位，相位共享同一传输。只计像素确认到的输入。动作已注入、发包、解码或图像到达界面均不算已看见。

|任务|F1|N|R|
|---|---:|---:|---:|
|微软交互|2017 / 2308|1491 / 1913|2072 / 2269|
|微软文字|1844 / 2135|2132 / 2166|2547 / 2353|
|4G 交互|1642 / 1503|1629 / 1705|1494 / 1315|
|4G 文字|2039 / 2003|2078 / 2195|1566 / 1595|
|5G 交互|2344 / 2311|2239 / 2344|2275 / 2257|
|5G 文字|2961 / 2978|2950 / 3011|2941 / 3026|

|六条广域网交互|按时 / 8,640|最终可见 / 8,640|4G 直连可见 P95|4G 直连新图 FPS|4G 直连间隔 P99|
|---|---:|---:|---:|---:|---:|
|F1 首轮|6,003|6,785|294.8 ms|15.68|416.7 ms|
|F1 复跑|6,122|6,678|293.8 ms|17.71|250.0 ms|
|N 首轮|5,359|6,576|400.0 ms|20.75|216.7 ms|
|N 复跑|5,962|6,795|400.0 ms|21.27|216.7 ms|
|R 首轮|5,841|6,596|158.3 ms|16.68|516.7 ms|
|R 复跑|5,841|6,458|299.0 ms|15.38|716.7 ms|

4G 直连预算 169.4 ms。R 首轮 P95 达到预算，只有 718/1,440 次输入最终可见。两轮均有大量漏图，不能仅凭这一个分位数判断体验。R 在微软上的收益集中在文字任务。N 与 R 都没有持续改善广域网交互。N 首轮和复跑在停动 1 秒的广域网文字任务分别错 6,128/18,432 和 5,920/18,432 个可评分关键数字，R 为 5,440/18,432 和 3,456/17,664。分母变化和漏图须与文字误读一起看，仍未验证 v1 等价。

## 机制与限制

- N 首轮 5G 非探测 RTX 载荷中，能匹配原包但发送前没有对应 NACK 的部分从 1,334,911 降至 1,088 字节。4G 从 37,105 降至 0 字节。这里不含无对应接收端原序号和未匹配的副本。这部分可提示冗余，不能直接当作所有填充字节。
- R 在微软组消除了候选重传尾包等待超过 20 ms 的现象，首轮从 12/102 降至 0/88，复跑从 5/83 降至 0/85。只选非探测副本，用原 SSRC、序号、RTP 时间戳、发送次序、解码前末包接收时刻和唯一匹配筛选。间隔从最近一次匹配的 NACK 到发送副本，可能短于首次请求到发送时间，也不能证明该副本完成了修复。全部匹配副本还可能包括迟到重复数据。
- 逐任务收据、完整时序、发送码率和可见覆盖率见 [首轮](sender-trials.tsv) 和 [复跑](sender-repeat-trials.tsv)。[补包诊断](sender-repair.tsv) 单列原包发送跨度和 1/10 ms 峰值。峰值仅为 RTP 负载和填充，逐跳用量见 [网络表](sender-hops.tsv)。编解码墙钟时间没有计入虚拟时钟，实际显示器和 GPU 延迟也未测。
- 每个试验经五位以上交叉复核，各通过 61 项 Rust 相关测试。[原生测试](native-sender.log.zst)共 114 项，含 3 项新增。其中快速补包测试核对了发送包类型以及发送欠账。初版错误地用空队列的下次唤醒时刻代替欠账，保留了[失败日志](native-sender-idle-assumption.log.zst)与[初版测试](sender-test-history/pacer-idle-assumption.cc)。现直接核对 CurrentBufferLevel。
- 纠正了 F0/F1 辅助表的带宽更新统计区间。旧脚本统一取 5–7 秒，现从全部相位的首段 motion 读起止时间，扣除预热并按左闭右开取值。新列 first_motion_min_bwe_update_bps 只记录该段有更新的最小值，没有更新时记 NA。局域网交互的 5–7 秒间隔结论、输入可见率和判定不变。

## 从归档重建

在仓库根目录执行以下命令，使用附带的封印逐项核对。F1 的两组压缩日志与上一个报告共用。

```bash
set -euo pipefail
d=benchmarks/office/webrtc-8ccd2a3
root=$(mktemp -d)
mkdir "$root/first24" "$root/sender-repeat"
for name in logs {coalesce,nopad,quick}{,-repeat}-logs; do
  python3 -IB scripts/webrtc/archive.py "$d/$name"
  target="$root"
  if [ "$name" = logs ]; then target="$root/first24"; fi
  if [[ "$name" == *-repeat-logs ]]; then target="$root/sender-repeat"; fi
  cat "$d/$name"/logs.tar.zst.part* | tar --zstd -xf - -C "$target"
done
cp "$d"/{four_way,change_pair,startup_pair,transport_trials,wire_trials,ccfb_trials,feedback_study,scroll_delivery,protection_study,burst_study,rtx_cost,shared_path,order_study,probe_gaps,feedback_bits,sender_metrics}.py "$root/"
python3 -IB "$root/sender_metrics.py"
for file in "$d"/sender-{bits,hops,trials,repair,probes,events}.tsv "$d"/sender-repeat-*.tsv; do
  cmp "$file" "$root/${file##*/}"
done
```
