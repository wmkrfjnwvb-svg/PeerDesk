"""Audit explicit zero-capacity trace intervals. No verdicts are inferred."""
import csv
import hashlib
import json
from pathlib import Path
import re
import sys
from collections import Counter

ROOT = Path(__file__).resolve().parent


def check(condition, message):
    if not condition:
        raise ValueError(message)


def gaps(trace, horizon):
    mode, values = trace.split(":", 1)
    entries = [(int(length), int(rate)) for length, rate in
               (item.split("@") for item in values.split(",")) if int(length) > 0]
    check(entries and mode in ("once", "repeat"), "invalid capacity trace")
    intervals = []
    elapsed = 0
    while elapsed < horizon:
        for i, (length, rate) in enumerate(entries):
            end = min(horizon, elapsed + length)
            if mode == "once" and i == len(entries) - 1:
                end = horizon
            if rate == 0:
                if intervals and intervals[-1][1] == elapsed:
                    intervals[-1][1] = end
                else:
                    intervals.append([elapsed,end])
            elapsed = end
            if elapsed == horizon:
                break
    return intervals


def audit(data):
    root = ROOT/"first24"
    meta = (root/"manifest.json").read_bytes()
    check(hashlib.sha256(meta).hexdigest() ==
          json.loads((root/"seal.json").read_text())["sha256"], "manifest changed")
    source = (root/"cases.json").read_bytes()
    check(hashlib.sha256(source).hexdigest() == json.loads(meta)["inputs"]["cases.json"],
          "different case list")
    physical = {}
    for row in json.loads(source):
        if not row["shared"]:
            physical.setdefault(row["sha256"],row)
    check(len(physical)==8031,"unexpected number of worlds")
    rows = []
    for digest, row in sorted(physical.items()):
        raw = (data/(digest+".world")).read_bytes()
        check(hashlib.sha256(raw).hexdigest()==digest,"world changed")
        text = raw.decode()
        fps = int(re.search(r"^fps (\d+)$", text, re.M)[1])
        frames = sum(map(int,re.findall(r"^phase\.\d+ .*?frames=(\d+)",text,re.M)))
        check(frames and fps==row["fps"],"unrecognized timeline")
        duration = frames*1000000//fps
        for link, trace in re.findall(r"^(\S+) .*?capacity=trace:(\S+)", text, re.M):
            intervals = gaps(trace,duration)
            if not intervals:
                continue
            check(link=="seg.b-egress.fwd" and "seg_steps 0\n" in text
                  and "seg_routes 0" in text, "trace might be superseded")
            for start,end in intervals:
                rows.append([row["family"],row["name"],digest,duration,link,start,end,end-start])
    with (ROOT/"path-gaps.tsv").open("w",newline="") as f:
        w=csv.writer(f,delimiter="\t",lineterminator="\n")
        w.writerow("family name sha256 duration_us link start_us end_us zero_us".split())
        w.writerows(rows)
    print("scanned",Counter(r["family"] for r in physical.values()))
    for t in (1,1000000,10000000):
        qualifying = {(r[0],r[2]) for r in rows if r[-1]>=t}
        print(t,Counter(a for a,_ in qualifying))
    print("gaps",len(rows),"max_us",max(r[-1] for r in rows))


if __name__ == "__main__":
    check(gaps("repeat:3@0,1@1,2@0",10)==[[0,3],[4,9]],"repeat boundary")
    check(gaps("once:1@1,0@100,2@0",10)==[[1,10]],"once extension")
    audit(Path(sys.argv[1]))
