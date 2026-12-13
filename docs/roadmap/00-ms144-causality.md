# 00　ms144 的首处分歧与 H.264 起步探测

2026-12-13，独立诊断分支。从 `6facea3` 开始。归档的 [冻结表](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/50bcf4bfa8f311f59d2f05e641b9dd4bc4e35c81/crates/e2e/bench/ms144/baseline.csv) 和 [主对照表](evidence/2026-12-13/pre-fix.csv) 按 [严格比较器](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/50bcf4bfa8f311f59d2f05e641b9dd4bc4e35c81/scripts/paired-compare.py) 有 110 场共 798 项下降。另查每场开场后的 11 次静止，冻结版原本在 500 ms 内恢复、主对照用时达到 500 ms 或缺失的有 9 场共 15 段。回退项和失守段有交集，不能相加。下文所有时刻除非注明均为发送端微秒。

## 先区分报告、测量、决策、线上动作

[历史梳理](00-baseline-history.md) 已定位大批变化集中在 `8c2f978`。冻结表没有二进制身份。本次单独编译实际的 `93aaefc` 和 `7ebd23e5`，按同一份世界文件回放。798 项来自归档，五组回放定位的是这些世界在记录点的最早分歧。没有把今天的短回放当作当年完整的 33 秒结果。执行源码中的关键差异可直接复核。

```bash
git diff 93aaefc..7ebd23e5 -- crates/core/src/{cc/report,framecc,media,scale}.rs
git diff 6333127..8c2f978 -- crates/core/src/{cc/report,framecc,media}.rs
```

- 接收端 `ArrivalRecorder::on_packet` 旧版以首个到达的序号固定报告下界。新版首份报告发布前仍接纳更早序号的乱序包。诊断组 `arrival` 仅还原旧下界。第一个序号大于零不代表两版报告一定不同，必须核对实际 `R` 行。
- 发送端 `FrameCc::on_report` 旧版在有后继帧发出且已发原片对账完成时结算。新版另有 `on_frame_packet_count` 声明原片总数，已发齐并完成对账即可结算。诊断组 `count` 仅停用此声明，走原有未知总数路径。`both` 同时做两项还原。实际已发数、到达报告和容量样本仍由真实发送、反馈驱动。
- `MediaSender::on_frame_bound` 新版在处理帧确认后，若仍有关键帧待确认便不准起探。独立于测量何时闭合。起探资格与 `take_probes` 把组交给节奏器之间还隔着控制节拍。产品 `crates/net/src/host.rs` 和仿真 `crates/e2e/src/session.rs` 都走这个交接点。
- `Scale::decide` 新版扣除估计往返，按发包节奏判断速度是否受链路限制，再检查原尺寸动态画面所需码率和关键帧预计耗时。旧版只检查按面积放大的关键帧预计耗时。两项诊断还原都保留新版升档与探测规则。

## 五组短回放

同一场的五组都从零开始，以第一个不早于 400 ms 的帧门为终点。旧版与新版逐行完全一致的 8 场再次从零跑到不早于 1200 ms 的帧门，复核短窗记录确为长窗前缀。最终 136 场截至 433329，8 场截至 1233321。详见 [144 场逐行归类表](evidence/2026-12-13/causality/origins.csv)，每场保留指标名和分段编号。

|最早事件由哪一项单独还原|两项同时还原后的首个剩余差异|场数|有退步场数|这些场的归档退步项|失守段|
|---|---|---:|---:|---:|---:|
|原片总数|整段一致|114|80|494|11|
|原片总数|旧版发出首个探测包|25|25|245|1|
|首报告下界|整段一致|4|4|46|0|
|首报告下界|第二帧缩放比例|1|1|13|3|
|合计||144|110|798|15|

**大范围最早分歧是帧何时测完。** 139 场仅撤原片总数便恢复到该行，涉及 739 项和 12 段，其中 34 场严格比较无退步。137 场新版先出现 `M`，另两场 ms-09235/5、11 恰与旧版重传同刻，`first_kind` 按旧侧记 `S`，可同时看 `v1_event`。余 5 场最早一行由首报告下界单独恢复，涉及 59 项和 3 段，仅撤此项没有一场能还原整个观察窗。

