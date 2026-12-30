"""核对秒级长尾的身份、分母和时钟。仅需 Python 3 标准库。"""
import collections
import csv
import gzip
import io
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent


def key(row):
    return row["group"], row["case"], int(row["change"])


def archive(version):
    path = ROOT.parent / "non4k-comparison" / f"desktop-{version}.zip"
    with zipfile.ZipFile(path) as z:
        cases = {}
        with io.TextIOWrapper(z.open(f"{version}-cases.csv")) as f:
            for row in csv.DictReader(f):
                cases[row["id"]] = row
        assert len(cases) == 5518
        result = {}
        samples = missing = 0
        with gzip.open(z.open(f"{version}-waits.csv.gz"), "rt") as f:
            for r in csv.DictReader(f):
                samples += 1
                missing += not r["wait_us"]
                if int(r["wait_us"] or 0) <= 1_000_000:
                    continue
                case = cases[r["id"]]
                k = key(dict(case, change=r["change"]))
                assert k not in result
                result[k] = int(r["wait_us"]), case["input"]
        assert (samples, missing) == (360700, 1304)
        return result


def main():
    tails = archive("59a6d4b")
    assert tails == archive("1baa257")
    assert (len(tails), len({k[:2] for k in tails})) == (4021, 89)
    groups = collections.defaultdict(collections.Counter)
    with gzip.open(ROOT / "tails.csv.gz", "rt") as f:
        for r in csv.DictReader(f):
            duration, _ = tails.pop(key(r))
            assert duration == int(r["wait_us"])
            times = [int(r[k + "_us"]) for k in ("source", "captured", "send", "arrival", "shown")]
            assert times == sorted(times) and times[-1] - times[0] == duration
            spans = dict(zip(("before_capture", "before_send", "in_transit", "after_first"),
                             (b - a for a, b in zip(times, times[1:]))))
            for group in (r["group"], "all"):
                c = groups[group]
                c["changes"] += 1
                c[max(spans, key=spans.get)] += 1
                c["prior_attempts"] += int(r["prior_attempts"]) > 0
                c["prior_timeouts"] += int(r["timeouts"]) > 0
    assert not tails
    for group, counts in sorted(groups.items()):
        print(group, dict(counts))


if __name__ == "__main__":
    main()
