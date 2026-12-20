"""Read saved batch CSVs, never invoke encoders. Python 3.10+ standard library."""
import argparse
from bisect import bisect_left, bisect_right
from collections import Counter
import csv
from itertools import pairwise
from math import isfinite
from pathlib import Path
from statistics import fmean
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[2] / "scripts" / "office-replay"))
from motion import presentations, quantile, read, segments, windows  # noqa: E402

COUNTS = {"ms144": 144, "office20": 20, "pop94": 94, "ideal": 22, "decode": 4}
VERSIONS = ("v1", "current")
PHASES = 16
US = 1_000_000


def write(path, rows):
    with path.open("w", newline="", encoding="utf-8") as f:
        writer = csv.DictWriter(f, fieldnames=rows[0], lineterminator="\n")
        writer.writeheader()
        for row in rows:
            writer.writerow({k: round(v, 6) if isinstance(v, float) else v
                             for k, v in row.items()})


def checked_rows(folder):
    meta, = read(folder / "result.csv")
    if meta["error"] or meta["world_hash"] != folder.name:
        raise ValueError(f"{folder}: bad world")
    ops = list(read(folder / "opportunities.csv"))
    changes = [int(r["at_us"]) for r in ops
               if r["source_changed"] == "true" or int(r["at_us"]) == 0]
    if not changes or changes[0] != 0 or changes != sorted(set(changes)):
        raise ValueError(f"{folder}: invalid source sequence")
    phases, start = [], 0
    labels = [s.split()[:2] for s in (folder / "phases.txt").read_text(encoding="utf-8").splitlines()
              if s and s[0].isdigit()]
    for (ms, action), row in zip(labels, read(folder / "freshness.csv"), strict=True):
        end = int(row["end_us"])
        if (start // 1000 != int(ms) or end <= start
                or int(row["current_source"]) != bisect_left(changes, end)):
            raise ValueError(f"{folder}: source counter mismatch at {start}")
        phases.append((action, start, end))
        start = end
    frames = list(read(folder / "frames.csv"))
    if len(frames) != int(meta["frames"]):
        raise ValueError(f"{folder}: incomplete frame log")
    shown = []
    for r in frames:
        if r["shown_us"] == "NA":
            continue
        t, c = int(r["shown_us"]), int(r["captured_us"])
        db = float(r["luma_psnr_db"])
        if t < c or not isfinite(db):
            raise ValueError(f"{folder}: invalid picture")
        shown.append((t, c, int(r["frame_id"]), db))
    hz = round(US / (int(ops[1]["at_us"]) - int(ops[0]["at_us"])))
    return meta, ops, changes, phases, frames, shown, hz


def present(changes, shown, phase):
    # Keep the first appearance of each advancing *source state*. A refinement
    # may improve the still picture, but cannot add another motion frame.
    last, out = -1, {}
    for at, cap, _, db in presentations(shown, 60, phase, PHASES):
        i = bisect_right(changes, cap) - 1
        if i > last:
            out[changes[i]] = (at, db)
            last = i
    return out


def response(changes, view, start, end):
    # A newer state can cover a skipped update, even after the phase ends.
    source = sorted(view)
    delays, missing = [], 0
    for t in changes[bisect_left(changes, start):bisect_left(changes, end)]:
        i = bisect_left(source, t)
        if i == len(source):
            missing += 1
        else:
            delays.append((view[source[i]][0] - t) / 1000)
    return delays, missing


def visible(view, start, end):
    return {s: v for s, v in view.items() if start <= s < end and v[0] < end}


