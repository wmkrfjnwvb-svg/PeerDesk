# 软件 H.264 两原片、一校验的同帧切分

[固定包事件的核算](00-pacer-departures.md)指出两处风险。02683/4 帧 130 的 1858 B 载荷末片被补发 4 次。首片缩短 233 B，末片等量增长，校验缩短 233 B，按当时的补发次序会增加 699 B。05729/11 帧 136 在最长等待起点 13399866 µs 发布，2282 B 载荷，末片补发两次，同样核算增加 21 B。这两笔是静态估算，真实改动后须按同一输入时刻找新画面，不能按原帧号认领。

本试验只在软件 H.264、RS、原先两个原片且只有一枚校验时，把第一片改为载荷长度的一半向上取整，第二片取剩余字节。其余载荷分片、帧与校验数量、协议内容、交给网络的实际时钟来源和补发规则不动。不开其他试验。另选同轨迹 05729/2，主对照相对冻结表零退步，且原包事件模拟下两片均分预计能省 41138 B，构成有收益预期的对照。

先看上述三场是否破坏任一原有门槛。有退步按真实交网、接收、补发、显示和确认查第一处变化，不扩大验证范围或修改基线。

```mermaid
flowchart TD
    A["软件 H.264 帧载荷"] --> B{"实验开启且使用 RS，两原片和一校验？"}
    B -->|否| C["保留原片长"]
    B -->|是| D["首片取一半向上取整，末片取余下字节"]
    D --> E["按新片长计算一枚校验"]
    C --> F["按真实节奏器出队"]
    E --> F
    F --> G["重组、参考顺序与显示"]
    F --> H["接收时钟决定缺片请求和报告归属"]
    H --> I["补发、估计与后续开编时刻"]
    I --> A
    G --> J["按同一输入时刻对照冻结与主表"]
```

## 双表拒绝，停在三场

`81fef7b`，开关 `h264-rs-pair-width` 默认关闭。三场使用原世界、软件 H.264、单线程，从起点完整回放。主对照指纹分别为 `fb9d24a54c8536fe`、`8ab2ff7826d58bb4`、`8abfdeda8a5a658a`。下文箭头为主对照→试验，时间均为 µs，等待列为 ms，补发列按原表统计。对主表退 18 项、进 44 项，对冻结退 24 项、进 32 项。33 段静止中没有可由冻结版成功作为参照的段，无法验证该门槛。

|世界|冻结次数|最长等待|补发次数|线上 B|对主退 / 进|相对冻结退项|
|---|---:|---:|---:|---:|---:|---:|
|02683/4|16→2|906.2→573.2|226→133|802111→634560|2 / 19|16→4|
|05729/11|6→11|575.8→607.9|395→429|1930788→1819215|11 / 9|18→15|
|05729/2|9→5|535.7→306.6|348→327|1786866→1797838|5 / 16|0→5|

**离线假设的边界。** 三场第一次改长度都是第 5 帧。早到的首片可以让接收端提前看到缺口，晚到的校验也可能提前跨入上一份报告。后续重传对象、码率、开编决定和包序随之改变。固定包事件时算出的节省无法直接用作预期实发量。下表按实际出队包分类，四列之和逐场等于对应的总量。

|世界|原片 B|校验 B|补发 B|探测 B|
|---|---:|---:|---:|---:|
|02683/4|397996→317103|188959→194378|215156→123079|0→0|
|05729/11|1062803→1011330|417778→346877|440607→461008|9600→0|
|05729/2|982046→1016735|426672→425587|368548→345916|9600→9600|

[54 条选定帧记录与实际出队](evidence/2026-12-13/rs-pair-width/selected.csv)的末列按出队次序保存序号、种类、片号、线上长度、出队时刻、实际抵达时刻。NA 表示观察窗内未记录到，不能单凭这一列断言永久丢失。完整帧是否显示查 `shown_us`，是否结算查 `verdict` 和 `settled_us`。下面另有报告中的接收时间，它按 250 µs 量化。

### 02683/4 首个额外补发和持续低速

