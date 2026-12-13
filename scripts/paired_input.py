"""输入变化到实显的配对诊断。首图和原阶段验收仍单独运行。"""
import argparse
from collections import defaultdict
import csv
import gzip
from pathlib import Path
import runpy
import sys

QUALITY = runpy.run_path(str(Path(__file__).with_name("frame_quality.py")))
KEY = QUALITY["KEY"]


def load(path):
    opener = gzip.open if path.suffix == ".gz" else open
    with opener(path, "rt", newline="", encoding="utf-8") as stream:
        rows, _, _ = QUALITY["evaluate"](csv.DictReader(stream, strict=True))
    return rows


def indexed(rows):
    out = {}
    for row in rows:
        key = tuple(row[k] for k in KEY)
        if key in out:
            raise ValueError(f"重复源版本 {key}")
        out[key] = row
    return out


def delays(values, prefix):
    data = sorted(values)
    for p, name in ((95, "p95"), (99, "p99"), (100, "max")):
        yield prefix + "_" + name + "_us", data[(p * len(data) - 1) // 100] if data else "NA"


def summarize(key, waits):
    paired = [(x, y) for x, y in waits if x is not None and y is not None]
    result = dict(zip(KEY[:-1], key, strict=True))
    result.update(changes=len(waits), common=len(paired),
                  gained=sum(x is None and y is not None for x, y in waits),
                  lost=sum(x is not None and y is None for x, y in waits),
                  pending_both=sum(x is None and y is None for x, y in waits),
                  faster=sum(x > y for x, y in paired),
                  equal=sum(x == y for x, y in paired),
                  slower=sum(x < y for x, y in paired))
    result.update(delays((x for x, _ in paired), "old"))
    result.update(delays((y for _, y in paired), "new"))
    return result


def compare(before, after):
    old, new = indexed(before), indexed(after)
    if old.keys() != new.keys():
        raise ValueError("两次回放的会话、屏幕或源版本不相同")
    groups = defaultdict(list)
    for key, left in old.items():
        right = new[key]
        if any(left[f] != right[f] for f in ("start_us", "end_us")):
            raise ValueError(f"源版本 {key} 的观察时间不同")
        pairs = groups[key[:-1]]
        if key[-1] > 1:
            pairs.append((left["wait_us"], right["wait_us"]))
    for key, pairs in groups.items():
        yield summarize(key, pairs)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    args = parser.parse_args()
    try:
        results = list(compare(load(args.before), load(args.after)))
    except (OSError, ValueError, KeyError, csv.Error) as error:
        print(f"invalid evidence: {error}", file=sys.stderr)
        return 2
    writer = csv.DictWriter(sys.stdout, fieldnames=results[0], lineterminator="\n")
    writer.writeheader()
    writer.writerows(results)
    return 0


if __name__ == "__main__":
    sys.exit(main())
