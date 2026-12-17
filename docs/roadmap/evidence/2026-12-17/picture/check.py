"""仅凭归档还原游戏画面输出的首个分歧和开销。"""

import csv
import gzip
import hashlib
import math
from pathlib import Path

HERE = Path(__file__).resolve().parent


def rows(folder, name):
    path = HERE / folder
    raw = gzip.decompress((path / f"{name}.csv.gz").read_bytes())
    expected = (path / "tables.sha256").read_text().splitlines()
    assert f"{hashlib.sha256(raw).hexdigest()}  {name}.csv" in expected
    return list(csv.DictReader(raw.decode().splitlines()))


def describe(label):
    with (HERE / label / "result.csv").open() as file:
        (result,) = csv.DictReader(file)
    frames = rows(label, "frames")
    shown = [f for f in frames if f["shown_us"] != "NA"]
    assert len(frames) == int(result["frames"])
    assert all(f["fps_cap"] == "144" for f in frames)
    ages = sorted(int(f["shown_us"]) - int(f["captured_us"]) for f in shown)
    second = [f for f in frames if int(f["captured_us"]) >= 3_000_000]
    payload = sum(int(f["payload_bytes"]) for f in second)
    budget = sum(int(f["budget_bytes"]) for f in second)
    p95 = ages[math.ceil(len(ages) * 0.95) - 1]
    print(label, "发布", len(frames), "实显", len(shown),
          "发送 B", result["sent_bytes"], "变化到显示 P95 ms", result["picture_latency_p95_ms"],
          "采集到显示 P95 µs", p95, "后半程原片/预算 B", payload, budget)
    return frames, rows(label, "opportunities")


def first_difference(left, right):
    return next(i for i, (a, b) in enumerate(zip(left, right)) if a != b)


def main():
    a, ao = describe("previous")
    b, bo = describe("phase")
    c, co = describe("guarded")
    assert (a, ao) == (c, co)
    assert (HERE / "previous/tables.sha256").read_bytes() == (HERE / "guarded/tables.sha256").read_bytes()
    assert len(ao) == len(bo) == 1440
    k = first_difference(ao, bo)
    assert ao[k]["at_us"] == bo[k]["at_us"] == "1137318"
    assert (ao[k]["decision"], bo[k]["decision"]) == ("cadence", "start")
    assert {key for key in ao[k] if ao[k][key] != bo[k][key]} == {"decision", "due"}
    i = first_difference(a, b)
    assert a[i]["frame_id"] == b[i]["frame_id"] == "92"
    for f in a[i - 2:i]:
        print("帧", f["frame_id"], "占用 µs", int(f["encoded_us"]) - int(f["captured_us"]),
              "原片和预算 B", f["payload_bytes"], f["budget_bytes"])
    print("首次分歧 µs", ao[k]["at_us"], "开编 µs", a[i]["captured_us"], b[i]["captured_us"])


if __name__ == "__main__":
    main()
