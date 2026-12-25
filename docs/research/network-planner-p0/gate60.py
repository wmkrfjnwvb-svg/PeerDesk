"""核对 replay_suite.py 生成的两次全量索引。缺图、缺时延和质量退步分列。
输出按仿真条目计数。这里没有从控制端发送输入开始计时，不能签署实机验收。
"""
import argparse
import csv
import gzip
import math
import sys
from collections import defaultdict
from pathlib import Path


def load(path):
    opener = gzip.open if path.suffix == ".gz" else open
    with opener(path, "rt", newline="") as stream:
        rows = list(csv.DictReader(stream))
    if path.name.endswith("-paired.csv.gz"):
        # 布里斯班的派生测量按其许可单列。缺少单列文件必须失败。
        subdir = path.name.removesuffix("-paired.csv.gz") + "-by-sa"
        with (path.parent / subdir / "paired.csv").open(newline="") as stream:
            extra = list(csv.DictReader(stream))
        if [(r["group"], r["case"]) for r in extra] != [("by-sa", "b464639f2003a6ee")]:
            raise ValueError("布里斯班条目不匹配")
        rows.extend(extra)
    index = {(r["group"], r["case"]): r for r in rows}
    if len(rows) != 5527 or len(index) != len(rows) or len({r["world_hash"] for r in rows}) != 5517:
        raise ValueError("全量条目或世界数不符")
    if any(len({row[k] for row in rows}) != 1 for k in ["binary", "policy"]):
        raise ValueError("混入不同程序或策略")
    for key, row in index.items():
        measures = ("capture_p95_us", "shown_p10_db", "shown_p50_db")
        if any(bool(row[k]) != bool(int(row["visible"])) for k in measures):
            raise ValueError(f"{key} 可见帧与指标不符")
        if any(row[k] and not math.isfinite(float(row[k])) for k in measures):
            raise ValueError(f"{key} 无效指标")
        delivered = int(row["delivered"])
        if (int(row["changes"]) != delivered + int(row["pending"])
                or bool(delivered) != bool(row["p95_us"])):
            raise ValueError(f"{key} 变化数与计时不符")
        if key == ("p0-W18", "W18") and row["w18_pass"] not in ("0", "1"):
            raise ValueError("缺少 W18 验收结果")
    return index


def check(old, new):
    if old.keys() != new.keys():
        raise ValueError("用例集合发生变化")
    for key, row in new.items():
        ref = old[key]
        for a, b in [("input", "input"), ("world_hash", "world_hash"), ("temporal", "temporal"),
                     ("before_binary", "binary"), ("before_frames", "frames_sha"),
                     ("before_phases", "phases_sha")]:
            if row[a] != ref[b]:
                raise ValueError(f"{key} 的 {a} 与基线不配对")
        same = ref["frames_sha"] == row["frames_sha"] and ref["phases_sha"] == row["phases_sha"]
        if row["same_output"] != str(int(same)):
            raise ValueError(f"{key} 输出一致性与摘要不符")

        def lower(k):
            return bool(ref[k]) and (not row[k] or float(row[k]) < float(ref[k]))

        db = float(row["shown_p10_db"]) if row["shown_p10_db"] else None
        if db is not None and not math.isfinite(db):
            raise ValueError(f"{key} 无效画质")
        frozen = int(row["freezes"])
        quality_down = lower("shown_p10_db") or lower("shown_p50_db") or int(row["capture_lower"]) > 0
        longer = int(row["max_gap_us"]) > int(ref["max_gap_us"])
        # 首幅静态等待仅反映启动。没有后续变化时，不把空值记成 0 ms。
        yield dict(group=key[0], n=1, same=int(row["same_output"]), no_picture=int(db is None),
                   p10_lt43=int(db is not None and db < 43), quality_down=int(quality_down),
                   capture_measured=int(bool(row["capture_p95_us"])),
                   capture_gt60=int(bool(row["capture_p95_us"]) and int(row["capture_p95_us"]) > 60000),
                   changes_measured=int(bool(row["p95_us"])),
                   changes_missing=int(not row["p95_us"]),
                   no_change_response=int(int(row["changes"]) > 0 and not row["p95_us"]),
                   changes_gt60=int(bool(row["p95_us"]) and int(row["p95_us"]) > 60000),
                   pending=int(row["pending"]), freezes=frozen,
                   more_freezes=int(frozen > int(ref["freezes"])), longer_gap=int(longer),
                   regressions=int(bool(row["issues"])), failed_w18=int(row["w18_pass"] == "0"))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("before", type=Path)
    p.add_argument("after", type=Path)
    args = p.parse_args()
    groups = defaultdict(lambda: defaultdict(int))
    for row in check(load(args.before), load(args.after)):
        group = row.pop("group")
        for name in [group, "ALL"]:
            for k, v in row.items():
                groups[name][k] += v
    total = groups["ALL"]
    writer = csv.DictWriter(sys.stdout, ["group", *total], lineterminator="\n")
    writer.writeheader()
    for group in [*sorted(groups.keys() - {"ALL"}), "ALL"]:
        writer.writerow(dict(group=group, **groups[group]))
    return 2 if any(total[k] for k in (
        "no_picture", "p10_lt43", "quality_down", "capture_gt60", "changes_gt60",
        "no_change_response", "pending", "more_freezes", "longer_gap", "regressions", "failed_w18")) else 0


if __name__ == "__main__":
    raise SystemExit(main())
