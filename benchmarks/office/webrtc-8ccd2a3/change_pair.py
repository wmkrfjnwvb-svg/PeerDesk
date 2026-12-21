"""Recheck all E and F receipts and compare the identical display/action schedules."""
import csv
import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent))
import four_way as q

def details(folder):
    rows = list(q.read(folder / "accepted.tsv"))
    phase = list(q.read(folder / "metrics.tsv"))
    counts = {name + "_count":sum(row[name] == "Some(true)" for row in phase)
              for name in ("timing", "display", "strict30", "cadence", "input")}
    switches = [q.parse(line) for d in sorted(folder.glob("phase-??")) for line in
                (d / "timing.txt").read_text().splitlines() if line.startswith("action ") and "kind=switching " in line]
    ms = [int(x["visible_us"]) - int(x["issued_us"]) for x in switches if x["visible_us"] != "NA"]
    counts.update(switches=len(switches), visible_switches=len(ms), switch_max_us=max(ms, default="NA"),
                  switch_p95_us=q.p95(ms), first_au_bytes=rows[0]["au_bytes"] if rows else "NA",
                  max_au_bytes=max((int(x["au_bytes"]) for x in rows), default="NA"),
                  wall_p95_us=q.p95([int(x["encode_wall_us"]) for x in rows]))
    return counts

if __name__ == "__main__":
    q.VERSIONS = {"E": q.VERSIONS["E"], "F": ("change-24", "ac4d3ae257e9f920ef37b96b11afe5b88ba4fd22")}
    roster, parent = q.roster_and_seal()
    results = []
    for row in roster:
        for record in q.compare(row, parent, q.ROOT):
            folder = q.ROOT / q.VERSIONS[record['version']][0] / "runs" / row["key"]
            record.update(details(folder))
            results.append(record)
    fields = list(dict.fromkeys(k for row in results for k in row))
    with (q.ROOT / "change-pair.tsv").open("w", newline="", encoding="utf-8") as stream:
        writer = csv.DictWriter(stream, fieldnames=fields, delimiter="\t", lineterminator="\n", restval="NA")
        writer.writeheader()
        writer.writerows(results)
    print("audited", len(results), "runs across", len(roster), "paired tasks")
