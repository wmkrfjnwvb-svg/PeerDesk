"""Recompute paired changes and rejection gates for the equal-size keyframe trial."""
import collections
import csv
import gzip
import hashlib
import io
import json
import math
from pathlib import Path
import sys
import zipfile

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT.parents[4] / "scripts"))
from frame_quality import evaluate


def read(z, path):
    return list(csv.DictReader(io.TextIOWrapper(z.open(path))))


def percentile(values, q):
    ordered = sorted(x for x in values if x is not None)
    return ordered[math.ceil(len(ordered) * q) - 1] if ordered else None


def changes(z, case, result, original):
    uid = case["id"]
    assert case["input"] == result["input"] and result["policy"] == case["policy"] + ",key-preview"
    assert (case["case"], case["group"]) == (result["case"], result["group"])
    assert not result["errors"]
    if result["frames"] == case["frames_sha"] and result["phases"] == case["phases_sha"]:
        return original
    views, waits, phases = [], [], []
    for label in ("old", "new"):
        paths = [uid + "/" + label + "-" + k + ".csv" for k in ("frames", "phases")]
        for path, k in zip(paths, ("frames", "phases")):
            digest = case[k + "_sha"] if label == "old" else result[k]
            assert hashlib.sha256(z.read(path)).hexdigest() == digest
        values = evaluate(csv.DictReader(io.TextIOWrapper(z.open(paths[0]))))[0][1:]
        waits.append([r["wait_us"] for r in values])
        views.append([r for r in read(z, paths[0]) if r["event"] == "shown"])
        phases.append(read(z, paths[1]))
    assert waits[0] == original
    for a, b in zip(*views, strict=True):
        for key in ("frame_id", "captured_us", "captured_source", "luma_psnr_db"):
            assert a[key] == b[key], (uid, key)
        assert int(a["at_us"]) >= int(b["at_us"])
    for a, b in zip(*phases, strict=True):
        for key, value in a.items():
            if value != b[key]:
                more = key in ("end_psnr", "first_shown_psnr", "shown_psnr_p10",
                               "shown_psnr_p50", "frames_shown", "displayed_fps")
                assert (float(b[key]) > float(value)) == more, (uid, key)
    assert all(a is None or (b is not None and b <= a) for a, b in zip(*waits, strict=True))
    earlier = [a - b for a, b in zip(*waits) if a is not None and b < a]
    assert len(earlier) == result["earlier"]
    print(uid, case["case"], "earlier", len(earlier), "gain_us", collections.Counter(earlier))
    return waits[1]


def main():
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    builds = parser.add_mutually_exclusive_group()
    builds.add_argument("--repair", action="store_true", help="verify recovered fragment reassembly")
    builds.add_argument("--suffix", action="store_true", help="verify the separate within-key trial")
    args = parser.parse_args()
    prefix = "repair-" if args.repair else "suffix-" if args.suffix else ""
    pattern = prefix + "grid-*.zip"
    with zipfile.ZipFile(ROOT.parent / "non4k-comparison/desktop-59a6d4b.zip") as z:
        cases = {r["id"]: r for r in read(z, "59a6d4b-cases.csv")}
        old = collections.defaultdict(list)
        with gzip.open(z.open("59a6d4b-waits.csv.gz"), "rt") as f:
            for r in csv.DictReader(f):
                old[r["id"]].append(int(r["wait_us"]) if r["wait_us"] else None)
    assert len(cases) == 5518
    results, new = {}, {}
    for path in sorted(ROOT.glob(pattern)):
        with zipfile.ZipFile(path) as z:
            for r in map(json.loads, z.open("results.jsonl")):
                uid = r["id"]
                if uid in results:
                    assert results[uid] == r
                    continue
                results[uid] = r
                new[uid] = changes(z, cases[uid], r, old[uid])
    assert len({r["sha"] for r in results.values()}) == 1
    print("covered", len(new), "/", len(cases))
    for name in ("tails", "98", "430", "4990", "all"):
        ids = [i for i, c in cases.items() if name == "all" or name == c["family"]
               or (name == "tails" and any((t or 0) > 1_000_000 for t in old[i]))]
        if not set(ids).issubset(new):
            continue
        for side, data in (("base", old), ("test", new)):
            v = [t for i in ids for t in data[i]]
            print(name, side, len(ids), len(v), "missing", v.count(None),
                  "p95_us", percentile(v, .95), "p99_us", percentile(v, .99),
                  "over60/200/1000", [sum((t or 0) > ms * 1000 for t in v) for ms in (60, 200, 1000)])


if __name__ == "__main__":
    main()
