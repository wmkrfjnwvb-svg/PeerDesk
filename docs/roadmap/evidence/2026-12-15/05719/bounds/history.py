"""读取双端合成轨迹的归档。无参数时只做离线复核，不编译、不启动仿真。"""

import csv
import gzip
import io
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

from late import KEY, compare, longest, schedule
from score import control, frozen, load, lost
from measure import HERE, read, require

ARMS = ("burst-final-band", "burst-cadence")
INPUTS = (
    "frames",
    "opportunities",
    "feedback",
    "pacing",
    "arrivals",
    "debug",
    "network",
)


def rows(path, name):
    with path.open(encoding="utf-8", newline="") as f:
        reader = csv.DictReader(f)
        for r in reader:
            if name == "network":
                if (
                    r["function"] != "sim.draw"
                    and not 23_433_099 <= int(r["at_us"]) <= 24_023_082
                ):
                    continue
                del r["elapsed_ns"]
            if name == "opportunities" and r["source_changed"] != "true":
                continue
            if name == "debug" and int(r["at_us"]) < 23_433_099:
                continue
            yield r


def pack(root):
    for arm in ARMS:
        for name in INPUTS:
            table = io.StringIO(newline="")
            writer = None
            for row in rows(root / arm / f"{name}.csv", name):
                if writer is None:
                    writer = csv.DictWriter(
                        table, fieldnames=list(row), lineterminator="\n"
                    )
                    writer.writeheader()
                writer.writerow(row)
            require(writer is not None, "轨迹表为空")
            raw = table.getvalue().encode("utf-8")
            dest = HERE / f"{arm}-{name}.csv.gz"
            if dest.exists():
                require(gzip.decompress(dest.read_bytes()) == raw, f"{name} 未复现")
            else:
                with dest.open("xb") as f:
                    f.write(gzip.compress(raw, mtime=0))


def check_trial(root, arm):
    folder = root / arm
    folder.mkdir()
    for name in ("frames", "opportunities", "feedback", "pacing", "arrivals", "debug"):
        source = HERE / f"{arm}-{name}.csv.gz"
        (folder / f"{name}.csv").write_bytes(gzip.decompress(source.read_bytes()))
    old = read(root / "burst-cadence/pacing.csv")
    new = read(folder / "pacing.csv")
    before, after = next((a, b) for a, b in zip(old, new) if a != b)
    require(before["seq"] == after["seq"], "首次差异包号不一致")
    if arm == "direct":
        frames = {r["frame_id"]: r for r in read(folder / "frames.csv")}
        shown = [int(frames[str(i)]["shown_us"]) for i in range(309, 312)]
        require(
            before["frame"] == "310" and after["frame"] == "309"
            and after["kind"] == "rtx" and after["at_us"] == "23738859"
            and shown == [23775745, 23807395, 23849961]
            and any(r["seq"] == "1474" and r["arrived_us"] == "23775745"
                    for r in read(folder / "arrivals.csv")),
            "补片交网、到达或实显未复现",
        )
    result = load(HERE / f"{arm}.csv")
    require(set(result) == {KEY}, "单场世界不同")
    wait = longest(folder)[0]
    require(f"{wait / 1000:.1f}" == result[KEY]["max_wait_ms"], "等待与计分不符")
    refs = (load(HERE / "cadence-144.csv"), control, frozen)
    losses = [len(lost({KEY: ref[KEY]}, result)) for ref in refs]
    print(arm, "首个变化包、最长等待 µs、对独立时钟/横带/冻结退步", after["seq"], wait, losses)
    return int(after["seq"]), wait, *losses


def check(root):
    for arm in ARMS:
        (root / arm).mkdir()
        for name in INPUTS:
            path = HERE / f"{arm}-{name}.csv.gz"
            (root / arm / f"{name}.csv").write_bytes(gzip.decompress(path.read_bytes()))
    for label in ("burst-old.csv", "burst-new.csv"):
        (root / label).write_bytes((HERE / label).read_bytes())
    margins = schedule(compare(root))
    require(margins == [6589, 2800, -6752, -16304, -19920, -29520], "重试窗口不同")
    require(check_trial(root, "slot") == (626, 355280, 7, 6, 6), "首次让路实验变化")
    require(check_trial(root, "direct") == (1474, 387488, 5, 5, 5), "直接依赖实验变化")
    print("重试到期，第 310 帧已有 0 至 5 包排在前面时的理想余量 µs", margins)


if __name__ == "__main__":
    if len(sys.argv) > 1:
        require(
            len(sys.argv) == 3 and sys.argv[1] == "--pack", "仅支持 --pack 轨迹目录"
        )
        pack(Path(sys.argv[2]))
    with TemporaryDirectory() as folder:
        check(Path(folder))
