"""Verify the paired evidence or compare fresh measurements against one archived build."""
import argparse
import csv
import json
from pathlib import Path

HERE = Path(__file__).resolve().parent
BUILDS = ("6647800", "preview")


def require(condition, note):
    if not condition:
        raise ValueError(note)


def read(path):
    with path.open() as f:
        return list(csv.DictReader(f))


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("build", nargs="?", choices=BUILDS)
    cli.add_argument("measurement", nargs="?", type=Path)
    args = cli.parse_args()
    require(bool(args.build) == bool(args.measurement), "supply build and measurement together")
    cases = json.loads((HERE / "cases.json").read_text())
    names = {r[0] for r in cases}
    archived = read(HERE / "pairs.csv")
    versions = {(r["name"], r["build"]): r for r in archived}
    require(len(names) == len(cases) == 26, "missing or duplicate cases")
    require(len(versions) == len(archived) == 2 * len(names), "duplicate or missing runs")
    for n in sorted(names):
        a, b = (versions[n, build] for build in BUILDS)
        require(a["world"] == b["world"] and a["changes"] == b["changes"], n)
        for r in [a,b]:
            require(all(r[k] == "0" for k in ["missing","bad","skipped"]), n)
            require(r["unfinished"] == "0" or n == "held1", n)
            require(int(r["reports"]) > 0 and int(r["edgeFrames"]) > 0, n)
    if args.build:
        rows = read(args.measurement)
        require(len(rows) == len(names) and {r["name"] for r in rows} == names, "coverage")
        for row in rows:
            target = versions[row["name"], args.build].copy()
            del target["build"]
            if row != target:
                keys = sorted(k for k in row.keys() | target.keys() if row.get(k) != target.get(k))
                raise ValueError(f'{row["name"]} changed {keys}')
    print(f"{len(names)} paired worlds checked")


if __name__ == "__main__":
    main()
