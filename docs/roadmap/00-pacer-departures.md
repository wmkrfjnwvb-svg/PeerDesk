# 00　26 场 H.264 实际出队核查

2026-12-13。沿用[首探交接实验](00-ms144-probe-boundary.md)的 21 个首探切入关键帧样本和 5 个对照。使用 `f933f6c` 编译的真实 H.264 软件回放，每场 33 秒，未调整策略。样本按已有现象选取，不能估算全体的出现率。

[逐场摘要](evidence/2026-12-13/causality/pacing-summary.csv)和[逐组对照](evidence/2026-12-13/causality/pacing-groups.csv)共覆盖 128396 包、44547 批。各场指纹、总发量和探测量与主对照逐一相同。每批普通令牌扣减等于所有非探测包的线上字节减每包 20 字节头，按批只结算一次。首探位置、受影响帧号和两片间隔均与 [handoff.csv](evidence/2026-12-13/causality/handoff.csv) 的原始观察窗一致。

|66 个组尾|组数|同批原片|同刻合计字节|
|---|---:|---:|---:|
|前后原片同帧，同批恢复|21|5|7170|
|前后原片跨帧，同批恢复|10|12–14|15528–17916|
|后续时刻才发原片|35|0|1200|

31 次同批恢复后普通令牌均为负。ms-02560/6 和 ms-05719/1 的第一组都在 109275 微秒、第 21 批一起发出末探与 5 个原片，令牌从回填后的 4800 减去 5870 到 −1070。两场混发峰值分别为 7170、16722 字节，整场峰值为 22392、23880 字节。仅 ms-02605 的 2、6、12 三个种子混发峰值等于全程峰值。26 场最大突发在 ms-05719/11 的 24208085 微秒，33 个重传包共 39402 字节。只限制探测无法覆盖这种突发。

## 复验

从仓库根运行，使用包含 `f933f6c` 的未改调度版本构建 `trace`。下例固定该提交并把输出放入空目录。原始逐包表留在本地，归档只含轻量摘要。

```bash
set -euo pipefail
unset PEERDESK_ESTIMATOR
ev="$PWD/docs/roadmap/evidence/2026-12-13/causality"
out=$(mktemp -d)
mkdir "$out/src"
git archive f933f6c -- Cargo.toml Cargo.lock rust-toolchain.toml .cargo crates third_party config |
  tar -x -C "$out/src"
(cd "$out/src"
 CARGO_TARGET_DIR="$out/target" cargo build --release --locked -j1 -p peerdesk-e2e --example trace)
while IFS=, read -r h rest; do
  if [[ "$h" == world_hash ]]; then continue; fi
  "$out/target/release/examples/trace" --departures "crates/e2e/bench/ms144/worlds/$h.world" "$out/$h"
done < "$ev/handoff.csv"
export LC_ALL=C
python3 -IB scripts/test_pacing.py
python3 -IB scripts/pacing.py "$out"/*/pacing.csv > "$out/pacing-summary.csv"
python3 -IB scripts/pacing.py --groups "$out"/*/pacing.csv > "$out/pacing-groups.csv"
for file in pacing-summary.csv pacing-groups.csv; do diff -u "$ev/$file" "$out/$file"; done
```

`peak_wire` 汇总同一微秒的所有出队批次，`peak_batch_wire` 只取最大单批。`mixed_ticks` 是同刻含探测和原片的时刻数，`peak_mixed_wire` 取这些时刻总字节峰值，并列时记录最早时刻。`probe_wire` 在逐组表为该组累计字节，`tail_wire` 等字段统计末探所在整个时刻。`tokens_*` 与 `queued_packets` 只属于末探所在批次，不按包累加。同刻若有多组，不能把逐组的时刻总量再次相加。

`split_frame` 要求组前后紧邻的原片属于同一帧，且组内没有原片。`gap_us` 是这两片的发送间隔，包含正常节奏。`resume` 只看末探之后首个原片，`batch` 为同批，`same_us` 为同刻另一批，`later` 为后续时刻，`unseen` 为未观察到。若有连续探测组，中间等待不能直接分摊给某组。纠错和重传计入发量，不算作原片恢复。所有时刻均为仿真交给网络的时间。

