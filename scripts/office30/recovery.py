"""Standalone UCC 4G outage recovery diagnostic. Never contributes to a gate.

Generate with --source INPUT/pop/427791b5ad62ef2e.world --out NEW_DIR.
Pass NEW_DIR/worlds to each batch with --temporal --jobs 1, adding --office30
only for the candidate. Use --archive NEW_DIR/v1 --out NEW_DIR/v1.csv and
likewise for candidate. Repeat the generation command with --report NEW_REPORT
to validate and read both archives. All reported times are simulated.
"""
import argparse
from bisect import bisect_left, bisect_right
import hashlib
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import networks as n  # noqa: E402

PARENT = "427791b5ad62ef2e"
SOURCE_SHA = "ed14679635c5facc8c17c5c69a4adc61488b76b63aee50011a8896e8bf0914db"
WORLD = "402d092a9b2dffc7"
WORLD_SHA = "cd6c89f3b70ea54506ef491b90c30153807f5b51809239ffb1ca39f40395e5f5"
US = 1_000_000
WATCH = 8 * US


def interval(rates, floor, seconds):
    """First complete one-second-bin run at the original startup rate."""
    start = None
    for i, rate in enumerate([*rates, 0]):
        if rate >= floor:
            if start is None:
                start = i
        elif start is not None:
            if i-start >= seconds:
                return start, i
            start = None
    raise ValueError("no sustained recovery in the recorded trace")


