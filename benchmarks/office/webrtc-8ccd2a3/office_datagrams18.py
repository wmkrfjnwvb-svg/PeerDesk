"""Describe measured direct datagrams by send time. No inferred one-way pixel or queue times."""
from pathlib import Path
import json
import statistics
import sys

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
import office_evidence18 as office
from four_way import check, read, sha
from action_chain import table


def windows(root, repeat):
    sample = [r for r in read(root/"typing18/actions.tsv")
              if (r["family"], r["route"], r["mode"]) == ("4G", "direct", "text")]
    check(len(sample) == 10, "need the five matched pairs")
    names = {v: d for v, d, _ in office.ARMS}
    seen = set()
    for row in sample:
        v, trial, key = row["version"], row["trial"], row["key"]
        check(trial in ("primary", "repeat") and (v, trial) not in seen, "duplicate")
        seen.add((v, trial))
        folder = (root if trial == "primary" else repeat)/names[v]/"runs"/key
        check(sha(folder/"receipt.json") == row["receipt"], "different receipt")
        receipt = json.loads((folder/"receipt.json").read_text())
        for file in ("datagrams.tsv", "rtc.tsv", "input.world"):
            check(sha(folder/file) == receipt["files"][file], "file changed")
        t0, = (int(r["world_us"]) for r in read(folder/"rtc.tsv") if r["event"] == "trace_start")
        packets = [r for r in read(folder/"datagrams.tsv") if r["route"] == "0" and r["measured"] == "1"]
        points = [3_000_000, 3_500_000, 3_700_000, 4_000_000, 4_200_000, 4_500_000, 5_000_000]
        for start, end in zip(points, points[1:]):
            group = [p for p in packets if start <= int(p["send_us"])-t0 < end]
            d = [int(p["observed_us"])-int(p["send_us"]) for p in group if p["result"] == "delivered"]
            check(d and min(d) >= 0, "no valid arrival")
            yield dict(key=key, version=v, trial=trial, start_us=start, end_us=end, sent=len(group),
                       bytes_sent=sum(int(p["bytes"]) for p in group), delivered=len(d),
                       median_delivered_us=statistics.median(d), max_delivered_us=max(d))


if __name__ == "__main__":
    print(table(list(windows(ROOT, Path(sys.argv[1])))), end="")
