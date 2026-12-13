# 02　首次实际显示的配对检查

代码在 `v1-codex-visible-check` 的 `5dceae6`。首图分支 `v1-codex-first-train` 的 `331a7ff` 还识别两种按握手往返调整上界的实验组。请在对应代码分支运行。

第一张解码图和采集原稿很像，用户仍可能看到旧画面。用 `desktop_metrics --first-visible` 导出整场运行中的**首次实际呈现**，分别与采集原稿（`capture_psnr`）和呈现瞬间的源桌面（`current_psnr`）比较。二者都是亮度 PSNR，单位 dB。计时从仿真媒体会话开始，单位微秒。

## 复跑

`metrics_before`、`metrics_after` 指向两版真实 H.264 的 `desktop_metrics` 可执行文件。记录各自的提交、编译特性、命令和原始 CSV，表内标签无法证明二进制来源。先固定输入目录，再导出两侧。

```sh
worlds=crates/e2e/bench/ms144/worlds
"$metrics_before" --first-flight=arrival-rows --first-visible "$worlds"/*.world > before.csv
"$metrics_after" --first-flight=short-rows --first-visible "$worlds"/*.world > after.csv
python3 scripts/compare_first_visible.py before.csv after.csv --worlds "$worlds" \
  --before-arm arrival-rows --after-arm short-rows > pairs.csv
```

- 仅支持冻结的 ms144 原件或预先选定的子集。目录顶层全部 `.world` 都要在两侧各出现一次。脚本按哈希排序，用 SHA-256 锁定仓库 144 份原件及其 16 位 BLAKE3 名称，再逐字节核对所选文件。名称、种子、编码和尺寸与原件核对，前三项也与冻结的 `baseline.csv` 核对。不同种子可以同名。子集结果只覆盖该子集。
- 两侧分别声明 `first_flight`。整场未指定实验时填 `unlabelled`，此时必须没有标签列。必须保留 `fluid-` 前缀，两侧序列化模型要一致。未知组、混组、混入桌面档位或其他列都拒绝。
- 快速排查时，两侧导出都改用 `--until-first`，比较命令加 `--prefix`。只接受明确的实验标签、`prefix_bad=0` 和 `until_us=displayed_us`，禁用 `verified` 和 `fluid-`。整场只接受 `session_bad=0`。输入缺测、非有限、越界、重复、时序矛盾或混用两种格式，退出 2 且不输出结果行。
- 标准输出为逐世界 CSV，标准错误汇总计数。整场首图子项通过退出 0，退化或未达标退出 1。有效前缀诊断始终标为 `prefix-only`，退出 3，即使所有首图都清晰。标准库测试用 `python3 -IB scripts/test_compare_first_visible.py`。

## 判定和边界

每个世界的 `displayed_us` 不得增加，两项 PSNR 分别不得下降。保留 CSV 小数精度，任何改善都不能抵消退步。候选首显还要 ≤1,000,000 µs、两项均 ≥38 dB。源帧时钟按冻结世界的阶段和 `crates/e2e/src/content.rs` 的变化节奏校验。若最近变化晚于采集，单列 `stale`，即使分数高也需复核，不计为已证实清晰。若期间没有变化，两项 PSNR 应相等。

`below_36` 单列首眼对当时桌面低于 36 dB 的次数，`timeout_3s` 单列媒体首显超过 3 秒的次数。两者不能放宽 38 dB 和 1 秒。媒体计时未覆盖连接前置步骤和真机上屏，无法证明三秒端到端连接预算。开场 500 ms 内首显且清晰的 `clear_500ms` 只用于观察。停止变化后 0.5 秒内变清晰、首图后模糊期严格小于 500 ms、后续冻结、延迟和流量，仍须另跑完整分段与会话验收，包括 `compare_desktop_metrics.py --startup`。

## 12 场反例

已有整场 CSV 中，`arrival-rows` 对 `short-rows` 的 12 个配对，按上述规则退出 1。候选 1 秒内清晰从 9 场升到 10 场，但 8 场更慢，采集 PSNR 退化 0 场，显示时 PSNR 退化 1 场（与变慢重叠），合计 8 场退化，计入绝对门槛共 9 场失败。过时图 3 → 2，低于 36 dB 均为 1，超过三秒均为 0，500 ms 内清晰 8 → 6。

- `be41a23f6db8ff4c` 首显 248005 → 1555395 µs，采集均为 38.293 dB，显示时降到 37.076 dB。
- `513f2901ec789db8` 候选首显 1911700 µs，采集为 38.296 dB，此时桌面已在 1866648 µs 变化，显示时只有 35.919 dB。

这 12 场取自以下世界，作反例用，不能代替 144 场。文中分数仅为展示而取三位小数。

```text
0c08ea6101346153 0c59f54295a50112 1c95e5a1357d917a 513f2901ec789db8
54d5203c42a40b41 60ca8e78bef7be5b 6c5ad5f1d546b434 7b5da10293baba4e
be41a23f6db8ff4c bf7a957f4eb20dba c8699f6bd667384b fb28efb80592d422
```
