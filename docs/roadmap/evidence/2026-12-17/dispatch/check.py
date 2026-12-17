"""可只核存档，也可传入两份单场明细目录，逐字节重比。"""
import csv
from hashlib import sha256
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parent
FILES = ("frames.csv", "feedback.csv", "measures.csv", "arrivals.csv",
         "opportunities.csv", "pacing.csv", "freshness.csv", "features.csv", "encode.log")


def read(folder, name):
    data = (folder / name).read_bytes()
    if name == "encode.log":
        return re.sub(rb" (setup|first|retry)_us=\d+", rb" \1_us=<clock>", data)
    return data


def verify(folders):
    if len(folders) not in (0, 2):
        raise SystemExit("请同时提供对照与候选两份单场明细目录")
    with (ROOT / "equal.csv").open() as report:
        for name, row in zip(FILES, csv.DictReader(report), strict=True):
            assert row["file"] == name and row["baseline"] == row["compared"], name
            if folders:
                baseline, candidate = (read(f, name) for f in folders)
                assert baseline == candidate, name
                assert sha256(baseline).hexdigest() == row["baseline"], name
                assert len(baseline.splitlines()) == int(row["rows"]) + name.endswith(".csv")
    with (ROOT / "methods.csv").open() as report:
        before, *after = csv.DictReader(report)
    assert before["function"] == "encode_input" and float(before["crap"]) == 98.6
    assert max(float(method["crap"]) for method in after) == 8
    mutants = (ROOT / "mutations.txt").read_text().splitlines()
    assert len(mutants) == 21 and all(line.startswith("KILLED ") for line in mutants)
    print("八表和编码决策一致" if folders else "八表和编码决策的归档摘要一致")


if __name__ == "__main__":
    verify(list(map(Path, sys.argv[1:])))
