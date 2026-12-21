"""Measure SEI source turnover. Never substitute it for verified visible input."""
from pathlib import Path
import csv

ROOT = Path(__file__).resolve().parent


def read(path, delimiter=","):
    with path.open(encoding="utf-8", newline="") as stream:
        yield from csv.DictReader(stream, delimiter=delimiter)


def pairs(line):
    return dict(word.split("=", 1) for word in line.split() if "=" in word)


def measure(folder, name):
    metrics = pairs((folder / "timing-all.txt").read_text())
    spans = []
    for line in (folder / "phase-00/timing.txt").read_text().splitlines():
        if line.startswith("motion index="):
            window = pairs(line)
            spans.append((int(window["start_us"]), int(window["end_us"])))

    submitted = {}
    for row in read(folder / "sources.csv"):
        if row["source"]:
            source = int(row["source"])
            if source in submitted:
                raise ValueError("duplicate submitted source")
            submitted[source] = int(row["generated_us"])
    frames = {}
    for row in read(folder / "accepted.tsv", "\t"):
        frame = int(row["frame"])
        if frame in frames:
            raise ValueError("duplicate accepted frame")
        frames[frame] = int(row["source"])

    updates = duration = unidentified = 0
    gaps = []
    for phase in range(16):
        slots = list(read(folder / f"phase-{phase:02}/slots.csv"))
        for start, end in spans:
            # Same 100 ms trim and denominator as the original steady windows.
            lo, hi = start + 100_000, end - 100_000
            if hi <= lo:
                continue
            duration += hi - lo
            previous = 0
            last = None
            for row in slots:
                if not row["sei_source"] or not row["frame_id"]:
                    continue
                source = int(row["sei_source"])
                if not source:
                    continue
                if frames[int(row["frame_id"])] != source or source not in submitted:
                    raise ValueError("source and accepted frame disagree")
                if source <= previous:
                    continue
                previous = source
                time = int(row["at_us"])
                if lo <= time < hi and start <= submitted[source] <= time and source > 1:
                    updates += 1
                    unidentified += not bool(row["scene"])
                    if last is not None:
                        gaps.append(time - last)
                    last = time

    if duration != int(metrics["steady_us"]):
        raise ValueError("different steady duration")
    return dict(
        sample=name,
        verified_fps=metrics["steady_fps"],
        sei_proxy_fps=f"{(updates * 10**9 // duration) / 1000:.3f}" if duration else "NA",
        observations=updates,
        unknown_on_first_slot=unidentified,
        p95_visible_us=metrics["visible_p95_us"],
        visible=metrics["visible"],
        issued=metrics["issued"],
        gap_verified_p99_us=metrics["gap_p99_us"],
        gap_proxy_p99_us=sorted(gaps)[(len(gaps) * 99 - 1) // 100] if gaps else "NA",
    )


def main():
    rows = []
    for row in read(ROOT / "first24/sample.tsv", "\t"):
        if row["mode"] != "marker":
            continue
        key = row["key"]
        for sample, directory in [("B", "refine-24"), ("C", "motion-24")]:
            repeats = sorted((ROOT / "motion-replicas").glob(f"{key[:6]}-{sample}-*"))
            original = ROOT / directory / "runs" / key
            for folder in [original, *repeats]:
                result = measure(folder, sample if folder == original else folder.name)
                rows.append(dict(key=key, family=row["family"], route=row["route"], **result))
    if len(rows) != 22:
        raise ValueError("incomplete marker comparison")
    with (ROOT / "identity.tsv").open("w", encoding="utf-8", newline="") as output:
        writer = csv.DictWriter(output, fieldnames=rows[0].keys(), delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


if __name__ == "__main__":
    main()
