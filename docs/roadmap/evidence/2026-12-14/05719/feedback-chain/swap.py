"""在去除恢复的离线对照中，仅替换后续链路抽样位置。保留原世界和种子。"""

import csv
import os
import subprocess
import sys
from pathlib import Path

from line_waits import read
from replay import events


def position(folder, boundary):
    prefix = [p for p in events(folder) if p[0] < boundary]
    return sum(1 + int(p[3] is not None) for p in prefix), sum(
        int(p[3] is not None and p[3] >= boundary) for p in prefix
    )


def crossed(world, root, binary, out):
    label = "s" + world["seed"]
    before, after = root / "ledger" / label, root / "silent" / label
    frames = read(before / "frames.csv")
    start = next(
        (int(f["settled_us"]) for f in frames if f["verdict"] == "timeout"), None
    )
    if start is None:
        return world, None
    cut = next(
        int(r["at_us"])
        for r in read(before / "opportunities.csv")
        if r["source_changed"] == "true" and int(r["at_us"]) > start
    )
    target, previous = position(before, cut)
    original, pending = position(after, cut)
    if pending:
        raise ValueError(f"{label} 切点仍有在途包")
    source = Path("crates/e2e/bench/ms144/worlds") / (world["world_hash"] + ".world")
    csv_out = out / (label + ".csv")
    env = dict(os.environ, AUDIT_CURSOR=f"{cut},{original},{target}")
    task = subprocess.run(
        [binary, "--temporal", "--jobs", "1", "--out", csv_out, source],
        env=env,
        check=True,
        capture_output=True,
        text=True,
    )
    (row,) = read(csv_out)
    (entry,) = [
        line.split(",")
        for line in task.stderr.splitlines()
        if line.startswith("exchange,")
    ]
    _, at, actual, seed, count, old, new, queue, sent, lost = entry
    if (int(at), seed, int(queue), int(count), int(old), int(new)) != (
        cut,
        world["seed"],
        0,
        original,
        original,
        target,
    ):
        raise ValueError(f"{label} 替换失败")
    if 2 * int(sent) - int(lost) != original or int(actual) < cut:
        raise ValueError(f"{label} 抽样计数不符")
    return row, {
        "seed": seed,
        "boundary_us": cut,
        "actual_us": actual,
        "baseline_in_flight": previous,
        "control_in_flight": queue,
        "previous": original,
        "installed": target,
        "packets": sent,
        "losses": lost,
    }


def write(path, data):
    with path.open("x", newline="") as f:
        writer = csv.DictWriter(f, fieldnames=data[0].keys(), lineterminator="\n")
        writer.writeheader()
        writer.writerows(data)


def run(root, binary, out):
    out.mkdir()
    cases, log = zip(
        *(crossed(r, root, binary, out) for r in read(root / "silent.csv"))
    )
    write(out / "matched.csv", cases)
    write(out / "exchange.csv", [row for row in log if row])


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