def metrics(changes, projected, start, end):
    fps, timely, lows, highs, maxima, rates = [], [], [], [], [], []
    for view in projected:
        inside = visible(view, start, end)
        times = sorted(t for t, db in inside.values())
        bound = windows(times, start, end)
        lows.append(bound["win_min"])
        highs.append(bound["win_max"])
        rates.append(bound["win25_30_pct"])
        fps.append(len(times) * US / (end - start))
        timely.append(sum(t - s <= 100_000 for s, (t, _) in inside.items()) * US / (end - start))
        maxima.append(max(b - a for a, b in pairwise([start, *times, end])) / 1000)
    inside = visible(projected[0], start, end)
    ts = sorted(t for t, db in inside.values())
    gaps = [(b - a) / 1000 for a, b in pairwise(ts)]
    delays, missing = response(changes, projected[0], start, end)
    db = [v[1] for v in inside.values()]
    return dict(new_fps=fmean(fps), timely_fps=fmean(timely), min_1s=min(lows),
                max_1s=max(highs), phases_ge25=sum(n >= 25 for n in lows),
                phases_band=sum(lo >= 25 and hi <= 30 for lo, hi in zip(lows, highs)),
                window_band_pct=fmean(rates), worst_gap_ms=max(maxima),
                gap_p95_ms=quantile(gaps, .95), gaps_gt50=sum(g > 50 for g in gaps),
                response_p95_ms=quantile(delays, .95), response_p99_ms=quantile(delays, .99),
                missing=missing, visible0=len(ts), psnr_p10_db=quantile(db, .10),
                psnr_p50_db=quantile(db, .50))


def stage(ops, frames, start, end):
    counts = Counter(r["decision"] for r in ops if start <= int(r["at_us"]) < end
                     and r["source_changed"] == "true")
    actual = [r for r in frames if start <= int(r["captured_us"]) < end]
    sizes = [int(r["payload_bytes"]) for r in actual]
    return dict(changes=sum(counts.values()), starts=counts["start"], cadence=counts["cadence"],
                flight=counts["in_flight"], pacer=counts["pacer"], encoding=counts["encoding"],
                others=sum(v for k, v in counts.items() if k not in
                           ("start", "cadence", "in_flight", "pacer", "encoding")),
                payload_p95_B=quantile(sizes, .95), payload_max_B=max(sizes, default=None))


def pairing(left, right, start, end):
    a, b = visible(left, start, end), visible(right, start, end)
    common = sorted(a.keys() & b.keys())
    delta = [b[k][1] - a[k][1] for k in common]
    return dict(common=len(delta), only_v1=len(a) - len(delta), only_current=len(b) - len(delta),
                delta_db_p10=quantile(delta, .1), delta_db_p50=quantile(delta, .5),
                delta_below_minus3=sum(x < -3 for x in delta))


def change_cost(folder, rows, at, end):
    """The first eventual displayed frame sampled in or after a real source switch.

    Do not report an acknowledgment or a retransmission as original dispatch.
    All timestamps below use the simulator clock before the refresh projection.
    """
    row = min((r for r in rows if int(r["captured_us"]) >= at and r["shown_us"] != "NA"),
              key=lambda r: int(r["shown_us"]), default=None)
    fields = ("frame", "captured_us", "encoded_us", "payload_B", "original_B",
              "original_pkts", "first_batch_B", "first_tx_us", "last_tx_us", "dispatch_ms",
              "to_shown_ms", "first_db", "later_phase")
    result = dict.fromkeys(fields)
    if not row:
        return result
    fid = row["frame_id"]
    packets = [r for r in read(folder / "pacing.csv") if r["frame"] == fid and r["kind"] == "original"]
    result.update(frame=fid, captured_us=int(row["captured_us"]), encoded_us=int(row["encoded_us"]),
                  payload_B=int(row["payload_bytes"]), to_shown_ms=(int(row["shown_us"])-at)/1000,
                  first_db=float(row["luma_psnr_db"]), later_phase=int(int(row["captured_us"]) >= end))
    if packets:
        first, last = int(packets[0]["at_us"]), int(packets[-1]["at_us"])
        result.update(original_B=sum(int(r["wire_bytes"]) for r in packets),
                      original_pkts=len(packets),
                      first_batch_B=sum(int(r["wire_bytes"]) for r in packets
                                        if r["batch"] == packets[0]["batch"]),
                      first_tx_us=first, last_tx_us=last, dispatch_ms=(last-first)/1000)
    return result


