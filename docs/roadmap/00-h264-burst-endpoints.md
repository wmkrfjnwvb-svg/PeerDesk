# 何时可以相信同一批原片的提速

比较冻结源码 `93aaefc` 和 `v1-codex` 的 `7ebd23e5`。本试验从已有逐包观测的 `28c9e4e` 独立切出，两个新版提交的 `crates/core/src/framecc.rs` 相同。软件 H.264 之外不介入。保留原片总数、末帧即时结算、起步探测和完整到达报告。不开此前的参考保留或校验测量试验。

已有 144 个世界的五组短窗中，139 个的首差能由单独还原总数结算恢复。按首次结果的上升、下降、不变，结合是否同刻发出和是否全到分组，最大的一类有 48 个世界，关联 337 项退步。它们的第一个变化是同刻交网的原片全部到达后提速。48 个世界在短窗中都改变了实际发包，但不能把整场的 337 项都归因于该处理。九个世界有序接收，且删去首包或末包后至少一种算法不再支持提速，关联 60 项。

历史 05729/11 的第 1 帧在 165938 µs 才结算，新版在 108227 µs 将容量 1000000→1003968 bps。去尾只剩 971384 bps。两版第 79 帧于 6999930 µs 交网，接收时钟为 7037250、7044750、7046250。首包后实收 1326 B，整段可得 1178664 bps，去首只得 704000 bps。历史版在 7307047 µs 才采用，另一版在 7085839 µs 从 1091896 上调。首次实际出队时刻差从第 2 帧开始，首次开编许可差在第 81 帧。

本试验只问是否由端点左右了上调方向。按真实时间差分别对去首和去尾复算，一帧仍只作一次决定。不把一个间隔当作一次独立测量。真实包长和接收间隔转为两例红测。另测所有子段都快、硬件编码和可测发送跨度不受影响。

## 同一包序的第一处变化

[已有五组短窗](00-ms144-causality.md)各场从起点观测至 433329 或 1233321 µs。归档的最早差异中，5 场先变更了首份报告，另 139 场先变更了结算。对后者，查 `crates/core/src/framecc.rs` 的 `FrameCc::on_report`。

|源码|已报告数不少于已发数后，还要满足什么|何时影响速率|
|---|---|---|
|`93aaefc:494`|后继帧已开始交网|符合条件的报告当次处理|
|`7ebd23e5:666,706–710`|已知总数时只需发齐。未知时保留上面的条件|末帧可在下个任务前生效|
|`4e87d3c` 开启试验|同新版|仍即时报出测量，遇端点冲突则本次不交给 `on_sample`|

首差只按原始报告和容量变化归组。下表按世界数 / 这些世界的整场退步数统计。首差发生时容量不变也可能保留有效测量。

|首个结算|同刻全到|同刻未全到|异时全到|异时未全到|
|---|---:|---:|---:|---:|
|提高|48 / 337|7 / 73|2 / 13|5 / 59|
|降低|36 / 63|12 / 83|0|0|
|不变|28 / 103|1 / 8|0|0|

首报告先变的另 5 场对应 59 项。最大一组 48 场中 43 场有整场退步，20 场在短窗内已有非空编码输出变化。[首份数据](evidence/2026-12-13/burst-endpoints/first.csv)按发送端处理回报的次序保存序号、含头字节、接收微秒。其内 9 场不满足序号连续且接收时刻递增的要求，对应 92 项。其余 39 场删任一端仍提速的有 30 场，对应 185 项。余下 9 场均为第 1 帧，涉及 60 项。05729/6 同属这 9 场，主对照原先对冻结没有退步，能直接反驳“端点冲突必然导致退步”。

### 试验边界