1. 帧 5 的 1531 B 在 733326 同批交网。原片、校验长度从 1194、401、1200 变为 798、797、804。首片在 809914→792882 到达，末片均在 828142 到达并立即显示。两组都补末片一次，实际出队 849563→849558，到达 898490→909416，校验节省的 396 B 被补发抵消。
2. 帧 6 在 899991 同批发出。首片抵达 976924→956107。980000 的回报时，首片年龄 3076→23893，跨越 `NACK_AFTER_US` 的 10000。试验反馈 36 生成缺片请求，1007700 补发 687 B，到达 1062609。此时原帧早已于 986592 显示，旧版显示为 984321。序号 31 从下一帧原片变为本帧补发。帧 9 首次改变载荷，排队估计 18753→25433，编码器实际目标 536→421 B，输出 470→200 B。首个不同的开编许可发生在 6466602，近期量 / 速率窗从 0 / 5380 变为 5612 / 5066。
3. 原风险帧 130 于 11566551 发布，首片在 11792636 到达，4 次末片补发中首次可见的到达为 12109255，晚于 12090449 的 skipped 结算，没有显示。试验同一时刻没有发布对应帧。前后帧 124、125 分别在 11533218 和 11633217 采集，11779518 和 12215255 显示。不能把原先的 699 B 反增记进这次实跑。
4. 试验帧 126 的五原片在 11799882 发出。报告时间为 11966250、12018000、12067750、NA、NA。反馈 319 在 12169770 完成对账，2388 B / 101500 µs 得到 188216 bps，目标 268578→131751。之后只有七帧至少三个原片。帧 161、162 各只到两个，其余帧 157、159、163、191、193 的实收速率依次 187040、185136、185216、185512、183592 bps，均未超过估计。21266454 之后再无三个原片的帧。目标停在 131751，码率中位数 350→131，按时长中位数 322→131 kbps，两项退步。
5. 两版最长等待均起于 17566491。原先帧 169 为关键帧，末片补发在 18472734 到达并显示。试验帧 164 是 1229 B 增量帧，原片在 17868788、17886479 交网，18113142、18139725 到达，无需补发。另有帧 163 的第 1、3 号片在反馈 461、463 选中补发，实际出队日志无这两项。原表计 133 次，实发 131 次。`media/repair.rs` 按选中计数，`session.rs` 反馈后还会按 `wanted` 保留队列，不能用选择次数推算线上字节。

### 05729/11 原来的最长等待消失，另一处超时

1. 帧 5 的序号 39 首片从 1194 变为 644 B，抵达 470517→466117。第二片两组均在 470504 到达，首次显示提前 13 µs。帧 53 的首片在 5303122→5299490 抵达，跨过 5300000 报告边界。试验反馈 142 单独报告首片，5325926 到达。帧 54 在 5333280 开编时，排队估计 17834→7153，按编码间隔计的预算 2043→2721 B。
2. 帧 55 在 5487421 完成测量，目标变为 642280→699372。帧 57 首次改变输出，编码器实际目标 2513→2894 B，QP 38→37，载荷 1320→1542 B。帧 58 从 1197 变为 968 B，序号 312 从第二片改为校验，序号 313 首次改变出队时刻。随后的首个不同请求由 5720000 请求帧 59 的两片变为 5780000 请求帧 60 的四片，补发起点 5747553→5808639。7599924 首次改变开编许可，近期量 / 速率窗 8088 / 8664→9608 / 8948。
3. 旧帧 136 在 13399866 的两片与校验中只记录到首片，两次补发中的第二次在 13734276 到达，帧未显示，13748066 结算 skipped。关键帧 138 在 13975633 显示。试验同一采集时刻为帧 140，原片各 696 B，分别在 13431371、13438602 到达，后者触发显示，13467240 确认。没有补发。
4. 新最长等待始于 20466462，两版都是 19 B 载荷，原片 51 B、校验 57 B，**不属于均分范围**。旧序号 1280、1281 原片丢失，校验于 20493813 恢复画面。试验序号 1117、1118 均未到，帧 194 记录两次链路丢失，无补发，20899791 超时。随即产生 18020 B 关键帧 195，补发 8358 B，21074341 显示，21107045 确认，等待 607879。分叉后的序号和丢失结果不同，无法把两次丢失单独归因于某个更早的包。

### 05729/2 同一份反馈多出一个校验包

帧 5 的 1172 B 原片和校验从 1194、42、1200 B 变为 618、618、624 B，均在 433329 交网。首片 468863→464255，第二片同为 468287，显示提前 576 µs。校验从 480163 提前到 475555，进入 480000 的反馈 19。原来的 500000 反馈不再单发。帧 7 第一次不同补发的出队时刻 588458→586555。帧 8 显示 637059→636954，确认从 667139 提前到 666004，越过 666660 的开编入口。近期在途 13683→7104 B，由高于 9620 B 窗变为低于窗。帧 10 从 699993 提前到 666660，均为 8563 B。

全程帧数 391→456，单看校验仅减少 1085 B，补发减少 22632 B，原片多出 34689 B，净增 10972 B。另四项退步是链路丢失 411→438，降速 2→4，码率 P5 和按时长 P5 都由 706 降至 703 kbps。

### 测试边界

