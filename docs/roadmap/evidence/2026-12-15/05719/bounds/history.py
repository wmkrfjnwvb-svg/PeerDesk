"""读取双端合成轨迹的归档。无参数时只做离线复核，不编译、不启动仿真。"""

import csv
import gzip
import io
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

from late import compare, schedule
from measure import HERE, require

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


def check(root):
    for arm in ARMS:
        (root / arm).mkdir()
        for name in INPUTS:
            path = HERE / f"{arm}-{name}.csv.gz"
            (root / arm / f"{name}.csv").write_bytes(gzip.decompress(path.read_bytes()))
    for label in ("burst-old.csv", "burst-new.csv"):
        (root / label).write_bytes((HERE / label).read_bytes())
    schedule(compare(root))


if __name__ == "__main__":
    if len(sys.argv) > 1:
        require(
            len(sys.argv) == 3 and sys.argv[1] == "--pack", "仅支持 --pack 轨迹目录"
        )
        pack(Path(sys.argv[2]))
    with TemporaryDirectory() as folder:
        check(Path(folder))
