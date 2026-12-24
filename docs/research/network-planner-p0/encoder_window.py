"""Bound operation 16 for the 72-operation callback schedule, given six encoder jobs.

The logged mean is floored in milliseconds. Each other job must fit inside its
pickup-to-screen interval less one relay delay, allowing for truncation.
An unreported empty encoder result invalidates the six-job assumption.
Usage: encoder_window.py OUTPUT.csv ORIGINAL.log [TRACED.log ...]
"""
import csv
import re
import sys
from pathlib import Path


def window(path):
    log = path.read_text(encoding="utf-8")
    stats = re.findall(r"发送 帧 (\d+) .*? 编码 (\d+) ms（其中准备画面 (\d+)", log)
    samples = [list(map(int, line[7:].split(",")[:-1]))
               for line in log.splitlines() if line.startswith("sample=")]
    if ([x[0] for x in samples] != list(range(1, 73)) or len(stats) < 6
            or [int(x[0]) for x in stats[:5]] != [0, 4, 0, 6, 6]):
        raise ValueError(f"unexpected schedule in {path}")
    n, mean, conversion = map(int, stats[5])
    if n not in (5, 6):
        raise ValueError(f"unexpected report size in {path}")

    def bound(op):
        # Column 5 is the interval from the capture callback to the decoded image.
        others = sum(x[5] + 1 - 20_000 for x in samples[12:12+n] if x[0] != op)
        return (max(0, n * mean * 1000 - others),
                min(n * (mean + 1) * 1000, samples[op-1][5] + 1 - 20_000))

    lower, upper = bound(16)
    row = dict(n=n, series=path.parent.name, run=path.stem, avg_ms=mean,
               convert_ms=conversion, lo_us=lower, hi_us=upper,
               post_us=samples[15][5], total_us=samples[15][6])
    tasks = [int(x) for x in re.findall(r"point=\d+,encode_start,(\d+),", log)]
    if tasks:
        ids = {int(op): int(f) for op, f in re.findall(r"mapping=(\d+),(\d+)", log)}
        if tasks != list(range(5, 77)) or [ids[i] for i in range(13, 19)] != tasks[12:18]:
            raise ValueError(f"cannot pair encoder jobs in {path}")

        def points(stage):
            return {int(f): int(t) for t, f in re.findall(rf"point=(\d+),{stage},(\d+),", log)}

        start, ends, returned = map(points, ("encode_start", "encode_end", "encoded_rx"))
        data = [ends[k] - start[k] for k in range(17, 17 + n)]
        row.update(tasks=len(tasks), sum_trace_us=sum(data), encode_16_us=data[3],
                   first_rx_us=returned[17], last_rx_us=returned[16+n], next_rx_us=returned[17+n])
        # The markers bracket a slightly larger interval than the internal timer.
        for i, value in enumerate(data, 13):
            lo, hi = bound(i)
            if not lo - 100 <= value <= hi + 100:
                raise ValueError(f"outside the estimated interval in {path}, op {i}")
    return row


if __name__ == "__main__":
    rows = [window(Path(f)) for f in sys.argv[2:]]
    if not rows or rows[0]["n"] != 6:
        raise ValueError("expected the original six-frame window first")
    with open(sys.argv[1], "w", newline="") as f:
        writer = csv.DictWriter(f, dict.fromkeys(k for row in rows for k in row), lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    print(rows[0], len(rows) - 1, "checked")