开启特性定向 66 项通过，关闭时分片与传输定向 22 项通过。对奇数长度和两组风险长度分别缺两个原片之一或校验，都可以还原相同数据。另查硬编、其他格式、异或、无纠错、两枚校验和片数边界。两版核心 Clippy 含测试均通过。扩大到 media、transport、framecc、cc::report、pacer 后均 153 过 5 败，仍是原有的 `ownership_` 三项、`packet_bounds_keep_the_existing_full_size_capacity_boundary` 和 `packet_capacity_evidence_releases_an_ack_limited_startup`。未修改旧断言。

## 复验

在本分支根目录执行。切到 `241fdc8` 开同名特性跑 `rs_pair_width` 只有不受影响的边界检查通过。以下复验使用 `81fef7b` 或本归档提交，控制组关闭开关。此次主对照使用与该分支修改前同代码的 `28c9e4e` 日志，三场均核对指纹和发量。

```bash
tmp=$(mktemp -d)
mkdir "$tmp/worlds"
unset PEERDESK_ESTIMATOR
cp crates/e2e/bench/ms144/worlds/{513f2901ec789db8,c8699f6bd667384b,93f84b7c8b3abb9b}.world "$tmp/worlds/"
cargo test --release --locked -j1 -p peerdesk-core --lib -- rs_pair_width transport:: --test-threads=1
cargo test --release --locked -j1 -p peerdesk-core --features h264-rs-pair-width --lib -- \
  rs_pair_width transport:: media::repair pacer:: media::admission media::flight framecc \
  lost_fragments progress_marks a_whole_frame --test-threads=1
bin="${CARGO_TARGET_DIR:-target}/release/examples"
for arm in old new; do
  opt=()
  if [[ $arm == new ]]; then opt=(--features peerdesk-core/h264-rs-pair-width); fi
  cargo build -j1 --release --locked -p peerdesk-e2e "${opt[@]}" --example trace --example batch
  "$bin/batch" --jobs 1 --out "$tmp/$arm.csv" "$tmp/worlds"
  for file in "$tmp/worlds"/*.world; do
    h=$(basename "$file" .world)
    "$bin/trace" --departures --encode "$file" "$tmp/$arm/$h"
  done
done
```

[三场原始结果](evidence/2026-12-13/rs-pair-width/experiment.csv) 按世界哈希取同一组完整指标，不改任何门槛。也可使用上步新生成的 `$tmp/new.csv`。两次严格比较有退步即返回非零，分开执行。

```bash
trial=docs/roadmap/evidence/2026-12-13/rs-pair-width/experiment.csv
tmp=$(mktemp -d)
python3 -IB - "$trial" "$tmp" <<'PY'
import csv, runpy, sys
from pathlib import Path
m = runpy.run_path("scripts/ms144_origins.py")
load = m["COMPARE"]["load_strict"]
trial = load(sys.argv[1])
assert len(trial) == 3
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

### 复核所选帧

使用首次复验生成的目录，`replay` 指向包含 `old`、`new` 两组的父目录。

```bash
python3 -IB - "$replay" > "$replay/selected.csv" <<'PY'
import csv
import sys
from pathlib import Path

selected = {
    "513f2901ec789db8": ([5,6,9,68,130,131,168,169],
                         [5,6,9,68,124,125,126,157,159,161,162,163,164,191,193]),
    "c8699f6bd667384b": ([5,53,55,57,58,83,136,137,138,191], [5,53,55,57,58,83,140,194,195]),
    "93f84b7c8b3abb9b": ([5,7,8,9,10,162], [5,7,8,9,10,243]),
}
columns = "frame_id captured_us key payload_bytes link_bps retry_bytes shown_us verdict settled_us".split()
out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow(["world_hash", "arm", *columns, "departures"])

def rows(folder, name):
    with (folder / (name+".csv")).open() as stream:
        return list(csv.DictReader(stream))

for h, sets in selected.items():
    for arm, frames in zip(("old","new"), sets):
        folder = Path(sys.argv[1]) / arm / h
        arrivals = {r["seq"]:r["arrived_us"] for r in rows(folder,"arrivals")}
        tx = rows(folder,"pacing")
        by_id = {int(r["frame_id"]):r for r in rows(folder,"frames")}
        for index in frames:
            frame = by_id[index]
            seqs = (p for p in tx if p["frame"] == str(index))
            events = [":".join([p["seq"],p["kind"],p["fragment"],p["wire_bytes"],
                                p["at_us"],arrivals.get(p["seq"],"NA")]) for p in seqs]
            out.writerow([h, arm, *(frame[k] for k in columns), "|".join(events)])
PY
cmp docs/roadmap/evidence/2026-12-13/rs-pair-width/selected.csv "$replay/selected.csv"
```
