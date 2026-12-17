"""从第一轮反馈回查同序号是否还会到达，仅作事后定性。"""
import csv
import gzip
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent / "pressure"


def table(name, stage="current"):
    folder = ROOT if stage == "current" else HERE
    with gzip.open(folder / f"{stage}-{name}.csv.gz", "rt") as f:
        return list(csv.DictReader(f))


def analyze():
    arrivals = {r["seq"]: int(r["arrived_us"]) for r in table("arrivals")}
    sends = {r["seq"]: r for r in table("pacing")}
    reports = table("feedback")
    seen = set()
    outcomes = Counter()
    delay = []
    partial = Counter()
    isolated = Counter()
    for index, row in enumerate(reports):
        holes = [a.split(":")[0] for a in row["arrivals"].split("|") if a.endswith(":NA")]
        generated = int(row["generated_us"])
        details = []
        if not holes:
            continue
        end = row["arrivals"].split("|")[-1].split(":")[0]
        last = sends[end]
        tail = sends.get(str(int(end) + 1), {})
        split = tail.get("batch") == last["batch"]
        only_tail = split and all(
            sends[h]["kind"] == "original" and last["kind"] == "original" and sends[h]["frame"] == last["frame"]
            and sends[h]["at_us"] == last["at_us"] for h in holes)
        for seq in holes:
            assert seq not in seen
            seen.add(seq)
            packet = sends[seq]
            dt = None
            outcome = "未见到达"
            if seq in arrivals:
                dt = arrivals[seq] - generated
                assert dt >= 0
                delay.append(dt)
                outcome = "下一报告前到达" if index + 1 < len(reports) and (
                    arrivals[seq] < int(reports[index + 1]["generated_us"])) else "更晚到达"
            outcomes[packet["kind"], outcome] += 1
            if split and packet["batch"] == last["batch"]:
                partial[outcome] += 1
            if only_tail:
                isolated[outcome] += 1
            details.append((seq, packet["kind"], packet["frame"], dt))
        if row["seq"] in ("73", "76", "79"):
            print(row["seq"], details)
    print("空位、迟到、最长迟到 µs", len(seen), len(delay), max(delay), outcomes)
    print("报告截在同一批内", partial, "整份报告仅原片尾批有缺口", isolated)
    assert len(seen) == 307 and len(delay) == 276
    assert partial["下一报告前到达"] == 204 and partial["未见到达"] == 5


if __name__ == "__main__":
    analyze()
