# MMSys 2024 Azure 仿真通话摘录

Microsoft 提供的 [ACM MMSys 2024 Bandwidth Estimation Challenge](https://github.com/microsoft/RL4BandwidthEstimationChallenge)
[仿真数据集](https://dnschallengepublic.blob.core.windows.net/bwechallenge-2023/emulated_dataset/)，
Khairy 等，[arXiv:2403.06324](https://arxiv.org/abs/2403.06324)，
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)。修改和授权说明见 [第三方声明](../../../../THIRD_PARTY_NOTICES.md)。
使用摘录时须保留署名、来源、许可和修改说明。

## 输入与单位

三块原始数据分别有 4,000、4,000 和 1,405 通。原始 JSON 的 SHA-256 唯一，预览包重复的 15 通不再计入。
共 19,504,074 对值，其中 3,658 通末尾有 4,705 对共同缺失，去掉后保留 19,499,369 对。
中间空洞、单边缺失、非法容量或丢包率会报错。每一步只有仿真器给出的容量和丢包率真值。
原记录没有逐步时间戳。沿用旧实验的[名义 60 毫秒间隔](../../../../docs/research/Q-redesign/data-m0-ms24.md)，
折合约 325 小时。不能推断原始 RTT、抖动、用户地域、终端帧率或编码耗时。

- `links.csv` 的 `at_ms` 从窗口起点算，首行为零。容量四舍六入五取偶到整数 bps，丢包百分数乘 10 按同一规则取整为千分比。
  相邻相同的值合并，变化的瞬间起使用新值。每窗 667 步，名义 40.02 秒。禁止插值、补造 RTT 或重复尾部来延长窗口。
- `cases.csv` 的 `start_step` 和 `event_step` 从**原通话**零起计。
  事件相对时刻为 `(event_step - start_step) * 60` 毫秒。预留 100 步前导，触及通话边界就整体平移。
  中位容量、平均及峰值丢包率和升降倍数按取整后的**全通话**计算，不代表窗口内每一时刻。
  原文件为对应 `call_id` 加 `.json`，`source_sha256` 对应解压后的原始字节。
- 升降幅度是前后两个相邻 34 步窗口的平均容量之比。起点选最强的升幅或降幅，
  `drift` 小于 2 倍，后缀 2、4、10 表示至少达到该倍数，按最高适用档分类。
  `stable` 表示恒定无损。丢包取峰值附近，`outage` 曾达到 100%，其余按非零步占比是否达到 90%
  区分持续与间歇，再按平均百分比分档，`lt5` 表示低于 5% 且未进入更低档。
- 以原通话中位容量分九档，分界为 100、250、500 kbps 和 1、2、4、6、8 Mbps，左闭右开。
  每个非空的带宽与类型组合按平均损失、最大变化倍数、中位容量和编号排序取中间一通，
  另取最大升降、最高平均损失、最高和最低容量及完全丢包时间最长的通话，按 ID 去重。
  75 个开发窗口覆盖 18 类、9 个带宽档。分层样本不能用于估计用户中遇到故障的比例。

## 隔离和复现

取整后只比较变化序列，忽略末尾恒定值持续时间，有 5,219 种。原 24 通整段变化逐点吻合。
相同整段序列或相同截窗通过传递关系分组。与旧 24 通同组的 707 通标为 legacy。
剩下的按组内最小的完整序列 SHA-256 对 5 取模，余数为零的 1,982 通留作 holdout，其余 6,716 通为 dev。
相似但不相同的仿真条件可能来自同一生成器，不能宣称满足统计独立性。调参只用 dev。
保留原有 12 条短轨迹、24 条完整轨迹和 144 个固定世界及其门槛。

从仓库根目录运行，Python 3.10+，目录生成器依赖 NumPy。已有本目录时可直接回放，无需原始包。
脚本核对完整数据集的原始摘要、量化后序列与长度的联合摘要。压缩方式变化不会改变选样。

```sh
python3 -I scripts/pack_mmsys.py /data/emulated_dataset
python3 -I scripts/mmsys_catalog.py /data/emulated_dataset/mmsys-export/mmsys-part-001.zip \
  --out /tmp/dev-catalog --index /tmp/private-index.csv
cmp /tmp/dev-catalog/cases.csv crates/e2e/traces/mmsys24/cases.csv
cmp /tmp/dev-catalog/links.csv crates/e2e/traces/mmsys24/links.csv
python3 -I scripts/test_mmsys_catalog.py
```

输出目录必须不存在。可传 `--ids 00098,02523` 取指定分区的其他窗口。
算法冻结后再用 `--split holdout` 生成独立验收窗口。原包、私有索引和留出集不随代码分发。