## 协议格式有没有引入额外流量

**按包计，主表没有漏掉外头。按控制量计，存在三种不同口径。** 使用上文同一批 `f933f6c` 回放，每场指纹与主对照一致。逐帧核对 `frames.csv` 的交网字节和 `pacing.csv` 的实际片号、包长。下面的“线上”仅指仿真前向应用数据报，含 PeerDesk 头和入网后被丢弃的包，不计反向反馈、IP、UDP 或真实中继的封装。

|26 个世界|包数|线上 B|组成|
|---|---:|---:|---|
|原片|88730|98453521|编码载荷 95614161，另加每包 32 B|
|RS 校验|25895|29475441|每包 32 B、RS 前缀 6 B、与该帧最长原片等长的校验符号|
|补发|12424|13872979|实际请求后出队的原片，每次按该片原有长度结算|
|探测|1347|1616400|每包 1200 B，按组控制|
|总计|128396|143418341|26 场逐一等于主对照 `sent_bytes`|

- `e2e/src/lib.rs::send_ready` 取 `encode_datagram` 完成后的长度，`session.rs` 累计到每阶段，再汇总为发送量。发送端 `MediaSender::on_packet_sent` 交给逐包估计器的尺寸也含 20 B 外头。
- `7ebd23e5` 的 `core/src/media.rs:1664,1672,1835` 按包体记发布时的在途和发送统计，补发单列处理，时点与实际出队不同。`pacer.rs:226–232` 普通令牌只扣包体。原片、校验和补发合计 127049 包，对应外头 2540980 B 没扣普通令牌。探测不再扣普通令牌。不能把这些差额再加到主表，也不能据此直接调整在途门。
- `93aaefc` 和 `7ebd23e5` 的 `core/src/media.rs:1524 → 1620` 都按 1200−20−12−6＝1162 B 切片，`transport.rs::rs_parity_for` 取向上取整的校验数，`rs.rs::encode` 按最长原片补齐。原片一般最多 1194 B，校验最多 1200 B。未发现 v1 新增固定开销。这些共同成本随编码长度、重传和交网时序变化而放大。

### 尾片与重复数据

按 [26 场逐场表](evidence/2026-12-13/causality/rs-width.csv) 统计，共 12764 帧。H.264 的 `FrameHeader` 另有 6 B，已经包含在编码载荷。只在长度算式中扣去它，20 场的 43 帧会少一片，原有极短尾片的净载荷合计 152 B。只假设不用给 RS 预留 6 B 而改按 1168 B 切，26 场有 297 帧会减少片数。这两个数有交集，**都不是可直接去掉的包**。帧头承载格式、关键帧和尺寸，满长原片的校验仍需容纳 RS 前缀。

2614 帧只有一个原片，每帧还发一个校验包，合计 1538241 B。此时矩阵系数为 1，去掉前缀后的校验符号就是原片数据。副本提供抵抗单次丢包的能力，删掉它会改变包事件与可恢复性。以下估算完整保留这种保护。

### 保留包身份的离线字节对照

**仅替换 RS 符号宽度。** 固定每帧编码载荷 L、原片数 k、校验数 m，保留同样的包顺序、片号、探测、补发对象与次数。把每个非末片的宽度由 `min(1162,L)` 改为 `ceil(L/k)`，末片取余数。现有 RS 前缀已分别传递正常片长度与末片长度。若普通片缩短 d 字节，末片增长 `(k−1)d`。记已有补发共 r 次，其中 t 次是末片。

```text
原片总长变化 = 0
校验节省 = m × d
补发节省 = (r − k × t) × d
净节省 = (m + r − k × t) × d
```

按原实发序列重新求和，26 场全部净省，合计 1519326 B，占 1.06%。校验省 1940741 B，补发反增 421415 B。其中 1368 帧净增 337751 B。02683/4 仅省 2369 B，05729/11 省 48250 B。整场能省不代表等待中的那一帧会受益。

**两片一校验是有独立约束的一种情况。** 2297 帧中 2296 帧三包同批发出。若没有更多排在它们后面的包且同批起始令牌相同，首片缩短不妨碍次片出队，原片合计长度不变也不妨碍校验出队。末片只补发一次时，变长的开销最多刚好抵消校验节省。固定事件后有 2254 帧净省、41 帧持平、仅 2 帧增加，合计省 670301 B。两例都落在已知等待反例中。

