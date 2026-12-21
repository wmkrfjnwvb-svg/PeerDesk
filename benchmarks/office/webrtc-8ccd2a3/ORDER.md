# 零丢包下的乱序、反馈和发送停顿

**基准 A 保持不变。** [C 的原始对照](SHARED.md)为 5aee52a60807d29848f4bbdb5e05448b89e163d3。下列试验都未通过整体验收。它们复用相同产品任务和判据，成功与失败均不回填到产品索引。

|分支|试验提交|改动|
|---|---|---|
|experiment/webrtc-nack-reorder · O|ac9749e8fa9269460825f692e87ac95655f7cb40|C 的观看端对首次缺号等 1 ms，原 20 ms 周期及 RTT 重试不变|
|experiment/webrtc-probe-ceiling · Cap|04b64b44174b95cbed7f69563ad97006261237e8|O 的发送端使用 M159 原生 skip_if_est_larger_than_fraction_of_max，估计严格高于有效上限 95% 时跳过探测|

各版经五位评审复核。O 只对 M159 的两份 NackRequester 源文件应用单独的 reorder.patch。构建前后分别检查原文件和生成文件的 SHA256，构建后还原上游，补丁和脚本纳入 SDK 指纹。新版本 WebRTC 需要复核这两份文件。Cap 沿用同一补丁，增加发送端的原生配置。判断上限会同时涉及会话上限和分配上限，影响所有探测入口，不能保证仅抑制周期探测。两版各通过 61 项相关 Rust 库测试。O 的[原生测试](native-order.log.zst)含上游 10 项和额外 5 项，全部通过。1 ms 为逻辑期限，实机调度可能更晚。

## 首轮同任务对照

|版本|通过 / 24|广域网按时可见 / 8,640|广域网最终可见 / 8,640|关键数字错误 / 可评分|
|---|---:|---:|---:|---:|
|C|4|6,085|6,702|5,120 / 17,664|
|O|4|5,772|6,540|5,088 / 17,664|
|Cap|5|5,753|6,667|5,088 / 18,432|

每轮微软、4G、5G 各 0/6。口径沿用 [SHARED](SHARED.md)。广域网按时数仅采用 6 条 marker 的像素结果，16 个相位共享同一条传输。虚拟延迟未包含物理编解码时间。关键数字在停动 1 秒的 text 场景计数，不能据此确认 v1 等价。

|直连 marker|可见 P95 / 预算 ms|按时 / 可见 / 发出|新图 FPS|间隔 P99 ms|发送 Mbps|
|---|---|---|---:|---:|---:|
|O 微软|249 / 188|1103 / 1251 / 1440|26.51|167|1.410|
|Cap 微软|230 / 188|1207 / 1302 / 1440|24.60|167|1.452|
|O 4G|299 / 169|637 / 686 / 1440|15.42|733|0.327|
|Cap 4G|207 / 169|741 / 804 / 1440|17.57|500|0.407|
|O 5G|227 / 152|1143 / 1236 / 1440|27.66|150|0.708|
|Cap 5G|184 / 152|1200 / 1269 / 1440|27.34|133|1.193|

直连 P95 变好没有在中继复现。微软中继 O → Cap 为 266 → 398 ms，4G 为 184 → 327 ms，5G 为 272 → 272 ms。仍需独立复测。

## 两个分开的控制点

在六个无物理丢包的局域网任务中，C 有 15,525 个被 NACK 的不同序号，O 为零。O 仍有 25,946,284 B PT 97 有效载荷，其中包括冗余发送。文字直连按时数从 3,276 / 3,312 升到 3,312 / 3,312，发送均值从 6.17 降至 3.98 Mbps。marker 直连却从 30.00 降至 29.67 FPS。

局域网直连 a56f121b 的[逐帧对照](ceiling-probes.tsv)显示，O 第 57 帧在相对 5.501 s 进入一批探测，约 13 ms 内发出 57 个包，载荷和填充合计 56,554 B。第 58 帧观测到受理后等了约 114 ms 才首发，58–61 帧同刻发送。16 个相位均看到这一处停顿。Cap 在同一段未触发探测，第 58 帧恢复即时首发。5–7 秒最差相邻新图间隔从直连 133–150 ms、中继 167–183 ms 降至 33.334 ms。受理记录为观察时刻，可能比首发晚几十微秒，不能据此判断为负延迟。Cap 直连分配仍从 29.997 降至 5.535 Mbps，11 秒切屏尾帧仍需检查。

O 的第 57 帧完结标记抵达时，序号 2609、2610 分别晚到 51、47 µs。[离线重建](loss-window.txt)匹配 642 个 RTP 包和 97 份反馈长度。按发送顺序等同传输顺序、同刻到达先于反馈、线上字节减 10 B 等假设，重建 M159 丢包估计中的 15 个窗口，加权缺失为 5,121 / 60,868，瞬时上限为 2,929,727 bps，与观察值相同。O 只记录了反馈长度，这份重建无法直接确认反馈位图和控制分支。后续需要独立观测 CCFB 实报及发送目标，并分别验证实际丢包与乱序。

## 扩展交互对照

取基准第 25–120 项的全部 32 条 marker，含每组四对直连与中继，两个版本共 64 个独立收据。使用已归档基准输入。C、O 均 0/32。广域网按时可见 79,231 → 78,788 / 102,400。没有证据支持把短等待作为广域网的通用修复。其余回放和文字仍按产品全量队列执行。[组别汇总](more-groups.tsv)与[任务表](more-trials.tsv)分列所有结果。

## 离线复算

在仓库根目录执行。原生测试的驱动 check-order.py 和 reorder-check 目录须在 O 对应版本、有已配置仿真 SDK 构建目录的独立工作区使用，不与 GN 构建并行。

```bash
set -euo pipefail
d=benchmarks/office/webrtc-8ccd2a3
root=$(mktemp -d)
mkdir "$root/first24" "$root/path-32" "$root/order-32"
for name in logs path-logs order-logs ceiling-logs path-extend-logs order-extend-logs; do
  python3 -IB scripts/webrtc/archive.py "$d/$name"
  target="$root"
  if [ "$name" = logs ]; then target="$root/first24"; fi
  if [[ "$name" == *-extend-logs ]]; then target="$root/${name%%-*}-32"; fi
  cat "$d/$name"/logs.tar.zst.part* | tar --zstd -xf - -C "$target"
done
cp "$d"/{four_way,change_pair,startup_pair,transport_trials,wire_trials,ccfb_trials,feedback_study,scroll_delivery,protection_study,burst_study,rtx_cost,shared_path,order_study,probe_gaps,ceiling_study,more_markers,loss_window_replay}.py "$root/"
cp "$d/baseline-index.tsv" "$root/"
for name in order_study probe_gaps ceiling_study more_markers; do python3 -IB "$root/$name.py"; done
python3 -IB "$root/loss_window_replay.py" "$root"/order-24/runs/a56* > "$root/loss-window.txt"
for file in {order,ceiling}-{trials,hops,events,probes}.tsv more-{trials,groups}.tsv loss-window.txt; do
  cmp "$root/$file" "$d/$file"
done
```
