"""在隔离构建中只改一个事件。保留未干预的见证轨迹，不能用于验收。"""

import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "order"))
from cross import WORLDS
from results import HERE, Trace, frame, read, require, save, waits

# 每个恢复参数标识 (发送方、接收方、交网时刻、线长)。必须且只能命中一次。
CASES = [
    (5, "control", "", ""),
    (5, "fb757", "1,0,31420000,98", ""),
    (5, "media6157", "0,1,31501507,1194", ""),
    (5, "first_slot", "", "31433019"),
    (5, "next_slot", "", "31466352"),
    (8, "control", "", ""),
    (8, "fb645", "1,0,26480000,71", ""),
    (8, "rtx4717", "0,1,26527980,1194", ""),
]


def replay(binary, dest, case):
    seed, name, packet, slot = case
    folder = dest / f"s{seed}-{name}"
    result = subprocess.run(
        [binary, "--network", "--temporal", WORLDS[seed], folder],
        env=dict(os.environ, AUDIT_DATAGRAM=packet, AUDIT_CREDIT=slot),
        capture_output=True,
        text=True,
        check=True,
    )
    actual = [
        line
        for line in result.stderr.splitlines()
        if line.startswith(("restored,", "released,"))
    ]
    expected = []
    if packet:
        expected.append("restored," + packet)
    if slot:
        expected.append("released," + slot + ",16632")
    require(actual == expected, f"{name} 单点干预不唯一 {actual}")
    return folder


def measure(folder, seed, name):
    trace = Trace(folder, seed)
    at = {5: 31_433_019, 8: 26_433_069}[seed]
    turns = waits(trace)
    ((duration, _, shown),) = (r for r in turns if r[1] == at)
    picture = frame(trace, str(shown))
    trigger = frame(trace, picture["trigger_frame"])
    first = next(f for f in trace.frames if int(f["captured_us"]) >= at)
    return {
        "seed": seed,
        "case": name,
        "at_us": at,
        "first": first["frame_id"],
        "admission_us": int(first["captured_us"]) - at,
        "trigger": trigger["frame_id"],
        "trigger_bytes": trigger["payload_bytes"],
        "shown": shown,
        "wait_us": duration,
        "max_us": turns[-1][0],
        "fingerprint": (folder / "phases.txt").read_text().split()[-1],
    }


def run(binary, dest):
    dest.mkdir()
    with ThreadPoolExecutor(max_workers=3) as pool:
        folders = list(pool.map(lambda case: replay(binary, dest, case), CASES))
    records = [
        measure(folder, seed, name)
        for folder, (seed, name, _, _) in zip(folders, CASES, strict=True)
    ]
    for r in records:
        if r["case"] == "control":
            (control,) = (
                x for x in read(HERE / "coded.csv") if x["seed"] == str(r["seed"])
            )
            require(control["fingerprint"] == r["fingerprint"], "原轨迹指纹不符")
    save(dest / "single.csv", records)
    if (HERE / "single.csv").exists():
        require(
            (HERE / "single.csv").read_bytes() == (dest / "single.csv").read_bytes(),
            "重放与归档不符",
        )


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
