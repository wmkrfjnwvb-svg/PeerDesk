"""换窗单场冷启动诊断。只读 A、B 的原日志、元数据和 evidence，不读取 compare 和旧 audit。
python3 -I coldaudit.py pair6 > cold6.json
python3 -I coldaudit.py pair6 --csv cold6.csv --summary
退出 0 表示已生成有效诊断，2 表示证据无效。两者均不是正式验收。
时间单位为微秒，delta 为 B-A。无追踪时 RGB 只作为候选复用线索。
"""
import argparse
import csv
import json
import math
from collections import defaultdict
from pathlib import Path
from statistics import median
import sys

sys.dont_write_bytecode = True
# 在工作区直接调用或随冻结脚本一并解压运行。
local = Path(__file__).resolve().parent
sys.path.insert(0, str(local))
import frozen_latency as gate

PHASES = ("up_us", "draw_us", "pickup_us", "post_us")
TRACE_KEYS = ("recall_qp", "recall_bytes", "recall_budget", "recall_declined", "recall_offer",
              "recall_ack", "repeat_budget")
CLOCKS = ("offset_us", "injected_us", "drawn_us", "picked_us", "shown_us")


def timeline(path, loaded):
    """冻结脚本核对原始首图和持续时间，再核对每段的起止时刻。"""
    run, _, operations, frames = loaded
    gate.check(run["scene"] == "Switch", "requires Switch")
    events = {"drawn": [], "picked": []}
    inputs = []
    traces = defaultdict(dict)
    hits = {}
    for line in (path / "run.log").read_text(errors="replace").splitlines():
        name, sep, value = line.strip().partition("=")
        if not sep:
            continue
        if name in events:
            source, at = map(int, value.split(","))
            events[name].append((source, at))
        elif name == "operation":
            inputs.append(int(value))
        elif name == "point":
            gate.check(run["trace"], "unexpected trace")
            t, key, frame, base, *_ = value.split(",")
            if key in TRACE_KEYS:
                gate.check(key not in traces[int(frame)], f"duplicate {key} {frame}")
                traces[int(frame)][key] = int(base)
            if key in ("recall_hit", "seed_hit"):
                frame, base = int(frame), int(base)
                gate.check(frame not in hits and 0 < base < frame, f"bad hit {frame}")
                hits[frame] = (int(t), base)
    gate.check(inputs == list(range(gate.OPS)), f"{path.name}: operation order")
    for name in events:
        expected = [(op["source"], op[name + "_us"]) for op in operations]
        measured = [(i, t) for i, t in events[name] if i]
        gate.check(measured == expected, f"{path.name}: log {name}")
    by_id = {f["frame"]: f for f in frames.values()}
    for frame, (at, _) in hits.items():
        gate.check(frame in by_id and at <= by_id[frame]["shown_us"], f"unmatched hit {frame}")
    rows = []
    for op in operations:
        frame = frames[op["source"], 0]
        i = op["op"]
        gate.check(frame["frame"] == op["frame"] and op["source"] == i, f"op {i}: first source")
        row = dict(frame=op["frame"], kind=frame["kind"], to_pixel_us=op["to_pixel_us"],
                   psnr_db=frame["db"], base_frame=hits.get(op["frame"], (None, None))[1])
        for key, start, end in zip(PHASES, CLOCKS[:-1], CLOCKS[1:], strict=True):
            row[key] = op[end] - op[start]
            gate.check(row[key] == int(op[key]), f"{path.name} op {i}: {key}")
        # 原始 Instant 差值截断与两个绝对时刻分别截断可差 1 µs。统一用 first 的总时延判定。
        row["truncation_us"] = sum(row[k] for k in PHASES) - row["to_pixel_us"]
        row["post_budget_us"] = gate.LIMIT - (op["picked_us"] - op["offset_us"])
        row["over_us"] = max(0, row["to_pixel_us"] - gate.LIMIT)
        if run["trace"]:
            row.update({k: traces[op["frame"]].get(k) for k in TRACE_KEYS})
        rows.append(row)
    return rows


def diff_frame(fa, fb):
    """启动、操作和补清均按源与出现次数对齐，首张质量变化可为提升。"""
    for key in sorted(fa.keys() | fb.keys()):
        x, y = fa.get(key), fb.get(key)
        if not x or not y or x["db"] != y["db"]:
            return dict(source=key[0], occurrence=key[1], A=x, B=y)


def missing_details(fa, fb, rows):
    """只解释缺帧，保留冻结验收的 lost_frames 原判。序号和出现次数均来自原日志。"""
    out = []
    for (source, occurrence), frame in sorted(fa.items()):
        if (source, occurrence) in fb:
            continue
        item = dict(source=source, occurrence=occurrence, A_frame=frame["frame"], A_db=frame["db"])
        if source and occurrence and (source, 0) in fb:
            # 换窗每次操作对应一个源。两端各自从输入时刻计时，不能直接减进程时钟。
            other = fb[source, 0]
            op = rows[source - 1]
            a_us = op["A"]["to_pixel_us"] + frame["shown_us"] - fa[source, 0]["shown_us"]
            item.update(A_elapsed_us=a_us, B_first_us=op["B"]["to_pixel_us"],
                        B_first_db=other["db"], B_first_frame=other["frame"],
                        same_size=gate.values(frame, "width height") == gate.values(other, "width height"))
        out.append(item)
    return out


