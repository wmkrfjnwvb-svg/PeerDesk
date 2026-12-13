"""复查最接近期限和显示变慢的样本，分别记录组帧和真实解码时钟。"""
import csv
import subprocess
import sys
from pathlib import Path

p = Path(sys.argv[1]).resolve()
out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow("case round mode assembled_us decode_us shown_us".split())
for case in ("batches", "loss"):
    for n in range(6):
        for mode in (["low", "main"] if n%2 else ["main", "low"]):
            folder = p / f"recheck-{case}-{mode}"
            subprocess.run([p/f"trace-{mode}", "--departures", "--encode", p/f"{case}.world", folder], check=True, stdout=subprocess.DEVNULL)
            with (folder/"debug.csv").open() as file:
                assembled = next(int(r["at_us"]) for r in csv.DictReader(file) if r["event"]=="receive" and "assembled=1 " in r["detail"])
            with (folder/"frames.csv").open() as file:
                shown = int(next(csv.DictReader(file))["shown_us"])
            out.writerow([case, n+1, mode, assembled, shown-assembled, shown])
