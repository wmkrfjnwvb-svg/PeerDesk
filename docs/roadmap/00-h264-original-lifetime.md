# 原片送达证据的寿命和用途

**02683/4 在原始 v1 中会回升。** 直接使用[首差回放](00-ms144-causality.md)的两份历史源码和只读观测补丁，从起点重放同一世界。冻结版 `93aaefc` 指纹为 `a7049c8b7c7df792`，冻结 4 次。主对照 `7ebd23e5` 指纹为 `fb9d24a54c8536fe`，冻结 16 次。两份完整小帧窗口输出和既有记录逐行一致。没有开启撤销原片总数或旧报告下界的开关。

以下时间均为 µs，速率均为 bps。先读实际 M 行。v1 在 12030710 结算帧 131 后容量降为 181936，15687630 回到 191896，20109504 为 192000，21587056 升至 251904，22507196 至 333768，22766104 至 500652，24148242 为 581024。冻结版在 15269651 降到 183000，24127198 回到 289740，24866916 回到 577728。**一直没有回升的是独立试验 `81fef7b` 的均分分支。** 它在 12169770 后停在 188216，目标为 131751。

## 从反馈可见时刻核对

```mermaid
flowchart TD
    S["交网序号、帧号、长度和发送钟"] --> K{"原片？"}
    K -->|否| X["探测、补发、校验只标记干扰"]
    K -->|是| R{"首次处理的报告有到达时间？"}
    R -->|否| N["未结算或明确未到，均不贡献字节"]
    R -->|是| A["从首包交网计龄，至最后所需报告被处理"]
    A --> W{"两秒内跨帧至少三包，双侧跨度足够？"}
    W -->|否| B["不足、批读或过期"]
    W -->|是| T["保留帧间停顿，计算发送与接收较低值"]
    T --> U{"七成折算后高于当时目标？"}
    U -->|否| L["无法证明有上调空间，不能据此判拥塞"]
    U -->|是| C["复核送达总历时、冗余穿插及旧估计器是否已响应"]
```

