"""Reconstruct A3 wait events from the ordinary desktop_metrics CSVs."""
import argparse
import csv
from decimal import Decimal
from pathlib import Path
import re

LIMIT = 200_000


def rows(path):
    with path.open(newline="") as f:
        yield from csv.DictReader(f)


def fixed_us(world):
    links = re.findall(r"^seg\.\S+\.fwd (.*)$", world, re.M)
    if len(links) != 5 or "seg_routes 0\n" not in world or "seg_steps 0\n" not in world:
        return None
    total = 0
    for line in links:
        match = re.search(r" delay=fixed:(\d+) ", line)
        if not match:
            return None
        total += int(match[1])
    return total


def reconstruct(folder):
    # Equal-time events retain CSV order. Phase boundaries precede the next
    # source step, but packets arriving exactly at the boundary can be shown.
    events = iter(rows(folder / "frames.csv"))
    event = next(events)
    start = None
    first = True
    end = 0
    for phase in rows(folder / "phases.csv"):
        end += int(phase["duration_us"])
        freezes = shown = longest = 0
        while event["event"] != "end":
            t = int(event["at_us"])
            if t > end or (t == end and event["event"] == "source"):
                break
            if event["event"] == "source":
                if start is None:
                    start = t
            elif event["event"] == "shown":
                shown += 1
                capture = int(event["captured_us"])
                if start is not None and capture >= start:
                    if not first:
                        wait = t - start
                        longest = max(longest, wait)
                        if wait > LIMIT:
                            freezes += 1
                            yield phase, start, capture, t, event["frame_id"]
                    first = False
                    start = None
            else:
                raise ValueError(event)
            event = next(events)
        if start is not None and not first:
            wait = end - start
            longest = max(longest, wait)
            if wait > LIMIT and wait == longest:
                freezes += 1
                yield phase, start, None, end, None
        expected = (int(phase["freezes"]), int(phase["frames_shown"]),
                    Decimal(phase["max_wait_ms"].replace("NA", "0")) * 1000)
        if (freezes, shown, longest) != expected:
            raise ValueError((folder, phase["phase"], expected, freezes, shown, longest))
    if event["event"] != "end" or int(event["at_us"]) != end or next(events, None):
        raise ValueError((folder, event, end))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ["population", "results", "output"]:
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    with args.output.open("w", newline="") as dst:
        out = csv.writer(dst, lineterminator="\n")
        out.writerow("world_hash cell k public fixed_us phase action start_us capture_us stop_us frame_id wait_us".split())
        for row in rows(args.population / "index.csv"):
            key = row["world_hash"]
            fixed = fixed_us((args.population / (key + ".world")).read_text())
            for phase, start, capture, stop, frame in reconstruct(args.results / "population" / key):
                out.writerow([key, row["cell"], row["k"], row["public"], fixed, phase["phase"],
                              phase["action"], start, capture, stop, frame, stop - start])


if __name__ == "__main__":
    main()
