# 已发原片与校验能否共同证明链路恢复

以 `36ebfef` 启用 `h264-held-chain` 为起点，单独验证被动测量。八场原保留方案对主表退 4 项、对冻结表退 55 项。单列先前[校验间隔试验](00-flight-horizon.md)冻结 2→3 的 02683/9。不开主动小帧探测，不改发包时间、报告、期限、补发、升档和基准。

## 先找反例

独立离线记录 `981d106` 已显示，跨帧原片流量低可能来自画面需求小，接近折扣后预算也可能只是排队挤压。02683/4 的 225 实出 1275 B，折扣前预算 884 B。主动分支第二组之前的 317 实出 735 B，排队把预算从 2848 压到 712 B。02683/2 在 15125000 已经确认 157 的两个原片，校验回报仍未送达。只凭原片和同一时间出现的重传不能拼出新的样本。

此前的校验间隔试验允许单原片与校验成组。这里只验证已使用至少八成排队折扣前预算的两个原片和一份校验。要求三个真实批次来自三个不同画面，各自有完整的两个接收间隔。任何一个批次只贡献一份观测。同帧重复回报、到达时间集中、缺失、跨批、重传、硬件编码和过期回报都有反例。

## 一次被动测量如何产生

`fa0461a` 复现了三个独立画面的原片及校验全部到达，发送码率仍连续为 140000 bps，预期在第三次达到 210000 bps。先用默认稳定网络画像建测试时没有校验包，因此改用原本就开启 RS 的无线画像复现。没有改动原有断言。`fc8b5ee` 启用 `h264-passive-service` 后定向 67 项通过。`754ccfe` 补充排队折扣前 2800 B、折扣后 700 B、实出 1612 B 的反例，同一组仍为 67 项通过。

```mermaid
flowchart TD
    A[开编时保留排队折扣前的预算] --> B{软件 H.264 非关键帧且两原片至少用掉八成}
    B -->|是| C{一次出队仅含本帧两个原片与首个 RS 校验}
    C -->|是| D[按实际交网的时刻与序号登记]
    D --> E[按发送历史逐包消费到达报告]
    E --> F{三包结论完整}
    F -->|否| G[只保留最新候选，过期丢弃]
    F -->|是| H{原包和校验全部按序到达，字节及收包跨度足够}
    H -->|是| I[两个间隔取慢者，当前帧只贡献一次]
    I --> J{同一目标码率下累计三个不同的画面}
    J -->|否| K[等下一帧，超时重新累计]
    J -->|是| L[取三个速率的最小值，消费本轮证据]
    L --> M{超过当前容量}
    M -->|是| N[依普通帧上调上限更新估计]
```

- [预算及出队](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/25d48c529a8e4d19f5543bba3efeec1de0b7fd01/crates/core/src/media.rs)。只有本次编码的开始时刻能配对才使用保存的预算。产品 [host.rs](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/25d48c529a8e4d19f5543bba3efeec1de0b7fd01/crates/net/src/host.rs) 和仿真 [lib.rs](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/25d48c529a8e4d19f5543bba3efeec1de0b7fd01/crates/e2e/src/lib.rs) 在已有发送循环前各交出一次批次边界，不改交网调用的时刻、包序号或协议。批次边界信息不能单独用来计算速率。
- [证据窗口](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/25d48c529a8e4d19f5543bba3efeec1de0b7fd01/crates/core/src/media/passive.rs)。当且仅当三个已交网包的序号连续并对应同帧原片 0、原片 1、校验 0 时，才接受已处理回报中的时间。各批总字节不低于 2000，接收跨度不少于 4 ms，且两个接收间隔均为正。对每一段，以后一个包的线上字节除以实际交网间隔和接收间隔加 250 µs 两者中较大者。只取慢的一段。这里测量的是不同帧各自的短间隔速率，仍可能受到接收端批读影响。
- [结算](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/25d48c529a8e4d19f5543bba3efeec1de0b7fd01/crates/core/src/media/network.rs)。一批从首个真实交网包到得到结论要少于 500 ms。相邻有效批的首包交网时刻递增，间隔也要少于 500 ms，沿用 `APP_LIMITED_AFTER_US`。同一份报告先由原估计器处理。新的大帧、关键帧或切换路径会清空这份额外状态。原包进度、起步和静止探测照旧。
- [估计器](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/25d48c529a8e4d19f5543bba3efeec1de0b7fd01/crates/core/src/framecc.rs)。三次观测只产生一次 `Sample::AtLeast`，沿用 1.5 倍的上调上限。它和普通帧下界一样会更新样本计数并清空连续低值。不会写成一个新的探测组，不把校验算入原片流量。排查时在 `trace.txt` 查“小帧同批校验”，再以 `debug.csv` 的反馈处理时间核对。该实验没有向常规逐帧测量表虚构一个帧号。

