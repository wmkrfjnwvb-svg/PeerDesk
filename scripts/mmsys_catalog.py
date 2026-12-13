#!/usr/bin/env python3
"""Build deterministic 40.02 s network excerpts from pack_mmsys.py (Python 3.10+, NumPy)."""
import argparse
from collections import Counter, defaultdict
import csv
from dataclasses import dataclass
import gzip
import hashlib
import json
from pathlib import Path
import re
import shutil
import tempfile
from zipfile import ZipFile

import numpy as np


TRACES = Path(__file__).resolve().parents[1] / "crates/e2e/traces"
STEP_MS = 60  # Nominal timing of the legacy simulator, not a source timestamp.
STEPS = 667
SIDE = 34
PRE_ROLL = 100
CALLS = 9405
# Ordered original SHA, quantized schedule SHA, valid length and total length.
# Independent of the compressor, archive timestamps and ZIP entry metadata.
CORPUS = "ca673863a2c92113075a349336e39223092f9006e2e76981593cd2ec1bffb305"


def series(record):
    raw = [record[key] for key in ("true_capacity", "true_loss_rate")]
    if not all(isinstance(a, list) for a in raw) or len(raw[0]) != len(raw[1]):
        raise ValueError("Expected two arrays of equal length")
    if any(type(x) not in (int, float, type(None)) for a in raw for x in a):
        raise ValueError("Expected only numbers and nulls")
    n = raw[0].index(None) if None in raw[0] else len(raw[0])
    if n < STEPS or any(x is not None for a in raw for x in a[n:]):
        raise ValueError("Short call, unpaired nulls or internal gaps")
    cap, loss = np.array([a[:n] for a in raw], dtype=float)
    if not (np.all((cap >= 1) & (cap <= 10**10)) and np.all((loss >= 0) & (loss <= 100))):
        raise ValueError("Invalid capacity or loss")
    return np.rint(cap).astype("i8"), np.rint(loss * 10).astype("i8")


def changes(cap, loss):
    points = np.r_[0, np.flatnonzero((np.diff(cap) != 0) | (np.diff(loss) != 0)) + 1]
    return np.column_stack((points, cap[points], loss[points]))


def digest(rows):
    return hashlib.sha256(np.asarray(rows, dtype="<i8").tobytes()).hexdigest()


def band(bps):
    limits = [(100, "lt100k"), (250, "100-250k"), (500, "250-500k"), (1000, "500k-1m"),
              (2000, "1-2m"), (4000, "2-4m"), (6000, "4-6m"), (8000, "6-8m")]
    return next((label for kbps, label in limits if bps < kbps * 1000), "8m+")


def transitions(cap):
    """Strongest adjacent 2.04 s mean-rate changes, and their center steps."""
    prefix = np.r_[0, cap.cumsum()]
    windows = prefix[SIDE:] - prefix[:-SIDE]
    ratios = windows[:-SIDE] / windows[SIDE:]
    drop, rise = int(ratios.argmax()), int(ratios.argmin())
    return float(ratios[drop]), drop + SIDE, float(1 / ratios[rise]), rise + SIDE


def classify(loss, drop, down_at, rise, up_at, varies):
    if loss.max() > 0:
        if varies:
            raise ValueError("Unexpected mixed source profile")
        peak = int(loss.argmax())
        if loss[peak] == 1000:
            return "outage", "loss", peak
        level = next((x for x in [1, 5, 10, 20] if loss.sum() < x * 10 * len(loss)), None)
        pattern = "intermittent" if np.count_nonzero(loss) < len(loss) * 0.9 else "persistent"
        return f"{pattern}-lt{level}" if level else f"{pattern}-20plus", "loss", peak
    if not varies:
        return "stable", "start", 0
    focus, event = ("drop", down_at) if drop >= rise else ("rise", up_at)
    factor = next((v for v in (10, 4, 2) if max(drop, rise) >= v), None)
    return f"{focus}{factor}" if factor else "drift", focus, event


