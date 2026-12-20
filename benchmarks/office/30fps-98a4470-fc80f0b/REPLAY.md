# 再查这批数据

## 不编译也能重算

日常先看 [README](README.md)、[逐动作表](results/actions.csv)、[同源差异](results/paired.csv) 和 [切窗时间线](results/switches.csv)。如果只需要查一帧，按 `suite`、`world`、`version` 定位。仓库根目录用 Python 3.10+ 标准库即可。

**最短校验命令**　已取得完整归档时，在仓库根目录执行下列命令。默认仅核对 SHA-256、场景对应和分片索引。加 `--rebuild` 会在临时目录里从原始日志重建六张表并逐字节比对，需约 1 GB 空闲空间。另加 `--network` 会轮流检查全部逐函数 CSV，需安装 `zstd`。三种用法均不会运行仿真、调用编解码器或更改归档。

```bash
python3 -IB benchmarks/office/30fps-98a4470-fc80f0b/verify.py
```

如需保留复算的文件，可逐步执行以下命令。

```bash
set -eu
d=benchmarks/office/30fps-98a4470-fc80f0b
scratch=$(mktemp -d)
(cd "$d" && sha256sum -c --quiet SHA256SUMS)
python3 -IB "$d/test_readout.py"
python3 -IB "$d/archive.py" restore "$d/logs" "$scratch/raw"
python3 -IB "$d/readout.py" "$scratch/raw" "$scratch/rebuilt"
python3 -IB "$d/cadence.py" "$scratch/raw" "$scratch/rebuilt"
for t in actions paired sessions switches summary cadence; do
    cmp "$scratch/rebuilt/$t.csv" "$d/results/$t.csv"
done
```

## 只查一场

以不限速、零虚拟编解码耗时的切窗为例。`logs/ideal.index.csv` 中的 `pack` 指向 `ideal-01.tar.xz`，逐函数表另在 `network/ideal.csv` 的 `ideal-02.tar.zst`。已有仓库代码、分析工具与对应索引时，每层只需该分片。下列命令只展开这一个世界的两个版本。

```bash
d=benchmarks/office/30fps-98a4470-fc80f0b
scratch=$(mktemp -d)
python3 -IB "$d/archive.py" restore "$d/logs" "$scratch/small" --suite ideal --world 909b625246418fb9
python3 -IB "$d/readout.py" "$scratch/small" "$scratch/one" --partial
cat "$scratch/one/switches.csv"
```

查 `current/ideal/909b625246418fb9/frames.csv` 中第 142 帧，再查同目录 `pacing.csv` 中 `frame=142` 且 `kind=original` 的记录。去掉 `--world` 及其编号能还原整组。`--partial` 只统计两边均完整的世界，不能拿局部结果代表全量。

## 每次运行保留了什么

`logs/*.runs.csv` 是按两个版本、世界哈希整理的批量输出，含仿真指纹和实际墙钟耗时。每个归档分片包含至多 24 对世界，每版每场 13 个文件。两版字节完全相同的文件只存一份。使用 `archive.py` 恢复，两份路径各自按 SHA-256 验证。`*.index.csv` 记录全部逻辑路径与实际归档位置。不要直接用 tar 解压替代恢复工具。

- `opportunities.csv`、`frames.csv`、`freshness.csv`、`phases.txt` 和 `result.csv` 覆盖源变化、决策、预算、质量、时间与整体指标。
- `pacing.csv`、`arrivals.csv`、`feedback.csv`、`measures.csv`、`features.csv` 覆盖实际仿真交网、接收、回报、速率估计和控制特征。
- `trace.txt`、`debug.csv`、`encode.log` 保存运行追踪。每个 `logs/*.tar.xz` 使用 XZ 9 极限压缩，最多 24 对世界独立成片。逐函数网络记录另存于 `network/`，日常复算六张表无需解压该层。
- `inputs/` 记录世界文件摘要和接入场景索引。数据只来自合成桌面和仓库自带研究轨迹。未包含用户屏幕、设备映射、真实连接原文或可执行文件。来源及修改授权见[第三方声明](../../../THIRD_PARTY_NOTICES.md)、[微软轨迹说明](../../../crates/e2e/traces/mmsys24/README.md)和[固定基准说明](../../../crates/e2e/bench/ms144/README.md)。微软 MMSys 2024 Challenge 数据由 Microsoft 提供，按 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) 授权，依仓库脚本合成办公场景并统计。
- 本轮每一组都来自同次仿真输出。工具编译、历史实验和双端真实测试不能混记。两版单独编译，两份二进制哈希见 [构建记录](BUILD.md)。

