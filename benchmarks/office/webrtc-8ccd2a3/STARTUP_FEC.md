# 第一次往返前的丢包记录和仿真复现性

**P 暂不合入。** 在微软中继的交互样本上，前向纠错包能提前发出。两轮广域网交互的按时可见数量分别少 115 次和 80 次。文字任务的按时可见数量分别多 758 次和 237 次。两种输入合看仍未稳定满足验收。每轮各版本均只有局域网 6/6 通过，微软、4G、5G 分别 0/6。产品仍为 8ccd2a3。对照和复跑未计入产品基准。

| 标识 | 提交 | 范围 |
|---|---|---|
| F1 | `be9355b0b5f662a4ea7d13c8dc8a13ed262d98bc` | 已归档的反馈乱序试验 |
| P | `6d59e34ba64a8fa1454fc32e30b1031a64ceba2e` | 仅首次取得正 RTT 前保留近期丢包报告，不提前开启 FEC |
| H | `ed087b3bdeae38a82f3c64bf9027138850cc4ed8` | 原生 SDK 构建与运行时身份核验，未调整媒体策略 |

## 两种任务分别看

交互分母 8,640，文字分母 10,656。二者均为三组广域网、两条路径、16 种显示相位按输入累计。相位共享同一会话。按时可见必须以像素恢复输入标记，可见延迟分位数仅统计能识别的画面。文字可见和关键数字全部可读是两件事。

| 试验 | 交互按时 / 可见 | 文字按时 / 可见 | 一秒时数字错误 / 评分位数 |
|---|---:|---:|---:|
| F1 首轮 | 6003 / 6785 | 6844 / 8645 | 5264 / 17664 |
| P 首轮 | 5888 / 6485 | 7602 / 8864 | 5248 / 17664 |
| H 首轮 | 5472 / 6556 | 7274 / 8824 | 6080 / 18432 |
| F1 复跑 | 6122 / 6678 | 7116 / 8564 | 6976 / 18432 |
| P 复跑 | 6042 / 6742 | 7353 / 9030 | 6784 / 18432 |

微软中继交互首轮真正发出第一份 PT35 包的时间为 F1 3.833 秒、P 1.656 秒，复跑为 3.390 秒和 1.657 秒。首轮两者按时可见 789 和 950，复跑 1,087 和 1,014。微软直连首轮 P 在第一次正 RTT 时未满足开启条件，第一份 PT35 反而从 1.556 秒推迟到 3.223 秒。这里只统计按 SSRC 和序号配对的纠错包发送、收到时刻，不能由此推断已经恢复丢失像素。修复开关统计也不能证明包已发出。

## 为什么必须保留同一版本的复跑

F1 仿真程序两轮 SHA-256 均为 `a8f6adf1f63269b46055578736d8f1eba91314469d40573df190cbb352c98cc4`。只对正式计时段逐个比较数据报的相对发送时间、物理路径、类型和字节数。12 个广域网交互及文字任务的首处分歧都发生在同刻同路的控制包，六个相差 +2 字节，六个相差 −2 字节。二轮合计按时可见分别为 12,847 和 13,238。相同负载和网络种子下，共享链路的包序变化仍可能改变丢包对应的画面。这里未记录控制包内容，不能断定特定 QUIC 机制是唯一原因。

F1 和 H 的微软直连交互在计时后 630.167 毫秒，控制包长度首次相差 2 字节。交互六条路径合计少 531 次按时可见，合并文字任务后少 101 次。仅凭各一次测量无法判定构建方式带来回归。对照时先按任务和直连、中继分别看，再看独立会话是否重现。保留真实共享链路、原输入和安全传输。

## 构建验证和证据

H 的 Linux 客户端已通过匹配桌面库的自检和空用户目录测试，误加载仿真库返回 1。构建机的 ALSA 开发链接缺目标文件，用工作区临时链接指向已安装的 libasound.so.2 完成验证。平台打包脚本的模拟测试单列。Windows 缺 SDK 的修复在 `32ecbf73c0c47f8db197e07284b0eee458b34fe7` 独立验证。没有发布试用包。这里未做硬编画质和 v1 同条件等价验证。

[首轮](warm-trials.tsv) · [复跑](warm-repeat-trials.tsv) · [纠错发送](warm-repairs.tsv) · [纠错复跑](warm-repeat-repairs.tsv) · [同一版本首个差异](warm-same-runner.tsv) · [构建对照首个差异](warm-drift.tsv)

从仓库根目录运行以下命令。脚本重新校验任务、二进制清单、上游锁和逐项收据，重算 120 份记录。

```bash
set -euo pipefail
d=benchmarks/office/webrtc-8ccd2a3
root=$(mktemp -d)
mkdir "$root/first24" "$root/warm-repeat-pair"
for n in logs coalesce-logs earlyfec-logs native-logs coalesce-repeat-logs earlyfec-repeat-logs;do
  target="$root"
  if [ "$n" = logs ];then target="$root/first24";fi
  if [[ "$n" == *-repeat-logs ]];then target="$root/warm-repeat-pair";fi
  python3 -IB scripts/webrtc/archive.py "$d/$n"
  cat "$d/$n"/logs.tar.zst.part* | tar --zstd -xf - -C "$target"
done
cp "$d"/{four_way,change_pair,startup_pair,transport_trials,wire_trials,ccfb_trials,feedback_study,scroll_delivery,protection_study,burst_study,rtx_cost,shared_path,order_study,probe_gaps,feedback_bits,warm_fec}.py "$d/baseline-index.tsv" "$root/"
python3 -IB "$root/warm_fec.py"
for f in "$d"/warm-*.tsv;do cmp "$f" "$root/${f##*/}";done
```
