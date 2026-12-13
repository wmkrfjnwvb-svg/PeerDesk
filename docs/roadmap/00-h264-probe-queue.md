# 05719 同帧尾队列和首组探测

**结论为拒绝合入。** 从 `ce41f97` 单独切分支。先对齐[首差归因](00-ms144-causality.md)、[交接反例](00-ms144-probe-boundary.md)和[真实出队](00-pacer-departures.md)。原来分别按乱序和关键帧确认筛选探测资格，两次试验均有其他指标变差。这里不再改变起探、估计、编码、关键帧确认或组速。只问已授权的探测组与发送中的帧余下分片由谁先交网。

05719 的 12 个种子在 `7dc5c01` 对冻结共退 136 项。历史前缀中 1–8、11 在 75000 µs 已有同一关键帧的部分原片交网，首组探测插入，原片间隔 34928 µs。其余 9、10、12 没有这个断点。选 1、8 复现与 12 对照。两目标在此次基准上都于 74347 送出片 6，75000 给出探测组时还有 6 个原片和 2 个校验。末探与 5 个原片在 109275 一起交网，发送时刻和实际接收回报需分开核对。

试验限定软件 H.264。只有尚未起发的一组遇到已开始传输的同帧普通队列才保护这段连续的队首。沿用媒体令牌，只完成这一帧已有的尾片，收尾后立即交给探测组。若待发片已撤销、前方出现重传或原队列已经换帧，原先的探测调度直接接手。不让后续帧延长等待，也不移动已发出首包的探测组。单组包数和内容不变，按真实出队时刻记录。后续调度随报告变化，整场探测量仍可能变化。

## 首条差异与干预点

