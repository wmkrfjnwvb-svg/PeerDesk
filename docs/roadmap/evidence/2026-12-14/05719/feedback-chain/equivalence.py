"""对照 ms-05719 十二场的事件序列。编码日志只去掉三项实机耗时。"""

import csv
import re
import sys
from hashlib import sha256
from pathlib import Path


def canonical(source):
    content = source.read_bytes()
    if source.name == "encode.log":
        return re.sub(rb" (setup|first|retry)_us=[0-9]+", rb" \1_us=wall", content)
    return content


def snapshots(before, candidate):
    for i in range(1, 13):
        x = before / f"s{i}"
        y = candidate / f"s{i}"
        names = {p.name for p in x.iterdir()}
        if len(names) != 12 or names != {p.name for p in y.iterdir()}:
            raise ValueError(f"{x}, {y} 轨迹清单不符")
        for name in sorted(names):
            source = canonical(x / name)
            if source != canonical(y / name):
                raise ValueError(f"{y / name} 首个不同文件")
            yield (i, name, sha256(source).hexdigest())


if __name__ == "__main__":
    output = csv.writer(sys.stdout, lineterminator="\n")
    output.writerow(("seed", "name", "sha256"))
    output.writerows(snapshots(*map(Path, sys.argv[1:])))
