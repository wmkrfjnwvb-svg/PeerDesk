"""Analyze archived runs with fresh source clocks and a modeled H.264 decode queue."""
import csv
import gzip
import math
from pathlib import Path
import sys


def rows(path):
    stream = path.open() if path.exists() else gzip.open(str(path) + ".gz", "rt")
    with stream:
        return list(csv.DictReader(stream))


def pct(values, p):
    if not values:
        return None
    return sorted(values)[math.ceil(len(values) * p / 100) - 1]


def ms(value):
    return round(value / 1000, 2) if value is not None else None


def rounded(value):
    return round(value, 3) if value is not None else None


def clear_after(visible, last_change, end, duration):
    for j, (capture, shown, quality, _) in enumerate(visible):
        if capture < last_change or shown + duration > end or quality < 40:
            continue
        if all(db >= 40 for _, ts, db, _ in visible[j:] if ts < shown + duration):
            return ms(shown - last_change)
    return None


def extra(folder, fresh, frames, ops):
    # Count only frames captured AND displayed during that action, so a late
    # result from the preceding animation never pads the next one's rate.
    labels = [line.split("\t")[1] for line in (folder / "phases.txt").read_text().splitlines()[1:13]]
    ends = [int(f["end_us"]) for f in fresh]
    assert len(labels) == len(ends)
    visible = [(int(f["captured_us"]), int(f["shown_us"])) for f in frames if f["shown_us"] != "NA"]
    rates = {}
    for key, actions in (("scroll", {"Scrolling"}), ("switch", {"Maximizing", "Minimizing"})):
        spans = []
        for i, label in enumerate(labels):
            if label not in actions:
                continue
            a, b = ends[i-1], ends[i]
            if spans and spans[-1][1] == a:
                a = spans.pop()[0]
            spans.append((a, b))
        duration = sum(b-a for a,b in spans)
        displayed = sum(len({t for c, t in visible if a <= c <= t < b}) for a,b in spans)
        rates[key+"Fps"] = round(displayed*1_000_000/duration, 2) if duration else ""
    log = (folder / "trace.txt").read_text()
    return dict(**rates, flightBlocks=sum(
        o["decision"]=="in_flight" and ends[0] <= int(o["at_us"]) < ends[-2] for o in ops
    ), paced=log.count("office_delivery_pace"), recovered=log.count("office_burst_recovered"))


def measure(folder):
    result = rows(folder / "result.csv")[0]
    fresh = rows(folder / "freshness.csv")
    assert len(fresh) == 12, "expected 2s idle / 10 phases / 2s idle"
    start, stop, end = (int(fresh[k]["end_us"]) for k in (0, -2, -1))
    frames = rows(folder / "frames.csv")
    decode = rows(folder / "decode.csv")
    pacing = rows(folder / "pacing.csv")
    ops = rows(folder / "opportunities.csv")
    sent = [f for f in frames if start <= int(f["captured_us"]) < stop]
    changes = [
        int(o["at_us"]) for o in ops
        if start <= int(o["at_us"]) < stop and o["source_changed"] == "true"
    ]
    assert len(changes) == int(fresh[-2]["current_source"]) - int(fresh[0]["current_source"])
    visible = [
        (int(f["captured_us"]), int(f["shown_us"]), float(f["luma_psnr_db"]), int(f["frame_id"]))
        for f in frames if f["shown_us"] != "NA"
    ]
    assert all(c <= t and math.isfinite(p) for c, t, p, _ in visible)
    assert all(x[0] <= y[0] and x[1] <= y[1] for x, y in zip(visible, visible[1:]))
    active = [(c, t, q, i) for c, t, q, i in visible if start <= c < stop]
    # Each change waits for the first delivered image at least as new. Late completions count.
    waits = []
    for change in changes:
        match = next((t for c, t, _, _ in visible if c >= change), None)
        if match is not None:
            waits.append(match - change)
    times = sorted({t for _, t, _, _ in active if start <= t < stop})
    gaps = [y - x for x, y in zip([start] + times, times + [stop])]
    ids = {int(f["frame_id"]) for f in sent}
    queue = [int(d["queue_us"]) for d in decode if int(d["frame_id"]) in ids]
    psnr = [quality for _, _, quality, _ in active]
    edge = {
        int(d["frame_id"]): int(d["edge_squared_error"]) / int(d["edge_pixels"])
        for d in decode if d.get("edge_pixels", "NA") != "NA"
    }
    errors = [edge[i] for _, _, _, i in active if i in edge]
    initial = next((t for c, t, q, _ in visible if c < start and q >= 40), None)
    last = changes[-1] if changes else start
    wire = sum(int(r["wire_bytes"]) * 8 for r in pacing if start <= int(r["at_us"]) < stop)
    entries = sum(
        "decoder_pressure " in line and "cap=0" not in line and "interval_us=0" not in line
        for line in (folder / "trace.txt").read_text().splitlines()
    )
    with gzip.open(folder / "network.csv.gz", "rb") as log:
        reports = sum(b"decoder.feedback" in row and b"stage=Accepted" in row for row in log)
    return dict(
        name=result["name"], world=result["world_hash"], changes=len(changes),
        missing=len(changes) - len(waits), response50=ms(pct(waits, 50)),
        response95=ms(pct(waits, 95)), response99=ms(pct(waits, 99)),
        responseMax=ms(max(waits, default=None)), first=ms(waits[0] if waits else None),
        queue95=ms(pct(queue, 95)), queueMax=ms(max(queue, default=None)),
        gap95=ms(pct(gaps, 95)) if changes else None, gapMax=ms(max(gaps)) if changes else None,
        over100=sum(x > 100000 for x in gaps) if changes else None,
        fps=round(len(times) * 1e6 / (stop - start), 1),
        sent=len(sent), shown=len(active), keys=sum(f["key"] == "true" for f in sent),
        activeMinWidth=min((int(f["width"]) for f in sent if f["width"] != "NA"), default=None),
        activeDb10=rounded(pct(psnr, 10)), activeDb50=rounded(pct(psnr, 50)),
        finalDb=rounded(float(fresh[-1]["shown_to_current_db"])), edgeFrames=len(errors),
        edgeMse50=rounded(pct(errors, 50)), edgeMse90=rounded(pct(errors, 90)),
        finalEdgeMse=rounded(edge.get(visible[-1][-1])), initial40=ms(initial),
        clear40=clear_after(visible, last, end, 0), clear500=clear_after(visible, last, end, 500_000),
        wireMbps=round(wire / (stop - start), 2),
        retryKB=round(sum(int(f["retry_bytes"]) for f in sent) / 1000, 2),
        bad=result["bad"], skipped=result["skipped"],
        unfinished=sum(d["completed"] != "true" for d in decode), reports=reports, enters=entries,
        **extra(folder, fresh, frames, ops),
    )


if __name__ == "__main__":
    out = Path(sys.argv[1])
    data = [measure(d.parent) for root in sys.argv[2:] for d in Path(root).glob("traces/*/result.csv")]
    assert data and len({r["name"] for r in data}) == len(data), "provide one policy per table"
    with out.open("w") as f:
        writer = csv.DictWriter(f, fieldnames=list(data[0]), lineterminator="\n")
        writer.writeheader()
        writer.writerows(sorted(data, key=lambda row: row["name"]))
