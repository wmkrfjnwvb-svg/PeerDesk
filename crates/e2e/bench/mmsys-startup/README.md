# MMSys 首图离线复核

[新工作区先看数据与回放入口](../../traces/mmsys24/README.md)。此目录保存固定世界身份、一个复现输入，一套默认 H.264 观测结果和三份独立实验输出。只用 Python 3.10 以上标准库即可复核。默认客户端没有启用这些实验。

## 从默认实测开始

[default-3820988b](observations/default-3820988b/) 是 `3820988b` 的离线实测，保留当时所有失败行。默认功能、真实软件 H.264、固定仿真时钟、Linux x86_64、release 优化。三组 CSV 与此前 `d8f70ed3` 同组运行按世界哈希、种子和阶段逐字段一致。使用它可免去重新构建旧版。它是故障对照，不能作为合格基准，也不替代仓库的 ms144。

|文件|世界 / 阶段|观测|相同结果再比较|
|---|---:|---|---|
|[wan.csv](observations/default-3820988b/wan.csv)|75 / 75|62 场未记录清晰时刻|证据不完整，退出 2|
|[office.csv](observations/default-3820988b/office.csv)|20 / 80|8 段无新图，16 个静止阶段缺清晰时刻。两项可能重叠|证据不完整，退出 2|
|[fps.csv](observations/default-3820988b/fps.csv)|35 / 35|30、60、144、240、360 fps 均为源配置|逐阶段相对值一致，退出 0。不能据此宣称均已达到请求帧率|

三组共 190 行，解码错误计数均为零。零解码错误不保证有新画面或画面清晰。使用完整套件与此目录对照时，预期整体返回 2。排查先看 `wan` 的 ms24-00098 和 `office` 的无图阶段。将来有新结果时另存，禁止用新结果覆盖这些观测。

```sh
cargo build --release --locked -p peerdesk-e2e --example desktop_metrics
python3 -I scripts/mmsys_suite.py target/ms24-measured \
  --metrics target/release/examples/desktop_metrics \
  --against crates/e2e/bench/mmsys-startup/observations/default-3820988b
```

## 最短复核

在仓库根目录执行。最后一条命令会把 75 个世界逐一重新生成，核查世界内容、三组历史观察、失败判定和容量上界，临时目录自动回收。

```sh
python3 -I scripts/test_mmsys_suite.py
python3 -I scripts/test_mmsys_observations.py
```

**复现测试通过只说明复现结果与记录一致。** 严格配对工具应保留失败。以下命令使用新的输出目录。先生成世界，再分别核查可发送字节、丢包成本和交付时间。

```sh
python3 -I scripts/mmsys_suite.py target/ms24-review
src=crates/e2e/bench/mmsys-startup/observations
out=target/ms24-review
mf="$out/wan/manifest.csv"
python3 -I scripts/mmsys_startup_budget.py "$src/wire24.csv" --arm wire24 --manifest "$mf" > "$out/budget.csv"
python3 -I scripts/mmsys_startup_loss.py "$src/wire24.csv" --arm wire24 --manifest "$mf" --budget "$out/budget.csv" > "$out/loss.csv"
python3 -I scripts/mmsys_first_envelope.py "$src/carry28.csv" --manifest "$mf" > "$out/envelope.csv"
python3 -I scripts/mmsys_startup_compare.py "$src/wire24.csv" "$src/cold24.csv" --before-arm wire24 --after-arm cold24 --manifest "$mf" > "$out/pair.csv"
```

|文件|研究对象|本次可复核结果|
|---|---|---|
|[wire24.csv](observations/wire24.csv)|[首图封装与发包代价](../../../../docs/roadmap/02-wire.md)|75 场，3 秒内清晰 34 场，全程无图 20 场|
|[cold24.csv](observations/cold24.csv)|[与 wire24 逐世界比较](../../../../docs/roadmap/00-first-compare.md)|3 秒内清晰增至 35 场，1 秒内仍为 9 场，两场指标退步。配对检查 66 场未通过，预期退出码 1|
|[carry28.csv](observations/carry28.csv)|[52,974 字节首图的传输上界](../../../../docs/roadmap/00-first-envelope.md)|分别计算 1 秒和 3 秒，共 150 行。3 秒有 52 场通过、17 场纯容量不足、1 场另受编码与传播时间限制、5 场待查|

`wire24.csv`、`cold24.csv` 分别保留原 `first-wire24.csv`、`first-cold24.csv` 字节，摘要见上表的逐世界比较文档。`carry28.csv` 为 `bounded75.csv` 的同字节副本，SHA-256 为 `c9dac59575d7bfddac174139f94bfed80d55989999201c13b512c596e89c9645`。表格仅含仿真世界和测量，不含用户会话。各份结果绑定不同算法，不能互换策略标签或用于替换旧 144 场门槛。

## 如何定位

- [worlds.csv](worlds.csv) 将仿真器 BLAKE3 短标识与 75 份原始世界的 SHA-256 绑定。[复现世界](fixtures/8786b24ac08f10d7.world)对应 ms24-01694。首图尚未交付时独立静止探测介入，相关历史实验的首次显示为 3019.009 ms。查[原实验](../../../../docs/roadmap/00-round-check.md)时使用该页指定版本。
- `mmsys_startup_budget.py` 只积分指定时间段内的理想传输量。`mmsys_startup_loss.py` 分层估算分片头、纠错和时序成本。`mmsys_first_envelope.py` 的上界用于排除固定载荷的不可达场景，不能证明真实网络一定能传完。
- 专用配对器要求 CSV 带原始 `first_flight` 标签。仓库默认 `desktop_metrics` 的输出用[通用比较器](../../../../scripts/compare_desktop_metrics.py)处理。仅仿真诊断脚本来自实验快照 `21cae3122`，按当前生成器接口适配，未把实验首图策略接入产品。

## 数据来源

Microsoft [ACM MMSys 2024 Bandwidth Estimation Challenge](https://github.com/microsoft/RL4BandwidthEstimationChallenge) 的 Azure 仿真数据，Khairy 等，[arXiv:2403.06324](https://arxiv.org/abs/2403.06324)，[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)。来源、许可和修改说明见[摘录目录](../../traces/mmsys24/README.md)和[第三方声明](../../../../THIRD_PARTY_NOTICES.md)。世界使用开发窗口最初 10 秒带宽与丢包率，名义时间步长 60 ms，合并相同段。RTT、抖动、桌面动作、编码时钟和画面指标均由 PeerDesk 仿真产生。
