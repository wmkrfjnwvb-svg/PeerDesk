"""按实显顺序分别报告首帧同源清晰度和截至显示时仍为当前源的清晰度。"""
import argparse
import csv
import math
from pathlib import Path
import sys

from service_replay import read


def first(frames, changes):
    visible = [r for r in frames if r["shown_us"] != "NA"]
    result = dict(first="NA", captured_us="NA", shown_us="NA", db="NA", stale="NA",
                  matched36=False, matched38=False, current36=False, current38=False)
    if not visible:
        return result
    row = min(visible, key=lambda r: int(r["shown_us"]))
    at, shown = int(row["captured_us"]), int(row["shown_us"])
    db = float(row["luma_psnr_db"])
    if not (0 <= at <= shown and math.isfinite(db)):
        raise ValueError("首帧记录无效")
    if shown != at and shown in changes:
        raise ValueError("显示与源变化同刻，须核对逐事件顺序")
    stale = any(at < t < shown for t in changes)
    result.update(first=int(row["frame_id"]), captured_us=at, shown_us=shown, db=db, stale=stale)
    for quality, deadline in ((36, 3_000_000), (38, 1_000_000)):
        passed = db >= quality and shown <= deadline
        result[f"matched{quality}"] = passed
        result[f"current{quality}"] = passed and not stale
    return result


def inspect(folder):
    slots = read(folder, "opportunities")
    changes = [int(r["at_us"]) for r in slots if r["source_changed"] == "true"]
    if not changes or changes[0] != 0 or any(r["source_changed"] not in ("true","false") for r in slots):
        raise ValueError(f"{folder} 缺少源变化")
    row = first(read(folder, "frames"), changes)
    display = next((r for r in read(folder, "debug") if r["event"] == "display"), None)
    if display is None:
        if row["first"] != "NA":
            raise ValueError(f"{folder} 缺少显示事件")
    elif (int(display["frame_id"]), int(display["at_us"])) != (row["first"], row["shown_us"]):
        raise ValueError(f"{folder} 首幅显示不一致")
    return dict(case=folder.name, **row)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("traces", nargs="+", type=Path)
    results = [inspect(folder) for folder in parser.parse_args().traces]
    writer = csv.DictWriter(sys.stdout, fieldnames=results[0], lineterminator="\n")
    writer.writeheader()
    writer.writerows(results)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError) as error:
        sys.exit(str(error))