def analyze(root, partial=False):
    stats, contrasts, sessions, switches = [], [], [], []
    for group, expected in COUNTS.items():
        dirs = [root / rev / group for rev in VERSIONS]
        ids = [{p.parent.name for p in d.glob("*/result.csv")} for d in dirs]
        if not partial and (ids[0] != ids[1] or len(ids[0]) != expected):
            raise ValueError(f"{group}: incomplete or unmatched archives")
        for key in sorted(ids[0] & ids[1]):
            pair = [checked_rows(d / key) for d in dirs]
            if (pair[0][0]["name"] != pair[1][0]["name"] or pair[0][2:4] != pair[1][2:4]
                    or pair[0][-1] != pair[1][-1]):
                raise ValueError(f"{key}: source timelines differ")
            views = []
            for rev, (meta, ops, changes, phases, frames, shown, hz) in zip(VERSIONS, pair):
                common = dict(suite=group, world=key, name=meta["name"], hz=hz)
                src = dict(**common, version=rev)
                sessions.append(dict(**src, **{k: meta[k] for k in (
                    "seed", "sim_s", "frames", "freezes", "max_wait_ms", "first_picture_ms",
                    "bad", "recoveries", "retransmitted", "sent_bytes", "net_lost",
                    "net_queue_dropped", "rate_p50_kbps", "rate_p5_kbps", "shown_psnr_p10_min",
                    "shown_psnr_p10_mean", "blurry_ms", "fingerprint")},
                    sent_mbps=int(meta["sent_bytes"]) * 8 / (US * float(meta["sim_s"]))))
                projected = [present(changes, shown, i) for i in range(PHASES)]
                views.append(projected[0])
                for i, (action, a, b) in enumerate(phases):
                    if action == "Switching":
                        waits, missed = response(changes, projected[0], a, b)
                        if waits or missed:
                            start = changes[bisect_left(changes, a)]
                            switches.append(dict(**src, phase=i+1, changes=len(waits)+missed,
                                                 missing=missed, first_ms=waits[0] if waits else None,
                                                 source_us=start,
                                                 **change_cost(root / rev / group / key, frames, start, b)))
                    if action in ("Scrolling", "Dragging") and b - a >= US:
                        stats.append(dict(**src, phase=i+1, action=action, start_us=a, end_us=b,
                                          **stage(ops, frames, a, b), **metrics(changes, projected, a, b)))
            for i, (action, a, b) in enumerate(pair[0][3]):
                if action in ("Scrolling", "Dragging") and b - a >= US:
                    contrasts.append(dict(**common, phase=i+1, action=action, **pairing(*views, a, b)))
    return stats, contrasts, sessions, switches


def summary(stats):
    out = []
    for group, hz, version in sorted({(r["suite"], r["hz"], r["version"]) for r in stats}):
        rows = [r for r in stats if (r["suite"], r["hz"], r["version"]) == (group, hz, version)]
        totals = {k: sum(r[k] for r in rows) for k in (
            "changes", "starts", "flight", "cadence", "phases_ge25", "phases_band", "missing")}
        means = {k: fmean(r[k] for r in rows if r[k] is not None) for k in (
            "new_fps", "timely_fps", "response_p95_ms", "psnr_p10_db", "gap_p95_ms", "window_band_pct")
            if any(r[k] is not None for r in rows)}
        out.append(dict(suite=group, hz=hz, version=version, worlds=len({r["world"] for r in rows}),
                        actions=len(rows), phase_cases=len(rows)*PHASES,
                        no_picture=sum(r["visible0"] == 0 for r in rows),
                        gap_unavailable=sum(r["gap_p95_ms"] is None for r in rows),
                        response_unavailable=sum(r["response_p95_ms"] is None for r in rows),
                        **totals, **means))
    return out


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("root", type=Path)
    cli.add_argument("out", type=Path)
    cli.add_argument("--partial", action="store_true", help="read completed pairs only")
    args = cli.parse_args()
    stats, contrasts, sessions, switches = analyze(args.root, args.partial)
    if not stats:
        raise ValueError("no motion pairs")
    args.out.mkdir(parents=True, exist_ok=True)
    for name, table in (("actions", stats), ("paired", contrasts), ("sessions", sessions),
                        ("switches", switches), ("summary", summary(stats))):
        if table:
            write(args.out / (name + ".csv"), table)


if __name__ == "__main__":
    main()