- 新开关 `h264-burst-endpoints` 默认关闭。仅给软件 H.264 的原片追加两个端点的计量，分份回报使用同一帧状态。无总数、未到齐、序号不连续、接收钟不严格递增、原片不到 3 个、实发跨度达到原有的 2 ms，一律保留现有结果。诊断选同刻发的首差，生产路径沿用 `FrameCc::rates` 判断同批的条件。
- 整帧已被判为有效 `AtLeast` 且会提速时才核对。各子段都按去掉子段第一个包的字节、除以子段两端接收跨度，整数 B/s 乘 8。任一子段不足以证明上调就跳过本次 `on_sample`，连同它对样本数的累加和连续低值的清零一起跳过。不会把子段另当新样本，不降速，不重复采用。原有帧下界、探测处理、抖动更新和原始测量结果照常保留。`trace.txt` 中搜“同批升速暂不采用”能看到原样本、两侧和当时容量。
- 红测 `72ad069` 的两次原始报告实际得到 1003968 和 1178664，预期分别保持 1000000 和 1091896。另测去掉任一端仍会提速、硬件编码和能测出发送跨度三种情况，该项通过。`4e87d3c` 开启时定向 65 过，默认定向 21 过。两版核心 Clippy 含测试通过。扩大到 media、transport、framecc、cc::report、pacer 两版均 152 过 5 败，原有 `ownership_` 三项、`packet_bounds_keep_the_existing_full_size_capacity_boundary`、`packet_capacity_evidence_releases_an_ack_limited_startup`，未调整断言。

### 05729/11 的干预链

首差来自两版短窗。整场历史时钟的证据在 `e33878a:docs/roadmap/00-frame-clock-experiment.md` 和 `d05c889:docs/roadmap/00-delivery-control.md`。整场新版用 `336b054` 的测量记录复核，帧估计文件与 `7ebd23e5` 一致，指纹与主对照一致。冻结源码和主对照指纹各为 `9e3c819b1d1da0f1`、`8ab2ff7826d58bb4`，独立试验为 `79a11495f97ec720`。时间为 µs。

|可复核项|冻结源码|主对照|本试验|
|---|---:|---:|---:|
|首帧结算时刻|165938|108227|108227|
|第二帧预算 B|1197|1202|1197|
|序号 13 出队|138228|138807|138228|
|第二帧显示|280464|280902|280464|
|首次不同载荷所在帧 58，B|1197|1197|964|
|帧 79，B|2424|2424|2318|
|7299927 的近期量 / 速率窗，B|10401 / 9649|10401 / 10416|10698 / 9158|
|帧 81 开编|7333260|7299927|7366593|
|冻结 / 最长等待 ms|3 / 318.4|6 / 575.8|5 / 433.8|

首帧只去尾后速率降到 971384。试验保留目标 700000。序号 19 的交网已与冻结不同，170444 对 170425。帧 56 的 3 个原片在 5466612 一批发出，5547053 形成 1015840 的整帧证据，去首 800000、去尾 1123760，试验保持 917544。随后帧 58 的预算 1490→1345 B，序号 311 从 1194→996 B。帧 79 实际只发 2 片，无法重演原 3 片提速。帧 81 到 7333260 仍被在途挡住。历史帧 79 的红测只验证独立输入下的决定，不能拿它说明整场实际触发。

试验的最长等待发生在另一处。帧 145 在 14166525 采集，33726 B，晚于新输入才在 14529040 显示。新输入从 14199858 起算。14566521 仍有 39986 B 在途，14567857 确认帧 145。帧 146 在 14599854 采集，14633639 才显示，等待 433781 µs。若只取相邻两次显示的间隔，会遗漏这次等待。参见 `crates/e2e/src/session.rs` 中 `waiting_since` 与帧采集时刻的比较。

## 十三场均完成，两表均拒绝

前 9 行是全部首差对端点敏感的世界。另选同轨迹的 05729/2、8、12，以及先降速的 02683/4。对照首份样本不满足试验条件，后续仍可能触发。冻结次数和最长等待列为主对照→试验，后四列按相同世界的严格比较项数计，正反各自统计。所有尺度和分段门槛沿用仓库比较器。

