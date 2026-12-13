"""按真实输入的容量变化积分。只估计无损、无竞争的理想串行化字节数。"""
import argparse
import csv
from pathlib import Path
import sys


def service(changes, deadline, ready=0):
    if not changes or changes[0][0] != 0:
        raise ValueError("缺少起点容量")
    total = 0
    for i, (start, rate) in enumerate(changes):
        if rate <= 0 or i and start <= changes[i-1][0]:
            raise ValueError("无效速率或非递增时刻")
        stop = min(deadline, changes[i+1][0]) if i+1 < len(changes) else deadline
        total += max(0, stop - max(start, ready)) * rate
    return total // 8_000_000


def profile(path):
    changes = []
    for line in path.read_text().splitlines():
        if line.startswith("link."):
            fields = dict(f.split("=", 1) for f in line.split()[1:])
            if fields["up"] != "1":
                raise ValueError("此对照只接受持续在线的路径")
            changes.append((int(fields["at"]), int(fields["rate_bps"])))
    return changes


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("folders", nargs="+", type=Path)
    cli.add_argument("--ready-us", type=int, default=0)
    args = cli.parse_args()
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(("name", "ready_us", "ideal_1s", "ideal_3s", "ideal_10s"))
    seen = set()
    for folder in args.folders:
        files = sorted(folder.glob("*.world"))
        if not files:
            raise ValueError(f"{folder} 缺少世界文件")
        for path in files:
            if path.stem in seen:
                raise ValueError("输入重复")
            seen.add(path.stem)
            rates = profile(path)
            writer.writerow((path.stem, args.ready_us, *(service(rates, t * 1_000_000, args.ready_us)
                                                       for t in (1, 3, 10))))


if __name__ == "__main__":
    main()
