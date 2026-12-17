"""分开核对 20 组成对实验的两端逐帧记录。C 为变化，E 为派工，K 为结果，D 为解码完成，S 为提交。"""
import csv
from collections import defaultdict
from pathlib import Path
from statistics import median

ROOT = Path(__file__).resolve().parent


def data(file):
    with (ROOT / file).open(encoding="utf-8", newline="") as source:
        for row in csv.DictReader(source):
            yield (int(row["pair"]), int(row["retry"])), row


def verify(stages, part):
    frame = part["frame"]
    number = {"1": 0, "4": 1, "5": 2}[frame]
    changed = [int(s["us"]) for s in stages if s["stage"] == "C"][number]
    selected = {s["stage"]: s for s in stages if s["frame"] == frame}
    e, k, d, shown = [int(selected[label]["us"]) for label in "EKDS"]
    arrived = int(selected["D"]["first_packet_us"])
    took = int(selected["D"]["decode_us"])
    lengths = [e - changed, k - e, arrived - k, d - arrived - took, took, shown - d, shown - changed]
    columns = "capture_to_start_us start_to_send_us send_to_first_us assembly_us decode_us submit_us capture_to_submit_us"
    assert lengths == [int(part[column]) for column in columns.split()]
    assert selected["K"]["bytes"] == part["payload"]
    assert sum(s["bytes"] == "0" for s in stages) == int(part["empty"])
    assert int(part["delivered"]) == int(part["sent"]) == 6
    assert int(part["video_bytes"]) == 994 and int(part["bad"]) == int(part["expired"]) == 0


def main():
    stages = defaultdict(list)
    for key, row in data("stages.csv"):
        stages[key].append(row)
    order = [tuple(map(int, line.split())) for line in (ROOT / "order.txt").read_text().splitlines()]
    assert list(stages) == order
    parts = {}
    for key, row in data("parts.csv"):
        verify(stages[key], row)
        parts[(*key, int(row["frame"]))] = row
    assert len(parts) == 120 and len(stages) == 40
    for frame in (1, 4, 5):
        groups = [[parts[i, flag, frame] for i in range(1, 21)] for flag in (0, 1)]
        for field in ("capture_to_start_us", "capture_to_submit_us", "source_to_pixel_us"):
            a, b = [[int(r[field]) for r in group] for group in groups]
            delta = [y - x for x, y in zip(a, b)]
            print(frame, field, median(a), "→", median(b), "配对差中位数", median(delta), "提前", sum(t < 0 for t in delta))


if __name__ == "__main__":
    main()
