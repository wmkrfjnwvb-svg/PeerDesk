"""对齐 ms144 的最早诊断事件和归档退步。前缀归类不能替代整场因果检验。"""

import argparse
import csv
from itertools import zip_longest
from pathlib import Path
import runpy
import sys

ROOT = Path(__file__).resolve().parents[1]
BASE = ROOT / "crates/e2e/bench/ms144/baseline.csv"
MAIN = ROOT / "docs/roadmap/evidence/2026-12-13/pre-fix.csv"
CANDIDATE = MAIN.with_name("combined.csv")
COMPARE = runpy.run_path(str(ROOT / "scripts/paired-compare.py"))
# 每个版本在同一输入的开编入口、逐包回执、帧测量和发送点记录，不对两端时钟做减法。
ARMS = ("old", "v1", "count", "arrival", "both")
LAYOUT = {"G": (1, 9), "E": (3, 13), "S": (3, 6), "R": (3, 6), "M": (2, 15)}


def read_events(path):
    rows = path.read_text(encoding="utf-8").splitlines()
    if not rows or not rows[-1].startswith("T,"):
        raise ValueError(f"{path} 缺少停止标记")
    end = int(rows.pop().split(",")[1])
    if end <= 0:
        raise ValueError(f"{path} 观察窗为空")
    events = []
    for line in rows:
        fields = line.split(",")
        kind = fields[0]
        if kind not in LAYOUT:
            raise ValueError(f"{path} 未知记录 {line}")
        clock, size = LAYOUT[kind]
        if len(fields) != size:
            raise ValueError(f"{path} 记录列数不符 {line}")
        events.append((int(fields[clock]), kind, line))
    if not events or events[0][0] != 0 or events[-1][0] > end:
        raise ValueError(f"{path} 时间窗不完整")
    return events, end


def mismatch(old, current):
    """保留同一时间的实际执行顺序，插入记录时取两侧的较早时刻。"""
    for index, pair in enumerate(zip_longest(old, current)):
        if pair[0] != pair[1]:
            first = min((x for x in pair if x is not None), key=lambda x: x[0])
            return index, first
    return None, None


def identify(old, v1, count, arrival, both):
    """只声称单因素能否复现首处分歧之前至该行的事件串。"""
    index, first = mismatch(old, v1)
    if index is None:
        return None, "", "same", both == old
    end = index + 1
    matches = [label for label, arm in (("count", count), ("arrival", arrival))
               if arm[:end] == old[:end]]
    if not matches:
        matches = ["joint" if both[:end] == old[:end] else "unresolved"]
    return first[0], first[1], "+".join(matches), both == old


def first_effects(old, v1):
    """预算首次不同不等于输出不同。输出只比帧号、时刻、比例、QP、长度与关键帧标记。"""
    def stream(rows, category):
        for time, kind, line in rows:
            if category == "output" and kind == "E":
                values = line.split(",")
                if int(values[11]):
                    yield time, kind, values[1:4] + [values[8]] + values[10:]
            elif category == kind:
                yield time, kind, line

    def first(category):
        _, diff = mismatch(stream(old, category), stream(v1, category))
        return diff[0] if diff else None

    return dict(task_us=first("E"), output_us=first("output"), send_us=first("S"))


def probe_position(rows):
    """首个探测包前后必须有同一关键帧的原片。返回两原片的发送间隔，含正常节奏。"""
    key = previous = probe = None
    for at, kind, line in rows:
        fields = line.split(",")
        if kind == "E" and fields[-1] == "true" and int(fields[11]):
            key, previous = fields[1], None
        if kind != "S":
            continue
        if probe is None and fields[5].startswith("Probe("):
            probe = at
        if fields[5] == "Media" and fields[2] == key:
            if probe is None:
                previous = at
            elif previous is not None:
                return probe, at - previous, key
    return probe, None, None


def first_probe_in_key(rows):
    probe, gap, _ = probe_position(rows)
    return probe, gap


def handoff(lab, trial):
    """只比较原来被首探插入的那一帧。对照组不指定帧号。"""
    probe, gap, frame = probe_position(lab)
    new_probe, new_gap = first_probe_in_key(trial)
    _, first = mismatch(lab, trial)

    def sent(rows):
        times = [at for at, kind, line in rows
                 if kind == "S" and line.split(",")[2] == frame and line.endswith(",Media")]
        return (times[0], times[-1]) if times else (None, None)

    start, last = sent(lab)
    trial_start, trial_last = sent(trial)
    return dict(first_us=first[0] if first else None, first_kind=first[1] if first else "",
                frame=frame, lab_start=start, lab_last=last, lab_probe=probe, lab_split_us=gap,
                trial_start=trial_start, trial_last=trial_last, trial_probe=new_probe, trial_split_us=new_gap)


def handoff_records(folder):
    reference = COMPARE["load_strict"](MAIN)
    names = [{p.stem for p in (folder / arm).glob("*.log")} for arm in ("lab", "plan")]
    if not names[0] or names[0] != names[1] or not names[0] <= reference.keys():
        raise ValueError("交接实验的世界不一致或不存在")
    for key in sorted(names[0]):
        (lab, end), (trial, other) = [read_events(folder / arm / (key + ".log"))
                                    for arm in ("lab", "plan")]
        if end != other:
            raise ValueError(f"{key} 交接实验停止时刻不同")
        row = reference[key]
        yield dict(world_hash=key, name=row["name"], seed=row["seed"],
                   end_us=end, **handoff(lab, trial))


