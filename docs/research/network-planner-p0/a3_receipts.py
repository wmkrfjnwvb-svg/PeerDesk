"""Verify the prior key and its actual receipt for long waits before the first published frame."""
import argparse
import csv
import gzip
from itertools import groupby
from pathlib import Path
import sys

from a3_waits import rows, LIMIT


def confirms(report, frame_id):
    # Same 32-bit delivery bitmap as Feedback::confirms. Floor alone can
    # also advance over a frame that the receiver had to skip.
    age = (int(report["floor"]) - frame_id) % (1 << 32)
    return age < 32 and (int(report["delivered"]) >> age) & 1 == 1


def join(w, frames, reports):
    start = int(w["start_us"])
    key = int(w["first_published_id"]) - 1
    prior = frames[key]
    taken = int(frames[key+1]["captured_us"])
    end = int(prior["settled_us"])
    if (prior["key"] != "true" or not start <= end <= taken
            or int(w["checks"]) != int(w["key_pending_checks"]) or not int(w["checks"])
            or taken - start != int(w["first_capture_wait"])):
        raise ValueError(f"cannot attribute {w['world_hash']} frame {key+1} to a single key")
    received = [r for r in reports if confirms(r, key) and r["processed_us"] != "NA"]
    receipt = min(received, key=lambda f: int(f["processed_us"]), default=None)
    if prior["verdict"] == "ack":
        if receipt is None or int(receipt["processed_us"]) != end:
            raise ValueError("settlement and first positive receipt differ")
    elif prior["verdict"] != "timeout" or (receipt and int(receipt["processed_us"]) < end):
        raise ValueError("unexpected prior outcome")
    return dict(world_hash=w["world_hash"], phase=w["phase"], start_us=start, key=key,
                captured_us=prior["captured_us"], shown_us=prior["shown_us"],
                verdict=prior["verdict"], settled_us=end,
                generated_us=receipt["generated_us"] if receipt else "",
                processed_us=receipt["processed_us"] if receipt else "",
                release_to_capture_us=taken-end, retry_bytes=prior["retry_bytes"])


def collect(stages, traces):
    pending = [r for r in stages if int(r["first_capture_wait"] or 0) > LIMIT]
    for world, group in groupby(pending, key=lambda r: r["world_hash"]):
        folder = traces / world
        frames = {int(r["frame_id"]): r for r in rows(folder / "frames.csv")}
        reports = list(rows(folder / "feedback.csv"))
        for w in group:
            yield join(w, frames, reports)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("stages", type=Path)
    p.add_argument("traces", type=Path)
    args = p.parse_args()
    with gzip.open(args.stages, "rt", newline="") as stream:
        results = list(collect(csv.DictReader(stream), args.traces))
    if not results:
        raise ValueError("no qualifying key waits")
    writer = csv.DictWriter(sys.stdout, results[0], lineterminator="\n")
    writer.writeheader()
    writer.writerows(results)


if __name__ == "__main__":
    main()