def summary(rows):
    result = dict(count=len(rows))
    if not rows:
        return result
    for side in "AB":
        seq = [r[side] for r in rows]
        waits = sorted(r["to_pixel_us"] for r in seq)
        result[side] = dict(median_us=median(waits), p95_us=waits[math.ceil(.95 * len(waits))-1],
                            max_us=waits[-1], late=sum(bool(r["over_us"]) for r in seq),
                            median_phase_us={k: median(r[k] for r in seq) for k in PHASES},
                            worst_db=min(r["psnr_db"] for r in seq))
    result.update(late_B=[r["op"] for r in rows if r["B"]["over_us"]],
                  lower_ops=[r["op"] for r in rows if r["delta"]["psnr_db"] < 0],
                  slower=[r["op"] for r in rows if r["delta"]["to_pixel_us"] > 0])
    return result


def audit(path):
    pair = gate.evaluate([path])["pairs"][0]
    if pair["status"] == "invalid":
        return pair
    left, right = [gate.load(path / s) for s in "AB"]
    a, b = [timeline(path / s, data) for s, data in zip("AB", (left, right))]
    rows = []
    for i, (x, y) in enumerate(zip(a, b, strict=True), 1):
        delta = {k: y[k] - x[k] for k in (*PHASES, "to_pixel_us")}
        delta["psnr_db"] = round(y["psnr_db"] - x["psnr_db"], 9)
        rows.append(dict(op=i, A=x, B=y, delta=delta))
    first_rgb = next((r["op"] for r in rows if r["B"]["kind"] == "rgb"), None)
    confirmed = [r["op"] for r in rows if r["B"]["base_frame"] is not None]
    # 不把双关自比或普通无损 RGB 直接认定为缓存命中。
    enabled = pair["B"]["experimental"].get("PEERDESK_RECALL") == "1"
    if pair["B"]["trace"]:
        basis, first = "recall_hit", next(iter(confirmed), None)
    elif enabled and first_rgb == 1:
        # 首幅 H.264 也可能做无损区域叠加并转为 RGB，不能推断首个引用位置。
        basis, first = "ambiguous_rgb", None
    elif enabled:
        basis, first = "rgb_proxy_only", first_rgb
    else:
        basis, first = "no_recall_evidence", None
    pivot = first - 1 if first is not None else len(rows)
    fa, fb = left[3], right[3]
    groups = dict(first7=summary(rows[:7]), after7=summary(rows[7:]),
                  before_first=summary(rows[:pivot]), from_first=summary(rows[pivot:]),
                  all=summary(rows))
    for s in "AB":
        gate.check(groups["all"][s]["p95_us"] == pair[s]["p95_us"], f"{s} p95")
    gate.check(groups["all"]["lower_ops"] == pair["differences"].get("lower_ops", []),
               "quality difference mismatch")
    late_tail = groups["after7"]["B"]["late"]
    pair.update(min_first7_rescues_with_fixed_tail=max(0, groups["all"]["B"]["late"] - 3)
                if late_tail <= 3 else None,
                first_db_or_presence_difference=diff_frame(fa, fb),
                missing_details=missing_details(fa, fb, rows),
                source0_frames={s: sum(src == 0 for src, _ in fs) for s, fs in zip("AB", (fa, fb))},
                first_rgb_op=first_rgb, hit_basis=basis, first_hit_op=first,
                confirmed_hit_ops=confirmed if pair["B"]["trace"] else None,
                first_hit_frame=b[pivot]["frame"] if first is not None else None,
                groups=groups, operations=rows)
    return pair


def write_csv(path, rows):
    with path.open("x", newline="") as f:
        for idx, row in enumerate(rows):
            record = {"op": row["op"]}
            for side in ("A", "B", "delta"):
                record.update({f"{side}_{k}": v for k, v in row[side].items()})
            if not idx:
                writer = csv.DictWriter(f, fieldnames=list(record), lineterminator="\n")
                writer.writeheader()
            writer.writerow(record)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", type=Path)
    parser.add_argument("--csv", type=Path, help="另存逐笔 CSV，拒绝覆盖")
    parser.add_argument("--summary", action="store_true", help="不打印逐笔行")
    args = parser.parse_args()
    try:
        report = audit(args.path)
    except (OSError, KeyError, ValueError, TypeError, OverflowError, IndexError, csv.Error) as e:
        report = dict(path=str(args.path), status="invalid", errors=[f"{type(e).__name__}: {e}"])
    if report["status"] != "invalid" and args.csv:
        write_csv(args.csv, report["operations"])
    if args.summary:
        report.pop("operations", None)
    print(json.dumps(report, indent=2, ensure_ascii=False, allow_nan=False))
    return 2 if report["status"] == "invalid" else 0


if __name__ == "__main__":
    raise SystemExit(main())
