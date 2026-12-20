"""Compare two H.264 batch --archive directories offline (Python 3.10+)."""
import argparse
from bisect import bisect_left, bisect_right
from collections import Counter
import csv
import json
from math import isfinite
from pathlib import Path
from statistics import fmean
import sys
from typing import NamedTuple

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "office-replay"))
from motion import quantile, read  # noqa: E402

US = 1_000_000
EDGE_US = 100_000
STEADY_GAP_US = 50_001  # Three 60 Hz periods plus one microsecond of timestamp tolerance.
SIDES = ("baseline", "candidate")
IDENTITY = ("name", "session", "seed", "source_hash", "byte_model", "byte_noise",
            "rng_layout", "sim_s")


class Trace(NamedTuple):
    meta: dict
    changes: list
    phases: list
    captured: set
    shown: list
    initial_marker_us: int | None = None


def archive(root):
    def directories(path):
        return [p for p in path.iterdir() if p.is_dir() and not p.name.startswith(".")]

    paths = directories(root)
    if paths and not any((p / "result.csv").is_file() or (p / "result.csv.gz").is_file()
                         for p in paths):
        groups = [directories(group) for group in paths]
        if not all(groups):
            raise ValueError(f"{root}: empty group or incomplete world")
        paths = [child for group in groups for child in group]
    if not paths:
        raise ValueError(f"{root}: empty archive")
    worlds = {p.name: p for p in paths}
    if len(worlds) != len(paths):
        raise ValueError(f"{root}: repeated world hash in subdirectories")
    return worlds


def load(path):
    meta, = read(path / "result.csv")
    marker_path = path / "virtual-decode.txt"
    meta["decode_clock"] = marker_path.read_text(encoding="utf-8").strip() if marker_path.exists() else None
    if meta["error"] != "" or meta["world_hash"] != path.name or meta["codec"] != "h264":
        raise ValueError(f"{path}: expected successful H.264 world")
    changes = []
    last = -1
    for row in read(path / "opportunities.csv"):
        t = int(row["at_us"])
        if t < 0 or t < last or row["source_changed"] not in ("true", "false"):
            raise ValueError(f"{path}: bad opportunity")
        if row["source_changed"] == "true" or (t == 0 and not changes):
            changes.append(t)
        last = t
    if not changes or changes[0] != 0 or changes != sorted(set(changes)):
        raise ValueError(f"{path}: invalid source sequence")
    labels = [s.split()[:2] for s in (path / "phases.txt").read_text(encoding="utf-8").splitlines()
              if s and s[0].isdigit()]
    phases, start = [], 0
    marker = None
    for (ms, action), row in zip(labels, read(path / "freshness.csv"), strict=True):
        end = int(row["end_us"])
        # Historical session.rs used moved || take(first). If motion began
        # immediately, the first stationary sample could carry a redundant
        # initial-send flag. quality.rs counts only actual motion plus t=0.
        # Repair only an unambiguous first stationary slot after a dense prefix.
        hi = bisect_left(changes, end)
        if marker is None and hi == int(row["current_source"]) + 1 and len(changes) > 1:
            j = bisect_left(changes, start) + int(action == "Switching")
            step = changes[1]
            if (action in ("Switching", "Idle", "Typing") and 0 < j < hi
                    and phases and all(p[0] in ("Dragging", "Scrolling", "Pointer") for p in phases)
                    and changes[j] == start + step * int(action == "Switching")
                    and changes[:j+1] == [k*step for k in range(j+1)]
                    and (changes[j+1:hi] == list(range(start+2*step, end, 3*step))
                         if action == "Typing" else j + 1 == hi)):
                marker = changes.pop(j)
        if (start // 1000 != int(ms) or end <= start or int(row["phase"]) != len(phases) + 1
                or int(row["current_source"]) != bisect_left(changes, end)):
            raise ValueError(f"{path}: bad phase or source count at {start}")
        if row["captured_us"] != "NA" and int(row["captured_source"]) != bisect_right(
                changes, int(row["captured_us"])):
            raise ValueError(f"{path}: bad captured source at {start}")
        phases.append((action, start, end))
        start = end
    if not phases or changes[-1] >= start or abs(round(float(meta["sim_s"]) * US) - start) > 500:
        raise ValueError(f"{path}: inconsistent observation horizon")
    captured, ids, shown = set(), set(), []
    for row in read(path / "frames.csv"):
        fid, cap = int(row["frame_id"]), int(row["captured_us"])
        if cap < 0 or fid in ids:
            raise ValueError(f"{path}: invalid frame {fid}")
        ids.add(fid)
        captured.add(changes[bisect_right(changes, cap) - 1])
        if row["shown_us"] != "NA":
            at, db = int(row["shown_us"]), float(row["luma_psnr_db"])
            if at < cap or not isfinite(db):
                raise ValueError(f"{path}: invalid display {fid}")
            shown.append((at, cap, fid, db))
    if len(ids) != int(meta["frames"]):
        raise ValueError(f"{path}: incomplete frame log")
    return Trace(meta, changes, phases, captured, sorted(shown), marker)


