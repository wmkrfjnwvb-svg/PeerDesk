"""从前一阶段的空闲边界开始，独立交换两次试验的链路随机序列。"""

import csv
import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
OLD = HERE.parents[2] / "2026-12-14/05719/ownership"
sys.path.insert(0, str(OLD))
from replay import SEEDS, WORLDS, check_trace, events, require

EDGE = 12_499_875


def cursor(trace, seed, order):
    check_trace(trace, seed, order)
    prefix = [p for p in events(trace) if p[0] < EDGE]
    require(
        all(arrived is None or arrived < EDGE for _, _, _, arrived in prefix),
        "边界仍有在途包",
    )
    return sum(1 + int(p[3] is not None) for p in prefix)


def experiment(job):
    binary, results, seed, order, old, new = job
    environment = dict(
        os.environ, PD_TEST_ORDER=order, AUDIT_CURSOR=f"{EDGE},{old},{new}"
    )
    environment.pop("PD_AUDIT_QUEUE", None)
    path = results / f"{order}-{seed}.csv"
    proc = subprocess.run(
        [binary, "--temporal", "--jobs", "1", "--out", path, WORLDS[seed]],
        env=environment,
        text=True,
        capture_output=True,
        check=True,
    )
    (message,) = [
        line for line in proc.stderr.splitlines() if line.startswith("exchange,")
    ]
    _, at, now, origin, count, a, b, pending, sent, lost = message.split(",")
    require(
        list(map(int, [at, now, origin, count, a, b, pending]))
        == [EDGE, EDGE, seed, old, old, new, 0],
        "实际交换位置不符",
    )
    require(int(sent) * 2 - int(lost) == old, "无法还原交换前抽签数")
    with path.open(encoding="utf-8") as file:
        (row,) = csv.DictReader(file)
    return {
        "seed": seed,
        "order": order,
        "old": old,
        "new": new,
        "sent": sent,
        "lost": lost,
        "at_us": now,
    }, row


def save(path, rows):
    with path.open("x", newline="", encoding="utf-8") as file:
        writer = csv.DictWriter(file, fieldnames=rows[0], lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def run(binary, front, rs, results):
    results.mkdir()
    jobs = []
    for seed in SEEDS:
        a = cursor(front / f"s{seed}", seed, "front")
        b = cursor(rs / f"s{seed}", seed, "rs")
        jobs.extend(
            [
                (binary, results, seed, "front", a, b),
                (binary, results, seed, "rs", b, a),
            ]
        )
    with ThreadPoolExecutor(max_workers=4) as pool:
        records, rows = zip(*pool.map(experiment, jobs))
    save(results / "draws.csv", records)
    save(results / "front-cross.csv", rows[::2])
    save(results / "rs-cross.csv", rows[1::2])


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
