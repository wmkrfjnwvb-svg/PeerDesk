# H.264 网络 P1 暂停交接

2026-12-14 UTC。**P1 已暂停，当前只推进 P0.3。** 这是继续开发时的索引，不是合入建议。实验记录在 `codex/h264-lab`，可运行的源码分别在下表分支。产品主对照 `v1-codex@7ebd23e5` 保持不变。只研究软件 H.264 和网络。没有打包或更改现有验收线。

## 交接位置

|工作|代码分支与提交|要先看的证据|
|---|---|---|
|P1.1 原尺寸首图，发送前撤回未发完的旧画面|[codex/h264-start-supersede · a2bc98a](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/a2bc98a)|[三个时钟与源切换](00-h264-first-clocks.md)|
|首图回报耗时与同源核验的独立版本|[codex/h264-repair-path-clock · 4d39269](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/4d39269)、[codex/h264-detail-bands · ea91bc0](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/ea91bc0)|[4,016 场原始结果与异常重放](00-h264-start-repair.md)|
|合用上述两项|[codex/h264-start-feedback · a5f85ac](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/a5f85ac)|[144 场实测](evidence/2026-12-13/h264/a5f85ac-native-ms144.csv)与[逐步变化](evidence/2026-12-13/h264/ms144-changes.csv)|
|P1.2 重新降速与无回报超时|[codex/h264-repair-proof · 53af707](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/53af707)、[codex/h264-path-recheck · 5851317](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/5851317)|[交网与回报的首个差异](00-h264-start-repair.md)、[模块与事件图](00-network-control.md)|
|P1.3 探测计时及填充长度|[codex/h264-probe-clock · 04227bf](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/04227bf)、[codex/h264-probe-span · 541343b](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/541343b)|[18 场、36,000 拍](03-h264-probe-clock.md)|
|分数节拍、相邻帧余量|[codex/h264-cadence · aeded77](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/aeded77)、[codex/h264-motion-credit-run · c17325d](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/c17325d)、[codex/h264-motion-credit · 192a93c](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/192a93c)|[待跑清单](evidence/2026-12-14/h264-motion/cadence-resume.csv)和[已完成的 300 行刷新率统计](evidence/2026-12-14/h264-motion/cadence-results.csv)|

