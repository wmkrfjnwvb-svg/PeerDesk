"""按已保存的 frames.csv 和 encode.log 找可能触及成本与队列边界的连续变化帧。"""
import csv
import gzip
import io
from pathlib import Path
import sys

FIELDS = ["archive", "world", "frame", "lag_us", "interval_us", "payload", "budget",
          "width", "height", "rate", "start_us"]


def number(row, name):
    text = row.get(name)
    return int(text) if text and text != "NA" else None


def rows(path):
    with path.open(encoding="utf-8") as stream:
        frames = list(csv.DictReader(stream))
    missing = 0
    possible = []
    for frame in frames:
        required = [number(frame, f) for f in
                    ("frame_id", "payload_bytes", "budget_bytes", "interval_us")]
        if None in required:
            missing += 1
            continue
        index, size, allowance, interval = required
        if (index <= 60 or frame["key"] != "false" or frame["qp"] != "30"
                or not allowance or size <= allowance):
            continue
        possible.append([path.parent.parent.name, path.parent.name, index,
                         number(frame, "queue_delay_us"), interval, size, allowance,
                         frame["width"], frame["height"], frame["rate_bps"], frame["captured_us"]])
    log = path.parent / "encode.log"
    selected = []
    if possible and log.is_file():
        with log.open(encoding="utf-8") as stream:
            eligible = {int(line.split(" ", 1)[0].split("=")[1]) for line in stream
                        if " kind=Change " in line and " cap=30 " in line
                        and " outcome=encoded " in line}
        selected = [r for r in possible if r[2] in eligible]
    return len(frames), missing, selected


def collect(folder):
    # 每个文件保留分母，按原目录和世界标识区分，不能把重复运行叫成独立网络。
    counts = []
    selected = []
    for path in sorted(folder.glob("log-*/*/frames.csv")):
        total, missing, samples = rows(path)
        counts.append([path.parent.parent.name, path.parent.name, total, missing, len(samples)])
        selected.extend(samples)
    return counts, selected


def write(path, fields, data):
    dest = io.StringIO()
    writer = csv.writer(dest, lineterminator="\n")
    writer.writerow(fields)
    writer.writerows(data)
    path.write_bytes(gzip.compress(dest.getvalue().encode(), mtime=0))


if __name__ == "__main__":
    counts, selected = collect(Path(sys.argv[1]))
    dest = Path(sys.argv[2])
    write(dest / "archives.csv.gz", ["archive", "world", "frames", "missing", "selected"], counts)
    write(dest / "pressure.csv.gz", FIELDS, selected)
    print(len(counts), sum(c[2] for c in counts), sum(c[3] for c in counts), len(selected))
