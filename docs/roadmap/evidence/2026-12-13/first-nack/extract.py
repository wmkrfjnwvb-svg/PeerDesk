"""从两次 trace --departures 截取 02703/11 的完整帧 82–86 和相邻反馈。"""

import argparse
import csv
from pathlib import Path


def read(folder, table):
    with (folder / (table + ".csv")).open(encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def extract(base, burst, out):
    packets, frames, reports = [], [], []
    for run, folder in (("base", base), ("burst", burst)):
        arrived = {r["seq"]: r["arrived_us"] for r in read(folder, "arrivals")}
        selected = [r for r in read(folder, "frames") if 82 <= int(r["frame_id"]) <= 86]
        frames.extend(dict(run=run, **r) for r in selected)
        begin = int(selected[0]["captured_us"])
        through = int(selected[-1]["settled_us"])
        for row in read(folder, "pacing"):
            if row["frame"] != "NA" and 82 <= int(row["frame"]) <= 86:
                packets.append(dict(run=run, arrived_us=arrived.get(row["seq"], "NA"), **row))
        for row in read(folder, "feedback"):
            if begin <= int(row["generated_us"]) <= through:
                reports.append(dict(run=run, **row))

    out.mkdir(parents=True, exist_ok=True)
    for name, rows, keys in [
        ("frames", frames, "frame_id captured_us key payload_bytes link_bps first_send_us last_send_us "
                           "retry_bytes queue_dropped link_lost verdict settled_us trigger_frame shown_us"),
        ("packets", packets, "seq at_us batch kind frame fragment wire_bytes arrived_us"),
        ("feedback", reports, "seq generated_us processed_us floor delivered progress nacks scheduled"),
    ]:
        with (out / (name + ".csv")).open("w", encoding="utf-8", newline="") as f:
            w = csv.DictWriter(f, ["run", *keys.split()], extrasaction="ignore", lineterminator="\n")
            w.writeheader()
            w.writerows(rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for field in ("base", "burst", "out"):
        parser.add_argument(field, type=Path)
    args = parser.parse_args()
    extract(args.base, args.burst, args.out)
