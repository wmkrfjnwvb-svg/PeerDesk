"""从逐帧回放核实本段新内容首次实显。清晰时间按该帧捕获源计算。"""
import argparse
import csv
import gzip
import math
from pathlib import Path
import sys


def phase(start, end, slots, pictures):
    active = [s for s in slots if start <= int(s["at_us"]) < end]
    changes = [int(s["at_us"]) for s in active if s["source_changed"] == "true"]
    first = changes[0] if changes else None
    result = {
        "change_us": first if first is not None else "NA",
        "changes": len(changes),
        "service_blocks": sum(s["decision"] == "refine_service" for s in active),
        "first_capture_us": "NA", "response_us": "NA",
        "first36_us": "NA", "first38_us": "NA"
    }
    if first is None:
        return result
    candidates = (p for p in pictures if p["shown_us"] != "NA"
                  and int(p["captured_us"]) >= first)
    for item in sorted(candidates, key=lambda p: int(p["shown_us"])):
        if int(item["captured_us"]) > int(item["shown_us"]):
            raise ValueError("实显早于采集")
        shown = int(item["shown_us"])
        if first <= shown < end:
            db = float(item["luma_psnr_db"])
            if not math.isfinite(db):
                raise ValueError("实显缺少清晰度")
            if result["response_us"] == "NA":
                result["response_us"] = shown - first
                result["first_capture_us"] = int(item["captured_us"])
            for threshold in (36, 38):
                field = f"first{threshold}_us"
                if db >= threshold and result[field] == "NA":
                    result[field] = shown
    return result


def read(root, name):
    path = root / (name + ".csv")
    if not path.is_file():
        path = path.with_suffix(".csv.gz")
    reader = gzip.open if path.suffix == ".gz" else open
    with reader(path, "rt", encoding="utf-8", newline="") as stream:
        rows = list(csv.DictReader(stream))
    if not rows:
        raise ValueError(f"缺少回放记录 {path}")
    return rows


def replay(root):
    slots = read(root, "opportunities")
    pictures = read(root, "frames")
    times = [int(s["at_us"]) for s in slots]
    if times != sorted(set(times)):
        raise ValueError("开编机会时序重复或倒退")
    start = 0
    for i, event in enumerate(read(root, "freshness"), 1):
        end = int(event["end_us"])
        if int(event["phase"]) != i or end <= start:
            raise ValueError("阶段不连续")
        yield {"phase": i, "start_us": start, "end_us": end,
               **phase(start, end, slots, pictures)}
        start = end


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    args = parser.parse_args()
    rows = list(replay(args.trace))
    writer = csv.DictWriter(sys.stdout, fieldnames=rows[0].keys(), lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)
