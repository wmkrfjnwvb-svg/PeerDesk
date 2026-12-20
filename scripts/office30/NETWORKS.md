# 办公网络批次 R2 的恢复与复算

**批次已完成，综合通过 0/258。** 已用分卷还原并复算，见[分组对照](../../benchmarks/office/office30-networks/README.md)。 本页只对应软件 H.264 候选 `7455f524a5a893b015b4c4bcbd5895e6e7321c1f`，对照为 v1 `98a4470`。以 `net-r2/manifest.json` 的 `state=complete` 和三套归档校验为前提。运行中的单场结果、`switch/interim` 及其他提交的实验均不能计入验收。

## 恢复已有日志

以下命令在含复算工具的仓库根目录用同一 Bash 会话执行。需要 Python 3.10+、Git 中的 R2 提交、仓库指定的 Rust、GNU tar 和 zstd。复算使用新目录。仅构建 gzip 还原工具，复算不运行归档中的 batch。

```bash
set -euo pipefail
tool=scripts/office30
rev=7455f524a5a893b015b4c4bcbd5895e6e7321c1f
git cat-file -e "$rev^{commit}"
pack="$PWD/benchmarks/office/office30-networks"
pub="$(cd ../publish/benchmarks/office/30fps-98a4470-fc80f0b && pwd -P)"
work="$(mktemp -d "$PWD/r2-replay.XXXXXXXX")"
echo "$work"
for part in evidence run; do
  (cd "$pack/logs" && sha256sum -c "$part.sha256")
  cat "$pack/logs/$part.tar.zst.part"[0-9][0-9][0-9] | tar --zstd -x -f - -C "$work"
done
python3 -IB "$pub/archive.py" restore "$pub/logs" "$work/reference"
cargo build --locked --release -p peerdesk-e2e --example office_regzip
helper="${CARGO_TARGET_DIR:-target}/release/examples/office_regzip"
for pair in pop94:94 ms144:144 office20:20; do
  suite=${pair%:*}
  python3 -B "$tool/archive_networks.py" restore "$pack/$suite" \
    "$work/net-r2/$suite" --regzip "$helper" --expect "${pair#*:}"
done
mkdir -p "$work/inputs/pop" "$work/inputs/mmsys/office"
cp "$work/net-r2/worlds/pop94/"*.world "$work/inputs/pop/"
cp "$work/net-r2/worlds/office20/"*.world "$work/inputs/mmsys/office/"
```

`pub` 可改为旧发布目录的绝对路径，详见该目录的 `REPLAY.md`。旧版工具同时还原两个版本，只取 `reference/v1`。微软 144 场输入直接读取仓库的 `crates/e2e/bench/ms144/worlds`。其余输入按旧发布清单逐场校验。

只有 `logs/` 下同名前缀的编号分卷需要串接。三个套件目录各自包含独立分片和索引，恢复工具逐场校验 CSV 与原始 `network.csv.gz` 的 SHA-256，拒绝覆盖已有日志。仅查完整性可将 `restore` 改为 `verify` 并去掉目标目录。

## 汇总原场和补测

异机解压后用下列映射读取本地文件。保留 `supp1.log`、`supp2.log` 和 `switch/report` 中的原始路径及命令。相对路径从映射文件所在目录解析。每次复算使用新的 `--out`。

```bash
cat > "$work/paths.json" <<EOF_PATHS
{
  "published": "$pub", "inputs": "inputs", "out": "switch",
  "baseline": "switch/v1", "candidate": "switch/candidate",
  "baseline_binary": "v1-batch", "candidate_binary": "net-r2/batch",
  "baseline_log": "supp1.log", "candidate_log": "supp2.log"
}
EOF_PATHS
args=(--published "$pub" --inputs "$work/inputs" --baseline "$work/reference/v1"
      --candidate "$work/net-r2" --revision "$rev")
rc=0
python3 -B "$tool/networks.py" "${args[@]}" --out "$work/summary" \
  --supplement-root "$work/switch" --supplement-report "$work/switch/report" \
  --supplement-paths "$work/paths.json" || rc=$?
echo "networks.py exit=$rc"
cat "$work/summary/summary.json"
```

只复算原场可运行 `python3 -B "$tool/networks.py" "${args[@]}" --out "$work/original"`。返回 0 表示所选门槛通过，1 表示阻断，参数或前置校验错误通常返回 2。先看 `summary.json` 的原场 `gate` 和综合 `combined_gate`，再按组、世界和相位查 `groups.csv`、`worlds.csv`、`violations.csv`。综合表以 `combined_` 开头，原场数值列保持不变，`original_*` 与 `supplement_*` 分列来源。缺证据和失败可重叠。

