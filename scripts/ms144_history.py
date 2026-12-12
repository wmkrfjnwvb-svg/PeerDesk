#!/usr/bin/env python3
"""按时间顺序传入完整 batch CSV，追踪相对冻结 ms144 的逐场退步。

stdout 为 JSON。任一快照仍有退步退出 1，证据不完整退出 2。
"""
import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import re
import runpy
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
STRICT = SimpleNamespace(**runpy.run_path(str(HERE / "paired-compare.py")))
BASE = HERE.parent / "crates/e2e/bench/ms144/baseline.csv"
FROZEN = "8dc0bbc2cda218c2670833b9663cb149361c2595cae987cfd05153948765d3f3"


def baseline():
    if sha256(BASE.read_bytes().replace(b"\r\n", b"\n")).hexdigest() != FROZEN:
        raise ValueError("冻结基线与 93aaefc 不符")
    return STRICT.load_strict(BASE)


# 这些固定世界没有分段排队。静止段未恢复时保留 '-' 供原比较器判定。
FIXED = {*STRICT.IDENTITY, "session", "world_hash", "error", "seg_mean_queue_ms", "seg_max_queue_ms"}
PATTERN = {
    "fingerprint": r"[0-9a-f]{16}",
    "sharp_ms": r"[0-9]+|-",
}


def load(path, base):
    rows = STRICT.load_strict(path)
    if rows.keys() != base.keys():
        raise ValueError(f"{path} 世界集合与冻结基线不一致")
    for key, row in rows.items():
        ref = base[key]
        if row.keys() != ref.keys() or any(row[c] != ref[c] for c in FIXED):
            raise ValueError(f"{path} {key} 字段、场景参数或网络分段不符")
        for field in row.keys() - FIXED:
            number = r"[0-9]+(?:\.[0-9]+)?" if "." in ref[field] else r"[0-9]+"
            pattern = PATTERN.get(field, number)
            parts = row[field].split(";")
            if len(parts) != len(ref[field].split(";")) or not all(re.fullmatch(pattern, x) for x in parts):
                raise ValueError(f"{path} {key} {field} 值或项数有误")
        if sum(map(int, row["window_bytes"].split(";"))) != int(row["sent_bytes"]):
            raise ValueError(f"{path} {key} 窗口字节合计不符")
    return rows


def failures(a, b):
    # 原比较器每项输出 "ms-02560 seed=6 sharp_ms[3] 0 → 294"。保留阶段编号。
    key = a["world_hash"]
    return {line.split()[2] for line in STRICT.regressions({key: a}, {key: b})}


def compare(base, before, after):
    """按冻结世界计算退步集合。相邻两次快照直接比较，独立计数。"""
    worlds = {}
    metrics = Counter()
    adjacent_failed = 0
    for key, ref in base.items():
        a, b = before[key], after[key]
        prior, current = failures(ref, a), failures(ref, b)
        adjacent = failures(a, b)
        adjacent_failed += len(adjacent)
        metrics.update(item.split("[")[0] for item in current)
        windows = zip(ref["window_bytes"].split(";"), b["window_bytes"].split(";"))
        worlds[key] = dict(
            name=ref["name"], seed=int(ref["seed"]),
            first_window=next((i for i, (x, y) in enumerate(windows) if x != y), None),
            changed=[c for c in ref if c != "wall_ms" and ref[c] != b[c]],
            adjacent_changed=[c for c in ref if c != "wall_ms" and a[c] != b[c]],
            adjacent_failed=sorted(adjacent), retained=sorted(current & prior),
            added=sorted(current - prior), cleared=sorted(prior - current),
        )
    rows = worlds.values()
    return dict(
        failed=sum(metrics.values()), metrics=metrics, adjacent_failed=adjacent_failed,
        failed_worlds=sum(bool(r["added"] or r["retained"]) for r in rows),
        changed_worlds=sum(bool(r["changed"]) for r in rows),
        adjacent_changed_worlds=sum(bool(r["adjacent_changed"]) for r in rows),
        changed_windows=sum(r["first_window"] is not None for r in rows),
        failed_same_windows=sum(len(r["added"]) + len(r["retained"]) for r in rows
                                if r["first_window"] is None),
        **{field: sum(len(r[field]) for r in rows) for field in ("retained", "added", "cleared")},
        worlds=worlds,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshots", type=Path, nargs="+")
    parser.add_argument("--summary", action="store_true", help="省略逐场明细")
    args = parser.parse_args()
    reports = []
    try:
        base = before = baseline()
        for path in args.snapshots:
            after = load(path, base)
            report = compare(base, before, after)
            if args.summary:
                del report["worlds"]
            reports.append(dict(snapshot=str(path), **report))
            before = after
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
    print(json.dumps(reports, indent=2, ensure_ascii=False))
    return int(any(r["failed"] for r in reports))


if __name__ == "__main__":
    raise SystemExit(main())
