# H.264 重传生命周期与资源预算的复核数据

[阶段结论与未过项](../../../00-h264-recovery-budget.md) · [回放配置、来源与许可](../../../../research/data/survey-2026-12-16/README.md) · [固定 144 场说明](../../../../../crates/e2e/bench/ms144/README.md)

## 先核对版本

原工作树 `684edfb0`。软件 OpenH264，Linux x86-64，Rust 1.97.0。产品代码为 `8af2d673`，随后 `bf713126` 只在测试模块内补充两个等号边界。下表的散列用 `git hash-object` 计算，用于识别本次运行的二进制文件。切换编译环境后仍须以同一输入的逐场对照为准。

|回放|改前|本次|
|---|---|---|
|三项控制开关及同源模式|沿用 `5b67273`，`df0ca275f1bff9453ee5527da06cab93ae0edffa`|`8af2d673`，`e705fdd062b8826905c43dfcd92380dbfd87eaa6`|
|默认 batch|`b4fd652f4ed8bfe0cef80bca9104467dcc3663e5`|`bf713126`，`165fe0a4f44fa015c4da04672885c9c1f68ea51e`|
|默认 desktop_metrics|`54fd11babc984a00a757e9cc1295c7bc4c45b27c`|`bf713126`，`23a1568515ac403b0e98f35d6d04fa3ed6d8b12f`|

## 只读检查

在仓库根目录运行。第一条对两种配置各自配对改动前后的固定 144 场，并核对扩展组。后两条单独检查早期 `93aaefc` 的冻结表，目前仍会返回失败。没有修改基准、剔除样本或放宽阈值。

~~~bash
d=docs/roadmap/evidence/2026-12-16/adaptive
python3 -I "$d/check.py"
python3 -I scripts/paired-compare.py crates/e2e/bench/ms144/baseline.csv "$d/ms144.csv" --strict
python3 -I scripts/paired-compare.py crates/e2e/bench/ms144/baseline.csv "$d/default/ms144.csv" --strict
~~~

计数单位为每个输入、种子、指标或阶段，严格方向来自 [paired-compare.py](../../../../../scripts/paired-compare.py)。`wall_ms` 是机器运行耗时。检查同时列出指纹变化和原脚本未计分的研究列，包括相邻显示间隔，不能以严格项持平推断所有列都持平。无图及缺失值仍按原表保留。

## 文件

- [ms144.csv](ms144.csv) 只与[开发组原始结果](../../2026-12-15/05729/cost/paired/results.csv)配对。启用了 `h264-link-service,h264-batch-confidence,h264-stationary-band` 和 `--temporal`。本次扩展组也用这个构建。
- [default/ms144-before.csv](default/ms144-before.csv) 与 [default/ms144.csv](default/ms144.csv) 是未启用上述开关的两个实际构建分别测得。两版与早期冻结表的差距相同。
- [默认 130 场](default/)另用 `scripts/mmsys_suite.py --metrics` 生成。改前和改后的 [wan](default/wan.csv)、[office](default/office.csv)、[fps](default/fps.csv) 文件逐字节相同，各保留一份。共 190 行，办公每场有四个阶段。[原比较输出](default/compare.txt)只把绝对路径改成 before 和 after。启动 62 行、办公 20 行因缺测或没有有效显示未能比较，退出码为 2。只有运动组相对检查通过。
- 各扩展目录的 `results.csv.gz` 按[原统计程序](../../../../research/data/survey-2026-12-16/survey.py)从新测的逐场日志重建。只为有变化的组另存 `shown.csv.gz`。其余显示事件表与[上轮归档](../../../../research/data/survey-2026-12-16/)解压内容相同。`matrix` 含单独运行的 4K360 和四个先行复核样本，每个世界仅计一次。
- [rdp](rdp/) 是按接入条件运行 PeerDesk 的三场办公仿真。[retries.csv](rdp/retries.csv) 逐包列明每一份实际发出的重传，`before`、`after` 分列。1080p 两端时间线另存 `before-*.csv.gz` 和 `after-*.csv.gz`。先看反馈 6、原包 46 及后续交网包 89。网络实际到达和仿真显示时间只供复核，不能传入控制器。

## 来源

微软容量和丢包轨迹沿用 Microsoft MMSys 2024 Bandwidth Estimation Challenge，Khairy 等，[arXiv:2403.06324](https://arxiv.org/abs/2403.06324)，[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)。其他测量的作者、DOI、许可和派生方法见[来源清单](../../../../../crates/e2e/traces/measurements/README.md)。布里斯班的合成实验单独放在 [by-sa](by-sa/NOTICE.md)，沿用 CC BY-SA 4.0。回放指标与结论由本项目计算。

[测量表校验值](measurements.csv) 记录本轮各组重建的结果表与显示事件表的行数及解压后 SHA-256。每组的行数均不含表头。云端工作区重连时，额外微软启动输入的第 3 批有 7 份结果完整。保留已完成样本，用同一构建补齐其余 445 份，按世界哈希合并并对整批严格复核。