两项同时还原，118 场前缀一致，涉及 540 项和 11 段。其余 26 场还有独立的决策差异。25 场的剩余首行是旧版发首个探测包，新版没有同时发。源码有关键帧确认门，尚未对这 25 场逐一单独去掉该门，不能断言每场仅因这一处。剩下一场 ms-09235/12，前 133332 微秒的已记事件一致，第二帧同为 2454 字节预算，旧版 1000‰ 输出 14716 字节关键帧，新版 500‰ 空编。起步 5148 字节、确认 127366 微秒，按旧版面积规则估算原尺寸用 509464 微秒，未超过 650000。按新版仓内同参数测试所用的 51000 微秒往返，扣除后为 539297 bit/s，低于动态原尺寸要求 599040 bit/s。这里的往返来自同参数复现，短回放未额外记录该字段。

**因果边界。** 记录先分开后，111 场开编参数或结果不同，45 场非空帧的可见字段不同，74 场发送事件不同。即使整个观察窗的发包都相同，后面仍可能分开。归档另有 44 场整场所有两秒窗的发送总量逐一相同，它们合计 10 项下降，分别是模糊时间 6 项、码率 P5 和降码率次数各 2 项。窗总量相同无法证明逐包或像素相同。不能据此认定撤销声明就能消除 739 项，亦不能将指标口径变化归给网络。启动测量、首探交接和静止升档必须分别验证。

## 这些差异最少要分开哪几件事

**在已有对照中，两处决策覆盖 144 场首行分歧，不能据此把整场 798 项解释为两个原因。** 只撤总数可还原 114 场完整短窗，加入旧报告下界再还原 4 场。余下 26 场最先可见的差异还落到首探交接和尺寸选择。9 场整场双还原有 7 场指纹恢复、2 场仍偏离冻结，见下文。没有覆盖所有组合与全部 144 个整场的消融，无法证明一个能消除全部门槛差异的最小集合。

```mermaid
flowchart LR
    S["交网事实 S<br/>序号、包长、时刻"] --> R["接收端首份报告下界"]
    R --> A["按序号对账 R"]
    A --> M["发送端何时闭合帧 M"]
    M --> C["容量与目标码率"]
    M --> P["起步探测资格"]
    K["关键帧确认"] --> P
    P --> D["探测交接与节奏器"]
    K --> U["是否可回原尺寸"]
    C --> U
    C --> E["预算与开编许可"]
    U --> E
    E --> V["编码与分片"]
    V --> D
    D --> S
    S --> H["重组、实显与确认"]
    H --> K
    H --> Q["画质、等待与门槛统计"]
```

以下边界指从 `93aaefc` 到 `7ebd23e5` 的实际决策。各自只消费本层已有事实，独立比较时固定其余规则。闭环之后的包序、时钟、画质都要重新测量。

|职责与证据|冻结 → v1|独立核对时必须保留|
|---|---|---|
|接收端收集范围，`cc/report.rs:188`|首包到达固定下界 → 首份报告发布才固定|实际序号、乱序、判丢寿命和原有报告格式。比较同一输入生成的第一份报告|
|发送端何时闭合，`framecc.rs:494 → 666,706`|已发片完成对账且后继交网 → 已知原片总数时发齐并对账即可|保留每片真实交网时钟。先比闭合时刻，再看同一测量在哪个开编入口前被采用。不把晚采用等同于漏发末帧测量|
|起探资格，`media.rs:876 → 948`|有起步下界即可启动 → 还检查关键帧确认|同一份反馈先处理确认。资格、`take_probes` 交接和真实出队分记，不能用首探发包时间代替资格时间|
|回原尺寸，`scale.rs:98–132 → 136–274`|按面积与关键帧耗时估算 → 加入往返、计划节奏、像素需求、静止回执|保留收到确认的实际时刻、编码结果和开编门。动态 `decide` 与静止 `on_idle_with_receipt` 独立取证|
|指标定义，`e2e/src/session.rs`|留屏抽样与模糊时长积分在不同提交改变|同一实显序列离线双算，验收比较器与原表均不改。见[早期统计差异](00-baseline-history.md)|

