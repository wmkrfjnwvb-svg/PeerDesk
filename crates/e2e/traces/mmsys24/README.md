# MMSys 2024 Azure 仿真通话摘录

Microsoft 提供的 [ACM MMSys 2024 Bandwidth Estimation Challenge](https://github.com/microsoft/RL4BandwidthEstimationChallenge)
[仿真数据集](https://dnschallengepublic.blob.core.windows.net/bwechallenge-2023/emulated_dataset/)，
Khairy 等，[arXiv:2403.06324](https://arxiv.org/abs/2403.06324)，
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)。修改和授权说明见 [第三方声明](../../../../THIRD_PARTY_NOTICES.md)。
使用摘录时须保留署名、来源、许可和修改说明。

## 新工作区从这里开始

在仓库根目录运行。**日常回归只需仓库中的文件。** 生成场景需要 Python 3.10 或更新版本的标准库。真实 H.264 回放另需仓库的 Rust 构建环境。避免复用输出目录，所有示例都创建新目录。

```sh
# Generate inputs only. This does not build or measure the application.
python3 -I scripts/mmsys_suite.py target/ms24-inputs

# Measure the current revision. Use the actual executable path if CARGO_TARGET_DIR is set.
cargo build --release --locked -p peerdesk-e2e --example desktop_metrics
python3 -I scripts/mmsys_suite.py target/ms24-before --metrics target/release/examples/desktop_metrics

# After a change, rebuild the executable and compare against the saved revision.
cargo build --release --locked -p peerdesk-e2e --example desktop_metrics
python3 -I scripts/mmsys_suite.py target/ms24-after --metrics target/release/examples/desktop_metrics --against target/ms24-before
```

[一键脚本](../../../../scripts/mmsys_suite.py)按原来三组场景的世界文件和清单核对 SHA-256，再运行编解码器。每组每个阶段保留一行。输出目录的 `wan/`、`office/`、`fps/` 保存世界和清单，测量后同级生成 `wan.csv`、`office.csv`、`fps.csv`。

|组别|世界数 / 阶段数|来源与负载|
|---|---:|---|
|wan|75 / 75|75 段配对真值，1440×900、30 fps、180 ms 往返，静止 10 秒，模拟编码中位耗时 150 ms|
|office|20 / 80|四段配对真值和一段合成组合，30 或 60 fps，50 或 180 ms 往返，静止、打字、滚动、拖动共 16 秒|
|fps|35 / 35|两段配对真值和五档合成容量，30、60、144、240、360 fps，运动 4 秒。20 至 1000 Mbps 为压力输入|

只有传入 `--against` 才做验收。比较退出码 0 表示三组通过，1 表示指标退步或违反绝对门槛，2 表示缺测、输入不匹配或执行错误。三组分别输出，不因第一组失败而略过后续比较。缺失清晰时刻或零显示不填零。启动组保留现有更严格的 1 秒、38 dB、首显即清晰及模糊少于 500 ms 的检查。显示时效和屏幕实际呈现需另验。**不得替换旧 144 场冻结基准**。详见[研究和对照](../../../../docs/roadmap/00-network.md)。

## 已有回放和故障样本

无需重跑旧版本即可对比。[默认 H.264 的 190 行实测、三组首图实验与诊断步骤](../../bench/mmsys-startup/README.md)保留了失败行。只用 Python 执行 `python3 -I scripts/test_mmsys_observations.py` 可重算固定世界的预算、传输上界和退步判定。默认实测中有缺失清晰时刻和无图阶段，严格比较应报告证据不足，不能算通过。

## 扩展开发集

[holdout](holdout/) 是 1,982 通留出通话（2027-01-02 打包），**只当验证集**，规则见 [划分说明](../SPLIT.md)。

默认 `cases.csv` 和 `links.csv` 含 75 个代表窗口。[dev](dev/) 另含全部 6,716 通开发样本各一个 40.02 秒名义窗口，包括这 75 个窗口。两个压缩表合计约 3.54 MiB。可以直接读取，无需解压或安装 NumPy。按 `cases.csv.gz` 的 `case`、`kind` 和 `band` 选择小批次，生成器保留规模保护。相同网络形状可能对应多通样本，不能把 6,716 当作独立链路数。

```sh
# List a batch of capacity drops.
python3 -I -c 'import csv,gzip; f=gzip.open("crates/e2e/traces/mmsys24/dev/cases.csv.gz","rt"); print(",".join([r["case"] for r in csv.DictReader(f) if r["kind"]=="drop4"][:10]))'
# Generate selected calls straight from CSV.gz.
python3 -I scripts/mmsys_worlds.py --catalog crates/e2e/traces/mmsys24/dev --out target/ms24-extra --cases ms24-00000,ms24-00098 --workload office --seconds 4
# Check frozen input identities and failure handling.
python3 -I scripts/test_mmsys_suite.py
```

`dev/cases.csv.gz` 有 6,716 行元数据，`dev/links.csv.gz` 有 764,377 行链路变化，均不计表头。测试锁定解压后的 SHA-256。保留 1,982 通独立留出和 707 通与旧样本同组的记录在开发包之外。原始 ZIP、完整通话、私有索引和用户日志均未提交。

## 输入与单位

三块原始数据分别有 4,000、4,000 和 1,405 通。原始 JSON 的 SHA-256 唯一，预览包重复的 15 通不再计入。
共 19,504,074 对值，其中 3,658 通末尾有 4,705 对共同缺失，去掉后保留 19,499,369 对。
中间空洞、单边缺失、非法容量或丢包率会报错。每一步只有仿真器给出的容量和丢包率真值。
原记录没有逐步时间戳。沿用旧实验的[名义 60 毫秒间隔](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/077383f8523df4b4d7b6520c90d96a3bf783c1b3/docs/research/Q-redesign/data-m0-ms24.md)，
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

## 分区与从原始包重建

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
  --out /tmp/dev-catalog --dev-windows /tmp/dev-windows --index /tmp/private-index.csv
cmp /tmp/dev-catalog/cases.csv crates/e2e/traces/mmsys24/cases.csv
cmp /tmp/dev-catalog/links.csv crates/e2e/traces/mmsys24/links.csv
python3 -I scripts/test_mmsys_catalog.py
```

输出目录必须不存在。可传 `--ids 00098,02523` 取指定分区的其他窗口。
算法冻结后再用 `--split holdout` 生成独立验收窗口（整个留出分区已打包在 [holdout](holdout/)，用
`scripts/pack_mmsys_holdout.py` 生成）。原包和私有索引不随代码分发。

## 可选启动集 start400

[选样清单](start400.csv)直接引用本目录的开发集，署名、来源及 CC BY 4.0 同页首。原 75 个窗口仍在前 75 行，新增 325 个。清单记录选样变换，容量与丢包保持原配对。输出到新目录。

```sh
# Python 3.10+ standard library, from the repository root
python3 -I scripts/mmsys_start400.py target/start400
python3 -I scripts/test_mmsys_start400.py
# Only to reselect from all 6,716 development windows (requires NumPy)
python3 -I scripts/select_mmsys_start400.py target/reselected.csv
cmp target/reselected.csv crates/e2e/traces/mmsys24/start400.csv
```

与默认 WAN 同为 1440×900、30 fps、静止 10 秒、RTT 180 ms、模拟软编中位 150 ms。生成器校验 400 个世界与清单的整体摘要，测试另核对原 75 场的冻结摘要。生成只准备输入。400 场包含原 75 场，合计时不可重复累加。旧 144 场与默认三组 130 场保留原门槛。

|前 10 秒的实际类型|开发集去重|原 75|扩展到 400|
|---|---:|---:|---:|
|恒定无损 flat|456|9|48|
|容量变化 vary|1,072|29|160|
|有丢包且未完全中断 loss|2,456|34|160|
|出现 100% 丢包 outage|32|3|32|

以截取前 10 秒后的整数变化序列去重，共 4,016 种。相同序列优先保留默认样本，再取编号靠前的记录。完全中断组全选，其他组先尽可能增加首秒与前 500 ms 的差异，再选取组内距离已选集合最远的样本。容量取对数、丢包率开平方，比较分位数、起始值、分段均值和约一秒的变化量。复建使用 NumPy 2.3.5。

`first10s_category` 只描述回放的 10 秒，`call_kind` 和 `band` 依据原通话。前 500 ms、1 秒、10 秒的不同输入分别为 393、395、400 种。差异按采样值精确比较，不保证统计独立或性能提升。`window_sha256` 是前 10 秒有序整数三元组序列按 Python tuple 字符串格式生成的 ASCII SHA-256。保留 1,982 通留出集与 707 通旧样本同组记录在开发包之外。
