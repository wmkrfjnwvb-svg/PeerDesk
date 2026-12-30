"""核对秒级长尾的身份、分母和时钟。仅需 Python 3 标准库。"""
import collections
import csv
import gzip
import hashlib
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


def verify_outages(tails):
    """Only count forward outages already in progress when the source changes."""
    sources = {}
    with gzip.open(ROOT / "tails.csv.gz", "rt") as f:
        for row in csv.DictReader(f):
            sources[key(row)] = int(row["source_us"])
    count = long = 0
    seen = set()
    with zipfile.ZipFile(ROOT / "outages.zip") as worlds, (ROOT / "availability.csv").open() as f:
        for row in csv.DictReader(f):
            k = key(dict(row, group="population"))
            assert k not in seen
            seen.add(k)
            data = worlds.read(row["case"] + ".world")
            wait, digest = tails[k]
            assert hashlib.sha256(data).hexdigest() == digest
            lines = data.decode().splitlines()
            assert "seg_steps 0" in lines and "seg_routes 0" in lines
            link, = (line for line in lines if line.startswith("seg.b-egress.fwd "))
            trace = link.split("capacity=trace:repeat:")[1].split()[0]
            start = sources[k]
            assert start == int(row["source_us"]) and wait == int(row["wait_us"])
            cursor = 0
            for part in trace.split(","):
                dt, rate = map(int, part.split("@"))
                if dt and cursor + dt > start:
                    if cursor <= start:
                        assert rate == 0
                    if rate:
                        break
                cursor += dt
            else:
                raise AssertionError(k)
            outage = cursor - start
            assert cursor == int(row["service_resumes_us"])
            assert 0 < outage == int(row["outage_us"])
            assert 0 <= wait - outage == int(row["remaining_us"]) < 1_000_000
            count += 1
            long += outage >= 1_000_000
    assert (count, long) == (577, 570)
    print("outage", count, "at_least_1s", long)


def main():
    tails = archive("59a6d4b")
    assert tails == archive("1baa257")
    assert (len(tails), len({k[:2] for k in tails})) == (4021, 89)
    verify_outages(tails)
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
