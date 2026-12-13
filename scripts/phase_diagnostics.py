#!/usr/bin/env python3
"""补充逐阶段差异表。原验收仍由 compare_desktop_metrics 判定。"""

import argparse
import csv
from decimal import Decimal, InvalidOperation
from pathlib import Path
import runpy
import sys

GATE = runpy.run_path(str(Path(__file__).with_name("compare_desktop_metrics.py")))
METRICS = GATE["HIGHER"] + GATE["LOWER"]
HEADER = "world_hash seed phase name action field before after status".split()


def index(path):
    result = {}
    for row, where in GATE["rows"](path, GATE["FIELDS"]):
        for key, bits in GATE["INTEGER_BITS"].items():
            GATE["unsigned"](row[key], key, bits, where)
        if not 1 <= int(row["phase"]) <= int(row["phase_count"]):
            raise ValueError(f"{where} invalid phase")
        key = row["world_hash"], row["seed"], row["phase"]
        if not key[0].strip() or row["codec"] != "h264" or key in result:
            raise ValueError(f"{where} invalid or duplicate H.264 key {key}")
        row["desktop"] = GATE["desktop"](row, where), row.get("first_flight")
        result[key] = row
    return result


def delta(field, old, new):
    if "NA" in (old, new):
        return "missing"
    a, b = Decimal(old), Decimal(new)
    if not a.is_finite() or not b.is_finite() or a < 0 or b < 0:
        raise ValueError(f"invalid {field}")
    if a == b:
        return None
    higher = field in GATE["HIGHER"]
    return "better" if (b > a) == higher else "worse"


def differences(left, right):
    if left.keys() != right.keys():
        raise ValueError("unpaired world, seed or phase")
    for key, old in left.items():
        new = right[key]
        if any(old[k] != new[k] for k in GATE["WORKLOAD"] + ["desktop"]):
            raise ValueError(f"{key} changed input")
        prefix = (*key, old["name"], old["action"])
        if "0" in (old["frames_shown"], new["frames_shown"]):
            yield *prefix, "frames_shown", old["frames_shown"], new["frames_shown"], "no_picture"
        if (old["session_bad"], new["session_bad"]) != ("0", "0"):
            yield *prefix, "session_bad", old["session_bad"], new["session_bad"], "decode_error"
        for field in METRICS + ["sent_datagram_bytes"]:
            if field == "sharp_ms" and old["action"] != "idle":
                continue
            if field in GATE["SESSION"] and old["phase"] != "1":
                continue
            status = delta(field, old[field], new[field])
            if status:
                yield *prefix, field, old[field], new[field], status


def report(before, after):
    # 先完整核对键，不能输出一半后才发现样本身份不一致。
    changes = list(differences(index(before), index(after)))
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(HEADER)
    writer.writerows(changes)
    # 有流量和字节两种口径，不从差异行数推断严格失败数。
    paired = GATE["paired_metrics"](before, after)
    failures = list(GATE["regressions"](*paired))
    print(f"strict regressions={len(failures)}", file=sys.stderr)
    return int(bool(failures))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before")
    parser.add_argument("after")
    args = parser.parse_args()
    try:
        return report(args.before, args.after)
    except (OSError, ValueError, InvalidOperation, csv.Error) as error:
        print(f"invalid evidence: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