## 02683/4 的首差

下表均为实际时间，单位 µs。原保留方案和本实验在这三批的交网、逐包接收报告及发送端处理时间相同。三帧在排队折扣前预算均为 884 B，实出分别为 1275、1226、1351 B。

|帧|序号|交网|接收间隔|最后所需报告|可用时间|间隔慢值 bps|
|---|---|---|---|---|---|---|
|225|669–671|23366433|2250、17000|561|23467465|464000|
|228|676–678|23799762|1750、15000|566|23906088|384000|
|230|681–683|23999760|1000、20000|569|24106817|474074|

230 的两个原片由 568 在 24087042 确认。校验 683 的回报晚了 19775。首次分歧在 569 的处理。两版在途均有 1602 B，原版链路预算保持 132826，本版容量从 189752 到 284628，链路预算变为 199239 bps。第 231 帧已在 24099759 交网，不能倒推这次升速改变了它。

第 232 帧在 24166425 开编，目标 221→332 B。两版允许 800 B、实际都是 397 B，序号 686 的出队差别仅为节奏 278366→417549 bps。第 233 帧均在 24233091 开编，目标 788→1183 B，允许 1182→1774 B，实际 726→1870 B。序号 688 的线上长度 758→1194 B，689 从校验变成第二原片。显示由 24270024 延至 24286638。随后的常规测量在 24507、26887 ms 将容量推至 426、568 kbps。实际视频阶段最长等待从约 72 到 138 ms，整场最长等待仍为 208.6 ms。

## 结论和拒绝原因

**拒绝默认启用**。原八场对主表仍退 4 项，对冻结表从 55 项减至 54 项。额外的 02683/9 单列，不计入前两项数字。与原保留方案比较，只有 02683/4 发生变化，其余八场除墙钟外逐列相同。

|02683/4|主表|冻结表|原保留方案|被动测量|
|---|---|---|---|---|
|按帧码率中位 kbps|350|404|193|298|
|按时间码率中位 kbps|322|284|132|199|
|降速次数|6|5|6|5|
|降幅过半次数|3|1|2|2|
|冻结次数|16|4|2|2|
|最长等待 ms|906.2|555.1|208.6|208.6|
|画面帧数|237|310|331|321|
|发送字节|802111|834690|725419|728731|
|探测字节|0|0|0|0|
|补发|226|193|141|149|
|队列丢包|61|61|33|34|
|画面延迟 P95 ms|207.5|146.4|96.6|97.2|

- 原八场对主表退步仍为 02683/4 的两项码率中位，及 05729/2 的延迟 P95 158.9→173.0 ms、卡顿 6→7。对冻结表减少的一项是 02683/4 降速次数回到 5。
- 相对原保留方案，02683/4 严格比较有六项退步。除表中的帧数、发送字节、补发、队列丢包、画面延迟 P95，还有延迟 P50 46.8→47.7 ms。没有额外探测流量仍会因编码预算变大改变后续发包密度与窗口占用。
- 02683/9 在原保留方案、被动测量及主表的指纹均为 `4ea617eb014c1238`，344 帧、冻结 2 次、最长等待 531.5 ms。未重现历史纠错试验的第 3 次冻结。对冻结表仍为相同六项退步，含最长等待 297.7→531.5 ms。
- 主动和被动实验都曾让 02683/4 升速更早，并都没有通过。它们共享的假设是较快的短组交付足以表明提高整帧预算能改善后续显示。实际由估计器和帧预算分别决定链路上限及单帧可用量，再经在途许可、节奏和补发决定后续服务。下一处需要核对的是第 233 帧开始实际负载超过允许值后的服务占用，不能再从样本速度推断这一成本已经解决。