@dataclass
class Call:
    call_id: str
    sha: str
    shape: str
    valid: int
    total: int
    median: float
    loss_mean: float
    peak: int
    outage_steps: int
    drop: float
    rise: float
    kind: str
    focus: str
    at: int
    start: int
    excerpt: np.ndarray
    split: str = ""

    @property
    def case(self):
        return "ms24-" + self.call_id

    @property
    def band(self):
        return band(self.median)


def analyze(call_id, record):
    cap, loss = series(record)
    drop, down_at, rise, up_at = transitions(cap)
    kind, focus, at = classify(loss, drop, down_at, rise, up_at, cap.min() != cap.max())
    start = max(0, min(at - PRE_ROLL, len(cap) - STEPS))
    window = slice(start, start + STEPS)
    return Call(call_id, record["sha256"], digest(changes(cap, loss)), len(cap),
                len(record["true_capacity"]), float(np.median(cap)), float(loss.mean() / 10),
                int(loss.max()), int(np.count_nonzero(loss == 1000)), drop, rise,
                kind, focus, at, start, changes(cap[window], loss[window]))


def read_call(z, i):
    chunk, number = divmod(i, 4000)
    call_id = f"{i:05d}"
    item = json.loads(z.read(f"chunk_{chunk}/{number:07d}.json"))
    if (item["archive"] != f"emulated_dataset_chunk_{chunk}.zip"
            or item["member"] != f"{call_id}.json"
            or not re.fullmatch("[a-f0-9]{64}", item["sha256"])):
        raise ValueError(f"Unexpected source metadata for {call_id}")
    return analyze(call_id, item)


def load(path):
    with ZipFile(path) as z:
        if len(z.infolist()) != CALLS + 1 or "NOTICE.txt" not in z.namelist():
            raise ValueError("Expected the complete 9405-call export, not a preview")
        calls = [read_call(z, i) for i in range(CALLS)]
    h = hashlib.sha256()
    for c in calls:
        h.update(f"{c.sha} {c.shape} {c.valid} {c.total}\n".encode("ascii"))
    if h.hexdigest() != CORPUS:
        raise ValueError("Source digest differs from the audited 9405-call corpus")
    return calls


def legacy_shapes(calls, directory):
    reference = {c.call_id: c.shape for c in calls}
    result = set()
    for path in sorted(directory.glob("ms-*.csv")):
        with path.open(encoding="utf8") as f:
            rows = np.array([r for r in csv.reader(f) if r and not r[0].startswith("#")], dtype="i8")
        if np.any(rows[:, 0] % STEP_MS):
            raise ValueError(f"Off-grid times in {path}")
        rows[:, 0] //= STEP_MS
        shape = digest(rows)
        if reference[path.stem[3:]] != shape:
            raise ValueError(f"Legacy trace mismatch in {path}")
        result.add(shape)
    if len(result) != 24:
        raise ValueError("Expected all 24 legacy schedules")
    return result


def partition(calls, legacy):
    # Same full schedule or same excerpt must stay together, even with different tails.
    # Equal schedules have equal event anchors except when the end clips the window.
    groups = defaultdict(set)
    for c in calls:
        groups[c.shape].add(digest(c.excerpt))
    linked = defaultdict(list)
    for shape, windows in groups.items():
        for key in windows:
            linked[key].append(shape)
    split = {}
    for shape in sorted(groups):
        if shape in split:
            continue
        pending, group = [shape], set()
        while pending:
            cur = pending.pop()
            if cur not in group:
                group.add(cur)
                pending.extend(other for w in groups[cur] for other in linked[w] if other not in group)
        lane = "holdout" if int(shape, 16) % 5 == 0 else "dev"
        split.update(dict.fromkeys(group, "legacy" if group & legacy else lane))
    for c in calls:
        c.split = split[c.shape]


