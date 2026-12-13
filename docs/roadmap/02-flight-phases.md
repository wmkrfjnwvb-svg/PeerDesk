# 02　不同首图实验的 22 阶段对照

实现位于 `v1-codex-visible-check` 的 `8662248`。若还要验证组帧余量限制，请在 `v1-codex-first-train` 的 `90fba92` 或其后续版本运行。

首图更早出现后，后续传输是否变贵、画面是否变糊、冻结是否增加？`compare_first_flight_phases.py` 逐世界、逐阶段、逐指标回答这些问题。**只做诊断，成功输出也退出 3**。常规比较器及其同组要求保持不变。

## 用法

选定同一批 [ms144 冻结世界](../../crates/e2e/bench/ms144/README.md)，给两版真实 H.264 的 `desktop_metrics` 都传这些文件。保留提交、编译特性和原始导出。用默认的整场阶段模式，不能传 `--first-visible` 或 `--until-first`。

```sh
worlds=crates/e2e/bench/ms144/worlds
"$metrics_before" --first-flight=verified "$worlds"/*.world > before.csv
"$metrics_after" --first-flight=arrival-rows "$worlds"/*.world > after.csv
python3 scripts/compare_first_flight_phases.py before.csv after.csv \
  --worlds "$worlds" --before-arm verified --after-arm arrival-rows > pairs.csv
```

`verified` 导出需启用 `clear-start`。也可指定 `calibrated-wide`、`calibrated-rows` 等实验。两侧必须是不同的显式组，逐行核对原始 `first_flight`，序列化模型一致，不能删标签或混用带与不带 `fluid-` 的输入。表内标签无法证明二进制来源。

输入目录内所有 `.world` 都要与仓库冻结原件逐字节一致，目录可为预先固定的子集。按哈希、种子、阶段配对，核对名称、真实 H.264、尺寸、帧率、动作、源帧数、时长和重复的会话值。每侧每个世界必须恰有 22 行，允许乱序。列错、标签错、漏行、重行、非有限值、范围或时序矛盾等退出 2，不输出部分结果。

## 读数

- 标准输出每阶段一行，`delta_*` 是候选减基线。首显时间、首张显示图对采集原稿的 PSNR、解码错误每世界只列一次，放在第 1 行，即使首显实际发生在下一阶段。显示时与当前桌面的差距另用[首显工具](02-visible-check.md)测量。
- 空格分隔的 `worse` 和 `better` 列分别列出变差和改善的指标。任一指标退化就记该阶段退化。画质、帧数和显示帧率越高越好，其余越低越好。等待和冻结按仿真器记录首显后的事件，首图等待另列。流量包括头、修复和探测，字节数和位率各自比较。
- 只有适用的单元格才参与比较。会话值在后续行留空，非静止阶段的 `sharp_ms` 留空。应测但缺失的值输出 `NA`，并列入 `before_missing` 或 `after_missing`，差值也为 `NA`。`lost` 表示原有值消失，`gained` 表示原缺值出现。零新显示的阶段单列 `*_zero_display`，保留实际记录的等待、冻结、模糊和流量。解码错误即使两侧相同也须查看原始计数。
- 标准错误按指标列出可比数、变差数、退化世界数及缺测数。不同指标的退化阶段可重叠，缺测不算持平。诊断不能替代完整验收，包括 38 dB、1 秒首图、停下后 0.5 秒清晰和三秒端到端连接预算。
- 独立测试运行 `python3 -IB scripts/test_compare_first_flight_phases.py`。测试中的观测值是人工构造的边界样本。

## 已有整场实测反例

[12 场固定子集](02-visible-check.md#12-场反例) 的 `verified` → `arrival-rows`。首显 12 场全部加快，1 秒内显示从 4 场到 9 场。首图采集 PSNR 两侧均达到 38 dB，但 12 场全部下降。例如 `ms-02651` 种子 3 从 1457.848 ms 降至 298.317 ms，同时从 38.630 dB 降至 38.293 dB。

| 指标 | 可比阶段 | 退化阶段 | 涉及世界 |
| --- | ---: | ---: | ---: |
| 首显后冻结次数 | 264 | 37 | 10 |
| 最长等待 | 201 | 93 | 12 |
| 采集到显示 p95 | 198 | 123 | 12 |
| 显示 FPS | 264 | 131 | 12 |
| 发送数据报字节 | 264 | 119 | 12 |

264 阶段中 217 个至少有一项退化，115 个至少有一项缺测。上述两组有重叠。另对 `arrival-rows` 144 场单侧校验，3168 阶段中 686 个没有新显示，其中 22 个仍记录了最长等待。这些片段不能删掉，也不能把没量到的延迟填零。