## 怎样判定

- 正式 258 场分九组。微软固定 144 场，office20 含 MMSys 办公 16 场和混合办公 4 场。pop94 含微软接入 24、UCC 4G 26、Lumos 5G 8、5Gophers 7、Starlink 3、合成接入 26 场。每组每场都要通过，缺失、重复、版本或文件不匹配均阻断。
- 同世界、种子、源变化和动作时间线逐项对照 v1，执行 `paired-compare.py --strict` 与 `compare.py --require-30` 的规则。检查运动响应与间隔、动态及同源亮度 PSNR、停手回清、切窗和打字。滚动、拖动各去首尾 100 ms，在 60 Hz 的 16 个刷新相位上逐微秒检查完整一秒窗，每窗恰好 30 个不同新源，最大间隔含两端空白不超过 50,001 µs。视频节奏单列诊断。仿真投影不能证明真机输入延迟或面板实显。
- 微软固定组与 pop94 的重复弹窗请求，只有首次确实打开、双方逐拍均证明再次请求未改变画面时才排除，且不计成功。未知目标仍阻断。
- office20 原场仅有启动静止、打字、滚动和拖动，缺切窗和操作后静止。补测保留网络、种子和前 12 秒，把末 4 秒拖动换成切窗 0.5 秒和静止 3.5 秒。综合验收按 `parent_hash` 配齐 20 对，复算并逐文件核对报告，只补这两项缺证据。原场失败不能抵消，补测自身全部门槛与切窗后静止也要通过。旧版未记录 temporal 标记，复核还依赖原始命令日志和二进制摘要。

## 断流恢复诊断

`pop94` 的 `trace_zero_*` 只统计固定路径前向重复容量轨迹的零容量时间。UCC 4G 场景 `427791b5ad62ef2e` 在原 33 秒内全程零容量，保留原判。独立延长场景追加连续拖动，观察第 139 秒起的 8 秒。归档定稿见 `recovery/final`，可单独复算。

```bash
python3 -B "$tool/recovery.py" --source "$work/inputs/pop/427791b5ad62ef2e.world" \
  --out "$work/recovery" --report "$work/recovery-replay"
```

原片首达和接收端首图可能来自积压。另看恢复后新发原片首达、新源首显及首个完整稳定秒的确认时间。未观察到的指标保留为空，单个稳定秒只描述该秒。该诊断不参与任何通过数。

## 分析原场的运动帧与收包批次

继续使用上文还原的目录。此步骤只读取现有日志。工具验证发布清单、两个版本的文件指纹和既有窗口计数。网络原场与补充切窗分开，诊断只处理 258 场原场。

```bash
python3 -B "$tool/diagnose.py" --published "$pub" --inputs "$work/inputs" \
  --baseline "$work/reference/v1" --candidate "$work/net-r2" --revision "$rev" \
  --worlds "$pack/reports/worlds.csv" --out "$work/stages"
for name in stages stage_groups stage_rates; do
  cmp "$pack/reports/$name.csv" "$work/stages/$name.csv"
done
```

[统计含义及解读](../../benchmarks/office/office30-networks/STAGES.md)中区分了运动段的源状态和整场收到一个包后连续释放的多幅图。每个文件按固定输入重建，逐组选择 `side=baseline` 或 `side=candidate`。

## 检查动作是否完全落在零容量区间

在仓库根目录接着执行。第一步仅读取固定清单和世界参数，第二步核对两个版本的观测记录与文件摘要。这里的原场使用固定世界和固定步长，工具会拒绝不符合假设的输入。两步均不更改判定。

```bash
(cd "$pack/logs" && sha256sum -c zero.sha256)
tar --zstd -xf "$pack/logs/zero.tar.zst.part001" -C "$work"
python3 -B "$work/zero/zero_motion.py" --published "$pub" --worlds "$work/net-r2/worlds" --out "$work/cuts"
python3 -B "$work/zero/check_motion.py" "$work/cuts/zero_motion_proved.csv" "$work/reference/v1" "$work/net-r2" > "$work/cuts/zero_observed.csv"
for name in zero_motion_all zero_motion_proved zero_observed; do
  cmp "$pack/reports/$name.csv" "$work/cuts/$name.csv"
done
```
