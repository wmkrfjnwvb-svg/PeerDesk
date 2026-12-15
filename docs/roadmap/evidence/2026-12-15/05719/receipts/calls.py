"""只提取四份函数级复验的步骤号和虚拟时间。--calls 已核对全部行。"""

import csv
import re
import sys
from pathlib import Path

from verify_rates import HERE, SEED5, read, require, save


def scan(root, case):
    simulated = root / (case + "-slow")
    normal = root / (case + "-network")
    summary = (root / (case + ".cmp")).read_text()
    m = re.search(r"逐条一致，共 (\d+) 条", summary)
    require(m, "缺少 --calls 严格对照")
    fp = (simulated / "phases.txt").read_text().split()[-1]
    require(fp == (normal / "phases.txt").read_text().split()[-1], "快慢指纹不符")
    points = {}
    clock = case in ("evidence", "continuity")
    times = {10807670, 10999890, 22526412, 22533108} if clock else {11067821}
    with (simulated / "network.csv").open("rb") as stream:
        next(stream)
        for line in stream:
            at = int(line.split(b",", 3)[2])
            if at > max(times):
                break
            if at not in times:
                continue
            row = next(csv.reader([line.decode()]))
            require(row[0] == SEED5, "世界不同")
            name = row[7]
            if row[4] == "enter" and (
                ("/media/arbiter.rs:" in name and name.endswith("::apply"))
                or name.endswith(
                    ("::note_rate", "::apply_frame", "::around_prefix", "::push_front")
                )
            ):
                points.setdefault((at, name.split("::")[-1]), int(row[1]))
            elif name == "encoder.budget" and row[8] in ("197", "361"):
                points[at, name] = int(row[1])
    if clock:
        for t, u in ((10807670, 10999890), (22526412, 22533108)):
            require(
                points[t, "apply_frame"]
                < points[t, "note_rate"]
                < points[u, "encoder.budget"],
                "时序不符",
            )
    else:
        t = 11067821
        require(points[t, "apply"] < points[t, "push_front"], "入队顺序不符")
        require(((t, "around_prefix") in points) == (case == "combined"), "仲裁不符")
    for (at, name), step in points.items():
        yield {
            "case": case,
            "fingerprint": fp,
            "rows": m[1],
            "time_us": at,
            "step": step,
            "function": name,
        }


if __name__ == "__main__":
    rows = []
    for name in ("evidence", "continuity", "burst", "combined"):
        rows.extend(scan(Path(sys.argv[1]), name))
    out = Path(sys.argv[2])
    save(out, rows)
    reference = HERE / "calls.csv"
    if reference.exists():
        require(read(reference) == read(out), "归档与复验不同")
