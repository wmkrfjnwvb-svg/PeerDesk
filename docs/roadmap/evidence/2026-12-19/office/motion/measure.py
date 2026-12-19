"""Recompute motion metrics from existing PeerDesk temporal traces (no video required)."""
import argparse
import csv
import runpy
import statistics
import sys
from pathlib import Path

bench = runpy.run_path(str(Path(__file__).resolve().parents[1] / "minimize/benchmark.py"))
rows = bench["rows"]


def inputs():
    for name, source in bench["worlds"]():
        if "1800p60" in name:
            yield source.replace("office-", "stable-").replace("profile wireless", "profile stable")
        if "1080p" in name:
            source = source.replace("office-", "fhd-").replace("width 1728", "width 1920")
        yield source
        if "p60" in name:
            yield source.replace("-21m-", "-8m-").replace("max_bps 30000000", "max_bps 11428572")


def measure(folder):
    result = bench["measure"](folder)
    fresh = rows(folder / "freshness.csv")
    start, end = (int(row["end_us"]) for row in fresh[1:3])
    shown = [r for r in rows(folder / "frames.csv")
             if start <= int(r["captured_us"]) < end and r["shown_us"] != "NA"
             and int(r["shown_us"]) < end]
    if any(int(r["width"]) != (1920 if result["name"].startswith("fhd-") else 2880) for r in shown):
        raise ValueError("unexpected width")
    marks = [start, *(int(r["shown_us"]) for r in shown), end]
    gaps = [b - a for a, b in zip(marks, marks[1:])]
    result.update(
        over_33_33ms=sum(g * 30 > 1_000_000 for g in gaps),
        over_40ms=sum(g > 40_000 for g in gaps),
        rtx_bytes=sum(int(r["wire_bytes"]) for r in rows(folder / "pacing.csv")
                      if start <= int(r["at_us"]) < end and r["kind"] == "rtx"),
        motion_psnr_db=round(statistics.median(float(r["luma_psnr_db"]) for r in shown), 2),
    )
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    arg = parser.add_mutually_exclusive_group(required=True)
    arg.add_argument("--inputs", type=Path)
    arg.add_argument("--archive", type=Path, nargs="+")
    args = parser.parse_args()
    worlds = {r.splitlines()[1].split()[1]: r for r in inputs()}
    if args.inputs:
        args.inputs.mkdir(parents=True, exist_ok=False)
        for name, source in worlds.items():
            (args.inputs / f"{name}.world").write_text(source, encoding="utf-8", newline="\n")
        return
    data = {}
    for archive in args.archive:
        for f in archive.glob("*/result.csv"):
            name = rows(f)[0]["name"]
            if name in worlds:
                if name in data:
                    raise ValueError(f"duplicate scene: {name}")
                data[name] = measure(f.parent)
    if not data:
        raise ValueError("no motion traces")
    writer = csv.DictWriter(sys.stdout, fieldnames=next(iter(data.values())).keys(), lineterminator="\n")
    writer.writeheader()
    writer.writerows(data[name] for name in sorted(data))


if __name__ == "__main__":
    main()
