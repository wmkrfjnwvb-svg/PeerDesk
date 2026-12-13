"""在旧回放定位最早可提前的单片请求。离线必要条件，不推断调整之后的交付。"""
import argparse
import csv
from pathlib import Path
import sys

from service_replay import read


def candidate(*, frame, data, progress, requests, age, current, previous):
    count = progress.get(frame, 0)
    return (requests == 1 and previous is not None and previous <= age < current
            and 0 < count == data - 1
            and any(k > frame and n > 0 for k, n in progress.items()))


def first(root):
    reports = {r["seq"]: r for r in read(root, "feedback") if r["processed_us"] != "NA"}
    data, previous = {}, {}
    sole = None
    for row in read(root, "debug"):
        event = row["event"]
        if event not in ("publish", "retry", "feedback"):
            continue
        info = dict(entry.split("=", 1) for entry in row["detail"].split())
        if event == "publish":
            data[int(row["frame_id"])] = int(info["original"])
        elif event == "retry":
            key = int(row["frame_id"]), int(info["fragment"])
            if info["reason"] == "schedule":
                previous[key] = int(info["wait_us"])
            if info["reason"] == "too_early":
                sole = (row, key, info)
        else:
            if sole is None:
                continue
            retry, (frame, part), fields = sole
            sole = None
            report = reports[row["seq"]]
            if row["seq"] != retry["seq"] or row["at_us"] != report["processed_us"]:
                raise ValueError(f"反馈及补片时刻不一致 {root}")
            progress = dict(tuple(map(int, item.split(":")))
                            for item in report["progress"].split("|") if item)
            age = int(row["at_us"]) - int(fields["sent_us"])
            current = int(fields["wait_us"])
            prior = previous.get((frame, part))
            if candidate(frame=frame, data=data[frame], progress=progress,
                         requests=int(info["requested"]), age=age, current=current, previous=prior):
                return dict(world=root.name, at_us=row["at_us"], report=row["seq"],
                            frame=frame, fragment=part, data=data[frame],
                            received=progress[frame], age_us=age, previous_us=prior, current_us=current)
    return None


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("traces", type=Path, nargs="+")
    args = parser.parse_args()
    results = [r for folder in args.traces if (r := first(folder))]
    print(f"回放 {len(args.traces)}，可能提前 {len(results)}", file=sys.stderr)
    if results:
        writer = csv.DictWriter(sys.stdout, fieldnames=results[0].keys(), lineterminator="\n")
        writer.writeheader()
        writer.writerows(results)