|世界与帧|三包同刻交网 µs|原包与校验 B|末片补发 µs|原总量→试算总量 B|
|---|---:|---|---|---:|
|02683/4 帧 130|11566551|1194、728、1200|11848083、11931064、11988604、12049784|6034→6733|
|05729/11 帧 136|13399866|1194、1152、1200|13510433、13627152|5850→5871|

05729/11 的帧 136 正好位于主对照最长等待的起点。在这两个固定补发序列中，任何缩短首片、等量加长末片的方案都会增加这一帧总量。补发次数只在事后已知，不能作为发包前的筛选依据。原始顺序下两片总长不变，直达时也不能假定解码更早。缩短校验仅在确需纠错或后续共享队列时可能缩短等待。

实际改变包长会影响令牌余量、后续出队、延迟、丢弃、原片测量扣除首包的字节以及再次请求的片号。这里没有改变产品或仿真，也没有用线下重算结果替换验收表。若后续做闭环试验，第一处校验长度变化前先比编码和同批释放，再查上面两帧的原片、补发、参考恢复、显示和双表，不能声称真实包事件或等待已保持。

### 按原日志复核

接上文的 `out` 和 `ev`。从同一批出队记录重建每次补发的包长，逐帧检查公式与逐包求和一致。另检查每一组不同的载荷长度和校验数。

```bash
python3 -IB - "$out" "$out/shapes" > "$out/rs-width.csv" <<'PY'
import csv
import sys
from pathlib import Path
from collections import Counter, defaultdict

def rows(path):
    with path.open() as source:
        return list(csv.DictReader(source))


fields = ("frames payload orig parity rtx probe original_B parity_B rtx_B probe_B "
          "one one_parity_B multi changed parity_saved rtx_saved larger larger_B "
          "pairs pair_saved_frames pair_extra pair_extra_B same_batch two_saved tail_rtx no_rtx_saved net_saved frame_cross tail_B width_cross").split()
report = csv.writer(sys.stdout, lineterminator="\n")
report.writerow(["world_hash", "name", "seed", *fields])
root = Path(sys.argv[1])
ev = Path("docs/roadmap/evidence/2026-12-13")
main = {r["world_hash"]: r for r in rows(ev / "pre-fix.csv")}
shapes = set()
for case in rows(ev / "causality/pacing-summary.csv"):
    h = case["world"]
    src = root / h
    ref = main[h]
    assert (src / "phases.txt").read_text().strip().endswith(ref["fingerprint"])
    ledger = Counter()
    by_frame = defaultdict(lambda: defaultdict(list))
    batches = defaultdict(set)
    for i, p in enumerate(rows(src / "pacing.csv")):
        kind, size = p["kind"], int(p["wire_bytes"])
        assert int(p["seq"]) == i and kind in ("original", "parity", "probe", "rtx")
        ledger[kind + "_B"] += size
        ledger["orig" if kind == "original" else kind] += 1
        if kind != "probe":
            if kind != "rtx":
                batches[p["frame"]].add(p["batch"])
            by_frame[p["frame"]][kind].append((int(p["fragment"]), size))
    for frame in rows(src / "frames.csv"):
        f = by_frame.pop(frame["frame_id"])
        L = int(frame["payload_bytes"])
        k = (L+1161)//1162
        m = len(f["parity"])
        old, new = min(L,1162), (L+k-1)//k
        sizes = [old+32]*(k-1) + [L-(k-1)*old+32]
        assert sorted(f["original"]) == list(enumerate(sizes))
        assert k != 2 or m == 1
        assert 0 < m <= k and m+k <= 256 and 0 < L-(k-1)*new <= new
        assert sorted(f["parity"]) == [(j,old+38) for j in range(m)]
        assert all(0 <= j < k and n == sizes[j] for j,n in f["rtx"])
        for kind,col in (("original","media"),("parity","parity"),("rtx","retry")):
            assert sum(n for j,n in f[kind]) == int(frame[col+"_bytes"])
        shapes.add((L,m))
        d = old-new
        tail = sum(j == k-1 for j,n in f["rtx"])
        delta = d*(len(f["rtx"])-k*tail)
        saved = d*m + delta
        alt = [new+32]*(k-1) + [L-(k-1)*new+32]
        fixed = sum(alt) + m*(new+38) + sum(alt[j] for j,n in f["rtx"])
        assert saved == sum(n for packets in f.values() for j,n in packets) - fixed
        cross = (L-6+1161)//1162 < k
        ledger.update(frame_cross=cross, tail_B=(sizes[-1]-32)*cross,
                      width_cross=(L+1167)//1168 < k, frames=1, payload=L,
                      one=k==1, one_parity_B=m*(old+38)*(k==1),
                      multi=k>1, changed=d>0, parity_saved=d*m, rtx_saved=delta,
                      larger=saved<0, larger_B=max(0,-saved), pairs=k==2, pair_saved_frames=k==2 and saved>0,
                      pair_extra=k==2 and saved<0, pair_extra_B=max(0,-saved)*(k==2),
                      same_batch=k==2 and len(batches[frame["frame_id"]])==1,
                      two_saved=saved*(k==2), tail_rtx=tail*(k>1), no_rtx_saved=saved*(not f["rtx"]), net_saved=saved)
    assert not by_frame and ledger["frames"] == int(ref["frames"])
    assert sum(ledger[k] for k in ("orig","parity","rtx","probe")) == int(case["packets"])
    assert sum(ledger[k+"_B"] for k in ("original","parity","rtx","probe")) == int(ref["sent_bytes"]) == int(case["total_wire"])
    report.writerow([h, ref["name"], ref["seed"], *(ledger[k] for k in fields)])
with Path(sys.argv[2]).open("w") as output:
    for L,m in sorted(shapes):
        print(L,m,file=output)
PY
cmp "$ev/rs-width.csv" "$out/rs-width.csv"
wc -l "$out/shapes"
```

