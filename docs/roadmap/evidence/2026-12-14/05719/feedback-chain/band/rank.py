"""只读复核已实显、具有 RS 校验的帧。将准入时的右侧证据与事后首达分开。"""

import csv
import sys
from collections import Counter, defaultdict, deque
from pathlib import Path


def read(path):
    with path.open(encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def fields(event):
    return dict(s.split("=", 1) for s in event["detail"].split())


def approvals(folder, originals):
    replies = {r["seq"]: r for r in read(folder / "feedback.csv")}
    scheduled = defaultdict(deque)
    reported = defaultdict(set)
    published = {}
    seen = set()
    for event in read(folder / "debug.csv"):
        frame, seq = event["frame_id"], event["seq"]
        if event["event"] == "publish":
            info = fields(event)
            if int(info["parity"]) > 0:
                published[frame] = int(info["original"])
        if event["event"] not in ("retry", "feedback") or seq not in replies:
            continue
        reply = replies[seq]
        if seq not in seen:
            if reply["processed_us"] != event["at_us"]:
                raise ValueError("控制报处理时钟不同")
            seen.add(seq)
            for item in reply["arrivals"].split("|"):
                number, _, time = item.partition(":")
                if time and time != "NA" and number in originals:
                    fid, index = originals[number]
                    reported[fid].add(index)
        if event["event"] == "retry":
            info = fields(event)
            if info["reason"] == "schedule":
                index = int(info["fragment"])
                right = max(reported[frame], default=-1)
                scheduled[(frame, index)].append(
                    (
                        seq,
                        int(event["at_us"]),
                        right,
                        index in reported[frame],
                        int(reply["generated_us"]),
                    )
                )
    return published, scheduled


def audit(folder, seed):
    delivered = {
        f["frame_id"]: f for f in read(folder / "frames.csv") if f["shown_us"] != "NA"
    }
    shown = {fid: int(f["shown_us"]) for fid, f in delivered.items()}
    wire = read(folder / "pacing.csv")
    originals = {
        p["seq"]: (p["frame"], int(p["fragment"]))
        for p in wire
        if p["kind"] == "original"
    }
    published, scheduled = approvals(folder, originals)
    times = {p["seq"]: int(p["arrived_us"]) for p in read(folder / "arrivals.csv")}
    packets = defaultdict(list)
    for p in wire:
        if p["frame"] in shown and p["frame"] in published:
            packets[p["frame"]].append(p)
    for fid, items in packets.items():
        if not any(p["kind"] == "rtx" for p in items):
            continue
        ids = defaultdict(list)
        for p in items:
            time = times.get(p["seq"])
            if time is not None and time <= shown[fid]:
                identity = (p["kind"] == "parity", p["fragment"])
                ids[identity].append(time)
        if len(ids) < published[fid]:
            raise ValueError(f"{seed} {fid} 实显时的独立片数与 RS 门槛不符")
        ready = sorted(min(group) for group in ids.values())[published[fid] - 1]
        tied = sum(min(group) <= ready for group in ids.values()) > published[fid]
        first_parity = min(
            (int(p["seq"]) for p in items if p["kind"] == "parity"), default=None
        )
        for p in items:
            if p["kind"] != "rtx":
                continue
            fragment = int(p["fragment"])
            origin = scheduled[fid, fragment]
            report, at, right, known, generated = origin.popleft()
            sent = int(p["at_us"])
            if at > sent or (origin and origin[0][1] <= sent):
                raise ValueError(f"{seed} {fid} 准入与发送不能唯一对应")
            arrival = times.get(p["seq"])
            arrivals = ids[False, p["fragment"]]
            if arrival is None:
                outcome = "lost"
            elif arrival > shown[fid]:
                outcome = "late"
            elif arrival > ready:
                outcome = "after_rank"
            elif arrival > min(arrivals):
                outcome = "duplicate"
            elif arrivals.count(arrival) > 1 or (arrival == ready and tied):
                outcome = "tie"
            else:
                outcome = "first"
            yield {
                "seed": seed,
                "frame": fid,
                "seq": p["seq"],
                "fragment": fragment,
                "report": report,
                "generated_us": generated,
                "approved_us": at,
                "last_proven_original": right,
                "right_evidence": int(right > fragment),
                "known": int(known),
                "before_parity": int(
                    first_parity is not None and int(p["seq"]) < first_parity
                ),
                "sent_us": sent,
                "arrived_us": arrival if arrival is not None else "NA",
                "rank_us": ready,
                "shown_us": shown[fid],
                "settled_us": delivered[fid]["settled_us"],
                "verdict": delivered[fid]["verdict"],
                "outcome": outcome,
                "wire_bytes": p["wire_bytes"],
            }


def main(root):
    data = []
    for world in read(Path(__file__).with_name("control.csv")):
        path = Path("crates/e2e/bench/ms144/worlds") / (world["world_hash"] + ".world")
        if "fec rs" not in path.read_text().splitlines():
            raise ValueError("仅适用于 RS 世界")
        seed = world["seed"]
        data.extend(audit(root / f"s{seed}", seed))
    for items in (data, [r for r in data if r["seed"] == "8" and r["frame"] == "192"]):
        print(
            len(items),
            Counter((r["right_evidence"], r["outcome"]) for r in items),
            file=sys.stderr,
        )
    writer = csv.DictWriter(sys.stdout, fieldnames=data[0].keys(), lineterminator="\n")
    writer.writeheader()
    writer.writerows(data)


if __name__ == "__main__":
    main(Path(sys.argv[1]))