九场单线程回放均成功，严格比较按上述退步返回 1。核心库默认定向 23 项通过，启用定向 67 项通过。扩及 media、transport、framecc、cc::report、pacer，两版均通过 154 项，同名五项原有估计断言失败。Clippy 首轮指出测试中序号窄化与枚举通配，修正后两版核心库含测试均通过，修改文件的格式检查通过。未跑完整 144 场、实网或硬件编码。

## 复验

从本分支根目录运行。产品和仿真功能代码在 `fc8b5ee`，之后仅补测试与文档。两个功能开关分别给出原保留方案和本实验。每次从干净构建命令开始，后一个功能开关依赖前一个。主表和冻结表不改动。

```bash
tmp=$(mktemp -d)
mkdir "$tmp/worlds"
cp crates/e2e/bench/ms144/worlds/{4470478e18e2e176,513f2901ec789db8,585ee80ec37407b8,5591320589438eb6,b27c975a770c74fa,14527fbe1837c0d5,93f84b7c8b3abb9b,c8699f6bd667384b,1394dadc6e7c10ad}.world "$tmp/worlds/"
cargo test --release --locked -p peerdesk-core --lib -- passive_service held_chain transport::
cargo test --release --locked -p peerdesk-core --features h264-passive-service --lib -- \
  passive_service held_chain transport:: media::repair pacer:: media::admission media::flight framecc lost_fragments progress_marks a_whole_frame
for feature in h264-held-chain h264-passive-service; do
  cargo build --release --locked -p peerdesk-e2e --features "peerdesk-core/$feature" --example batch --example trace
  bin="${CARGO_TARGET_DIR:-target}/release/examples"
  "$bin/batch" --jobs 1 --out "$tmp/$feature.csv" "$tmp/worlds"
  "$bin/trace" --departures --encode "$tmp/worlds/513f2901ec789db8.world" "$tmp/$feature"
done
```

对[原保留方案](evidence/2026-12-13/passive-service/held.csv)和[本实验](evidence/2026-12-13/passive-service/experiment.csv)复核。按原八场及新增种子分开比较。各次检查都执行，最后返回最差退出码。

```bash
python3 -IB - <<'PY'
import csv, runpy, subprocess, sys, tempfile
from pathlib import Path

m = runpy.run_path("scripts/ms144_origins.py")
load = m["COMPARE"]["load_strict"]
out = Path("docs/roadmap/evidence/2026-12-13/passive-service")
held, experiment = [load(out / f"{name}.csv") for name in ("held", "experiment")]
assert len(experiment) == 9 and held.keys() == experiment.keys()
extra = "1394dadc6e7c10ad"
assert extra in held
refs = {"held": held, "main": load(m["MAIN"]), "history": load(m["BASE"])}
rc = 0
with tempfile.TemporaryDirectory() as tmp:
    for name, is_extra in [("eight", False), ("seed9", True)]:
        keys = [k for k in experiment if (k == extra) == is_extra]
        for label, rows in [*refs.items(), ("experiment", experiment)]:
            with (Path(tmp) / f"{label}.csv").open("w", newline="") as f:
                writer = csv.DictWriter(f, fieldnames=next(iter(rows.values())).keys())
                writer.writeheader()
                writer.writerows(rows[k] for k in keys)
        for label in refs:
            print(name, label, flush=True)
            check = subprocess.run([sys.executable, "-IB", "scripts/paired-compare.py", "--strict",
                                    f"{tmp}/{label}.csv", f"{tmp}/experiment.csv"])
            rc = max(rc, check.returncode)
sys.exit(rc)
PY
```