## 逐函数记录单独按需还原

每次运行的 `network.csv` 全文都保留，包含原始 `elapsed_ns` 墙钟列。先按世界将固定重复前缀、可重建步号和墙钟差分移出主体，两个版本的主体仅在 SHA-256 一致时共用，无法分列的原文原样存储。按每片最多 6 对世界使用 Zstandard 18 级、长距离匹配压缩。每片都是独立归档，不能把这些分片串联后解压。`network/*.csv` 给出每场对应的分片及原 CSV 字节数与 SHA-256。`logs/*.local-hashes.csv` 留下运行器原始 gzip 容器的大小和指纹，复核以容器解压后的 CSV 为准。还原会逐字节校验 CSV 的哈希，保留内容但不追求复原原 gzip 封装。

运行下面任意一项，需要已安装的 `zstd` 命令。只查某一场时读取其所在的单片，即使没有其他分片也可以工作。不要把校验耗时计入产品速度。

```bash
# 只还原指定世界的双版本记录。输出在目标目录下的 版本/组/世界/network.csv
python3 -IB "$d/network.py" restore "$d/network" "$scratch/functions" --suite ideal --world 909b625246418fb9
# 校验全部逐函数日志，不将展开后的文件写到磁盘
python3 -IB "$d/network.py" verify "$d/network"
```

## 口径

