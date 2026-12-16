# 固定的对比基准：12 条微软轨迹 × 12 个种子（144 个世界）

改了传输、码率控制、帧率调节或编码，合并之前在这批世界上跑一遍，和存下的基线逐对比较：

```bash
scripts/bench-ms144.sh
```

- `worlds/`：144 个世界文件（格式见 `crates/e2e/src/world.rs`，文件名是内容哈希）。
  - 由 `microsoft_traces` 测试导出：`PEERDESK_SEEDS=12 PEERDESK_E2E_WORLDS=<目录> cargo test --release -p peerdesk-e2e --test ms_traces microsoft_traces -- --ignored --exact`，2026-11-28。
  - 世界文件自包含：以后测试代码怎么改，这批世界都不变。
  - 内联的带宽轨迹来自 `crates/e2e/traces/`（Microsoft MMSys 2024 挑战赛仓库自带的数据，MIT / CC BY 4.0，见 `THIRD_PARTY_NOTICES.md`）。
- `baseline.csv`：在这批世界上跑出来的结果，批量运行器的 CSV 格式（`crates/e2e/examples/batch.rs`）。
  - 当前基线是 frame-v1（2026-12-05，[`docs/research/V1-framecc.md`](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/077383f8523df4b4d7b6520c90d96a3bf783c1b3/docs/research/V1-framecc.md) 3.3 和 5.1 修完的版本），汇总见
    `docs/research/data/ms144-baseline-2026-12-05.md`。
  - 世界文件 2026-12-04 按新内容哈希改了名（估计器名字从 v1 改成 frame-v1），以前的基线按旧哈希对不上，不再保留。
    frame-v1 和 classic-v1 的对比见 [`docs/research/V1-framecc.md`](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/077383f8523df4b4d7b6520c90d96a3bf783c1b3/docs/research/V1-framecc.md) 第 4 节。
  - 再以前是 #71 第 2 步修完的版本（帧率码率稳定，`docs/research/P-fps-bitrate.md` 第 10 节）。

**发布规则**
- 脚本先显示分组统计，再执行 `paired-compare.py --strict`。按每个世界、种子、指标和静止阶段判定，任何退步都失败。缺行、重复、运行错误或可用指标消失同样失败。统计量只用于分析。
- 只有正式的改进合并时才换 `baseline.csv`，提交信息里写上这次的配对比较结果。不按“看不出变差”的结果换基线，否则一连串小退步会累积。
- 换基线时同时把新的汇总存进 `docs/research/data/`，和以前的基线文件放在一起。
