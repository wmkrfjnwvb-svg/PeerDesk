"""离线核对原始读数。时延来自这组回环样本，不为后续测试设定时限。"""
import csv
from pathlib import Path
from statistics import median

HERE = Path(__file__).resolve().parent


def rows(name):
    with (HERE / name).open(encoding="utf-8", newline="") as source:
        return list(csv.DictReader(source))


def check_colors():
    colors = rows("colors.csv")
    assert len(colors) == 36
    for run in range(1, 4):
        batch = [row for row in colors if int(row["run"]) == run]
        assert [int(row["color"], 16) for row in batch] == list(range(0x123450, 0x12345C))
        prev = int(batch[0]["prior"])
        for row in batch:
            assert int(row["prior"]) == int(row["before"]) == prev
            assert int(row["paired"]) > prev
            prev = int(row["paired"])
    print(f"X11 首次看到新颜色共 {len(colors)} 次，取帧前仍为旧号，随帧取号均已更新")


def check_loopback():
    records = rows("quic.csv")
    assert len(records) == 16
    for run in range(1, 5):
        group = [r for r in records if int(r["run"]) == run]
        order = ["true", "false"] if run % 2 == 0 else ["false", "true"]
        assert [(r["pulse"], r["paired"]) for r in group] == [
            (pulse, mode) for pulse in ("true", "false") for mode in order
        ]
    for pulse in ("true", "false"):
        for mode in ("false", "true"):
            batch = [r for r in records if (r["pulse"], r["paired"]) == (pulse, mode)]
            delays = []
            for row in batch:
                values = list(map(int, row["pixels"].split("|")))
                assert len(values) == int(row["delivered"]) == int(row["sent"])
                assert int(row["expired"]) == int(row["bad"]) == 0
                assert values[0] < 40 and (values[-1] < 40 if pulse == "true" else values[-1] > 215)
                seen = any(pixel > 215 for pixel in values)
                assert seen == (row["shown_us"] != "NA") == (pulse == "false" or mode == "true")
                if seen:
                    delays.append(int(row["shown_us"]))
            elapsed = f"{median(delays):g} µs" if delays else "无样本"
            sizes = sorted({int(r["video_bytes"]) for r in batch})
            name = ("单拍" if pulse == "true" else "持续") + (" 随帧" if mode == "true" else " 预读")
            print(f"{name}  白色到达 {len(delays)}/4  时延中位数 {elapsed}  视频字节 {sizes}")


if __name__ == "__main__":
    check_colors()
    check_loopback()