def origin(folder, key):
    events = [read_events(folder / arm / (key + ".log")) for arm in ARMS]
    ends = {end for _, end in events}
    if len(ends) != 1:
        raise ValueError(f"{key} 五组停止时刻不同 {ends}")
    rows = [arm for arm, _ in events]
    when, kind, factor, equal = identify(*rows)
    old_probe, old_gap = first_probe_in_key(rows[0])
    v1_probe, v1_gap = first_probe_in_key(rows[1])
    index, _ = mismatch(*rows[:2])

    remaining_index, remaining = mismatch(rows[0], rows[4])

    def row_at(arm, position):
        return arm[position][2] if position is not None and position < len(arm) else ""

    return dict(end_us=ends.pop(), first_us=when, first_kind=kind, first_restored_by=factor,
                count_match_prefix=int(rows[2] == rows[0]), arrival_match_prefix=int(rows[3] == rows[0]),
                both_match_prefix=int(equal), **first_effects(*rows[:2]),
                old_probe_us=old_probe, v1_probe_us=v1_probe,
                old_split_gap_us=old_gap, v1_split_gap_us=v1_gap,
                old_event=row_at(rows[0], index), v1_event=row_at(rows[1], index),
                both_first_us=remaining[0] if remaining else None,
                both_old_event=row_at(rows[0], remaining_index), both_event=row_at(rows[4], remaining_index))


def fast(value):
    return value != "-" and int(value) < 500


def misses(before, after):
    a = before["sharp_ms"].split(";")
    b = after["sharp_ms"].split(";")
    if len(a) != 12 or len(b) != 12:
        raise ValueError(f"{before['world_hash']} 不是 12 段静止")
    return [i for i in range(1, len(a)) if fast(a[i]) and not fast(b[i])]


def idle_cases(before, after, previous):
    old = set(misses(before, previous))
    now = set(misses(before, after))
    return [(i, "recovered" if i not in now else "missed" if i in old else "new")
            for i in sorted(now | old)]


def idle_report(args):
    before, after, previous = [COMPARE["load_strict"](p)
                               for p in (args.before, args.after, args.previous or args.after)]
    for other in (after, previous):
        # 复用逐世界比较器的身份、集合、字段和分段校验。此处仅报告静止恢复，非整表验收。
        list(COMPARE["regressions"](before, other))
    counts = {"recovered": 0, "missed": 0, "new": 0}
    totals = [0, 0]
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(["world_hash", "name", "seed", "idle_index", "before_ms",
                     "previous_ms", "after_ms", "status"])
    for key in sorted(before):
        a, b, ref = before[key], after[key], previous[key]
        for n, row in enumerate((a, b)):
            totals[n] += sum(map(fast, row["sharp_ms"].split(";")[1:]))
        for i, state in idle_cases(a, b, ref):
            counts[state] += 1
            times = [row["sharp_ms"].split(";")[i] for row in (a, ref, b)]
            writer.writerow([key, a["name"], a["seed"], i, *times, state])
    lost = counts["missed"] + counts["new"]
    print(f"worlds={len(before)} idle={len(before)*11} pass={totals[0]}->{totals[1]} "
          f"lost={lost} recovered={counts['recovered']} still_missed={counts['missed']} "
          f"new={counts['new']}", file=sys.stderr)
    return int(lost > 0)


def first_window(before, after):
    a = before["window_bytes"].split(";")
    b = after["window_bytes"].split(";")
    if len(a) != len(b):
        raise ValueError(f"{before['world_hash']} 窗口数不同")
    return next((i for i, x in enumerate(a) if x != b[i]), None)


def records(folder):
    before, after, candidate = [COMPARE["load_strict"](p) for p in (BASE, MAIN, CANDIDATE)]
    if len(before) != 144 or before.keys() != after.keys() or before.keys() != candidate.keys():
        raise ValueError("世界集合不一致")
    for key in sorted(before):
        a, b, c = before[key], after[key], candidate[key]
        items = [row.split()[2] for row in COMPARE["regressions"]({key: a}, {key: b})]
        failed = misses(a, b)
        if failed != misses(a, c):
            raise ValueError(f"{key} 主线与候选失守静止段不同")
        yield dict(world_hash=key, name=a["name"], seed=a["seed"],
                   first_window=first_window(a, b), regressions=len(items),
                   metrics=";".join(items), missed_idle=";".join(map(str, failed)),
                   **origin(folder, key))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="mode", required=True)
    idle = commands.add_parser("idle", help="只比较开场后的 11 段恢复门槛，任何失守退出 1")
    idle.add_argument("before", type=Path)
    idle.add_argument("after", type=Path)
    idle.add_argument("--previous", type=Path, help="旧候选，用来区分已恢复、仍失守和新增")
    for mode, description in (("prefix", "五组前缀按原始世界配对"),
                              ("handoff", "对比首探移交前后同一关键帧的原片发送时间")):
        command = commands.add_parser(mode, help=description)
        command.add_argument("prefixes", type=Path)
        command.add_argument("out", type=Path)
    args = parser.parse_args()
    if args.mode == "idle":
        return idle_report(args)
    collect = records if args.mode == "prefix" else handoff_records
    rows = list(collect(args.prefixes))
    with args.out.open("x", newline="", encoding="utf-8") as f:
        writer = csv.DictWriter(f, fieldnames=rows[0], lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, OSError) as error:
        print(f"输入检查失败 {error}", file=sys.stderr)
        sys.exit(2)