def representatives(pool):
    """Median representative of each occupied stratum plus tails for stress testing."""
    cells = defaultdict(list)
    for c in pool:
        cells[c.band, c.kind].append(c)
    selected = {}
    for cell in cells.values():
        cell.sort(key=lambda c: (c.loss_mean, max(c.drop, c.rise), c.median, c.call_id))
        c = cell[len(cell) // 2]
        selected[c.call_id] = c
    for key in (lambda c: c.drop, lambda c: c.rise, lambda c: c.loss_mean,
                lambda c: c.median, lambda c: -c.median,
                lambda c: c.outage_steps):
        c = max(pool, key=key)
        selected[c.call_id] = c
    return sorted(selected.values(), key=lambda c: c.call_id)


def select(calls, split, ids):
    pool = [c for c in calls if c.split == split]
    if not ids:
        return representatives(pool)
    requested = ids.split(",")
    selected = [c for c in pool if c.call_id in requested]
    if len(selected) != len(requested):
        raise ValueError("Duplicate ID, unknown call or call outside the requested split")
    return selected


def table(path, fields, rows):
    with path.open("x", newline="", encoding="utf8") as f:
        writer = csv.writer(f, lineterminator="\n")
        writer.writerow(fields.split())
        writer.writerows(rows)


def write(out, calls):
    out.mkdir(parents=True)
    table(out / "cases.csv",
          "case call_id kind band focus start_step steps split event_step median_bps "
          "mean_loss_pct peak_loss_permille drop_factor rise_factor source_sha256",
          ((c.case, c.call_id, c.kind, c.band, c.focus, c.start, STEPS, c.split, c.at,
            c.median, round(c.loss_mean, 6), c.peak, round(c.drop, 6), round(c.rise, 6), c.sha)
           for c in calls))
    table(out / "links.csv", "case at_ms rate_bps loss_permille",
          ((c.case, t * STEP_MS, cap, loss) for c in calls for t, cap, loss in c.excerpt))


def write_dev(out, calls):
    """Publish only the quantized development windows, in the usual two-table format."""
    out.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp) / "dev"
        write(folder, [c for c in calls if c.split == "dev"])
        for name in ("cases.csv", "links.csv"):
            with (folder / name).open("rb") as src, (out / (name + ".gz")).open("xb") as dst:
                with gzip.GzipFile(filename="", mode="wb", fileobj=dst, mtime=0) as packed:
                    shutil.copyfileobj(src, packed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="Full mmsys-part-001.zip export")
    parser.add_argument("--out", type=Path, required=True, help="New output directory")
    parser.add_argument("--dev-windows", type=Path,
                        help="Also write all development excerpts as CSV.gz in a new directory")
    parser.add_argument("--index", type=Path, help="Optional private full call index")
    parser.add_argument("--split", choices=["dev", "holdout"], default="dev")
    parser.add_argument("--ids", help="Optional comma-separated five-digit call IDs in this split")
    args = parser.parse_args()
    calls = load(args.archive)
    legacy = legacy_shapes(calls, TRACES / "ms-full")
    partition(calls, legacy)
    selected = select(calls, args.split, args.ids)
    write(args.out, selected)
    if args.dev_windows:
        write_dev(args.dev_windows, calls)
    if args.index:
        table(args.index, "call_id split kind band valid total start_step median_bps mean_loss_pct "
              "peak_loss_permille drop_factor rise_factor schedule_sha256 excerpt_sha256 source_sha256",
              ((c.call_id, c.split, c.kind, c.band, c.valid, c.total, c.start, c.median, c.loss_mean,
                c.peak, c.drop, c.rise, c.shape, digest(c.excerpt), c.sha) for c in calls))
    print(f"{len(calls)} calls, {len(set(c.shape for c in calls))} schedules, "
          f"{sum(c.valid for c in calls)} valid steps, {len(legacy)} legacy matches")
    print(dict(Counter(c.split for c in calls)), f"{len(selected)} {args.split} excerpts")


if __name__ == "__main__":
    main()