两个易混淆的上游点是 `2c6c447` 的升档与留屏统计，以及 `8c2f978` 的首报告、总数结算、起探资格等集成变化。前期快照对冻结退 25 项，后期 798 项中只有 14 项沿用同一世界和指标身份，不能把 25 和 798 相加。另有 `transport.rs` 释放依赖同一迟到基帧的多个兄弟帧的差异，软件 H.264 在本路径中关键帧自引用、增量帧引用上一帧，没有该分叉所需的兄弟依赖。没看到新加一个统一协议尾包的历史改动。[逐包字节复核](00-pacer-departures.md)单列两版共有开销。

### 首次线上变化与整场总量交叉检验

同一份 `origins.csv` 中，`send_us` 看观察窗实际交网的首次差异，`first_window` 看整场第一个总发量不同的两秒窗。空白和第 0 窗必须区分。每个世界的各项下降只入表一次。

|观察窗发包有差异|整场有两秒窗总量不同|世界|有下降的世界|门槛下降项|失守段|
|---|---|---:|---:|---:|---:|
|有|有|67|67|586|9|
|无|有|33|33|202|6|
|有|无|7|2|2|0|
|无|无|37|8|8|0|

67 场同时出现两种差异，最适合继续核对从首包变化到预算、显示的传播。另 33 场的分叉至少要向后追，不能只重放开头。所有窗总量相同的 44 场里，7 场短窗发包仍不同。它们中下降的两项均为降码率次数。其余 37 场退步只在模糊时长和码率 P5。只看总字节也无法判定两个版本真实包事件一致。

```bash
python3 -IB - <<'PY'
import csv
from collections import defaultdict
groups = defaultdict(list)
with open("docs/roadmap/evidence/2026-12-13/causality/origins.csv") as file:
    for r in csv.DictReader(file):
        groups[bool(r["send_us"]), bool(r["first_window"])].append(r)
for key, group in sorted(groups.items(), reverse=True):
    counts = [int(r["regressions"]) for r in group]
    missed = sum(len(r["missed_idle"].split(";")) for r in group if r["missed_idle"])
    print(key, len(group), sum(n > 0 for n in counts), sum(counts), missed)
PY
```

## 复验关键帧中插入首探

18 场由首个探测包不在关键帧原片之间变成插入其中，涉及 176 项和 1 段。另 3 场两版都曾插入。最小实例如下。

|场景|旧版首探|新版首帧结算|新版第二关键帧开编|新版原片 7|首组 16 个探测包|新版原片 8|
|---|---:|---:|---:|---:|---:|---:|
|ms-02560/6|375000|65919|66666|74347|75000–109275|109275|
|ms-05719/1|150000|65508|66666|74347|75000–109275|109275|

两场中第 7、8 片实际序号为 12、29。中间的 16 个探测包序号连续，原片发送间隔 34928 微秒，包含常规发送间隔。用下文复验脚本生成记录后可直接查 `logs/v1/00f9a3aeb2f4423d.log` 和 `logs/v1/a838502c29820404.log`。两场的首次可见差异一个在 `R`，一个在 `M`，它们共享后面的交接现象。

## 复验方法

从本仓库根运行。实验独立使用归档目录，不覆盖工作区或基线。两份补丁只给历史源码添加观测点和临时对照开关。对照开关只能用于归因，不能作为产品策略。编译时可共用依赖缓存，但每个版本都要重新编译工作区源文件。下例独立存放构建结果，避免误用另一个版本。