class View(NamedTuple):
    first: dict
    history: list
    ready: set
    scheduled: set


def refresh(shown, phase, steps, pauses, lag):
    """Sample sorted completions at unblocked ticks of an exact rational clock."""
    if not 0 <= phase < steps:
        raise ValueError("invalid refresh phase")
    denominator = 60 * steps

    def tick(t):
        # First tick at or after t, before rounding the presentation to microseconds.
        return -((phase * US - t * denominator) // (US * steps))

    blocked = sorted((tick(start), tick(stop)) for start, stop in pauses)
    slot = None
    latest = None
    for at, cap, fid, db in shown:
        target = tick(at + lag)
        for begin, resume in blocked:
            if begin <= target < resume:
                target = resume
        if slot is not None and slot != target:
            yield latest
        slot = target
        instant = ((slot * steps + phase) * US + denominator - 1) // denominator
        latest = (instant, cap, fid, db)
    if latest is not None:
        yield latest


def project(trace, phase, steps, pauses, lag):
    ready = {trace.changes[bisect_right(trace.changes, cap) - 1]
             for _, cap, _, _ in trace.shown}
    first, history, scheduled = {}, [], set()
    for at, cap, _, db in refresh(trace.shown, phase, steps, pauses, lag):
        src = trace.changes[bisect_right(trace.changes, cap) - 1]
        scheduled.add(src)
        if at >= trace.phases[-1][2]:
            continue
        if history and src < history[-1][1]:
            raise ValueError(f"{trace.meta['name']}: displayed source went backwards")
        history.append((at, src, db))
        first.setdefault(src, (at, db))
    return View(first, history, ready, scheduled)


def windows(times, start, end):
    """Count every integer microsecond start s of a complete [s,s+1s) window."""
    stop = end - US + 1
    result = dict(window_us=max(0, stop - start), min_1s=None, max_1s=None,
                  lt25_us=None, longest_lt25_us=None, eq30_us=None, gt30_us=None)
    if stop <= start:
        return result
    delta = Counter({start: 0, stop: 0})
    for t in times:
        delta[max(start, t - US + 1)] += 1
        delta[min(stop, t + 1)] -= 1
    hist = Counter()
    prev, count, run, longest = start, 0, 0, 0
    for t in sorted(delta):
        if t > prev:
            hist[count] += t - prev
            run = run + t - prev if count < 25 else 0
            longest = max(longest, run)
        count += delta[t]
        prev = t
    result.update(min_1s=min(hist), max_1s=max(hist), longest_lt25_us=longest,
                  lt25_us=sum(v for k, v in hist.items() if k < 25),
                  eq30_us=hist[30], gt30_us=sum(v for k, v in hist.items() if k > 30))
    return result


def movement(sources, first, start, end):
    inside = {s: first[s] for s in sources if s in first and first[s][0] < end}
    times = [t for t, db in inside.values()]
    gaps = [(b - a) / 1000 for a, b in zip(times, times[1:])]
    delays = [(t - s) / 1000 for s, (t, db) in inside.items()]
    # Continuously changing content can advance past a skipped state. Keep this
    # distinct from exact latency and never credit a different action.
    visible = [s for s in sources if s in first]
    waits = []
    for src in sources:
        pos = bisect_left(visible, src)
        if pos < len(visible):
            waits.append((first[visible[pos]][0] - src) / 1000)
    scale = US / (end - start)
    missing = sum(s not in first for s in sources)
    # Identical fixed observation interval in both runs. A slower candidate
    # cannot improve the steady-state result by delaying its first picture.
    left, right = start + EDGE_US, end - EDGE_US
    steady_times = [t for t in times if left <= t < right]
    stable = windows(steady_times, left, right)
    # Include both boundary blanks so a burst cannot hide at either edge.
    stable["max_gap_us"] = (max(b-a for a, b in zip([left]+steady_times, steady_times+[right]))
                            if stable["window_us"] else None)
    tail = sources[-1] if sources else None
    last = first[tail][0] if tail in first else None
    return dict(new_states=len(times), never_shown=missing, late=len(sources)-missing-len(times),
                startup_ms=(times[0]-start)/1000 if times else None,
                tail_blank_ms=(end-times[-1])/1000 if times else None,
                tail_latency_ms=(last-tail)/1000 if last is not None else None,
                tail_status=("no_source" if tail is None else "missing" if last is None else
                             "late" if last >= end else "visible"),
                steady_evidence="complete" if stable["window_us"] else "insufficient",
                **{"steady_"+k: v for k, v in stable.items()},
                new_fps=len(times)*scale, timely_fps=sum(d <= 100 for d in delays)*scale,
                gap_p95_ms=quantile(gaps, .95), gap_p99_ms=quantile(gaps, .99),
                max_gap_ms=max(gaps, default=None), gaps_gt50=sum(g > 50 for g in gaps),
                max_blank_ms=max((b-a)/1000 for a, b in zip([start]+times, times+[end])),
                latency_p95_ms=quantile(delays, .95), latency_p99_ms=quantile(delays, .99),
                advance_p95_ms=quantile(waits, .95), advance_p99_ms=quantile(waits, .99),
                no_advance=len(sources)-len(waits),
                luma_p10_db=quantile([db for t, db in inside.values()], .1),
                **windows(times, start, end))


def pairing(sources, views, end):
    a, b = [{s: v.first[s][1] for s in sources if s in v.first and v.first[s][0] < end}
            for v in views]
    delta = [b[s] - a[s] for s in a.keys() & b.keys()]
    return dict(common=len(delta), baseline_only=len(a)-len(delta), candidate_only=len(b)-len(delta),
                neither=len(sources)-len(a.keys() | b.keys()), delta_p10_db=quantile(delta, .1),
                delta_p50_db=quantile(delta, .5), below_minus3=sum(d < -3 for d in delta))


def switch(trace, view, source, expires):
    result = dict(status="unknown", projected_us=None, first_ms=None, first_db=None)
    if source is None:
        return result
    if source in view.first:
        at, db = view.first[source]
        result.update(projected_us=at)
        if at < expires:
            result.update(status="visible", first_ms=(at-source)/1000, first_db=db)
        else:
            result.update(status="expired")
    elif source not in trace.captured:
        result.update(status="no_frame")
    elif source not in view.ready:
        result.update(status="not_shown")
    elif source in view.scheduled:
        result.update(status="outside_horizon")
    else:
        result.update(status="coalesced")
    return result


def typing_stats(sources, first, end, expires):
    """Exact synthetic text states. A later revision never counts for an omitted one."""
    seen = [s for s in sources if s in first]
    delays = [(first[s][0]-s)/1000 for s in seen]
    last = sources[-1] if sources else None
    valid = last in first and first[last][0] < expires
    return dict(visible=len(seen), in_phase=sum(first[s][0] < end for s in seen),
                coverage_pct=100*len(seen)/len(sources) if sources else None,
                timely=sum(d <= 100 for d in delays),
                response_p95_ms=quantile(delays, .95),
                response_max_ms=max(delays, default=None),
                final_visible=int(valid),
                final_ms=(first[last][0]-last)/1000 if valid else None,
                final_db=first[last][1] if valid else None)


def still(history, target, start, end, reference=None):
    """Follow the final source through refinements, including pictures held from before idle."""
    series = list({max(t, start): db for t, src, db in history if src == target and t < end}.items())
    result = dict(end_db=None, first_ms=None, peak_drop_db=None, drop_gt3_ms=None,
                  stable_to_baseline_ms=None)
    if not series:
        return result
    peak = series[0][1]
    worst = duration = 0
    for (at, db), (stop, _) in zip(series, series[1:]+[(end, None)]):
        if stop <= at:
            continue
        peak = max(peak, db)
        worst = max(worst, peak - db)
        if peak - db > 3:
            duration += stop - at
    result.update(end_db=series[-1][1], first_ms=(series[0][0]-start)/1000,
                  peak_drop_db=worst, drop_gt3_ms=duration/1000)
    if reference is not None:
        for t, db in reversed(series):
            if db < reference:
                break
            result["stable_to_baseline_ms"] = (t-start)/1000
    return result


def sides(rows):
    return {f"{tag}_{key}": value for tag, row in zip(SIDES, rows, strict=True)
            for key, value in row.items()}


def compare(args):
    left, right = archive(args.baseline), archive(args.candidate)
    if left.keys() != right.keys():
        raise ValueError(f"unmatched worlds: {sorted(left.keys() ^ right.keys())}")
    tables = {name: [] for name in ("motion", "switches", "typing", "still", "paired")}
    names = Counter()
    for world in sorted(left):
        traces = [load(root[world]) for root in (left, right)]
        a, b = traces
        if a.meta["decode_clock"] != b.meta["decode_clock"]:
            raise ValueError(f"{world}: unmatched virtual-decode.txt (decode clock)")
        names[a.meta["name"]] += 1
        for key in IDENTITY:
            if not a.meta[key] or a.meta[key] != b.meta[key]:
                raise ValueError(f"{world}: unmatched {key}")
        if a.changes != b.changes or a.phases != b.phases:
            raise ValueError(f"{world}: source or action timeline differs")
        for offset in range(args.display_phases):
            views = [project(trace, offset, args.display_phases, args.pauses, args.lag)
                     for trace in traces]
            for i, (action, start, end) in enumerate(a.phases, 1):
                lo, hi = bisect_left(a.changes, start), bisect_left(a.changes, end)
                sources = a.changes[lo:hi]
                base = dict(world=world, name=a.meta["name"], display_phase=offset, phase=i,
                            virtual_decode=int(a.meta["decode_clock"] is not None),
                            action=action, start_us=start, end_us=end, sources=len(sources),
                            baseline_initial_marker_us=a.initial_marker_us,
                            candidate_initial_marker_us=b.initial_marker_us)
                tables["paired"].append(dict(**base, **pairing(sources, views, end)))
                if action in ("Scrolling", "Dragging"):
                    tables["motion"].append(dict(**base, **sides(
                        movement(sources, v.first, start, end) for v in views)))
                elif action == "Typing":
                    expires = a.changes[hi] if hi < len(a.changes) else a.phases[-1][2]
                    lost = sum(s in views[0].first and s not in views[1].first for s in sources)
                    tables["typing"].append(dict(**base, expires_us=expires, lost_sources=lost,
                        **sides(typing_stats(sources, v.first, end, expires) for v in views)))
                elif action == "Switching":
                    for j, src in enumerate(sources or [None], lo):
                        expires = (a.changes[j+1] if j+1 < len(a.changes) else a.phases[-1][2])
                        expires = expires if src is not None else None
                        tables["switches"].append(dict(**base, source_us=src, expires_us=expires,
                            **sides(switch(t, v, src, expires) for t, v in zip(traces, views))))
                elif action == "Idle":
                    target = a.changes[hi-1]
                    final = next((db for t, src, db in reversed(views[0].history)
                                  if src == target and t < end), None)
                    tables["still"].append(dict(**base, target_us=target, startup=int(i == 1),
                        **sides(still(v.history, target, max(start, target), end, final)
                                for v in views)))
    if args.manifest:
        expected = Counter(r["name"] for r in read(args.manifest))
        if names != expected:
            raise ValueError(f"manifest mismatch: missing={expected-names}, extra={names-expected}")
    return len(left), tables


def check(tables, args):
    """Record every breached rule against its detail row, even in report-only mode."""
    counts = Counter()
    if (not tables["motion"] and not tables.get("typing")
            and not any(r["source_us"] is not None for r in tables["switches"])):
        counts["no_motion_or_switch_or_typing_target"] += 1
    if args.require_30 and not tables["motion"]:
        counts["no_steady_motion"] += 1
    for table, rows in tables.items():
        for row in rows:
            failures = []

            def regression(key, higher=False, ceiling=None):
                a, b = (row[f"{side}_{key}"] for side in SIDES)
                if a is None:
                    return
                if ceiling is not None:
                    a = min(a, ceiling)
                if b is None or (b < a if higher else b > a):
                    failures.append(key)

            if table == "motion":
                for key in ("new_fps", "timely_fps"):
                    regression(key, higher=True, ceiling=30)
                for key in ("gap_p95_ms", "gap_p99_ms", "max_blank_ms", "latency_p95_ms",
                            "latency_p99_ms", "lt25_us", "longest_lt25_us",
                            "advance_p95_ms", "advance_p99_ms", "no_advance",
                            "startup_ms", "tail_latency_ms"):
                    regression(key)
                regression("luma_p10_db", higher=True)
                if row["candidate_new_states"] == 0:
                    failures.append("no_new_states")
                if args.require_30:
                    if not row["candidate_steady_window_us"]:
                        failures.append("insufficient_steady_evidence")
                    else:
                        if row["candidate_steady_window_us"] != row["candidate_steady_eq30_us"]:
                            failures.append("outside_steady_30")
                        if row["candidate_steady_max_gap_us"] > STEADY_GAP_US:
                            failures.append("steady_gap_gt_3_refreshes")
            elif table == "typing":
                if not row["sources"]:
                    failures.append("unknown")
                elif not row["candidate_final_visible"]:
                    failures.append("final_missing")
                if row["lost_sources"]:
                    failures.append("lost_sources")
                for key in ("coverage_pct", "in_phase", "timely", "final_db"):
                    regression(key, higher=True)
                for key in ("response_p95_ms", "response_max_ms", "final_ms"):
                    regression(key)
            elif table == "switches":
                if row["source_us"] is None:
                    failures.append("target_unknown")
                elif row["candidate_status"] != "visible":
                    failures.append("target_missed")
                else:
                    regression("first_ms")
                    regression("first_db", higher=True)
            elif table == "still":
                if row["candidate_end_db"] is None:
                    failures.append("final_source_missing")
                else:
                    regression("end_db", higher=True)
                    regression("first_ms")
                    regression("drop_gt3_ms")
                    regression("stable_to_baseline_ms")
            elif table == "paired":
                if row["common"] == 0 and row["baseline_only"]:
                    failures.append("no_common_source")
                if row["delta_p10_db"] is not None and row["delta_p10_db"] < 0:
                    failures.append("luma_delta_p10")
                if row["below_minus3"]:
                    failures.append("luma_loss_gt3")
            row["violations"] = "|".join(failures)
            counts.update(f"{table}.{key}" for key in failures)
    return dict(counts)


def values(rows, key):
    return [r[key] for r in rows if r[key] is not None]


def mean(rows, key):
    data = values(rows, key)
    return fmean(data) if data else None


def all_target_p95(rows, prefix):
    """Nearest rank among generated targets, counting every missed target as +infinity."""
    delays = [r[prefix+"first_ms"] if r[prefix+"status"] == "visible" else float("inf")
              for r in rows if r["source_us"] is not None]
    p95 = quantile(delays, .95)
    # JSON has no numeric infinity. Keep it distinct from no target evidence (null).
    return "+inf" if p95 == float("inf") else p95


def metrics(tables, side):
    motion = tables["motion"]
    switches = tables["switches"]
    typing = tables["typing"]
    typed = sum(values(typing, "sources"))
    visible = sum(values(typing, side+"_visible"))
    stills = [r for r in tables["still"] if not r["startup"]]
    prefix = side + "_"
    windows_us = sum(values(motion, prefix+"window_us"))
    steady_us = sum(values(motion, prefix+"steady_window_us"))
    summary = dict(motion_cases=len(motion),
                   motion_blank=sum(not r[prefix+"new_states"] for r in motion),
                   motion_never_shown=sum(values(motion, prefix+"never_shown")),
                   motion_late=sum(values(motion, prefix+"late")),
                   motion_no_advance=sum(values(motion, prefix+"no_advance")),
                   gap_unavailable=sum(r[prefix+"gap_p95_ms"] is None for r in motion),
                   window_unavailable=sum(not r[prefix+"window_us"] for r in motion),
                   window_us=windows_us,
                   startup_p95_ms=quantile(values(motion, prefix+"startup_ms"), .95),
                   tail_status=dict(Counter(values(motion, prefix+"tail_status"))),
                   tail_latency_p95_ms=quantile(values(motion, prefix+"tail_latency_ms"), .95),
                   tail_blank_p95_ms=quantile(values(motion, prefix+"tail_blank_ms"), .95),
                   steady_window_us=steady_us,
                   steady_max_gap_us=max(values(motion, prefix+"steady_max_gap_us"), default=None),
                   steady_insufficient=sum(not r[prefix+"steady_window_us"] for r in motion),
                   steady_longest_lt25_us=max(values(motion, prefix+"steady_longest_lt25_us"),
                                              default=None),
                   worst_blank_ms=max(values(motion, prefix+"max_blank_ms"), default=None),
                   longest_lt25_us=max(values(motion, prefix+"longest_lt25_us"), default=None),
                   switch_status=dict(Counter(values(switches, prefix+"status"))),
                   switch_targets=sum(r["source_us"] is not None for r in switches),
                   switch_all_p95_ms=all_target_p95(switches, prefix),
                   switch_visible_p95_ms=quantile(values(switches, prefix+"first_ms"), .95),
                   typing_cases=len(typing), typing_sources=typed, typing_visible=visible,
                   typing_coverage_pct=100*visible/typed if typed else None,
                   typing_in_phase=sum(values(typing, prefix+"in_phase")),
                   typing_timely=sum(values(typing, prefix+"timely")),
                   typing_unknown=sum(not r["sources"] for r in typing),
                   typing_final_missing=sum(bool(r["sources"]) and not r[prefix+"final_visible"]
                                            for r in typing),
                   typing_final_p95_ms=quantile(values(typing, prefix+"final_ms"), .95),
                   typing_mean_response_p95_ms=mean(typing, prefix+"response_p95_ms"),
                   still_cases=len(stills),
                   still_missing=sum(r[prefix+"end_db"] is None for r in stills),
                   still_end_mean_db=mean(stills, prefix+"end_db"),
                   still_stable_samples=len(values(stills, prefix+"stable_to_baseline_ms")),
                   still_stable_p95_ms=quantile(values(stills, prefix+"stable_to_baseline_ms"), .95),
                   still_drop_gt3_ms=sum(values(stills, prefix+"drop_gt3_ms")) if stills else None)
    for key in ("new_fps", "timely_fps", "gap_p95_ms", "gap_p99_ms",
                "latency_p95_ms", "latency_p99_ms", "advance_p95_ms", "advance_p99_ms", "luma_p10_db"):
        summary["mean_"+key] = mean(motion, prefix+key)
    for period, duration in (("", windows_us), ("steady_", steady_us)):
        for key in ("lt25", "eq30", "gt30"):
            total = sum(values(motion, prefix+period+key+"_us"))
            summary[period+key+"_us"] = total if duration else None
            summary[period+key+"_pct"] = 100*total/duration if duration else None
    return summary


NOTES = [
    "initial_marker_us 指历史连续运动开局后首个静止采样的多余首发标记。只在阶段源计数多一、采样前缀连续且动作可定位时剔除，并复核捕获源编号。",
    "按世界哈希、归档身份、解码时钟标记、阶段与源变化时间配对。两侧 virtual-decode.txt 必须同时缺失或内容一致。manifest 可另核对预期场景名称和数量。未提供时无法发现两侧同时漏掉的世界。",
    "仅为 H.264 合成归档的 60 Hz 投影。无输入执行、窗口语义、真实 GUI、面板上屏或端到端延迟证据。",
    "每行对应一个世界、动作和刷新相位。计数与时长累加所有相位，不能当成独立世界数。mean 为有效行等权均值，空值表示无样本。",
    "以 shown_us 加固定滞后作为就绪时刻。GUI 停顿区间 [开始,结束) 内的刷新拍全部跳过，恢复首拍只取最新就绪帧。末阶段结束时截断。",
    "滚动、拖动只数阶段内产生且阶段内首次可见的新源。timely 限 100 ms。late 为跨阶段才显示，never_shown 为观察期内未显。",
    "gap 为相邻可见新源间隔，max_blank 包含首尾空档。latency 从源变化到同源首次投影，仅统计阶段内可见样本。",
    "advance 为运动源变化至同动作相同或更新源首次投影的等待，允许跨阶段显示。门禁另查该等待 P95/P99 和未推进数 no_advance 不增加。",
    "每微秒起点取完整一秒滑窗。lt25、eq30、gt30 是窗口起点时长及其占比，最长连续 lt25 按单阶段计算。短阶段无完整窗口。",
    "全段指标保留启动和收尾。steady 在动作首尾各去掉固定 100 ms 后按显示时刻另测，不随首帧到达平移。动作短于 1.2 秒缺少完整稳态窗口。",
    "额外仿真假设：require_30 下稳态相邻新画面及两端空档都不得超过 60 Hz 的三个刷新周期（50 ms，另容许 1 µs 取整误差）。",
    "Typing 统计合成文字源变化，不能证明真实按键执行。覆盖率按观察期内同源首显计，跨段显示单独区分，及时限 100 ms。响应分位数只含已显源。",
    "打字门禁要求不丢基线已显源，段内覆盖和及时数不降低，响应 P95 与最慢响应不退步。末源须在下一次变化或观察结束前显示，首显耗时和亮度不退步。无源证据阻断门禁。",
    "startup 为动作开始到段内首显，tail_blank 为段内末显至段尾，tail_latency 为最后源变化到同源首显，含跨段显示。缺失末源单列。首显和末源延迟不许退步。",
    "切窗以每次真实源变化为代理目标，下次变化或观察结束前同源才算 visible。expired 为过期才显示。unknown 无目标证据，单列且阻断门禁。",
    "switch_all_p95_ms 包含全部已生成目标，过期及其他漏显按正无穷计，结果 +inf 表示分位数落在漏显尾部。switch_visible_p95_ms 仅描述成功样本。",
    "no_frame 表示无对应帧记录，not_shown 未记录显示，coalesced 刷新前覆盖，outside_horizon 投影超出观察期。",
    "paired 对照同阶段同源首显亮度 PSNR，差值为候选减基线。仅反映全图亮度保真度，不能证明中文小字、色边、局部回糊或分辨率相同。",
    "still 跟踪 Idle 最终源至阶段末，含精修。drop_gt3 为较本段同源峰值下降超过 3 dB 的时长，跨源回糊无法判断。汇总排除启动，明细与门禁保留。",
    "stable_to_baseline 从静止段最终源生效起算，到持续保持基线末态亮度 PSNR 的时刻。未达到或基线末态缺失留空。门禁要求耗时不增加。",
    "门禁按明细逐行检查。运动新源和及时帧率以 30 封顶比较，间隔和延迟 P95/P99、最长空档、低于 25 的总时长和最长时长、亮度 P10 不许退步。零新源失败。",
    "已生成切窗目标必须显示，首显耗时与亮度不退步。静止末态必须显示，末态亮度、等待和回落时长不退步。同源差 P10 非负，单次损失不超过 3 dB，有基线首显却无交集失败。",
    "门禁仅覆盖可观测项目。require_30 额外要求每个运动段都有完整稳态滑窗且所有稳态滑窗恰好 30 个新源，只用于预先指定可承载的持续动作。",
]


def report(args, worlds, tables):
    violations = check(tables, args)
    checked = args.gate or args.require_30
    pairs = tables["paired"]
    # Paths differ after unpacking. Keep results relocatable. The paired runner
    # records revision, manifest and per-world content hashes in run.json.
    result = dict(worlds=worlds,
                  virtual_decode_worlds=len({r["world"] for r in pairs if r["virtual_decode"]}),
                  steady_trim_each_us=EDGE_US,
                  steady_gap_limit_us=STEADY_GAP_US,
                  display_hz=60, display_phases=args.display_phases, gui_pauses_us=args.pauses,
                  display_lag_us=args.lag, require_30=args.require_30,
                  gate=("fail" if violations else "pass") if checked else "report_only",
                  violations=violations, notes=NOTES,
                  paired={k: sum(values(pairs, k)) for k in
                          ("common", "baseline_only", "candidate_only", "neither", "below_minus3")},
                  **{side: metrics(tables, side) for side in SIDES})
    result["paired"]["mean_delta_p10_db"] = mean(pairs, "delta_p10_db")
    lines = ["# 办公场景离线对照", "",
             f"{worlds} 个世界，60 Hz × {args.display_phases} 相位，门禁 `{result['gate']}`。",
             f"其中 {result['virtual_decode_worlds']} 个世界使用虚拟解码时钟。",
             f"GUI 停顿区间（µs） `{args.pauses}`，显示滞后 {args.lag} µs。", "",
             "| 指标 | 基线 | 候选 |", "|---|---:|---:|"]
    def fmt(v):
        if v is None:
            return "—"
        return f"{v:.4f}" if isinstance(v, float) else str(v)
    for key, val in result["baseline"].items():
        lines.append(f"| {key} | {fmt(val)} | {fmt(result['candidate'][key])} |")
    for title, items in (("同源对照", result["paired"]), ("触发规则次数", violations)):
        lines.extend(["", "## "+title, ""])
        lines.extend(f"- {k}　{fmt(v)}" for k, v in items.items())
        if not items:
            lines.append("无")
    lines.extend(["", "## 口径和局限", "", *("- "+line for line in NOTES)])
    args.out.mkdir(parents=True, exist_ok=True)
    if any(args.out.iterdir()):
        raise ValueError(f"{args.out}: expected new or empty output directory")
    for table, rows in tables.items():
        if rows:
            with (args.out / (table+".csv")).open("w", encoding="utf-8", newline="") as f:
                writer = csv.DictWriter(f, fieldnames=rows[0], lineterminator="\n")
                writer.writeheader()
                writer.writerows(rows)
    (args.out / "summary.md").write_text("\n".join(lines)+"\n", encoding="utf-8")
    (args.out / "summary.json").write_text(json.dumps(result, ensure_ascii=False, allow_nan=False,
                                                       indent=2)+"\n", encoding="utf-8")
    print(f"{worlds} worlds, gate={result['gate']}, report={args.out / 'summary.md'}")
    return int(result["gate"] == "fail")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "out"):
        parser.add_argument("--"+name, type=Path, required=True)
    parser.add_argument("--display-phases", type=int, default=16, help="1 to 256 offsets at 60 Hz")
    parser.add_argument("--manifest", type=Path, help="check all expected names in seeds.py manifest")
    parser.add_argument("--display-lag-ms", type=float, default=0, help="delay before refresh")
    parser.add_argument("--gui-pause-ms", action="append", default=[], metavar="START:DURATION",
                        help="repeatable GUI pause in milliseconds from simulation start")
    parser.add_argument("--gate", action="store_true", help="exit 1 for a simulated regression")
    parser.add_argument("--require-30", action="store_true",
                        help="require steady 30/s and gaps <=50.001ms, fail if any motion <1.2s")
    args = parser.parse_args(argv)
    try:
        if not 1 <= args.display_phases <= 256 or args.display_lag_ms < 0:
            raise ValueError("expected 1..256 offsets and nonnegative display lag")
        args.lag = round(args.display_lag_ms*1000)
        args.pauses = []
        for pause in args.gui_pause_ms:
            start, duration = (round(float(v)*1000) for v in pause.split(":"))
            if start < 0 or duration <= 0:
                raise ValueError("invalid GUI pause")
            args.pauses.append((start, start+duration))
        args.pauses.sort()
        return report(args, *compare(args))
    except (OSError, ValueError, OverflowError, TypeError, KeyError, csv.Error) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    sys.exit(main())
