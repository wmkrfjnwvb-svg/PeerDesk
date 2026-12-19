"""Generate the 18 office animation worlds or check an existing batch archive."""

import argparse
import csv
import gzip
import statistics
from pathlib import Path

# Each triplet specifies one repeatable desktop and bidirectional link.
LINKS = [(1, 3000, 3000, 0), (2, 2000, 2000, 8000), (3, 2000, 4000, 4000)]
MODES = [(60, 21), (30, 21), (30, 8)]


def worlds():
    for seed, delay, jitter, batch in LINKS:
        for height in (1080, 1800):
            for fps, mbps in MODES:
                name = f"office-{height}p{fps}-{mbps}m-s{seed}"
                yield name, f"""world 1
name {name}
width {height * 8 // 5}
height {height}
fps {fps}
codec h264
byte_model default
encode_time openh264-office/7000
rng_layout 1
seed {seed}
estimator frame-v1
profile wireless
policy office
start_bps 1000000
max_bps {(mbps * 10_000_000 + 6) // 7}
pacing 0
fec rs
start_probe 1
probe_ids 1
phases 4
phase.0 action=switching frames=1
phase.1 action=idle frames={fps * 2 - 1}
phase.2 action=minimizing frames={fps * 2 // 5}
phase.3 action=idle frames={fps}
links 1
link.0 at=0 delay_us={delay} jitter_us={jitter} fifo_jitter=1 batch_us={batch} loss_permille=0 rate_bps=50000000 max_queue_us=200000 up=1 spikes=- doze=- busy=-
"""


def rows(path):
    with path.open(encoding="utf-8", newline="") as stream:
        return list(csv.DictReader(stream))


def measure(folder):
    meta, = rows(folder / "result.csv")
    fresh = rows(folder / "freshness.csv")
    frames = rows(folder / "frames.csv")
    name = meta["name"]
    height, rate = name.split("-")[1].split("p")
    fps = int(rate)
    tick = 1_000_000 // fps
    start, end = (int(fresh[i]["end_us"]) for i in (1, 2))
    if (int(meta["bad"]) or len(fresh) != 4 or end - start != fps * 2 // 5 * tick
            or int(fresh[2]["current_source"]) - int(fresh[1]["current_source"]) != fps * 2 // 5):
        raise ValueError(f"{name}: incomplete or inconsistent animation")
    with gzip.open(folder / "network.csv.gz") as trace:
        while trace.read(1 << 20):
            pass

    motion = [r for r in frames if start <= int(r["captured_us"]) < end]
    if not motion or any(int(r["height"]) != int(height) for r in motion):
        raise ValueError(f"{name}: missing motion or unexpected resolution")
    shown = [r for r in motion if r["shown_us"] != "NA" and int(r["shown_us"]) < end]
    marks = [start, *(int(r["shown_us"]) for r in shown), end]
    if marks != sorted(marks) or not shown:
        raise ValueError(f"{name}: invalid presentation order")
    return {
        "name": name,
        "world_hash": meta["world_hash"],
        "updates": len(shown),
        "first_ms": round((marks[1] - start) / 1000, 1),
        "max_gap_ms": round(max(b - a for a, b in zip(marks, marks[1:])) / 1000, 1),
        "peak_kB": round(max(int(r["payload_bytes"]) for r in motion) / 1000, 1),
        "rest_psnr_db": round(float(fresh[3]["shown_to_current_db"]), 2),
        "queue_drops": int(meta["net_queue_dropped"]),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--inputs", type=Path)
    source.add_argument("--archive", type=Path)
    args = parser.parse_args()
    if args.inputs:
        args.inputs.mkdir(parents=True, exist_ok=False)
        for name, world in worlds():
            (args.inputs / f"{name}.world").write_text(world, encoding="utf-8", newline="\n")
        return
    results = sorted((measure(f.parent) for f in args.archive.glob("*/result.csv")),
                     key=lambda row: row["name"])
    if [r["name"] for r in results] != sorted(dict(worlds())):
        raise ValueError("Expected each of the 18 worlds exactly once")
    saved = rows(Path(__file__).with_name("results.csv"))
    if saved != [{k: str(v) for k, v in row.items()} for row in results]:
        raise ValueError("Archived order, world hash or metrics changed")
    columns = ("updates", "first_ms", "max_gap_ms", "peak_kB", "rest_psnr_db")
    print("mode", *columns)
    for mode in sorted({r["name"].rsplit("-", 1)[0] for r in results}):
        group = [r for r in results if r["name"].startswith(mode + "-")]
        print(mode, *(statistics.median(r[key] for r in group) for key in columns))


if __name__ == "__main__":
    main()