```bash
set -euo pipefail
unset PEERDESK_ESTIMATOR TRACE_PREFIX_US TRACE_NO_COUNT TRACE_FIRST_ARRIVAL
ev="$PWD/docs/roadmap/evidence/2026-12-13/causality"
work=$(mktemp -d)
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
for rev in 93aaefc 7ebd23e5; do
  mkdir "$work/$rev"
  git archive "$rev" -- Cargo.toml Cargo.lock rust-toolchain.toml .cargo crates third_party config |
    tar -x -C "$work/$rev"
  args=(--example trace)
  if [[ "$rev" == 7ebd23e5 ]]; then args+=(--example batch); fi
  (cd "$work/$rev"
   git apply "$ev/$rev.patch"
   CARGO_TARGET_DIR="$work/$rev/target" cargo build --release --locked -j1 -p peerdesk-e2e "${args[@]}")
done

# 首轮每场观察约 400 ms。延长仅适用于 old/v1 前缀逐行相同的世界。
observe() {
  local arm=$1 input=$2 horizon=$3 hash rev
  hash=$(basename "$input" .world)
  rev=7ebd23e5
  mkdir -p "$work/logs/$arm" "$work/trace"
  (
    case "$arm" in
      old) rev=93aaefc ;;
      v1) ;;
      count) export TRACE_NO_COUNT=1 ;;
      arrival) export TRACE_FIRST_ARRIVAL=1 ;;
      both) export TRACE_NO_COUNT=1 TRACE_FIRST_ARRIVAL=1 ;;
    esac
    TRACE_PREFIX_US="$horizon" "$work/$rev/target/release/examples/trace" "$input" "$work/trace"
  ) 2>"$work/logs/$arm/$hash.log"
}

for world in crates/e2e/bench/ms144/worlds/*.world; do
  h=$(basename "$world" .world)
  for arm in old v1 count arrival both; do observe "$arm" "$world" 400000; done
  if cmp -s "$work/logs/old/$h.log" "$work/logs/v1/$h.log"; then
    for arm in old v1 count arrival both; do observe "$arm" "$world" 1200000; done
  fi
done
python3 -IB scripts/test_ms144_origins.py
python3 -IB scripts/test_paired_compare.py
python3 -IB scripts/ms144_origins.py prefix "$work/logs" "$work/origins.csv"
diff -u "$ev/origins.csv" "$work/origins.csv"
```

`G` 记录帧门检查前的目标、节奏、在途量和门状态。`E` 记录编完或空编，含帧号、开编和完成时间、间隔、链路和编码目标、预算、分辨率比例、是否过期、QP、载荷、是否关键帧。`S` 记录包序号、原片所属帧（其他包填零）、发送时间、线上字节和类型。`R` 是反馈交给估计器的已登记包、所属帧、反馈到达发送端的时间、发包时间及对端收到时刻（缺失填零）。`M` 是反馈中闭合的一帧，含帧号、测量时刻、原片数、收到数、首末发、首末收、测量字节、节奏、更新前后容量、目标和样本数。它不覆盖过期丢弃的测量。`T` 在下一次帧门检查前停止，五臂的结束时刻要相同。未使用对端绝对时钟减本端时钟。

`first_us` 取首个不相同行对应的较早时间，同刻保留两侧原始事件顺序。`first_restored_by` 只要求直至该行回到旧记录，`*_match_prefix` 检查整个观测窗。`task_us` 看开编参数或结果，`output_us` 仅看非空帧的帧号、时刻、缩放、QP、长度和关键帧标志，未比较像素或载荷内容。`send_us` 看实际发送事件。`*_split_gap_us` 需要首个探测包前后都有同一关键帧的原片，给出两原片的发送间隔，包含正常发送间隔。以上空白只表示窗内未观察到。`first_window` 由整场 CSV 中的发送量首次不同的 2 秒窗计算，从 0 编号。

## 9 场全部失守段的 33 秒验证

在同一份 `7ebd23e5` 诊断构建中做独立干预。全部 9 场跑[双还原](evidence/2026-12-13/causality/both.csv)。首个已记报告未从 0 开始的两个失守世界再分别跑[仅撤原片总数](evidence/2026-12-13/causality/count.csv)及[仅还原首报告下界](evidence/2026-12-13/causality/arrival.csv)。共 13 次实跑。全部整场日志都先与本组短回放核对，所记前缀逐行相同。其余 7 个世界旧版首报告均从 0 开始，首个包序号就为 0 的场景固定旧下界也不改变报告。

|对照|场数|相对冻结退步项|相对主对照退步项|原失守段恢复 / 仍失守 / 新增|
|---|---:|---:|---:|---:|
|主对照|9|99|0|0 / 15 / 0|
|双还原|9|33|80|12 / 3 / 8|
|仅撤原片总数|2|20|22|2 / 3 / 8|
|仅还原首报告下界|2|39|19|0 / 5 / 8|