在本分支仓库根验证现有的 `fragment`、`rs_parity_for` 和 `Reassembler`。用确定性数据覆盖 7949 组实际长度和校验数，每组分别缺首片和末片，第一枚校验即恢复全部原始字节，15898 次通过。单片的两次缺失位置相同。这里验证纠错格式，无视频内容、显示或等待结论。

```bash
cat > "$out/width.rs" <<'RS'
use peerdesk_core::{
    transport::{fragment, rs_parity_for, Fec, Reassembler},
    Time,
};
fn main() {
    let mut tests = 0;
    for line in std::io::stdin().lines() {
        let row = line.unwrap();
        let v: Vec<usize> = row.split_whitespace().map(|s| s.parse().unwrap()).collect();
        let (n, m) = (v[0], v[1]);
        let k = n.div_ceil(1162);
        let width = n.div_ceil(k);
        let data: Vec<u8> = (0..n).map(|i| (i * 53 + i / 257) as u8).collect();
        let orig = fragment(1, 1, &data, width).unwrap();
        let rs = rs_parity_for(&orig, (m * 1000 / k) as u16);
        assert_eq!((orig.len(), rs.len()), (k, m));
        assert!(rs
            .iter()
            .all(|r| r.data.len() == width + 6 && r.data.len() <= 1168));
        if k == 1 {
            assert_eq!(&rs[0].data[6..], data);
        }
        for missing in [0, k - 1] {
            let mut rx = Reassembler::new(50000, 8);
            rx.set_fec(Fec::Rs);
            rx.set_keyframe_grace(true);
            for (i, p) in orig.iter().enumerate() {
                if i != missing {
                    assert!(rx.push(Time::ZERO, p.clone()).unwrap().is_none());
                }
            }
            let frame = rx.push(Time(1), rs[0].clone()).unwrap().unwrap();
            assert_eq!(frame.data, data);
            tests += 1;
        }
    }
    println!("{tests}");
}
RS
cargo build --release --locked -j1 -p peerdesk-core
release="${CARGO_TARGET_DIR:-target}/release"
rustc --edition=2021 -C panic=abort -C opt-level=1 \
  --extern peerdesk_core="$release/libpeerdesk_core.rlib" -L dependency="$release/deps" \
  "$out/width.rs" -o "$out/width"
"$out/width" < "$out/shapes"
```