补充诊断分支保留[网络估计图](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/112cff9)、[编码图](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/da10faf)、[编码日志](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/03d596f)与[首图后 P 帧重试失败](https://github.com/wmkrfjnwvb-svg/PeerDesk/tree/12da79e)。按[调试索引](00-h264-debug-map.md)从采集、开编、交网查到呈现，注明每一列在哪一端计时。

## 已经能确认的结果

- a5f85ac 启用 `--native-start --temporal` 后，4,016 场静止中有图 3,183，首显 ≥38 dB 有 3,182 场。1 秒内首显 ≥38 dB 有 376 场，3 秒内首显 ≥36 dB 有 2,005 场，尚有 833 场无图。v1 全部有图，第一眼达到 36 dB 为零，3 秒内曾达到 36 dB 有 10 场。不能将曾经达到当成第一眼达标。
- 同一开关组合在 144 场严格比较中对 v1 退步 1,293 项，对冻结表退步 1,260 项。不能用它替代 P0.3 回退点。Main/CABAC 仍是单独构建的实验能力。接入产品前须确认能力协商和屏幕权限变更时的状态失效。仿真不包含整机首次授权时钟或所有额外计算开销。
- 53af707 在 4,016 场中对 a5f85ac 首显 128 快、47 慢，整组多发 565,947 B。5851317 在 14 个超时反例上仍无图。后续应分别核对前向串行化、反向反馈积压、重试帧实际可用服务。观察不到回报不能证明包已丢失。
- 探测时钟修正使一个 1 Mbps 上限的用例从未测到变成测到 994 kbps，18 场交付没有变化。缩小填充包后，两场会话少冻结，但 90 组画质 P10 中 27 组下降。各候选均未通过逐项门槛。

## 高刷停在什么位置

只在用户恢复 P1 后继续。22 个会话各测五档显示刷新率。默认和只开分数节拍各完成 22 场，两项合用完成 9 场，只开余量完成 7 场。共 60 场完成，28 场待跑。暂停时未完成的目录没有计入结果。默认组基于 a5f85ac 加入高刷日志入口，04227bf 关闭新选项可供复验。合用组按试跑时源码归档为 c17325d，192a93c 将判断从停止原因字符串改为数值边界，另补两项断言。重跑应核对同输入结果，不能假定两个构建完全相同。

1280×720，360 fps 采集、240 fps 目标、360 Hz 零相位显示，零编码耗时，300 Mbps 合成链路，30 Mbps 应用上限，4 秒。同一视频时间轴，不等同于实机高刷。

|开关及帧表|开编|交付|刷新更新|画质 P10 dB|交网 B|采集至刷新 P95 ms|
|---|---:|---:|---:|---:|---:|---:|
|[默认](evidence/2026-12-14/h264-motion/04227bf-frames.csv.gz)|679|670|666|34.237|7835762|30.556|
|[仅节拍](evidence/2026-12-14/h264-motion/aeded77-frames.csv.gz)|897|890|826|32.938|7003174|30.556|
|[仅余量](evidence/2026-12-14/h264-motion/192a93c-frames.csv.gz)|679|670|666|34.613|9169132|30.556|
|[两者合用](evidence/2026-12-14/h264-motion/c17325d-frames.csv.gz)|897|890|796|34.369|10172478|30.556|

原定时从上次开编重新计算，360 拍里每次等两拍，难以兑现 240 帧。按相位结算后最后三秒开编从 540 增到 720，但同一段 QP 固定在 30。结转前一帧未用完的静止区余量能提高画质，却在 QP 28 和 30 各停 360 帧，交网比默认多 29.8%。下一次先复现 1,202,777 和 1,205,555 µs 的相邻两帧。分开验证预算把短间隔抬到目标周期的影响、上一帧实际大小如何影响下一帧 QP。每一项都保留单独开关和默认组。

```mermaid
flowchart LR
    A["采集机会"] --> B["节拍相位与开编条件"]
    B --> C["按实际发布间隔和目标间隔计算预算"]
    C --> D["依据上一帧开销选运动区域 QP"]
    C --> E["相邻帧剩余预算只供静止区一次细化"]
    D --> F["H.264 实际编码"]
    E --> F
    F --> G["实发、到达和解码"]
    F --> D
    G --> H["按显示相位取最新实际交付"]
    H --> I["按采集时刻和视频步号对齐"]
```

### 恢复命令

在对应提交使用相同编译器和依赖锁。归档的清单用模板 SHA-256、源帧率、目标帧率、参数和提交区分实验。只取 `pending` 行补跑，每一行都使用新的输出目录。以下示例展示合用组的一次完整复验。汇总同时保留缺测，不以新结果覆盖原始表。

```bash
cargo build --locked --release -p peerdesk-e2e --example motion_metrics
run=$(mktemp -d)
python3 -IB scripts/mmsys_worlds.py --out "$run/worlds" --workload motion \
  --pressure-mbps 300 --fps 30,60,144,240,360 --seconds 4 --sizes 1280x720 \
  --encode-us 0,7000 --max-bps 30000000
world=$(find "$run/worlds" -name '*-360fps-*-enc0-max30000000-*.world')
sha256sum "$world"
target/release/examples/motion_metrics "$world" 240 uniform "$run/replay" \
  --departures --phase-clock --motion-credit > "$run/summary.csv"
```

首图复验在 a5f85ac 用 `cargo build --locked --release -p peerdesk-e2e --features h264-main-lab --example desktop_metrics --example trace --example batch`。输入生成、静止回放、时间线与开关见[首图复验](00-h264-start-repair.md)。两条严格比较分别保留 `crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/ms144.csv` 和 `crates/e2e/bench/ms144/baseline.csv` 为左表。不得更换世界、种子、评价口径或移除失败项。
