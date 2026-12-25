"""Join A3 freezes to the matching transport traces. All times are in us.

Use the first *published* capture covering a change, even if it was never
shown. The time of the ultimately displayed capture conflates host waiting
with earlier attempts. A phase boundary with no response has no such split.
"""
import argparse
import csv
import gzip
import sys
from collections import defaultdict
from pathlib import Path

from a3_waits import rows


def split(wait, frames, decisions):
    start, stop = int(wait["start_us"]), int(wait["stop_us"])
    if stop - start != int(wait["wait_us"]):
        raise ValueError("inconsistent wait duration")
    if not wait["frame_id"]:
        return dict(kind="boundary")
    shown = frames[wait["frame_id"]]
    capture = int(wait["capture_us"])
    if (capture, stop) != (int(shown["captured_us"]), int(shown["shown_us"])):
        raise ValueError("wrong responding capture")
    earlier = [r for r in frames.values() if start <= int(r["captured_us"]) < capture]
    if any(r["shown_us"] != "NA" and int(r["shown_us"]) < stop for r in earlier):
        raise ValueError("an earlier capture had already answered this change")
    first = min([shown, *earlier], key=lambda r: int(r["captured_us"]))
    earliest = int(first["captured_us"])
    sent = int(shown["first_send_us"])
    if not start <= earliest <= capture <= sent <= stop:
        raise ValueError("noncausal timing")
    before = [r for r in decisions if start <= int(r["at_us"]) < earliest]
    first_decision = before[0]["decision"] if before else ""
    return dict(kind="response", first_published_id=first["frame_id"],
                first_capture_wait=earliest-start, earlier_frames=len(earlier),
                earlier_unshown=sum(r["shown_us"] == "NA" for r in earlier),
                next_capture_wait=capture-earliest, capture_to_first_send=sent-capture,
                first_send_to_show=stop-sent, first_decision=first_decision,
                checks=len(before), key_pending_checks=sum(r["decision"] == "key_pending" for r in before),
                response_retry_bytes=int(shown["retry_bytes"]))


def collect(waits, results, traces):
    groups = defaultdict(list)
    for w in waits:
        groups[w["world_hash"]].append(w)
    for key, items in groups.items():
        path = traces / key
        frames = {r["frame_id"]: r for r in rows(path / "frames.csv")}
        decisions = list(rows(path / "opportunities.csv"))
        expected = [(r["frame_id"], r["captured_us"], r["at_us"], r["luma_psnr_db"])
                    for r in rows(results / "population" / key / "frames.csv") if r["event"] == "shown"]
        actual = [(r["frame_id"], r["captured_us"], r["shown_us"], r["luma_psnr_db"])
                  for r in frames.values() if r["shown_us"] != "NA"]
        if sorted(actual) != sorted(expected):
            raise ValueError(f"unpaired trace for {key}")
        for w in items:
            yield dict(world_hash=key, phase=w["phase"], start_us=w["start_us"],
                       frame_id=w["frame_id"], **split(w, frames, decisions))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ["waits", "results", "traces"]:
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    opener = gzip.open if args.waits.suffix == ".gz" else open
    with opener(args.waits, "rt", newline="") as stream:
        out = list(collect(csv.DictReader(stream), args.results, args.traces))
    header = dict.fromkeys(k for item in out for k in item)
    writer = csv.DictWriter(sys.stdout, header, lineterminator="\n")
    writer.writeheader()
    writer.writerows(out)


if __name__ == "__main__":
    main()
