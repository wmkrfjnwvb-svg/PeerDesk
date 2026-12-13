"""输入变化到实显的配对诊断。首图和原阶段验收仍单独运行。"""
import argparse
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


def compare(before, after):
    raise ValueError("尚未实现按源版本配对")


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
