# 00　桌面集成、反馈计时和历史回放

2026-12-12，`v1-codex-desktop-round2`。这里只列明当次测量覆盖到的提交，后续手机和分辨率修订需要单独复测。

## 回归结果

|快照|检查|结果|
|---|---|---|
|`cf6c7ff`|项目覆盖率脚本|2,540 项通过，22 项跳过，0 项失败。100,850 行中 930 行未覆盖，99.08%。遵循脚本原有系统胶水排除和 E2E 分开统计的规则|
|`cf6c7ff`|144 个既有微软世界|对桌面测试包源码 `15ba745`，除墙钟外逐列完全相同。与仓库历史冻结基线对照仍有 110 场共 798 项退步|
|`cf6c7ff`|75 个微软开发世界|按此前[相同输入](00-first-compare.md)复验，默认路径与原桌面回放 CSV 逐列相同|
|`3ee9926`|默认 E2E|156 项通过，3 项失败，8 项跳过。下一提交 `cf6c7ff` 只改离线比较脚本和测试|
|`3ee9926`|显式 clear-start 的六组定向回归|11 项通过。详细局限见[首幅验证](02-clear-start.md)和[75 条行间复制回放](02-rows-replay.md)|
|`233d222`|受限 MCP 客户端子进程|[3 组通过](10-process.md)，未连接外部设备|
|`49c392f`|加入逐帧响应时间后复跑默认 E2E|157 项通过，3 项失败，8 项跳过。新增等待可加和与时间线对应测试通过|
|`49c392f`|30 个接收端压力场景|与[身份修复对照](rb-window.csv)按原脚本逐项比较，0 个场景退步，0 项退步。实验性的解码限速未合入|

## 必须继续处理的三项

* `startup_blur_gate` 的 20 Mbps、RTT 180 ms 测试。默认首图均为 16.683 dB。零额外编码耗时首幅 94.244 ms，清晰 1,170.968 ms，模糊 1,076.724 ms。慢软编首幅 206.894 ms，清晰 2,567.078 ms，模糊 2,360.184 ms。均未达到首幅已清晰、模糊期小于 500 ms 的要求。
* `ms_traces` 的 `ms-02560`。12 个种子冻结均值 0.67 次，历史值 0.17，最长等待均值 208.93 ms，历史值 174.70 ms。已有[整帧丢失分析](00-stall-audit.md)及[历史分叉定位](00-reorder-factor.md)。保持原始世界和门槛。

两次默认 E2E 均为相同三项失败。不能将无变化视作通过历史验收，不能用显式实验替代默认结果。本轮没有触发打包、部署或真机任务。

## 本地复验

```sh
bash scripts/coverage.sh --locked --no-fail-fast
cargo test --locked --release -p peerdesk-e2e --no-fail-fast
cargo test --locked --release -p peerdesk-e2e --features clear-start --no-fail-fast \
  --test verified_first_picture --test startup_blur_gate --test start_probe_permission \
  --test recorded_idle_restore --test recorded_refinement --test recorded_scene_change
cargo run --locked --release -p peerdesk-e2e --example batch -- --jobs 2 --out candidate.csv crates/e2e/bench/ms144/worlds
python3 -IB scripts/paired-compare.py --strict desktop-package.csv candidate.csv
python3 -IB scripts/paired-compare.py --strict crates/e2e/bench/ms144/baseline.csv candidate.csv
cargo run --locked --release -p peerdesk-e2e --example receiver_budget > receiver.csv
python3 -IB scripts/compare_receiver_budget.py rb-window.csv receiver.csv
```

用 `15ba745` 的同一 batch 命令生成 desktop-package.csv。接收端对照使用本目录的 rb-window.csv。默认回归、显式实验和历史比较分别运行，任何一步失败都应单独记录。
