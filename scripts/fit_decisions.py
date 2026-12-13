"""按真实帧号对齐开编前档位、量化决策和发布后有效档位。"""
import argparse
import csv
from pathlib import Path
import sys

from service_replay import read
from single_wire import encoded


def index(rows):
    found = {}
    for row in rows:
        frame = row["frame_id"]
        if frame in found:
            raise ValueError(f"重复的帧号 {frame}")
        found[frame] = row
    return found


def downshifts(frames, log, debug):
    jobs = index(frames)
    coded = index(row for row in log if row["outcome"] == "encoded")
    publications = index(r for r in debug if r["event"] == "publish")
    for num, publication in publications.items():
        if num not in jobs or num not in coded:
            raise ValueError(f"无法核对发布帧 {num}")
        job, plan = jobs[num], coded[num]
        details = dict(item.split("=", 1) for item in publication["detail"].split())
        before, after = int(job["fps_cap"]), int(details["fps"])
        if after < before:
            yield dict(frame_id=num, published_us=publication["at_us"],
                       fps_before=before, fps_after=after, kind=plan["kind"],
                       payload=job["payload_bytes"], target=plan["target"],
                       coded=plan["final_bytes"], qp=plan["selected"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("traces", nargs="+", type=Path)
    writer = None
    for path in parser.parse_args().traces:
        rows = downshifts(read(path, "frames"), encoded(path), read(path, "debug"))
        for row in rows:
            if writer is None:
                writer = csv.DictWriter(sys.stdout, fieldnames=["world", *row],
                                        lineterminator="\n")
                writer.writeheader()
            writer.writerow({"world": path.name, **row})
