# 2026-12-17 自适应决策分支的固定 144 场

本次输入是 [f4c8f784](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/f4c8f784da05438533c247aa2f9e576cf75fe93f)。在同一份无改动源码上构建后单独保留了批处理程序。源提交、可执行文件的 Git 对象摘要和功能配置分别见 [head](head)、[batch.hash](batch.hash) 与 [options](options)。[逐场结果](now.csv)保留了本机耗时。并行任务会影响这个字段，不用它评价用户体验。

在仓库根目录执行以下命令可核对存档，不需要重新编码。

~~~sh
python3 -I docs/roadmap/evidence/2026-12-17/ms144/check.py
~~~

复跑时在单独工作区取上述提交。用锁定工具链，启用 `h264-link-service,h264-batch-confidence,h264-stationary-band` 并加 `--temporal`。真实软件编解码配合仿真时钟。首先对照 ms-05729 种子 4 所在的一组，随后按每组 12 个世界、4 个工作线程执行。每组先核对世界集合，再按仓库[严格比较](../../../../../scripts/paired-compare.py)逐项检查，出现退步就停。

~~~sh
cargo build --locked --release -p peerdesk-e2e --example batch \
  --features h264-link-service,h264-batch-confidence,h264-stationary-band
out=$(mktemp -d)
"${CARGO_TARGET_DIR:-target}/release/examples/batch" --temporal --jobs 4 \
  --archive "$out/traces" --out "$out/now.csv" crates/e2e/bench/ms144/worlds/*.world
python3 scripts/paired-compare.py docs/roadmap/evidence/2026-12-17/ms144/now.csv "$out/now.csv" --strict
~~~

|同一组世界的对照|改善项|退步项|退步场次|
|---|---:|---:|---:|
|12 月 15 日开发基准|0|0|0|
|12 月 16 日开发基准|0|0|0|
|早期冻结表|978|768|108|

两份开发基准与本次的 144 个指纹、所有非墙钟字段均相同。早期冻结表的 768 项是历史差距，按每个世界的每个指标及各阶段分别统计。计数并不表示有 768 个独立缺陷。

本批确认了既有微软轨迹在该配置下没有新增退步。它不覆盖所有扩展网络、桌面切换的真实 CPU 忙时、硬件驱动和显示器，也不包含该提交之后的试验。
