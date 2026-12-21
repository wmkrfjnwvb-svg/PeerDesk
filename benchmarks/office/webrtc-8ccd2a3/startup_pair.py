"""Verify the paired change-budget and initial QP trials using sealed action and display logs."""
import csv
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import four_way as q
from change_pair import details


def first_display(folder):
    accepted = next(q.read(folder / "accepted.tsv"))
    first, identified = [], []
    count = 0
    for phase in range(16):
        path = folder / f"phase-{phase:02}/slots.csv"
        slots = [r for r in q.read(path, ",") if r["replaced"] == "1"]
        if not slots:
            continue
        first.append(int(slots[0]["at_us"]))
        def confirmed(r):
            return r["scene"] and r["mismatch"] == "0"
        if confirmed(slots[0]):
            count += 1
        valid = next((r for r in slots if confirmed(r)), None)
        if valid:
            identified.append(int(valid["at_us"]))
    return dict(start_qp=accepted["qp"], first_wall_us=accepted["encode_wall_us"],
                first_phases=len(first), first_identified=count,
                first_p95_us=q.p95(first), identified_phases=len(identified),
                first_identified_p95_us=q.p95(identified))


if __name__ == "__main__":
    q.VERSIONS = {"F": ("change-24", "ac4d3ae257e9f920ef37b96b11afe5b88ba4fd22"),
                  "G": ("startup-24", "a925f402910c472314d5ecc363d9191952e5da40")}
    roster, parent = q.roster_and_seal()
    def tabulate(base, name):
        results = []
        for row in roster:
            for record in q.compare(row, parent, base):
                folder = base / q.VERSIONS[record['version']][0] / "runs" / row["key"]
                record.update(details(folder))
                record.update(first_display(folder))
                results.append(record)
        fields = list(dict.fromkeys(k for row in results for k in row))
        with (q.ROOT / name).open("w", newline="", encoding="utf-8") as stream:
            writer = csv.DictWriter(stream, fieldnames=fields, delimiter="\t", lineterminator="\n", restval="NA")
            writer.writeheader()
            writer.writerows(results)
        print("audited", len(results), "runs across", len(roster), "paired tasks")

    tabulate(q.ROOT, "startup-pair.tsv")
    if (q.ROOT / "startup-repeat").is_dir():
        tabulate(q.ROOT / "startup-repeat", "startup-repeat.tsv")
