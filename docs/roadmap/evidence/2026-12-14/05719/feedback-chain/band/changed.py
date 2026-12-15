"""对全量结果中有变化的世界重新生成两端事件。整场指纹含各阶段末的画面。"""

import csv
import runpy
import subprocess
import sys
from hashlib import sha256
from pathlib import Path

from compare import aligned, events

HERE = Path(__file__).resolve().parent
shared = runpy.run_path(str(HERE.parent / "verify.py"))
load = shared["load"]
require = shared["require"]
WORLD = Path("crates/e2e/bench/ms144/worlds")
SCORES = ("shown_to_capture_db", "shown_to_current_db")


def changed(before, after):
    require(before.keys() == after.keys(), "世界不同")
    for key in sorted(before):
        a, b = before[key], after[key]
        require(a.keys() == b.keys(), "列不同")
        if any(a[k] != b[k] for k in a if k != "wall_ms"):
            yield key, a, b


def record(binary, row, folder):
    if not folder.exists():
        world = WORLD / (row["world_hash"] + ".world")
        subprocess.run(
            [binary, "--temporal", "--encode", "--departures", world, folder],
            check=True,
        )


def canonical(path, row):
    value = events(path)
    if path.name == "phases.txt":
        marker = ("指纹 " + row["fingerprint"]).encode()
        require(
            value.count(marker) == 1 and value.rstrip().endswith(marker),
            f"{path} 与批量指纹不同",
        )
        return value.replace(marker, b"checked fingerprint")
    return value


def delta(a, b):
    if a == "NA":
        return 0.0
    return float(b) - float(a)


def verify(key, a, b, left, right):
    names = {p.name for p in left.iterdir()}
    require(
        len(names) == 12 and names == {p.name for p in right.iterdir()},
        f"{key} 文件清单不同",
    )
    digest = sha256()
    for name in sorted(names - {"frames.csv", "freshness.csv"}):
        data = canonical(left / name, a)
        require(data == canonical(right / name, b), f"{key} {name} 首次差异")
        digest.update(name.encode() + b"\0" + sha256(data).digest())
    phase = []
    for row, x, y in aligned(left / "freshness.csv", right / "freshness.csv", SCORES):
        digest.update(repr(tuple(row.items())).encode())
        if x != y:
            require(
                all(delta(v, w) >= 0 for v, w in zip(x, y, strict=True)),
                f"{key} 阶段末画质下降 {row}",
            )
            phase.append("|".join([row["phase"], *x, *y]))
    if a["fingerprint"] != b["fingerprint"]:
        require(phase, f"{key} 指纹变化无阶段末画质佐证")
    shown = 0
    better = []
    for row, (x,), (y,) in aligned(
        left / "frames.csv", right / "frames.csv", ("luma_psnr_db",)
    ):
        digest.update(repr(tuple(row.items())).encode())
        if x == "NA":
            continue
        shown += 1
        require(delta(x, y) >= 0, f"{key} {row['frame_id']} 实显下降 {x} {y}")
        if x != y:
            better.append(row["frame_id"])
    require(better, f"{key} 没有逐帧画质变化")
    return {
        "world_hash": a["world_hash"],
        "name": a["name"],
        "seed": a["seed"],
        "old": a["fingerprint"],
        "new": b["fingerprint"],
        "non_quality_sha256": digest.hexdigest(),
        "shown": shown,
        "improved": len(better),
        "first": better[0],
        "last": better[-1],
        "phase_end": ";".join(phase),
    }


def audit(before, after, old_bin, new_bin, out):
    out.mkdir(exist_ok=True)
    for key, a, b in changed(load(before), load(after)):
        left = out / (a["world_hash"] + "-old")
        right = out / (a["world_hash"] + "-new")
        record(old_bin, a, left)
        record(new_bin, b, right)
        yield verify(key, a, b, left, right)


if __name__ == "__main__":
    data = list(audit(*map(Path, sys.argv[1:])))
    output = csv.DictWriter(sys.stdout, fieldnames=data[0].keys(), lineterminator="\n")
    output.writeheader()
    output.writerows(data)
