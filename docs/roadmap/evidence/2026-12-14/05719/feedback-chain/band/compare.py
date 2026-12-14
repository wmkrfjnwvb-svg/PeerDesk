"""对齐每次实显，网络、发布、编码与显示时刻必须完全一致。"""

import csv
import re
import sys
from math import isfinite
from pathlib import Path


def events(path):
    content = path.read_bytes()
    if path.name == "encode.log":
        return re.sub(rb" (setup|first|retry)_us=[0-9]+", rb" \1_us=wall", content)
    return content


def frames(path):
    with path.open(encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def score(row, fields):
    quality = tuple(row.pop(field) for field in fields)
    if any(v != "NA" and not isfinite(float(v)) for v in quality):
        raise ValueError("画质值无效")
    return quality


def aligned(a, b, fields):
    for left, right in zip(frames(a), frames(b), strict=True):
        before, after = score(left, fields), score(right, fields)
        if left != right or any(
            (x == "NA") != (y == "NA") for x, y in zip(before, after, strict=True)
        ):
            raise ValueError(f"{a} 与 {b} 身份或时序不同")
        yield left, before, after


def compare(seed, old, new):
    names = {f.name for f in old.iterdir()}
    if len(names) != 12 or names != {f.name for f in new.iterdir()}:
        raise ValueError("轨迹文件不完整")
    for name in names - {"frames.csv", "freshness.csv"}:
        if events(old / name) != events(new / name):
            raise ValueError(f"{seed} {name} 出现非画质差异")
    # 阶段末同时核对同帧源、当前源，记录所有变化。
    for row, x, y in aligned(
        old / "freshness.csv",
        new / "freshness.csv",
        ("shown_to_capture_db", "shown_to_current_db"),
    ):
        if x != y:
            print(seed, row["phase"], x, y, file=sys.stderr)
    for row, (x,), (y,) in aligned(
        old / "frames.csv", new / "frames.csv", ("luma_psnr_db",)
    ):
        if x == "NA":
            continue
        yield (seed, row["frame_id"], row["captured_us"], row["shown_us"], x, y)


def run(before, after, seeds):
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(
        ("seed", "frame", "captured_us", "shown_us", "before_db", "after_db")
    )
    for seed in seeds:
        path = f"s{seed}"
        data = list(compare(seed, before / path, after / path))
        ups = sum(float(r[5]) > float(r[4]) for r in data)
        downs = sum(float(r[5]) < float(r[4]) for r in data)
        print(seed, len(data), ups, downs, file=sys.stderr)
        writer.writerows(data)


if __name__ == "__main__":
    run(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3:] or range(1, 13))