[脚本](https://github.com/wmkrfjnwvb-svg/PeerDesk/blob/fe0e9e3f9e8c02bb53b1cc5207d905f51f6ba99e/scripts/original_lifetime.py)只处理离线日志，不读链路真值、未来显示或输入脚本。历史 S 和 R 记录分别对应交给网络与发送端实际处理到达报告的时刻。新版诊断用 `pacing.csv`、`feedback.csv` 和 `debug.csv`。按序号去重，首次已结算为缺失的包不靠后来回执续期。未处理的报告不可用。选观察区间下界 12030710 对齐 v1 深降之后的交网事件，不作为策略条件。

- 默认把至少三个原片的帧作为分界，只在连续的一片或两片帧之间枚举。允许首尾帧不完整、跳过未报告和已报告未到的原片。按发送顺序枚举连续的已到原片，首尾分属不同帧，至少三个原片。每个窗口只计算一次，时刻取所需回报全部可见的最早时刻。不同窗口可大量重合，不能当作独立证据。按整帧片数分界是回看时的诊断分组，不能直接照搬成实时策略。
- 取首个原片交网到该时刻的总历时，超过办公画像的 2 秒排除。已在途的时间也计入寿命。同一份回报到达得晚只会缩短余寿。取报告处理**前**的目标，不用此次反馈的新目标判定此次能否触发。
- 沿用 `cc/delivery.rs` 的双侧区间口径。发送跨度扣同刻末批中最大的一个原片，接收跨度扣最早同刻的最大原片。具体扣除的是分子字节。各自跨度都要达到 4000，接收跨度另加一个 250 的报告刻度。**绝不从分母减去桌面停发、等反馈或排队的时间。** 取较慢速率，按现有 `FrameCc` 利用率七成折算，与目标比较。另算总实收字节除以首包交网到可见的本地总历时。这会把回程也算进去，仅用来检查打折后的余量。
- 较严格的筛选另需区间各帧完整，至少 2000 B，按序到达且时钟严格递增，相邻发送间隔少于 500000，首末所选包之间没有探测和补发。再按总历时小于 500000 统计短寿命组，沿用 `APP_LIMITED_AFTER_US` 作区分。跨帧间的校验包从不贡献分子。所有通过较严筛选的窗口都仍穿插校验，没有观测到可与校验占用完全隔离的一组。
- 较短区间无法排除终端批读，较长区间可能由源画面限速。即使通过大小与顺序检查也未证明网络持续饱和。低速读数没有降速含义。这里检查的是窗口首次可见时有无上调空间，没有把同一证据反复留到控制器后来降速再用。

## 反例和可用范围

[逐组数据](evidence/2026-12-13/causality/original-lifetime.csv)中的“宽松”已经包含未满 2000 B、乱序及补发干扰窗口。末序号指不同最后原片数。“短寿命”是较严筛选的子集。所有小帧宽松窗口中，按双侧较低值可上调的数量均为 **0**。延长保留期到两秒，也没有新机会。最后一列允许三片及以上大帧后，仅按双侧较慢速率统计过线次数。

|世界及来源|宽松|末序号|完整|较严|短寿命|只按发送可上调|混入大帧后过线|
|---|---:|---:|---:|---:|---:|---:|---:|
|02683/4 冻结|2488|158|1654|956|293|0|4|
|02683/4 v1|438|56|301|223|46|0|1|
|02683/4 保留参考|3857|198|2872|2112|453|0|1|
|02683/4 主动探测|3046|185|2129|1399|417|0|0|
|02683/4 被动三包|3040|181|2309|1302|403|0|0|
|02683/4 两片均分|3473|193|3115|2553|416|1|0|
|05729/2 主对照|371|76|30|12|12|0|0|
|05729/11 主对照|415|88|70|48|47|0|0|

1. **原片本身不足。** v1 最接近提速的窗口来自帧 134–135。序号 422、424、425 共 2476 B，交网 12733206 和 12833205，最后回报处理于 12988545。发送 102561，接收 96338，总历时折算 77575，连目标 127355 都没达到。同期主对照的 105 次开编中，原有只读 `original_state` 已有 90 次 measured、14 次 sparse、1 次 batched。90 次中按七成折算仍无一次高于当时目标。
2. **穿插校验的假阳性。** 两片均分的帧 268、269 实出载荷 1459、1726 B，与排队折扣前预算 877 B 对照，确有需求。原片 800、801、803、804 共 3313 B，发送跨度 99999，接收跨度 112500。27387608 已得到四片报告，发送 193441 略过当时容量 188216，接收只有 181002，全程 141068。若把其间序号 802 的 768 B 校验算成原片服务，发送和接收将虚增至 254882、235494。下一帧开编 28999710，距前次原片交网 1699983，已跨过应用受限时钟。不能把旧证据当作跨停顿的当前供给。
3. **过线但没有提前量。** v1 纳入大帧后的 5301 窗只有序号 620–625 过线。帧 182 两原片和帧 183 三原片，序号 622 为校验。发送 195668，接收 380389，全程 123774。最后两个报告项在 21587056 到达时，原始 `FrameCc` 同次已按帧 183 把目标从 134400 提到 176332。跨帧既不能比它早，也不能比它高。八组纳入大帧后，再按总历时核对，全部没有同时过线的窗口。
4. **已拒绝的路径。** `981d106` 观察过单批两原片和校验，`25d48c5` 已将三个不同画面的这种间隔用于一次提速，八场相对主表仍有四项退步。`8596bee` 的主动探测需要额外流量。上述纯原片核算保留帧间停顿，不把多个短间隔移到一起，也不靠校验或补发补足字节。

**结论。** 现有证据不能支持把这类跨帧读数接入升速。即便放宽报告寿命，发送侧可见的原片供给也不足。仍无证据把应用受限时吞吐偏低解释为容量下降。本次没有新增产品控制器、开关、阈值或修改双表，也没有另跑 144 场。

## 复验

先用[五组前缀的编译步骤](00-ms144-causality.md)准备 `work` 下的 `93aaefc`、`7ebd23e5` 诊断程序，无需运行短窗循环。关闭短窗和还原开关。用同一原世界从头到尾各跑一次。

```bash
unset PEERDESK_ESTIMATOR TRACE_PREFIX_US TRACE_NO_COUNT TRACE_FIRST_ARRIVAL
worlds="$PWD/crates/e2e/bench/ms144/worlds"
h=513f2901ec789db8
for rev in 93aaefc 7ebd23e5; do
  "$work/$rev/target/release/examples/trace" "$worlds/$h.world" "$work/$rev/trace" 2>"$work/$rev.events"
  tail -n1 "$work/$rev/trace/phases.txt"
  python3 -IB scripts/original_lifetime.py "$work/$rev.events" --since 12030710 > "$work/$rev.csv"
done
python3 -IB scripts/test_original_lifetime.py
python3 -IB scripts/test_pacing.py
```

已有 `pacing.csv`、`feedback.csv`、`debug.csv` 时，直接把目录传给同一脚本。需要重建其余已归档单场时，以下 Bash 在各自的导出目录执行，开关只对对应的试验启用。实际复核复用这些试验的既有日志。

```bash
record_receipts() {
  local rev=$1 feature=$2 hash=$3 label=$4
  local dir="$work/$rev" opts=()
  if [[ ! -d $dir ]]; then
    mkdir -p "$dir"
    git archive "$rev" -- Cargo.toml Cargo.lock rust-toolchain.toml .cargo crates third_party config |
      tar -x -C "$dir"
  fi
  if [[ $feature != off ]]; then opts=(--features "peerdesk-core/$feature"); fi
  (cd "$dir"
   CARGO_TARGET_DIR="$dir/target" cargo build --release --locked -j1 -p peerdesk-e2e --example trace "${opts[@]}"
   "$dir/target/release/examples/trace" --departures --encode "$worlds/$hash.world" "$work/$label")
}
record_receipts 28c9e4e off "$h" diagnostic
record_receipts 28c9e4e off 93f84b7c8b3abb9b control2
record_receipts 28c9e4e off c8699f6bd667384b control11
record_receipts 36ebfef h264-held-chain "$h" held
record_receipts 8596bee h264-small-frame-probe "$h" probe
record_receipts 25d48c5 h264-passive-service "$h" service
record_receipts 81fef7b h264-rs-pair-width "$h" pair
python3 -IB scripts/original_lifetime.py "$work/diagnostic" --since 12030710 > "$work/diagnostic.csv"
cmp "$work/diagnostic.csv" "$work/7ebd23e5.csv"
```

汇总表以相对现有目标最接近提速的窗口作代表，其余全部窗口可用脚本直接导出。

```bash
python3 -IB - frozen="$work/93aaefc.events" v1="$work/7ebd23e5.events" \
  held="$work/held" probe="$work/probe" service="$work/service" pair="$work/pair" \
  05729-2="$work/control2" 05729-11="$work/control11" > "$work/summary.csv" <<'PY'
import csv, runpy, sys
from pathlib import Path

engine = runpy.run_path("scripts/original_lifetime.py")
writer = csv.writer(sys.stdout, lineterminator="\n")
writer.writerow("arm candidates end_sequences complete filtered fresh uncontaminated offered_up up "
                "mixed_up mixed_closed_up best_start best_end ready_us offered delivered closed target".split())
for arg in sys.argv[1:]:
    label, source = arg.split("=", 1)
    inputs = engine["inputs"](Path(source))
    small = list(engine["observe"](*inputs, 12030710))
    mixed = [r for r in engine["observe"](*inputs, 12030710, True) if r.raises]
    top = max(small, key=lambda r:min(r.offered, r.delivered) / r.target)
    writer.writerow([
        label, len(small), len({r.end for r in small}), sum(r.whole for r in small),
        sum(r.clean for r in small), sum(r.clean and r.fresh for r in small),
        sum(r.clean and not r.parities for r in small),
        sum(r.offered*7//10 > r.target for r in small), sum(r.raises for r in small),
        len(mixed), sum(r.closed*7//10 > r.target for r in mixed),
        top.start, top.end, top.ready_us, top.offered, top.delivered, top.closed, top.target,
    ])
PY
cmp docs/roadmap/evidence/2026-12-13/causality/original-lifetime.csv "$work/summary.csv"
```
