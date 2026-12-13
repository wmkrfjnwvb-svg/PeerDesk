"""用 motion_metrics --departures 逐拍核对开编，并扫描离线显示器的刷新相位。"""
import argparse
from collections import Counter
import csv
from itertools import groupby
from pathlib import Path
import runpy
from types import SimpleNamespace

S = SimpleNamespace(**runpy.run_path(str(Path(__file__).with_name("motion_supply.py"))))
packets = runpy.run_path(str(Path(__file__).with_name("pacing.py")))["read"]


def flag(row, name):
    S.require(row[name] in ("true", "false"), f"{name} 缺布尔值")
    return row[name] == "true"


def read_slot(row, at, gate, ready):
    S.require(int(row["at_us"]) == at and row["decision"] == gate, "采集与准入没有对齐")
    wants = [flag(row, name) for name in ("pending_change", "encoder_request", "loss_notice",
                                          "view_change", "restore_native")]
    S.require(not flag(row, "source_changed") or wants[0], "新变化没有进入需求")
    recent, rate, floor, queued = (int(row[name]) for name in (
        "recent_bytes", "rate_window_bytes", "frame_floor_bytes", "queued_bytes"))
    S.require(min(recent, rate, floor, queued) >= 0, "字节数为负")
    pacer = flag(row, "pacer_busy")
    S.require(not pacer or queued > 0, "空队列未能通过节奏器")
    # 保留同拍并存的压力。只有完整超过两个字节界限才构成在途阻塞。
    conditions = dict(key=flag(row, "key_pending"), window=recent > max(rate, floor), pacer=pacer)
    mask = "+".join(k for k, hit in conditions.items() if hit)
    S.require(ready == (not mask), "传输快照与准入矛盾")
    order = (flag(row, "encoding"), not any(wants), not flag(row, "due"), *conditions.values())
    first = next((name for name, hit in zip(S.GATES, order, strict=True) if hit), "start")
    S.require(gate == first, f"{at} 首因不符")
    threshold = "tie" if rate == floor else "rate" if rate > floor else "floor"
    return row["due"], mask or "open", threshold


def wire(source, sent_bytes):
    counts = Counter()
    held = 0
    for _, batch in groupby(packets(source), key=lambda p: p.batch):
        rows = list(batch)
        for p in rows:
            counts[p.kind] += p.wire_bytes
        # 按批次结算额度。同刻最后一个探测包后可继续发媒体。
        first = rows[0]
        if first.tokens_ready > 0 and first.queued_packets and all(p.kind == "probe" for p in rows):
            held += 1
    S.require(sum(counts.values()) == sent_bytes, "出队字节与汇总不一致")
    return dict(original_bytes=counts["original"], parity_bytes=counts["parity"],
                rtx_bytes=counts["rtx"], probe_bytes=counts["probe"], held_batches=held)


def phases(shown, duration, hz):
    # 整场共用相位 p。画面从交付 a 至下次交付 b 可见，当且仅当有整数 i 使
    # a*hz <= i*1_000_000+p < b*hz。把短区间投影到同一个周期，扫描所有端点。
    always = never = wrapped = coverage = 0
    events = Counter({0: 0})
    for a, b in zip(shown, [*shown[1:], duration]):
        span = (b - a) * hz
        coverage += min(span, S.SECOND)
        if span == 0:
            never += 1
        elif span >= S.SECOND:
            always += 1
        else:
            lo, hi = a * hz % S.SECOND, b * hz % S.SECOND
            wrapped += hi < lo
            events[lo] += 1
            events[hi] -= 1
    zero = minimum = maximum = current = always + wrapped + events.pop(0)
    low = high = 0
    for phase in sorted(events):
        current += events[phase]
        if current < minimum:
            minimum, low = current, phase
        if current > maximum:
            maximum, high = current, phase
    return dict(zero=zero, minimum=minimum, maximum=maximum, min_phase_ppm=low,
                max_phase_ppm=high, mean=f"{coverage / S.SECOND:.6f}", always=always,
                sometimes=len(shown) - always - never, never=never)


def group_slots(key, ticks, opportunities):
    counts = Counter()
    for (_, at, _, gate, limits), row in zip(ticks, opportunities, strict=True):
        S.require(limits is not None, "缺同一拍的帧率上限")
        cpu, fit, ready = limits
        due, mask, threshold = read_slot(row, at, gate, ready)
        counts[gate, due, cpu, fit, mask, threshold] += 1
    return [dict(key, decision=gate, due=due, cpu_fps=cpu, fit_fps=fit, transport=mask,
                 threshold=threshold, ticks=n)
            for (gate, due, cpu, fit, mask, threshold), n in sorted(counts.items())]


def audit(path):
    # 先按旧口径核对任务、调节器、帧号和零相位实际入选画面。
    sender, panels, _ = S.analyze(path)
    folder = path.with_suffix("")
    key, totals, rows = S.summary(path)
    frames, shown = S.read_frames(folder, totals)
    gates = group_slots(key, S.capture_ticks(folder, key, totals), S.read(folder / "opportunities.csv"))
    sent = int(rows[0]["sent_bytes"])
    S.require(all(int(row["sent_bytes"]) == sent for row in rows), "多档显示重复计入发送字节")
    with (folder / "pacing.csv").open(newline="", encoding="utf-8") as stream:
        data = wire(stream, sent)
    for src, dst in (("media", "original"), ("parity", "parity"), ("retry", "rtx")):
        size = sum(int(row[src + "_bytes"]) for row in frames.values())
        S.require(size == data[dst + "_bytes"], f"{src} 逐帧字节和交网不符")
    display = []
    for panel in panels:
        hz = panel["hz"]
        result = phases([at for at, _ in shown], totals["duration_us"], hz)
        S.require(result["zero"] == panel["sampled"], "零相位和原显示列不符")
        display.append(dict(key, hz=hz, delivered=len(shown), **result))
    return dict(sender, sent_bytes=sent, **data), gates, display


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True, help="新目录")
    parser.add_argument("runs", nargs="+", type=Path, help="汇总 CSV 及其同名 --departures 明细目录")
    args = parser.parse_args()
    senders, gates, display = {}, [], []
    try:
        for path in sorted(args.runs):
            sender, slots, panels = audit(path)
            key = tuple(sender[k] for k in S.KEY)
            S.require(key not in senders, "重复回放")
            senders[key] = sender
            gates.extend(slots)
            display.extend(panels)
        args.out.mkdir()
        S.write(args.out / "wire.csv", list(senders.values()))
        S.write(args.out / "gates.csv", gates)
        S.write(args.out / "phases.csv", display)
    except (OSError, KeyError, ValueError, csv.Error) as error:
        parser.error(f"核对 {path} 失败，{error}")


if __name__ == "__main__":
    main()