1. `sessions.csv` 为每次仿真的整场统计。冻结、模糊时长、首图和最长等待沿用原工具定义。整场 `sent_mbps` 按发送字节乘 8 除以仿真秒数及 1,000,000 计算，含静止期。目标码率、链路容量、帧载荷和线上字节是四种量。`rate_p50_kbps` 和 `rate_p5_kbps` 按反馈条数统计。查时间加权的控制速率用 `logs/*.runs.csv` 中的 `rate_time_p50_kbps`、`rate_time_p5_kbps`。同一行的 `window_bytes` 给出每两秒实际发出字节，末窗可能不足两秒。定义见 [batch.rs](../../../crates/e2e/examples/batch.rs#L23-L24)。`wall_ms` 受并行任务和 CPU 配额影响，不解释为产品速度。
2. `actions.csv` 单列连续滚动与拖动。按 `opportunities.csv` 还原源状态，校验每阶段末的源计数。采用仓库 [motion.py](../../../scripts/office-replay/motion.py) 的 60 Hz 刷新投影与精确滑窗。仿真 `shown_us` 不是物理实显。每次刷新只取最新完成帧，按源序列递增去重。源变化和首次显示都在阶段内才算新帧。末尾才发出的图可能跨段显示，所以须同时看响应和未覆盖数。源采样周期为整数微秒，30.0003 一类结果仅是截断。
3. `new_fps` 与 `timely_fps` 为 16 个刷新相位等权平均，后者另要求首次显示在源变化 100 ms 内。`min_1s`、`max_1s`、`worst_gap_ms` 取全部相位最差边界，最长间隔包含段首尾。`phases_ge25` 和 `phases_band` 为每个完整一秒滑窗都满足 ≥25 或 25–30 的相位数。相位相关，不能当作独立用户。60 Hz 输入可能超过 30，不代表满足目标节奏。
4. `gap_p95_ms` 只看零相位内部相邻新状态。每次变化追到首次显示该状态或更晚状态，允许跨段，记录响应 P95、P99 和未被覆盖的数量 `missing`。未响应不记作零，不进入响应分位。分位数采用向上取整的最近秩。零相位是同一把尺，未覆盖其他相位延迟。首次阻塞按变化时首个原因计一次，多个约束可能同时成立。
5. `paired.csv` 只在版本间对同一时刻的源变化配对，比较两版段内第一个可见帧的亮度 PSNR，差值为当前减 v1，单独保留只有一侧显示的数量。校验世界哈希、动作时段、变化时间和源频率，未逐像素复核源图。`actions.csv` 另有所有可见帧的 P10、P50，避免只比幸存样本。仿真无法代替文字与真机验收。
6. `switches.csv` 只记 `Switching` 中真实发生的源变化，静态重复动作不算。`first_ms` 为零相位到该状态或更新状态，`to_shown_ms` 为刷新前的仿真时间。分开记录载荷、原片含开销字节、首批发出量和首末原片交网跨度。`later_phase` 指所采用的采集已进入更晚阶段。重传与原片不得合并计算首发跨度。
7. `summary.csv` 分组按动作段等权。列名带 P95 或 P10 时，数值是各段对应分位数的平均，并非全帧合并分位数。无帧段的帧率按零，无法计算的质量与间隔置空，单列缺测段数。解码压力组混有同开关的对照，查看具体影响要按 `name` 分开。不同网络矩阵不拼成一个全局分数。

8. `cadence.csv` 按版本、组、源频率和两张相邻帧共同记录的帧率上限分组。仅查同一动作段内的相邻采集时刻，以前一帧后的首次采集机会为 `next_tick`。间隔是取帧间隔，并非上屏间隔。两个端点同档不保证中途没有别的限制。

## 需要重新实验时

只在更改产品、仿真器或口径需要新输入时重新编码。用两个干净的工作树分别固定 [v1](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/98a4470c342ea6c07c428c08ea153a5b886dea65) 与[当前代码](https://github.com/wmkrfjnwvb-svg/PeerDesk/commit/fc80f0b9d21da5625a1d5beaf4a862dc43d7f620)。各自从仓库根运行，给每份构建独立的全新绝对路径 `CARGO_TARGET_DIR`。两版使用相同参数。

```bash
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
flags=h264-link-service,h264-batch-confidence,h264-stationary-band
cargo build --locked --release -p peerdesk-e2e --features "$flags" --example batch
```

统一生成一次输入。`src` 指向 fc80f0b 工作树绝对路径，`d` 指向本基准目录绝对路径，`inputs` 是新的外部输入目录。微软 144 份世界文件已随源代码保存，两个提交内容相同。

```bash
mkdir -p "$inputs"
python3 -I "$src/scripts/mmsys_suite.py" "$inputs/mmsys"
python3 -IB "$d/controls.py" "$inputs/ideal"
(cd "$src" && cargo build --locked --release -p peerdesk-e2e --features "$flags" --example population)
"$CARGO_TARGET_DIR/release/examples/population" --seeds 1 --out "$inputs/pop"
```

对每个版本分别设置 `batch` 为其 batch 可执行文件的绝对路径，`dst` 为新的独立结果目录。两版各执行以下一遍。归档目录必须是新路径。也可用单份世界文件替换目录。

```bash
set -eu
mkdir -p "$dst"
"$batch" --temporal --jobs 2 --archive "$dst/ms144" --out "$dst/ms144.csv" "$src/crates/e2e/bench/ms144/worlds"
"$batch" --temporal --jobs 2 --archive "$dst/pop94" --out "$dst/pop94.csv" "$inputs/pop"
"$batch" --temporal --jobs 1 --archive "$dst/office20" --out "$dst/office20.csv" "$inputs/mmsys/office"
motion=()
for f in "$inputs"/ideal/*.world; do
  case "$f" in *-slow-decode.world) continue ;; esac
  motion+=("$f")
done
"$batch" --temporal --jobs 1 --archive "$dst/ideal" --out "$dst/ideal.csv" "${motion[@]}"
"$batch" --jobs 1 --archive "$dst/decode" --out "$dst/decode.csv" "$inputs"/ideal/*-slow-decode.world "$inputs"/ideal/*-lan.world
```

使用 Bash。解码压力组须关闭 `--temporal`，因为原生模拟器要求该开关与同步解码搭配。首次旧格式 `service/` 被拒绝，随后 `fixed/45000` 与 `--temporal` 的两项组合也被两版拒绝。这些无结果输入全部排除。最终用两版支持的压力模式及同开关 LAN 对照单独完成，22 份常规诊断沿用成功记录。不同运行的墙钟、带墙钟下限的解码耗时和归档哈希可能变化。

`instant` 保留媒体上限和节奏器，仅取消外部限速、传播、丢包与虚拟编解码时间。`unlimited` 恢复编码中位 7 ms 的模型。其余常规组也不计解码时间，慢编码组使用 45 ms 中位。压力组的解码计费取 45 ms 与实际解码耗时的较大者。两种 40 或 100 Mbps 降到 6 后恢复的世界是链路参数阶跃，不等于实机迁移、切换运营商或 Wi-Fi 漫游。
