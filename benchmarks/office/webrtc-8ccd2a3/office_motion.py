"""Audit the three fixed office trials. Run next to action_chain.py with unpacked archives."""
import csv
import json
import sys
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
import action_chain as chain
from four_way import check, p95, read, sha

TRIALS = [
    ("K12", "rephase12-24", "2e57d831de1d5be573b19316add1397a6d40726e"),
    ("S14", "settle14-24", "6f35e5dc5a993609384e530c77c6e78c791824fa"),
    ("Q15", "delta15-24", "0b6d3c1ce1f240cc3e4dc6fb2ea1c7f881ecab5d"),
]


def scrolling(rows):
    groups = defaultdict(list)
    for r in rows:
        if r["kind"] == "scrolling":
            groups[r["key"], r["family"], r["route"], r["mode"], r["version"]].append(r)
    for (key, family, route, mode, version), hits in sorted(groups.items()):
        counts = Counter(x["status"] for x in hits)
        miss = worst = 0
        prior = None
        for x in sorted(hits, key=lambda r: (r["phase"], r["action_id"])):
            if prior != (x["phase"], x["action_id"] - 1):
                miss = 0
            prior = (x["phase"], x["action_id"])
            miss = miss + 1 if x["status"] == "pixel_unknown" else 0
            worst = max(worst, miss)
        yield dict(key=key, family=family, route=route, mode=mode, version=version,
                   issued=len(hits), **{s: counts[s] for s in chain.STATES},
                   max_consecutive_pixel_unknown=worst,
                   visible_p95_us=p95([x["latency_us"] for x in hits if x["latency_us"] is not None]),
                   replaced_by_deadline_unreadable=sum(x["status"] == "pixel_unknown" and
                       x["picked_us"] <= x["due_us"] for x in hits))


def estimates(folder):
    # Only a simulation observer. Counts and pre-retry QP do not establish visible pixels.
    file = folder / "delta-estimates.tsv"
    receipt = json.loads((folder / "receipt.json").read_text())
    check(receipt["files"].get(file.name) == sha(file), "unsealed offsets")
    frames = chain.unique(read(folder / "accepted.tsv"), "frame")
    total = changed = count = last = 0
    first = None
    with file.open() as src:
        reader = csv.DictReader(src, delimiter="\t")
        check(reader.fieldnames == "observed_us frame source offset_bytes before_qp after_qp".split(),
              "estimate fields")
        for row in reader:
            check(None not in row, "extra estimate field")
            f, offset, before, after = (int(row[k]) for k in
                ("frame", "offset_bytes", "before_qp", "after_qp"))
            check(f > last and f in frames and 0 <= after <= before <= 51 and offset > 0,
                  "invalid offset or frame order")
            check(all(row[k] == frames[f][k] for k in ("source", "observed_us")),
                  "offset identity mismatch")
            last = f
            count += 1
            changed += int(after < before)
            if after < before and first is None:
                first = int(row["observed_us"])
            total += offset
    return dict(used=count, adjusted=changed, offset_bytes=total, first_adjusted_us=first)


def main():
    dest = Path(sys.argv[1])
    arms = [("primary", name, ROOT, path, revision) for name, path, revision in TRIALS]
    rows, summaries = chain.audit(arms)
    detail = []
    for r in summaries:
        if r["version"] == "Q15":
            ids = {k: r[k] for k in ("key", "family", "mode", "route")}
            detail.append(dict(**ids, **estimates(ROOT / "delta15-24" / "runs" / r["key"])))
    dest.mkdir()
    for name, table in (("summary", summaries), ("scroll", list(scrolling(rows))), ("offset", detail)):
        (dest / f"motion15-{name}.tsv").write_text(chain.table(table))


if __name__ == "__main__":
    main()
