"""Paired startup experiments. Run beside compare_playout.py with unpacked evidence."""
import csv
import hashlib
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from compare_playout import measurements, read, parse, p95

ARMS = {"P1": ("prev", "prev"), "S2": ("primary", "s2"), "C2": ("c2","c2"), "J3": ("j3","j3")}


def summary(root, arm, case, mode, run=None, fixtures="startup2-fixtures"):
    label, early = ARMS[arm]
    run = run or root / ("office2-early-" + early if case == "brief" else "office2-" + label)
    path = run / (case + "-" + mode)
    world = (path / "input.world").read_bytes()
    if world != (root / fixtures / (case + ".world")).read_bytes():
        raise ValueError("mismatched world")
    inputs = (run / "inputs.sha256").read_text().splitlines()
    row = dict(arm=arm, case=case, mode=mode, world_sha=hashlib.sha256(world).hexdigest(),
               binary_sha=inputs[0].split()[0], sdk_sha=inputs[1].split()[0])
    values, delays, actions, _, _ = measurements(path)
    row.update(values)
    frames = list(read(path / "accepted.tsv"))
    downsized = [int(r["observed_us"]) for r in frames if r["size"] != "Some((2240, 1400))"]
    full = [int(r["observed_us"]) for r in frames if r["size"] == "Some((2240, 1400))"]
    row["first_reduced_us"] = min(downsized, default="NA")
    row["first_return_us"] = min((i for i in full if downsized and i > min(downsized)), default="NA")
    row["keys"] = sum(r["class"] == "Key" for r in frames)
    row["first_sec_au_bytes"] = sum(int(r["au_bytes"]) for r in frames if int(r["observed_us"]) < 1000000)
    reqs, motion, text = [], [], []
    budgets = set()
    for p in range(16):
        folder = path / f"phase-{p:02}"
        lines = (folder / "timing.txt").read_text().splitlines()
        response = next(parse(x) for x in lines if x.startswith("responses "))
        budgets.add(int(response["unloaded_r_us"]) + int(response["d_budget_us"]))
        reqs.append(next(parse(x) for x in lines if x.startswith("requirements ")))
        motion.append(next(parse(x) for x in lines if x.startswith("motion index=0 ")))
        if mode == "text":
            text.extend(read(folder / "display.csv", ","))
    if len(budgets) != 1:
        raise ValueError("inconsistent response deadlines")
    row["deadline_us"] = budgets.pop()
    row["timely"] = sum(delay <= row["deadline_us"] for delay in delays.values())
    for key in ("first_picture_us", "clear_us"):
        data = [int(r[key]) for r in reqs if r[key] != "NA"]
        row[key + "_count"] = len(data)
        row[key + "_p95"] = p95(data) if data else "NA"
    row["first_motion_fps"] = round(sum(int(r["steady_fresh"]) for r in motion)*1e6 /
                                    sum(int(r["steady_us"]) for r in motion), 3)
    row["first_motion_worst_phase_gap_p99_us"] = max((int(r["gap_p99_us"]) for r in motion
                                                       if r["gap_p99_us"] != "NA"), default="NA")
    idle = [r for r in text if int(r["elapsed_us"]) >= 500000]
    def total(key):
        return sum(int(r[key]) * int(r["held_us"]) for r in idle)
    row["still_cer_after_500ms"] = round(total("edits")/total("chars"),6) if total("chars") else "NA"
    for at in (500,1000):
        checks = [r for r in text if r["checkpoint"]=="1" and int(r["elapsed_us"])==at*1000]
        for key in ("critical_errors", "critical_digits"):
            row[f"{key}_{at}ms"] = sum(int(r[key]) for r in checks) if checks else "NA"
        row[f"outdated_{at}ms"] = sum(r["status"]!="current" for r in checks) if checks else "NA"
        row[f"checks_{at}ms"] = len(checks)
    return row, actions


def main():
    root = Path(sys.argv[1])
    rows = []
    for case, mode in (("brief","marker"), ("recover","marker"), ("fast","marker"),
                       ("recover","text"), ("fast","text")):
        original = None
        for arm in sys.argv[2:] or ARMS:
            r, actions = summary(root, arm, case, mode)
            if original is not None and original != actions:
                raise ValueError("different action sequence")
            original = actions
            rows.append(r)
    t = csv.DictWriter(sys.stdout, rows[0].keys(), delimiter="\t", lineterminator="\n")
    t.writeheader()
    t.writerows(rows)


if __name__ == "__main__":
    main()
