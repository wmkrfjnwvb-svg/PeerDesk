"""正式抽样、实显全取、反馈抽签位置分开核对。不修改门槛。"""

import sys
from pathlib import Path

from exchange_draws import draws
from measure import read, require, save
from score import HERE, equal, line, load, lost


def tenth(root, step):
    frames = read(root / "frames.csv")
    phases = read(root / "freshness.csv")
    previous = None
    start = 0
    points = []
    for phase in phases:
        end = int(phase["end_us"])
        shown = [
            (float(f["luma_psnr_db"]), int(f["frame_id"]))
            for f in frames
            if f["shown_us"] != "NA" and start <= int(f["shown_us"]) < end
        ]
        selected = shown[::step]
        if selected:
            previous = selected[-1]
        elif previous:
            selected = [previous]
        if selected:
            point, frame = sorted(selected)[(len(selected) - 1) // 10]
            points.append((int(phase["phase"]), len(shown), frame, point))
        start = end
    return points


def sample(before, after):
    a, b = [read(p / "frames.csv") for p in [before, after]]
    require(len(a) == len(b) == 551, "种子 10 帧数不同")
    for x, y in zip(a, b, strict=True):
        for k in ("frame_id", "captured_us", "payload_bytes"):
            require(x[k] == y[k], "编码输入或大小改变")
        if x["luma_psnr_db"] != y["luma_psnr_db"]:
            require(
                x["frame_id"] == "151"
                and x["shown_us"] == "NA"
                and y["shown_us"] == "8975924",
                "另有实显变化",
            )
    for step in (2, 1):
        old, new = [tenth(p, step) for p in (before, after)]
        require(len(old) == len(new) == 22, "阶段数不同")
        ((x, y),) = [(x, y) for x, y in zip(old, new, strict=True) if x != y]
        for arm, record, rows in (("band", x, old), ("cadence", y, new)):
            phase, count, frame, db = record
            require(
                phase == 6
                and frame == (178 if step == 2 and arm == "cadence" else 177),
                "分位帧不同",
            )
            yield {
                "arm": arm,
                "stride": step,
                "phase": phase,
                "displayed": count,
                "p10_frame": frame,
                "p10_db": db,
                "mean": sum(r[3] for r in rows) / len(rows),
            }


def nine(root, old, new):
    k = "519b54aa4ae03efc"
    baseline = {k: line[k]}
    trial = {k: load(root / "cadence.csv")[k]}
    for folder, count in ((old, 1134), (new, 1136)):
        require(
            sum(1 if r[-1] else 2 for r in draws(folder) if r[0] < 2700000) == count,
            "反馈抽签位置错误",
        )
    for label, expected in (("nine-old", (12, 7)), ("nine-new", (0, 1))):
        t = load(root / f"{label}.csv")
        equal(load(HERE / f"{label}.csv"), t)
        require(
            (len(lost(baseline, t)), len(lost(t, baseline))) == expected,
            "交换后的指标不同",
        )
    require(len(lost(baseline, trial)) == 6, "种子9退步数变化")
    require(
        {m for _, m in lost(t, baseline)} == {"max_wait_ms"}, "对齐后最长等待应改善"
    )


def main():
    root, line_root, out = map(Path, sys.argv[1:])
    nine(root, line_root / "s9", root / "cadence-9")
    save(out, list(sample(line_root / "s10", root / "cadence-10")))


if __name__ == "__main__":
    main()