**确有大范围关联，但旧行为不能直接恢复进产品。** 双还原后，ms-09401/3、4，ms-02651/9、12，ms-02605/1、8 和 ms-09235/9 这 7 场对冻结逐项零退步。除 `wall_ms`、`shown_psnr_p10_mean`、`blurry_ms` 外逐列相同，含所有发送窗口、指纹和 `sharp_ms`。ms-05719/1 的第 9 段 517 → 0 ms，但仍有 12 项低于冻结。剩余 21 项来自 ms-09235/12。两项干预都只针对首个证据来源，不能据此次抽样推算其它 135 场的整场结果。

同一轨迹上的两个反例给出了单因素边界。

- ms-09235/9 只撤原片总数即与双还原逐列一致，除墙钟外指纹均为冻结的 `0eaabf83ebec9538`，第 4、6 段从 579、648 ms 均回到 0 ms。仅还原首报告下界则与主对照除墙钟外逐列相同，指纹 `59d209d5b1b4bf47`。这个世界能定位到帧何时结算。
- ms-09235/12 主对照有 557 帧和 4 个关键帧，前 3 段失守，后 8 段均恢复。三种还原均只有 511 帧和 1 个关键帧，11 段都未清晰。检查每次 `E` 行，三组各 532 次开编记录全为 500‰，含 21 次空编。码率中位分别为 6812、6357 和 6459 kbps，整段未升档无法单从码率不足解释。在本次两因素组合下，任意撤去其中一项都会丢掉后 8 段，前 3 段也没有解决。

### 复验命令

接上文，整场不设停止时间。用下面的 `compare_replay` 在每份归档上原样选择相同的世界。严格比较有退步就返回非零，脚本会把所有失败列出。

```bash
mkdir -p "$work"/{idle9,report2}
python3 -IB - "$ev" "$work" <<'PY'
import csv, sys
from pathlib import Path
from shutil import copyfile
ev, work = map(Path, sys.argv[1:])
for r in csv.DictReader((ev / 'origins.csv').open()):
    if r['missed_idle']:
        p = Path('crates/e2e/bench/ms144/worlds') / (r['world_hash'] + '.world')
        copyfile(p, work / 'idle9' / p.name)
        if r['name'] == 'ms-09235':
            copyfile(p, work / 'report2' / p.name)
PY
batch="$work/7ebd23e5/target/release/examples/batch"
TRACE_NO_COUNT=1 TRACE_FIRST_ARRIVAL=1 "$batch" --jobs 1 --out "$work/both.csv" "$work/idle9" 2>"$work/both.log"
TRACE_NO_COUNT=1 "$batch" --jobs 1 --out "$work/count.csv" "$work/report2" 2>"$work/count.log"
TRACE_FIRST_ARRIVAL=1 "$batch" --jobs 1 --out "$work/arrival.csv" "$work/report2" 2>"$work/arrival.log"

compare_replay() {
  local arm=$1 label rc=0
  python3 -IB - "$work" "$ev" "$arm" <<'PY' || return 2
import csv, sys
from pathlib import Path
work, ev = map(Path, sys.argv[1:3])
arm = sys.argv[3]
def rows(path):
    with path.open() as src:
        return list(csv.DictReader(src))
def data(path):
    return [{k: v for k, v in r.items() if k != 'wall_ms'} for r in rows(path)]
assert data(work / (arm + '.csv')) == data(ev / (arm + '.csv'))
keys = {r['world_hash'] for r in rows(work / (arm + '.csv'))}
for label, path in [('old', Path('crates/e2e/bench/ms144/baseline.csv')),
                    ('main', ev.parent / 'pre-fix.csv')]:
    original = rows(path)
    with (work / f'{arm}-{label}.csv').open('x') as dst:
        writer = csv.DictWriter(dst, fieldnames=list(original[0]))
        writer.writeheader()
        writer.writerows(row for row in original if row['world_hash'] in keys)
PY
  for label in old main; do
    python3 -IB scripts/paired-compare.py --strict "$work/$arm-$label.csv" "$work/$arm.csv" || rc=1
  done
  python3 -IB scripts/ms144_origins.py idle "$work/$arm-old.csv" "$work/$arm.csv" \
    --previous "$work/$arm-main.csv" || rc=1
  return "$rc"
}
( rc=0; for arm in both count arrival; do compare_replay "$arm" || rc=1; done; exit "$rc" )
```
