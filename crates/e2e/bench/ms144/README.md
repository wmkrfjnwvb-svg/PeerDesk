# 微软 144 场固定回放

## v1-codex 开发基准

2026-12-16 起以 `v1-codex` 的 [`3c473c83`](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/3c473c839cae27c7aa4efca83298c8dd20821803) 为起点。`v1` 已快进到此版本。新改动先与改动前的 `v1-codex` 同配置结果逐项比较。现用[已核验的 144 场结果](../../../../docs/roadmap/evidence/2026-12-15/05729/cost/paired/results.csv)，运行版本为 `5b67273`，到 `3c473c83` 只有测试和文档改动。见[构建参数](../../../../docs/roadmap/evidence/2026-12-15/05729/cost/paired/options)和[逐场记录](../../../../docs/roadmap/00-h264-service-budget.md#2026-12-16--十场回归修复与同版全量)。

先读已有归档，单场改善且无退步后再扩大。下面是需要全量复验时的命令，在仓库根目录用 Bash 执行。用独立构建目录，保留每场的日志。

```bash
set -eu
ref=docs/roadmap/evidence/2026-12-15/05729/cost/paired
mkdir -p target-history
out=$(mktemp -d "$PWD/target-history/ms144-codex.XXXXXXXX")
git describe --always --dirty --abbrev=40 > "$out/revision"
flags=h264-link-service,h264-batch-confidence,h264-stationary-band
export CARGO_TARGET_DIR="$out/build"
cargo build --locked --release -p peerdesk-e2e --features "$flags" --example batch
batch="$CARGO_TARGET_DIR/release/examples/batch"
git hash-object "$batch" > "$out/batch.hash"
printf '%s --temporal\n' "$flags" > "$out/options"
cmp "$ref/options" "$out/options"
"$batch" --temporal --archive "$out/traces" --jobs "${JOBS:-4}" \
  --out "$out/now.csv" crates/e2e/bench/ms144/worlds
python3 -I scripts/paired-compare.py "$ref/results.csv" "$out/now.csv" --strict
```

## 历史对照与数据范围

- [历史冻结表](baseline.csv)收录于 `93aaefc`，早于两条分支的分叉点 `63331270`。用同一份候选结果另跑 `python3 -I scripts/paired-compare.py crates/e2e/bench/ms144/baseline.csv "$out/now.csv" --strict`。开发基准对该表有 978 项改善、108 场共 768 项退步。两个对照分别报告。
- `scripts/bench-ms144.sh` 与完整 CI 中的固定世界检查沿用默认构建和历史冻结表。它们没有启用上面的 H.264 参数。单换 CSV 路径会混用配置。
- 从 `93aaefc` 到 `3c473c83`，144 份输入完全一致，均为 12 条微软轨迹各 12 个种子。[微软扩展集](../../traces/mmsys24/README.md)和[4G、5G、Starlink 等实测数据](../../traces/measurements/README.md)单列，未计入这 144 场。

## 输入与历史版本

- `worlds/`：144 个世界文件（格式见 `crates/e2e/src/world.rs`，文件名是内容哈希）。
  - 由 `microsoft_traces` 测试导出：`PEERDESK_SEEDS=12 PEERDESK_E2E_WORLDS=<目录> cargo test --release -p peerdesk-e2e --test ms_traces microsoft_traces -- --ignored --exact`，2026-11-28。
  - 世界文件自包含：以后测试代码怎么改，这批世界都不变。
  - 内联的带宽轨迹来自 `crates/e2e/traces/`（Microsoft MMSys 2024 挑战赛仓库自带的数据，MIT / CC BY 4.0，见 `THIRD_PARTY_NOTICES.md`）。
- `baseline.csv`：在这批世界上跑出来的结果，批量运行器的 CSV 格式（`crates/e2e/examples/batch.rs`）。
  - 历史冻结版本是 frame-v1（2026-12-05，[`docs/research/V1-framecc.md`](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/077383f8523df4b4d7b6520c90d96a3bf783c1b3/docs/research/V1-framecc.md) 3.3 和 5.1 修完的版本），汇总见
    `docs/research/data/ms144-baseline-2026-12-05.md`。
  - 世界文件 2026-12-04 按新内容哈希改了名（估计器名字从 v1 改成 frame-v1），以前的基线按旧哈希对不上，不再保留。
    frame-v1 和 classic-v1 的对比见 [`docs/research/V1-framecc.md`](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/077383f8523df4b4d7b6520c90d96a3bf783c1b3/docs/research/V1-framecc.md) 第 4 节。
  - 再以前是 #71 第 2 步修完的版本（帧率码率稳定，`docs/research/P-fps-bitrate.md` 第 10 节）。

**发布规则**
- 脚本先显示分组统计，再执行 `paired-compare.py --strict`。按每个世界、种子、指标和静止阶段判定，任何退步都失败。缺行、重复、运行错误或可用指标消失同样失败。统计量只用于分析。
- 只有正式的改进合并时才换 `baseline.csv`，提交信息里写上这次的配对比较结果。不按“看不出变差”的结果换基线，否则一连串小退步会累积。
- 换基线时同时把新的汇总存进 `docs/research/data/`，和以前的基线文件放在一起。
