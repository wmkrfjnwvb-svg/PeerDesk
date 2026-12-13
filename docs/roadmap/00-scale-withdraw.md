# H.264 升档的原片缺口与恢复窗口

**相对主线持平，冻结验收未通过。** 第三次独立实验 `b35df02`，保留[前次反例](00-scale-supply.md)。原 590 条核心测试和新增 5 条全部通过。现有世界、断言、调速器、探测、协议及静止时限均未修改。

## 两次假设与分工

1. [第一版](00-scale-evidence.md)检验独立下界能否反证受损首帧的慢 ACK。FrameCc 记录有实际发送跨度的后继原片下界，ScalePolicy 只在旧静止窗口借用它。ms-09235 / 12 的第 172 帧已实际传输，调速却在保持区间。误当作仅收到控制 ACK 后，静止恢复从 456 ms 延至 844 ms。
2. [第二版](00-scale-supply.md)检验已完成服务能否独立于调速。Network 提供本次关键帧已确认线上字节与完整本地时间窗，MediaSender 只据此给已有预算封顶。第 172 帧恢复，但 ms-09235 / 4 第 9 帧的缺片不足以产生调速样本，第 8 帧的旧下界仍被沿用，提前升档新增 8 项退化。

共同问题是将调速采纳当作传输事实的唯一更新时间。第三版由 [Network](../../crates/core/src/media/network.rs#L74) 在发送历史去重对账后记录最近一次有明确缺口的原片交网时间和帧号。仅当逐包反馈里有这片、但到达时间为空才成立。反馈未送到、未覆盖该片、无法匹配发送历史、重复报告及校验、重传、探测都不给出缺片结论。缺片只反驳旧下界继续有效，不能证明网络变窄或该帧未显示。

[MediaSender](../../crates/core/src/media.rs#L970) 在 H.264 同一份反馈触发静止判断之前撤销资格。新下界也要过同一检查，防止同批回执或迟到下界重新授予资格。按本地交网时刻排序，同刻按帧号排序。更新的独立下界仍可重建资格。旧控制 ACK 不续期，不改变关键帧耗时估计。

[新增回归](../../crates/core/src/media/tests/scale_evidence.rs#L150)覆盖小帧 2/3、乱序及同批正负证据、旧缺片、新下界、只有汇总损失和非原片缺口。前两项在修改前均误升至 1000‰，修改后保持 500‰。定向 38 项、完整核心库 595 项、核心 Clippy 及改动文件格式检查通过。

## 09235 / 4 的恢复门槛

原世界 `31dbc47f8f2e8a24`。第 9 帧在 626,917 µs 的反馈只有 2/3，及时撤销旧下界。第 11 帧保留 2,695 B 细化，避免抢发 14,675 B 关键帧。整场指纹回到 `9f84ca7b37ab14ba`。与 v1 的 trace、features、phases 和 1,765 行记录摘录逐字节相同，另与 `acdc58b` 的 530 帧逐帧表逐字节相同。

[第 6 至 117 帧测量](evidence/2026-12-13/scale-evidence/b35df02-window.csv)取自 `run_recorded` 的 `Recording::measures()`，仅保留非探测记录，按测量记录时刻列出。第 10 至 116 帧共 107 项，发送跨度均为零，其中 8 项在第 117 帧发出后才记录。6 个 `AtLeast` 里 4 个收齐，仍缺少真实发送跨度，不能从计划节奏确认独立下界。

下表把已收齐、至少三片且至少 2,000 B 的原片按整个本地时间窗重算。分子为原片线上总字节乘 8,000,000，分母为测量记录时刻减首片交网时刻。重算仅用于复盘，包含分片头和往返等待，不替代视频有效载荷、不代表显示，也不保证估计器当时取回了这条服务记录。

|帧|原片|线上 B|时间窗 µs|完整服务 bps|为何未借用|
|---|---|---:|---:|---:|---|
|10|5/5|4,838|65,428|591,551|未达 599,040|
|14|4/4|4,076|72,139|452,016|未达 599,040|
|17|6/6|6,432|72,824|706,580|下一份反馈即第 19 帧缺片|
|26|9/9|10,359|80,295|1,032,094|已经开始打字，受损首图没有动态借用资格|
|114|5/5|5,142|66,131|622,038|离本次停顿不足 500 ms，下一份反馈前已因超时重建|

第 115 帧在 7,866,588 µs 判超时。第 117 帧以 28,639 B 重出关键帧，7,967,859 µs 确认。按旧式扣去 51,000 µs 往返，完成速率 4,557,538 bps，三倍大小预计 150,813 µs。这一次静止升级才通过，7,999,920 µs 第 118 帧发出 36,650 B 关键帧。升档不应依赖超时重建。若改进回执恰好消除超时，仍须检查谁在停顿到期时重新审查可用服务。

## 与主线和冻结的逐场对照

先跑前次唯一分叉，再跑三条历史反例，四场都与主线除墙钟外逐列相同后才扩测。

|世界|哈希|本次指纹|对主线退化项|对冻结退化项|
|---|---|---|---:|---:|
|ms-09235 / 4|31dbc47f8f2e8a24|9f84ca7b37ab14ba|0|8|
|ms-09235 / 12|4470478e18e2e176|e299031495f6db1f|0|13|
|ms-02683 / 4|513f2901ec789db8|fb9d24a54c8536fe|0|16|
|ms-05729 / 11|c8699f6bd667384b|8ab2ff7826d58bb4|0|18|

[144 场完整输出](evidence/2026-12-13/scale-evidence/b35df02-ms144.csv)除 `wall_ms` 外逐列等于[主线 v1](evidence/2026-12-13/pre-fix.csv)，与[旧归档](../../crates/e2e/bench/mmsys-startup/observations/replay-4fc78650/ms144.csv)也相同。严格比较退出码 0，新增退化 0 项。相较第二版，仅 ms-09235 / 4 改变。它提前升档带来的两段改善也随之消失。

对[冻结](../../crates/e2e/bench/ms144/baseline.csv)严格比较退出码 1，退化 798 项，全部由主线继承。1,584 个静止段中，500 ms 内达标的段数为冻结 478、主线和本次各 497。[原来失守的 15 段](evidence/2026-12-13/scale-evidence/b35df02-idle.csv)仍全部失守，未新增失守。核心回归修复可单独评价，冻结验收仍未通过。

明确的代价是每个 Network 多保留一条缺口记录，每份逐包报告增加一次线性扫描。只在 H.264 升档消费。当前逻辑不保证同一时刻的未报告原片已经到达，也不能用收到的控制回执证明已显示。此次没有重跑八场静止、45 场交互或平台实机，前次实验的覆盖不计入本次验收。

## 复验

使用 `b35df02`。完整表由同一二进制先跑 1 场、再跑 3 场和其余 140 场后按世界哈希排序。下列命令也可一次跑完。配对脚本把新增等待和新增字节等逐项计入，即使其他指标改善也不抵消。对冻结预期非零。

```bash
unset PEERDESK_ESTIMATOR
export LC_ALL=C CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_TARGET_DIR="$PWD/target"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
cargo test --release --locked -p peerdesk-core --lib -- --test-threads 1
cargo --config 'profile.release.package.peerdesk-e2e.opt-level=3' build --release --locked -p peerdesk-e2e --example batch --example trace
d=$(mktemp -d)
e=docs/roadmap/evidence/2026-12-13
m=crates/e2e/bench/ms144
target/release/examples/batch --jobs 2 --out "$d/all.csv" "$m/worlds"
target/release/examples/trace "$m/worlds/31dbc47f8f2e8a24.world" "$d/seed4"
python3 -IB scripts/paired-compare.py --strict "$e/pre-fix.csv" "$d/all.csv"
python3 -IB scripts/paired-compare.py --strict "$m/baseline.csv" "$d/all.csv"
python3 -IB scripts/ms144_origins.py idle "$m/baseline.csv" "$d/all.csv" --previous "$e/pre-fix.csv"
```