|世界 / 种子|冻结次数|最长等待 ms|主对冻结退|试验对冻结退|试验对主退|试验对主进|
|---|---:|---:|---:|---:|---:|---:|
|02703/6|1→0|324.1→152.0|6|4|5|9|
|02703/9|3→2|333.9→309.8|7|8|7|9|
|02703/11|2→2|264.7→290.4|5|7|9|3|
|05729/6|5→7|231.7→376.7|0|10|11|3|
|05729/9|7→10|532.1→592.9|7|8|7|14|
|05729/11|6→5|575.8→433.8|18|11|4|14|
|09401/1|1→1|207.1→288.2|5|11|12|7|
|09401/7|1→0|239.9→174.9|9|8|11|12|
|09401/9|1→1|280.1→373.4|3|4|7|7|
|02683/4|16→16|906.2→906.2|16|16|0|0|
|05729/2|9→6|535.7→576.7|0|12|12|8|
|05729/8|6→8|447.2→304.7|0|13|14|3|
|05729/12|6→6|272.1→272.1|2|5|4|3|

- 九场相对主对照退 73 项、好 78 项。对冻结退 60→71，原有 27 项恢复，新增 38 项。四场对照相对主对照退 30 项、好 14 项，对冻结退 18→46。全组主对照退 103 项、好 92 项。对冻结退 117 项、好 100 项。02683/4 除计时和指纹外的表列相同，指纹有变化，不能宣称逐包一致。
- 05729/11 对主对照仍有四项退步。画面延迟 P95 从 149.7 增至 181.9 ms，码率中位数、按时长的中位数均 834→749，P5 为 686→651 kbps。对同属端点敏感组的 05729/6，最长等待却增加 145.0 ms。09401/7 虽然少一次冻结，开场后第 7、9、10、11 段原可在 500 ms 内恢复，这次均未恢复。合计查了 143 段，新增 4 段失守。
- **拒绝采用。** 提前结算确实让第二帧预算提前受影响。只要删一个端点就改变方向，并不证明整帧高估。在只有三个包时，子段只剩一个包间隔，此时同一帧的节奏波动也足以触发。跳过样本还会改变下一次低值处理的状态。此次没有单独隔离这些后果，不能从整场退步反推出任一间隔的真值，也不能把九场外推到全部 48 场。保留开关关闭，不改主对照和冻结表。

## 复验

仓库根目录执行。观测日志按[首差诊断](00-ms144-causality.md)的五组短窗生成，`work` 指向该文的临时目录。复算 48 行时只取实际 `M` 事件之前的同帧原片和已结算回报。

```bash
evidence=docs/roadmap/evidence/2026-12-13/burst-endpoints
python3 -IB - "$work/logs/v1" > "$work/first.csv" <<'PY'
import csv, sys
from pathlib import Path

out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow("world_hash name seed regressions frame at_us before_bps after_bps seq sizes arrivals_us no_first_bps no_last_bps result".split())
origins = Path("docs/roadmap/evidence/2026-12-13/causality/origins.csv")
for r in csv.DictReader(origins.open()):
    m = r["v1_event"].split(",")
    if r["first_restored_by"] != "count" or m[0] != "M":
        continue
    if m[3] != m[4] or m[5] != m[6] or int(m[12]) <= int(m[11]):
        continue
    log = Path(sys.argv[1]) / (r["world_hash"] + ".log")
    lines = log.read_text().splitlines()
    rows = [v.split(",") for v in lines[:lines.index(r["v1_event"])]]
    sent = {int(e[1]): int(e[4]) for e in rows if e[0] == "S" and e[2] == m[1]}
    recv = [e for e in rows if e[0] == "R" and e[2] == m[1]]
    seq = [int(e[1]) for e in recv]
    t = [int(e[5]) for e in recv]
    n = len(seq)
    assert len(sent) == len(set(seq)) == n == int(m[3]) and n >= 3
    sizes = [sent[i] for i in seq]
    a, b, kind = "", "", "unordered"
    if all(seq[i]+1 == seq[i+1] and t[i] < t[i+1] for i in range(n-1)):
        assert sum(sizes[1:]) == int(m[9])
        a = sum(sizes[2:]) * 1000000 // (t[-1]-t[1]) * 8
        b = sum(sizes[1:-1]) * 1000000 // (t[-2]-t[0]) * 8
        kind = "sensitive" if min(a, b) <= int(m[11]) else "consistent"
    packed = [" ".join(map(str, block)) for block in (seq, sizes, t)]
    out.writerow([r["world_hash"], r["name"], r["seed"], r["regressions"],
                  m[1], m[2], m[11], m[12], *packed, a, b, kind])
PY
cmp "$work/first.csv" "$evidence/first.csv"
```