按 [93aaefc 与 7ebd23e5 的短回放](00-ms144-causality.md#复验方法)逐行查 `S` 记录。种子 1–8、11 的序号 6–10 都在 66666 µs 发出，原片序号 #11 从 71562 变成 70330，#12 从 76930 变成 74347。到 #13 才改变了包的类型，冻结版在 82300 发原片，v1 在 75000 发探测。九个种子的首个差异发生得更早，8 场首差能由单独还原声明原片总数消除，种子 6 首差来自首份到达报告的下界。这 9 场占交接表的 97 项退步，其余 3 场占 39 项。数量表示同处一个分组的现象，不能归因给探测。

```mermaid
flowchart TD
    A[软件 H.264 已授权探测组] --> B{无在排探测组且队首为非首原片}
    B -- 否 --> G[沿用原有探测组时钟]
    B -- 是 --> C[记录队首帧号]
    C --> D{同帧原片或校验仍在队首}
    D -- 否 --> G
    D -- 是 --> E{媒体令牌为正}
    E -- 否 --> F[等待媒体令牌到期]
    F --> D
    E -- 是 --> H[交网一片并扣原有额度]
    H --> D
    G --> I[组结束后恢复常规队列]
```

在 `575dc64` 运行下面的核心测试，三个新例两红一绿。旧实现直接起探使应为 2010 µs 的下次唤醒变成 0，令牌恢复后也先只发一个探测包。撤销、换帧和重传插队的对照已绿。`1f3bf77` 将帧尾判定放到 [Pacer](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/e89c2f24c831492d293e9630602b4729c09345ec/crates/core/src/pacer.rs) 并与 `next_due` 共用。仿真和产品共用 [MediaSender 的交接](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/e89c2f24c831492d293e9630602b4729c09345ec/crates/core/src/media.rs)，实验开关默认关闭。实验打开时核心库 633 项、默认构建 630 项全绿，实验核心库含测试的 Clippy `-D warnings` 通过。

## 三场裁决

[A 原版](evidence/2026-12-13/probe-queue/base.csv)取 `ce41f97`，三行除墙钟外均与交接 `7dc5c01` 相同。[B 调序](evidence/2026-12-13/probe-queue/trial.csv)取 `1f3bf77`。六次逐包回放与各自批处理的整场指纹相符。两臂对照还有 [A 逐组](evidence/2026-12-13/probe-queue/base-groups.csv) 和 [B 逐组](evidence/2026-12-13/probe-queue/trial-groups.csv)。没有一项严格门槛、断言或基准被改动。

|种子|对冻结退步 A→B|B 对 v1 退步|B 对交接或 A 退步|冻结次数 A→B|最长等待 ms|画面 P95 ms|发送字节|补发片数|
|---|---:|---:|---:|---:|---:|---:|---:|---:|
|1|13→14|15|16|0→1|161.2→338.1|78.3→81.3|7275852→6711357|640→493|
|8|14→11|8|8|0→0|176.9→179.3|96.1→100.6|7142632→7081559|628→545|
|12|14→14|0|0|1→1|248.2→248.2|73.1→73.1|6736252→6736252|459→459|

**拒绝，不扩围。** 三场原来对 v1 无退步。B 对冻结从 41 项降至 39 项，但对 v1 退 23 项，对交接退 24 项。冻结原先 500 ms 内恢复的 33 段均保持过线，不代表每段都没有变慢。对照 12 的第二帧直到 99999 才发布，首探已经起发，A 与 B 的出队、到达、反馈、帧表和调试事件逐文件相同。

先前两次实验筛选起探。本次保留首组，但三次都把关键帧按时送达和后续控制节奏解耦作为可行前提。实测局部省下了补发字节，随后探测组时刻和开编预算同时改变。下个可独立检验的问题是无后继时，能否在真实发送预算内让接收端尽早获得整帧缺失的证据。眼下只有一例整帧双丢链条，没有据此改策略。

## 交接以前与以后

以 `--temporal` 重放。两目标的 A 臂在 120000 µs 各请求第二帧的片 7–12，发端在 147254、147397 处理时逐片判过早。140000 再请求片 8–12，发端分别于 167681、166264 收到，已达到最小补发间隔而帧确认尚未到。两场都发出五片，线上 5517、5598 字节。此时种子 1 早在 144628 收全原片并显示。种子 8 于 144009 收到第一片校验，修复片 11 后显示，原片 11 在 144216 抵达。两场补发最早到达为 195055、192697，都晚于显示。由到达记录可做事后核对，发送时并不知道已经实显。

两目标的 B 臂与 A 臂都从同一序号 13 开始分叉。B 在 78367 交网片 7，与片 6 仅隔 4020 µs。两边的首组都是 16 包，每包 1200 字节，15 个间隔各为 2285 µs。原先的末探与 5 个原片同批共 7170 字节，B 末探仅 1200 字节。B 的首探与最后一个校验同批共 2400 字节。B 在 120000 只请求片 11、12，各发出一份片 11 的补发，仍均晚于实显。单位为微秒或线上字节。

|种子与臂|帧 2 末原片|首组起止|帧 2 显示|帧 2 补发时刻与字节|帧 2 确认|
|---|---:|---:|---:|---:|---:|
|1 A|112942|75000–109275|144628|167681 / 5517|187619|
|1 B|98460|104970–139245|125401|145476 / 1194|167643|
|8 A|112941|75000–109275|144009|166264 / 5598|185469|
|8 B|98459|105252–139527|124514|145498 / 1194|166226|

即使保留首组授权、间隔和数量，后续组仍会变化。两场第二组从 175000 延至 225000，第三组从 275000 延至 350000。帧 3 两边都在 299997 开编。种子 1 的链路速率输入从 5376000 降到 2900716 bit/s，编码器预算 22400 降到 12086 字节。种子 8 则从 5694914 降到 2940918 bit/s，23728 降到 12253 字节。帧 3 的内容字节、包序及后续网络样本都已分开。

### 足以拒绝的反例

种子 1 在 3966627 的相同采集时刻，A 的帧 53 于 3993219 显示。B 的帧 55 仅含一片原片和一片校验，序号 710、711 同刻发出，均丢失，帧记录为链路丢包 2、队列丢包 0。4199958 才发布帧 56，反馈 79 在 4240000 生成并请求整帧 55，4265615 发出补片 784。帧 56 已在 4253473 恢复两片后等待。4304772 补片到达后一起解出两帧，只显示 56。从原采集到显示为 338145 µs。此处只能定位实际的等待来源。包序早已改变，不能把同一个包假定为两臂都遭遇同一个丢包事件，也不能将这次冻结唯一归因给某个探测包。

## 复验

在实验分支的仓库根目录用 Bash 运行。两臂都显式启用 `--temporal`。此前另跑过未启用的三场原版，除墙钟外与 v1 相同，用于校验输入，不混进正式比较。仓库另一个提交 `f1e312b` 归档了交接表，下面只读这份 CSV。每条命令均可单线程运行。

```bash
set -eu
unset PEERDESK_ESTIMATOR
out=$(mktemp -d)
ev=docs/roadmap/evidence/2026-12-13
git show "f1e312b:$ev/h264/7dc5c01-ms144.csv" > "$out/7dc5c01-all.csv"
cargo test --release --locked -j1 -p peerdesk-core --features h264-probe-queue --lib -- probe_queue --test-threads=1
mkdir "$out/worlds"
for h in a838502c29820404 298691bd30322397 2c04f3170d24dc96; do
  cp "crates/e2e/bench/ms144/worlds/$h.world" "$out/worlds/"
done
for arm in base trial; do
  flag=()
  if [[ $arm == trial ]]; then flag=(--features peerdesk-core/h264-probe-queue); fi
  cargo build --release --locked -j1 -p peerdesk-e2e "${flag[@]}" --example trace --example batch
  bin=${CARGO_TARGET_DIR:-target}/release/examples
  for world in "$out"/worlds/*.world; do
    h=$(basename "$world" .world)
    mkdir -p "$out/$arm/$h"
    "$bin/trace" --temporal --departures --encode "$world" "$out/$arm/$h"
  done
  "$bin/batch" --temporal --jobs 1 --out "$out/$arm.csv" "$out/worlds"
  python3 -IB scripts/pacing.py --groups "$out/$arm"/*/pacing.csv > "$out/$arm-groups.csv"
done
python3 -IB - "$out" <<'PY'
import csv, pathlib, runpy, sys
out = pathlib.Path(sys.argv[1])
m = runpy.run_path("scripts/ms144_origins.py")
load = m["COMPARE"]["load_strict"]
base = load(out / "base.csv")
for key, src in (("frozen", m["BASE"]), ("v1", m["MAIN"]), ("reference", out/"7dc5c01-all.csv")):
    raw = load(src)
    with (out / f"{key}.csv").open("w", newline="") as file:
        w = csv.DictWriter(file, list(next(iter(raw.values()))))
        w.writeheader()
        w.writerows(raw[h] for h in base)
for arm in ("base", "trial"):
    for h, r in load(out / f"{arm}.csv").items():
        assert (out/arm/h/"phases.txt").read_text().strip().endswith(r["fingerprint"])
for h, r in load(out/"reference.csv").items():
    assert all(base[h][k] == r[k] for k in r if k != "wall_ms")
PY
for ref in frozen v1 reference base; do
  for arm in base trial; do
    python3 -IB scripts/paired-compare.py "$out/$ref.csv" "$out/$arm.csv" --strict || echo "$ref 对 $arm 未通过"
  done
done
python3 -IB scripts/ms144_origins.py idle "$out/frozen.csv" "$out/trial.csv" --previous "$out/base.csv"
```

按 `pacing.csv` 的 `seq` 连接 `arrivals.csv`，仅取 `frame=2` 区分原片、校验和补发。按 `feedback.csv` 的 `nacks`、`scheduled` 及 `debug.csv` 的 `retry` 核对同一片的两端时刻。`frames.csv` 的 `last_send_us` 包含补发，原片末时刻必须从出队表直接取。探测组用首个 `group` 单独核对每包时刻。
