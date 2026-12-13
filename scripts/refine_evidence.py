"""核对 H.264 静止细化与独立副本。只有首个分歧可直接用试编字节验证。"""
import argparse
import csv
import gzip
from itertools import zip_longest
from pathlib import Path
import sys

WALL = {"first_us", "setup_us", "retry_us"}


def events(lines):
    rows = []
    for line in lines:
        items = [item.split("=", 1) for item in line.split()]
        row = dict(items)
        if len(row) != len(items):
            raise ValueError("编码事件字段重复")
        for field in ("frame_id", "at_us", "outcome"):
            if not row.get(field):
                raise ValueError(f"事件缺少 {field}")
        rows.append({k: v for k, v in row.items() if k not in WALL})
    return rows


def verify(old, attempt):
    pairs = {"frame_id": "frame_id", "at_us": "at_us", "step_limit": "limit",
             "step_last_bytes": "estimate"}
    if old["step_stop"] != "cap" or any(old[k] != attempt[v] for k, v in pairs.items()):
        raise ValueError("试编身份、上限或预测不符")
    if int(old["selected"]) != int(attempt["trial_qp"]) + 1:
        raise ValueError("只接受同一任务的下一级 QP")
    if int(attempt["actual"]) <= 0 or int(attempt["submitted"]) <= 0:
        raise ValueError("试编没有有效前缀或输出")


def matched(before, after, attempts):
    stops = [(i, r) for i, r in enumerate(before) if r["outcome"] == "no_improvement"]
    if len(stops) != len(attempts) or not before or not after:
        raise ValueError("试编与拦截数量不同或缺少原会话")
    divergence = next((i for i, (a, b) in enumerate(zip_longest(before, after))
                       if a != b), len(before))
    result = []
    for (i, old), attempt in zip(stops, attempts):
        verify(old, attempt)
        if i != divergence:
            result.append("unchanged" if i < divergence else "diverged")
            continue
        trial = after[i] if i < len(after) else {}
        pairs = {"frame_id": "frame_id", "at_us": "at_us", "selected": "trial_qp",
                 "final_bytes": "actual", "key": "key"}
        if trial.get("step_stop") != "measured" or trial.get("outcome") != "encoded":
            result.append("different_decision")
        elif any(trial[k] != attempt[v] for k, v in pairs.items()):
            raise ValueError("同一前缀的新放行结果与独立试编不符")
        else:
            result.append("verified")
    return result


def history(folder):
    raw = folder / "encode.log"
    if raw.is_file():
        return events(raw.read_text().splitlines())
    with gzip.open(folder / "encode.log.gz", "rt") as src:
        return events(src)


def read_world(control, audit, candidate, key):
    fp = (control/key/"phases.txt").read_text().split()[-1]
    digest = audit / f"{key}.digest"
    if not digest.exists():
        digest = audit / f"{key}.log"
    if fp != digest.read_text().strip():
        raise ValueError(f"{key} 试编改变正式会话指纹")
    with (audit/f"{key}.csv").open() as src:
        attempts = list(csv.DictReader(src))
    for row in attempts:
        if fp != row["fingerprint"]:
            raise ValueError(f"{key} 混入另一条试编记录")
    histories = [history(root / key) for root in (control, candidate)]
    for row, match in zip(attempts, matched(*histories, attempts)):
        yield {"world_hash": key, **row, "match": match}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for field in ("control", "audit", "candidate"):
        parser.add_argument(field, type=Path)
    args = parser.parse_args()
    keys = sorted(p.parent.name for p in args.control.glob("*/phases.txt"))
    if not keys:
        raise ValueError("没有基准回放")
    rows = [r for k in keys for r in read_world(args.control, args.audit, args.candidate, k)]
    out = csv.DictWriter(sys.stdout, fieldnames=[
        "world_hash", "fingerprint", "frame_id", "at_us", "submitted", "trial_qp",
        "limit", "estimate", "actual", "key", "match"], lineterminator="\n")
    out.writeheader()
    out.writerows(rows)


if __name__ == "__main__":
    main()
