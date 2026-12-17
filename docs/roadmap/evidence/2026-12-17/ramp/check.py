"""核对两份日志中的逐帧码流和响应时点。默认读取已经配对的记录。"""
import csv
import gzip
import hashlib
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
HEADER = ("fps frame change service content_limit bytes packets key qp gray sha256 "
          "old_start old_end old_cpu old_budget new_start new_end new_cpu new_budget").split()


def read(path):
    data, frames = {}, {}
    for line in Path(path).read_text().splitlines():
        if line.startswith("payload,"):
            _, hz, idx, payload = line.split(",", 3)
            data[int(hz), int(idx) + 1] = bytes.fromhex(payload[1:-1].replace(",", " "))
        elif line.startswith("sample,") and "frame" not in line:
            (_, hz, frame, change, start, end, busy, cpu, fit, grant,
             length, count, key, qp, gray) = line.split(",")
            addr = int(hz), int(frame)
            assert addr not in frames and len(data[addr]) == int(length)
            digest = hashlib.sha256(data[addr]).hexdigest()
            frames[addr] = ([hz, frame, change, busy, fit, length, count, key, qp, gray, digest],
                            [start, end, cpu, grant])
    assert frames.keys() == data.keys()
    return data, frames


def compare(old, new):
    data, before = read(old)
    actual, after = read(new)
    assert data == actual and before.keys() == after.keys()
    for index in before:
        same, previous = before[index]
        now, current = after[index]
        assert same == now
        yield dict(zip(HEADER, same + previous + current, strict=True))


def check(rows, hz, count, restored):
    source = [r for r in rows if int(r["fps"]) == hz]
    assert len(source) == count
    earlier = []
    for idx, r in enumerate(source, 1):
        assert int(r["frame"]) == idx and int(r["content_limit"]) == hz
        assert (int(r["gray"]) > 128) == (idx % 2 == 1)
        assert len(bytes.fromhex(r["sha256"])) == 32
        assert int(r["packets"]) == 1 and int(r["bytes"]) > 0
        for version in ("old", "new"):
            start = int(r[version + "_start"])
            end = int(r[version + "_end"])
            assert start >= int(r["change"]) and end - start == int(r["service"])
        if idx >= restored:
            assert int(r["new_cpu"]) == hz and int(r["old_cpu"]) < hz
        else:
            assert r["old_cpu"] == r["new_cpu"]
        diff = int(r["old_end"]) - int(r["new_end"])
        assert diff >= 0
        if diff:
            earlier.append((idx, diff))
    assert earlier == [(count, 16_667 if hz == 30 else 16_668)]
    last = source[-1]
    duration = [int(last[k+"_end"]) - int(last["change"]) for k in ("old", "new")]
    print(hz, "fps", count, "帧", sum(int(r["bytes"]) for r in source),
          "B，最后一次变化至编码完成", duration, "µs")


def main():
    with gzip.open(HERE / "frames.csv.gz", "rt") as source:
        rows = list(csv.DictReader(source))
    with gzip.open(HERE / "switch.csv.gz", "rt") as source:
        switched = list(csv.DictReader(source))
    if len(sys.argv) > 1:
        args = sys.argv[1:]
        if args[0] == "--switch":
            assert switched == list(compare(*args[1:])), "与切换日志不符"
        else:
            assert rows == list(compare(*args)), "与原始日志不符"
    assert len(rows) == 758
    check(rows, 30, 307, 304)
    check(rows, 60, 451, 447)
    assert len(switched) == 207
    check(switched, 30, 207, 204)


if __name__ == "__main__":
    main()
