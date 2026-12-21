# 刷新时有两张新图，是否要留一张到下次显示

**保留试验，暂不合入。** 试验 U 在广域网首轮与复跑都减少了按时可见的交互数。扩展组选取了任务 25–120 中全部 32 个 marker 任务，两版均为 0/32。产品代码和评分规则不变。两版均使用同一 M159 SDK。

|试验|分支|提交|
|---|---|---|
|F1|experiment/webrtc-coalesce-feedback|be9355b0b5f662a4ea7d13c8dc8a13ed262d98bc|
|U|experiment/webrtc-bounded-display|818ce7808dc9435142781aabd0fc72078b866ac2|

U 在观看端和仿真共用同一选图逻辑。只在连续运动、最近 200 ms 没有本地输入、来源递增、尺寸和输入计数不变、两图都刚到的情况下，才先显示较早一张，允许下一次刷新取走后一张。期间如有更新帧到达则直接取最新。单张新图不会因该机制等待。显示时只读本地信息，不使用输入像素、答案或未来时间。

## 交互结果

广域网交互指微软、4G、5G 的直连及中继共六个 marker 任务。每次输入投影到 16 个刷新相位，每行 540 个输入，共 8,640 个输入相位样本，不能当作 8,640 条独立链路。仅像素回执能判可见。

|轮次|按时|迟到|已取图但标记未识别|有输出但被覆盖|无对应提交样本|
|---|---:|---:|---:|---:|---:|
|F1 首轮|6,003|782|823|824|208|
|U 首轮|5,872|832|867|877|192|
|F1 复跑|6,122|556|996|742|224|
|U 复跑|5,900|787|869|876|208|

[首轮全项](duo-trials.tsv)与[复跑](duo-repeat-trials.tsv)两版均仅通过局域网 6/24。各轮局域网交互直连和中继都是 2,416/2,416 按时，输入可见 P95 为 17.709 ms，新图 30 FPS，间隔 P99 为 33.334 ms。4G 直连首轮 P95 从 294.8 变为 208.3 ms，预算 169.4 ms，复跑 U 为 174.0 ms。广域网文字 1 秒检查点关键数字错误首轮 5,264/17,664 → 6,044/18,432，复跑 6,976/18,432 → 5,195/17,664。检查点分母随输出变化。标记失读不能当作文字错误。

[扩展组](duo-extra-groups.tsv)中微软按时数减少 530，4G 增加 313，5G 增加 187，广域网合计 78,201 → 78,171 / 102,400。其他组增加 897。[逐任务](duo-extra-trials.tsv)可查看码率、长间隔和时延。分别跑两个版本时传输时序也会变化，这些差异不能全部归因于选图。已被覆盖的图像可能在交付时已经逾期。

## 诊断与验证

[动作汇总](action-summary.tsv)有 96 份任务记录。[压缩明细](action-chain.tsv.zst)对应 123,008 个交互及文字的输入相位记录，回放模式不生成输入。按任务、版本、首跑或复跑、刷新相位和动作编号读取。含输入回执的关联图可能不止一张。以首次像素可见对应帧优先，再按取图、解码输出、受理的顺序选证据。accepted_us 是轮询观察时刻，decoded_us 是原生接收输出，首个候选时间和可见帧时间可能来自不同帧。未获像素回执的时延保留 NA。各批次校验封印并禁止重复，沿用原预算。

五位以上交叉审查，修正了界面可能先取走成批新图中前一张的竞争问题。Rust 媒体会话与仿真相关测试 65 项、控制端视频测试 4 项、选图单元测试 5 项通过。首次 GUI 检查因稀疏工作树缺三张图标失败，补齐同一提交的资源后 cargo check --tests -p peerdesk 通过。两次记录均已保留。未验证真机刷新与输入，不能代表已达到 v1 画质。

## 复算

在仓库根目录执行。首批和两路复跑分别解压，避免覆盖。

```bash
set -euo pipefail
d=benchmarks/office/webrtc-8ccd2a3
root=$(mktemp -d)
mkdir "$root/first24" "$root/coalesce-32" "$root/duo-32" "$root/duo-repeat-pair"
for name in logs coalesce-logs duo-logs coalesce-repeat-logs duo-repeat-logs coalesce-extend-logs duo-extend-logs; do
  python3 -IB scripts/webrtc/archive.py "$d/$name"
  target="$root"
  if [ "$name" = logs ]; then target="$root/first24"; fi
  if [[ "$name" == *-repeat-logs ]]; then target="$root/duo-repeat-pair"; fi
  if [[ "$name" == *-extend-logs ]]; then target="$root/${name%%-*}-32"; fi
  cat "$d/$name"/logs.tar.zst.part* | tar --zstd -xf - -C "$target"
done
cp "$d"/{four_way,change_pair,startup_pair,transport_trials,wire_trials,ccfb_trials,feedback_study,scroll_delivery,protection_study,burst_study,rtx_cost,shared_path,order_study,probe_gaps,feedback_bits,more_markers,duo_study,action_chain}.py "$d/baseline-index.tsv" "$root/"
python3 -IB "$root/duo_study.py"
python3 -IB "$root/action_chain.py"
for file in "$d"/duo-*.tsv "$d/action-summary.tsv"; do cmp "$file" "$root/${file##*/}"; done
zstd -dc "$d/action-chain.tsv.zst" | cmp - "$root/action-chain.tsv"
```