def plan(source):
    original = source.read_bytes()
    n.require(hashlib.sha256(original).hexdigest() == SOURCE_SHA, "expected frozen 427791b5ad62ef2e")
    text = original.decode()
    fields = dict(line.split(" ", 1) for line in text.splitlines() if line and not line.startswith("#"))
    trace = fields["seg.b-egress.fwd"].split("capacity=trace:repeat:")[1].split()[0]
    bins = [tuple(map(int, item.split("@"))) for item in trace.split(",")]
    n.require(all(dt == US for dt, rate in bins), "expected one-second samples")
    rates = [rate for dt, rate in bins]
    floor = int(fields["start_bps"])
    start, stop = interval(rates, floor, WATCH//US)
    n.require(start > 0 and rates[start-1] == 0, "recovery must follow a zero-capacity bin")
    tick = US//int(fields["fps"])
    count = int(fields["phases"])
    frames = sum(int(fields[f"phase.{i}"].split("frames=")[1]) for i in range(count))
    end = start*US + WATCH
    total = (end+tick-1)//tick
    child = text.replace(f"phases {count}\n", f"phases {count+1}\n").replace(
        "seg.a-lan.fwd ", f"phase.{count} action=dragging frames={total-frames}\nseg.a-lan.fwd ").encode()
    n.require(hashlib.sha256(child).hexdigest() == WORLD_SHA, "unexpected companion world")
    manifest = dict(diagnostic_only=True, parent_hash=PARENT, source_sha256=SOURCE_SHA,
                    world_hash=WORLD, sha256=WORLD_SHA, seed=fields["seed"], name=fields["name"],
                    original_end_us=frames*tick, tick_us=tick, extra_frames=total-frames,
                    simulation_end_us=total*tick, window_end_us=end, recovery_us=start*US,
                    capacity_floor_bps=floor, sustained_until_us=stop*US,
                    preceding_nonzero_bps={str(i): b for i, b in enumerate(rates[:start]) if b},
                    window_bps=rates[start:start+WATCH//US])
    return child, manifest


def empty(root):
    root.mkdir(parents=True, exist_ok=True)
    n.require(not root.is_symlink() and not any(root.iterdir()), "use an empty output directory")


def inputs(source, out, create):
    child, manifest = plan(source)
    worlds = out/"worlds"
    if create:
        empty(out)
        worlds.mkdir()
    world = worlds/(WORLD+".world")
    encoded = (json.dumps(manifest, indent=2, sort_keys=True)+"\n").encode()
    for path, data in ((world, child), (out/"manifest.json", encoded)):
        if create:
            with path.open("xb") as f:
                f.write(data)
        n.require(not path.is_symlink() and path.is_file() and path.read_bytes() == data,
                  f"changed input: {path}")
    n.require(not worlds.is_symlink() and list(worlds.iterdir()) == [world], "extra worlds")
    return manifest


def first_original(pacing, arrivals, start, end, *, new_send=False):
    originals = {int(r["seq"]): (int(r["at_us"]), int(r["frame"]))
                 for r in pacing if r["kind"] == "original"}
    found = []
    for row in arrivals:
        seq, at = int(row["seq"]), int(row["arrived_us"])
        if start <= at < end and seq in originals:
            sent, frame = originals[seq]
            n.require(sent <= at, "arrival predates original transmission")
            if not new_send or start <= sent:
                found.append((at, seq, sent, frame))
    if not found:
        return None
    at, seq, sent, frame = min(found)
    return dict(delay_us=at-start, seq=seq, frame=frame, sent_us=sent, arrival_us=at)


def first_stable(times, end, *, start=None):
    """Earliest integer s with exactly 30 new states in [s, s+1s)."""
    if not times:
        return None
    if start is None:
        start = times[0]
    gap = n.compare.STEADY_GAP_US
    # Every valid window selects one consecutive block of 30. Intersect all
    # integer start times including this block, excluding both neighbors and
    # bounding the two edge blanks. Internal gaps do not depend on s.
    for i in range(len(times)-29):
        first, last = times[i], times[i+29]
        lo = max(start, last-US+1, first-gap)
        hi = min(end-US, first, last+gap-US)
        if i:
            lo = max(lo, times[i-1]+1)
        if i+30 < len(times):
            hi = min(hi, times[i+30]-US)
        if lo <= hi and all(times[j+1]-times[j] <= gap for j in range(i, i+29)):
            return lo
    return None


def fresh_stats(events, start, end):
    # events are (display time, source time), not (display time, capture time).
    seen, times = set(), []
    picture = picture_source = fresh = None
    for at, source in events:
        if not start <= at < end:
            continue
        if picture is None:
            picture, picture_source = at-start, source
        if source >= start and source not in seen:
            if not times:
                fresh = source
            seen.add(source)
            times.append(at)
    stable = first_stable(times, end, start=start)
    gaps = [b-a for a, b in zip(times, times[1:])]
    return dict(first_picture_us=picture, first_picture_source_us=picture_source,
                first_fresh_us=times[0]-start if times else None,
                first_fresh_source_us=fresh, fresh_states=len(times),
                stable_start_us=stable-start if stable is not None else None,
                stable_confirmed_us=stable+US-start if stable is not None else None,
                gap_p95_us=n.compare.quantile(gaps, .95), max_gap_us=max(gaps, default=None),
                tail_blank_us=end-times[-1] if times else end-start,
                gaps_over_50001_us=sum(g > n.compare.STEADY_GAP_US for g in gaps))


def receiver_events(changes, shown):
    return [(at, changes[bisect_right(changes, cap)-1]) for at, cap, fid, db in shown]


def analyze(root, side, meta):
    d = root/side/WORLD
    n.require(list((root/side).iterdir()) == [d] and not d.is_symlink(), "unexpected archive")
    results = n.strict.load_strict(root/(side+".csv"))
    n.require(results.keys() == {WORLD} and results == n.strict.load_strict(d/"result.csv"),
              f"{side}: incomplete or mismatched batch")
    if side == "candidate":
        n.verify_candidate(d, results[WORLD])
    else:
        n.require(not any((d/f).exists() for f in ("office30.txt", "temporal.txt")),
                  "expected v1 archive")
    trace = n.compare.load(d)
    n.require(not trace.meta["decode_clock"] and trace.meta["source_hash"] == WORLD
              and trace.meta["seed"] == meta["seed"] and trace.meta["name"] == meta["name"]
              and trace.meta["rng_layout"] == "2", "wrong recovery configuration")
    begin = meta["original_end_us"]
    n.require(len(trace.phases) == 23 and trace.phases[-1] == ("Dragging", begin, meta["simulation_end_us"])
              and trace.changes[bisect_left(trace.changes, begin):] ==
              list(range(begin, meta["simulation_end_us"], meta["tick_us"])),
              "incomplete continuous dragging trace")
    start, end = meta["recovery_us"], meta["window_end_us"]
    pacing = list(n.compare.read(d/"pacing.csv"))
    arrivals = list(n.compare.read(d/"arrivals.csv"))
    raw = receiver_events(trace.changes, trace.shown)
    data = dict(first_original=first_original(pacing, arrivals, start, end),
                first_new_original=first_original(pacing, arrivals, start, end, new_send=True),
                receiver=fresh_stats(raw, start, end))
    phases = []
    for phase in range(16):
        view = n.compare.project(trace, phase, 16, [], 0)
        projected = [(t, src) for t, src, db in view.history]
        phases.append(dict(side=side, display_phase=phase, **fresh_stats(projected, start, end)))
    data["stable_phases"] = sum(p["stable_start_us"] is not None for p in phases)
    data["logs_sha256"] = {p.name: n.sha(p) for p in sorted(d.iterdir()) if p.is_file()}
    data["batch_sha256"] = n.sha(root/(side+".csv"))
    return trace, data, phases


def report(root, out, meta):
    a, left, first = analyze(root, "v1", meta)
    b, right, second = analyze(root, "candidate", meta)
    n.require(a.phases == b.phases and a.changes == b.changes
              and all(a.meta[k] and a.meta[k] == b.meta[k] for k in n.compare.IDENTITY),
              "unmatched recovery traces")
    empty(out)
    n.write(out/"display.csv", first+second)
    summary = dict(input=meta, v1=left, candidate=right)
    (out/"recovery.json").write_text(json.dumps(summary, indent=2, allow_nan=False)+"\n", encoding="utf-8")
    lines = ["# UCC 4G 恢复诊断", "",
             "独立延长场景，结果不计入正式验收。原始轨迹从零开始，前 22 段保持不变，随后连续拖动。",
             "137–139 秒前向容量为零。139 秒起连续 34 秒达到输入设定的 1 Mbps 起始码率。"
             "以下只统计 [139, 147) 秒，时间均从第 139 秒算起。", "",
             "| 版本 | 原片首达 ms | 恢复后新发原片首达 ms | 接收端首图 ms | 新源首显 ms | 首个稳定窗起点 ms | 稳定窗确认 ms | 新源数 | 具备稳定窗的显示相位 |",
             "|---|---:|---:|---:|---:|---:|---:|---:|---:|"]
    for name, data in (("v1", left), ("候选", right)):
        stats = data["receiver"]
        delays = [(data[k] or {}).get("delay_us") for k in ("first_original", "first_new_original")] + [
            stats[k] for k in ("first_picture_us", "first_fresh_us", "stable_start_us", "stable_confirmed_us")]
        values = " | ".join("未观察到" if v is None else f"{v/1000:.3f}" for v in delays)
        lines.append(f"| {name} | {values} | {stats['fresh_states']} | {data['stable_phases']}/16 |")
    lines += ["", "原片按序号关联原始发送与实际到达，排除重传、纠错和探测。"
              "原片首达包含恢复前已发送的包。新发原片要求发送和到达都在观察区间内。首图允许旧源。"
              "新源按采集前最近一次真实画面变化归属，必须在恢复后产生，同源精修只计一次。",
              "稳定窗覆盖观察区间内每个可能的微秒起点。左闭右开的完整 1 秒内恰有 30 个新源，"
              "相邻间隔和首尾空白均不超过 50.001 ms。"
              "首个稳定窗只代表该秒。其余间隔、末尾空白和 60 Hz 的 16 相位投影见 recovery.json 和 display.csv。"
              "接收端时间取自仿真解码输出，显示投影不等于面板实测。"]
    (out/"summary.md").write_text("\n".join(lines)+"\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    try:
        meta = inputs(args.source, args.out, args.report is None)
        if args.report:
            report(args.out, args.report, meta)
        else:
            print(f"Diagnostic only: {args.out/'worlds'} from {meta['recovery_us']/US:g}s to "
                  f"{meta['window_end_us']/US:g}s, simulation starts at 0")
    except n.ERRORS as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