在 `4e87d3c` 或本归档提交执行。红测只需在 `72ad069` 开启同名开关跑 `burst_endpoints`。

```bash
tmp=$(mktemp -d)
mkdir "$tmp/worlds"
unset PEERDESK_ESTIMATOR
cp crates/e2e/bench/ms144/worlds/{33dbdf6a0a506468,513f2901ec789db8,54d5203c42a40b41,585ee80ec37407b8,7953bd4913b47451,93f84b7c8b3abb9b,a2c5d82cbb1a09a0,a748cad6e8b87a35,a7a2658af25090ee,c8699f6bd667384b,e180e65b0b0b4395,e3c2dcc9ae3b1f33,f1da6a17af825143}.world "$tmp/worlds/"
cargo test --release --locked -j1 -p peerdesk-core --lib -- burst_endpoints transport:: --test-threads=1
cargo test --release --locked -j1 -p peerdesk-core --features h264-burst-endpoints --lib -- \
  burst_endpoints transport:: media::repair pacer:: media::admission media::flight framecc \
  lost_fragments progress_marks a_whole_frame --test-threads=1
cargo build --release --locked -j1 -p peerdesk-e2e --features peerdesk-core/h264-burst-endpoints --example batch --example trace
bin="${CARGO_TARGET_DIR:-target}/release/examples"
"$bin/trace" --departures --encode "$tmp/worlds/c8699f6bd667384b.world" "$tmp/trace"
"$bin/batch" --jobs 1 --out "$tmp/experiment.csv" "$tmp/worlds"
```

按[试验原表](evidence/2026-12-13/burst-endpoints/experiment.csv)的世界哈希，从主对照和冻结表原样取行。也可将 `trial` 设为上一步的 `$tmp/experiment.csv`。两次严格比较有退步均应返回非零，分开执行。

```bash
trial=docs/roadmap/evidence/2026-12-13/burst-endpoints/experiment.csv
tmp=$(mktemp -d)
python3 -IB - "$trial" "$tmp" <<'PY'
import csv, runpy, sys
from pathlib import Path
m = runpy.run_path("scripts/ms144_origins.py")
load = m["COMPARE"]["load_strict"]
trial = load(sys.argv[1])
assert len(trial) == 13
for key in ("MAIN", "BASE"):
    reference = load(m[key])
    with (Path(sys.argv[2]) / (key + ".csv")).open("w", newline="") as f:
        rows = csv.DictWriter(f, fieldnames=next(iter(reference.values())).keys())
        rows.writeheader()
        rows.writerows(reference[h] for h in trial)
PY
python3 -IB scripts/paired-compare.py --strict "$tmp/MAIN.csv" "$trial"
python3 -IB scripts/paired-compare.py --strict "$tmp/BASE.csv" "$trial"
python3 -IB scripts/ms144_origins.py idle "$tmp/BASE.csv" "$trial" --previous "$tmp/MAIN.csv"
```
