# 运动中恢复帧率与关键帧成本

**保留为试验。** 首轮和扩展组中均未增加符合全部要求的任务数。基于 F1 的发送端试验 K，分支 experiment/webrtc-keyframe-upgrade-cost，提交 677f03cc46c6b9b965f01fcdcee37834ff75b285。F1 为 be9355b0b5f662a4ea7d13c8dc8a13ed262d98bc。两版共用同一 M159 SDK。产品代码和验收标准未变。

K 在当前尺寸先恢复帧率。运动中尝试主动升档时，以本次采集同尺寸最近一次被 WebRTC 接受的 IDR 字节数乘上目标面积与当前面积之比，按视频分配码率估算发送时间。超过编码器的两帧突发预算时维持当前尺寸。必要 IDR、降档和静止回清规则保留。分辨率切换可能额外等待 1 秒。初审发现跨越成本阈值会反复重置提帧计时，已经修正并在 1.38 和 1.41 Mbps 双向交替下测试。经五位复核，65 项相关 Rust 测试通过。

[首轮 24 项](keycost-trials.tsv)中两版都是局域网 6/6，微软、4G 和 5G 均 0/6。广域网交互按时可见 6,003→5,679 / 8,640，最终可见 6,785→6,403。4G 直连 P95 从 294.8 到 299.0 ms，预算 169.4 ms，间隔 P99 从 416.7 到 533.3 ms。广域网文字 1 秒关键数字错误 5,264→4,512 / 17,664。变化方向不一致，无法确认稳定收益。

## 第二组固定输入

使用封存任务 25–120 中所有 32 个 marker 任务。F1 与 K 两版都是 0/32。详见 [逐项数据](keycost-extra-trials.tsv)和[分组数据](keycost-extra-groups.tsv)。

|组别|输入相位总数|F1 按时|K 按时|F1 最终可见|K 最终可见|
|---|---:|---:|---:|---:|---:|
|微软|31,872|21,035|19,965|23,468|23,373|
|4G|31,872|24,011|24,329|25,434|25,639|
|5G|38,656|33,155|33,389|33,568|33,754|
|其他|26,912|24,318|24,802|25,487|25,817|

[升档表](keycost-upgrades.tsv)按实际已受理图像的宽高识别升档。扩展组的 21 次升档降至 16 次。相邻受理图来自不同源、源图生成间隔小于 200 ms 的有 5→0 次。若统计所有升档时最新源图年龄小于 200 ms 的情况，则为 6→0 次，额外的一次使用相同源图。K 余下 16 次均在源图产生 501 ms 或更晚发生。按实际 IDR 字节和分配速率折算需要 92–362 ms 的数据量。这里的年龄和速率来自受理记录，仅用于复盘，无法直接证明决策原因、物理线路耗时或文字清晰。5G 扩展任务两臂均无升档，不能把按时数增加归功于此改动。

## 复核

```bash
set -euo pipefail
d=benchmarks/office/webrtc-8ccd2a3
root=$(mktemp -d)
mkdir "$root/first24" "$root/coalesce-32" "$root/keycost-32"
for name in logs coalesce-logs keycost-logs coalesce-extend-logs keycost-extend-logs; do
  python3 -IB scripts/webrtc/archive.py "$d/$name"
  target="$root"
  if [ "$name" = logs ]; then target="$root/first24"; fi
  if [[ "$name" == *-extend-logs ]]; then target="$root/${name%%-*}-32"; fi
  cat "$d/$name"/logs.tar.zst.part* | tar --zstd -xf - -C "$target"
done
cp "$d"/{four_way,change_pair,startup_pair,transport_trials,wire_trials,ccfb_trials,feedback_study,scroll_delivery,protection_study,burst_study,rtx_cost,shared_path,order_study,probe_gaps,feedback_bits,more_markers,keycost_study,upgrade_frames}.py "$root/"
cp "$d/baseline-index.tsv" "$root/"
python3 -IB "$root/keycost_study.py"
python3 -IB "$root/upgrade_frames.py"
for file in "$d"/keycost-*.tsv; do cmp "$file" "$root/${file##*/}"; done
```
