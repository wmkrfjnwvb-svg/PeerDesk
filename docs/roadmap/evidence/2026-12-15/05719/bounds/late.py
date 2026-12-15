"""只读复算 ms-05729 种子 4。线路真值给出事后的最早到达时刻，不用于在线仲裁。"""

import csv
import sys
from pathlib import Path
from types import SimpleNamespace

from exchange_draws import draws, waits
from measure import HERE, read, require
from score import equal, load

AT = 23_433_099
KEY = "1e6802d059e9f2e4"


def longest(folder):
    frames = read(folder / "frames.csv")
    return waits(SimpleNamespace(folder=folder, frames=frames))[-1]


def compare(root):
    old, new = (root / ("burst-" + name) for name in ("final-band", "cadence"))
    before, after = (read(folder / "feedback.csv") for folder in (old, new))
    first = next((a, b) for a, b in zip(before, after) if a != b)
    for r, t in zip(first, ("18720000", "18704986"), strict=True):
        require(
            (r["seq"], r["generated_us"], r["processed_us"], r["nacks"])
            == ("591", t, "NA", "240:65535"),
            "首份差异不是丢失的整帧请求",
        )
    for folder, offset, role in ((old, 4009, "original"), (new, 4068, "rtx")):
        packets = list(draws(folder))
        require(
            sum(1 if p[-1] else 2 for p in packets if p[0] < AT) == offset,
            "切窗抽签位置不同",
        )
        require(
            any(p[1] == "1255" and p[3:] == (23, 200, True) for p in packets),
            "第 1255 包丢失原因变化",
        )
        require(
            any(
                r["seq"] == "1255" and r["kind"] == role
                for r in read(folder / "pacing.csv")
            ),
            "第 1255 包类型变化",
        )
    require(
        longest(old) == (357795, 13266534, 199) and longest(new) == (589983, AT, 312),
        "最长等待不同",
    )
    for label, wait in (("burst-old", "357.8"), ("burst-new", "387.5")):
        rows = load(root / f"{label}.csv")
        equal(load(HERE / f"{label}.csv"), rows)
        require(rows[KEY]["max_wait_ms"] == wait, "交换后的最长等待不同")
    return new


def schedule(folder):
    with (folder / "network.csv").open(encoding="utf-8", newline="") as f:
        records = list(csv.DictReader(f))
    (expiry,) = [
        r
        for r in records
        if r["function"] == "receiver.feedback_poll"
        and r["detail"].startswith("expired=[309]")
    ]
    limit = int(expiry["at_us"])
    require(limit == 23_780_000, "接收端过期时刻不同")
    data = {
        r["function"]: dict(pair.split("=") for pair in r["detail"].split())
        for r in records
        if r["media_seq"] == "1479"
        and r["function"] in ("sim.link", "sim.queue", "sim.schedule")
    }
    link, queue, timing = (
        data[key] for key in ("sim.link", "sim.queue", "sim.schedule")
    )
    require(link["from"] == "0" and link["to"] == "1", "补片方向错误")
    sent = [r for r in read(folder / "pacing.csv") if r["frame"] == "309"]
    require(
        [r["seq"] for r in sent] == ["1469", "1470", "1471", "1472", "1473", "1479"],
        "首发、校验或补发顺序不同",
    )
    arrived = {r["seq"]: int(r["arrived_us"]) for r in read(folder / "arrivals.csv")}
    require(
        [(r["seq"], arrived[r["seq"]]) for r in sent if r["seq"] in arrived]
        == [("1470", 23529720), ("1479", 23811771)],
        "到达证据不同",
    )
    packet = sent[-1]
    start = int(packet["at_us"])
    tx = int(link["bytes"]) * 8_000_000 // int(link["rate_bps"][5:-1])
    earliest = start + tx + int(link["delay_us"])
    actual = earliest + int(queue["wait_us"]) + int(timing["jitter_us"])
    require(
        actual == arrived["1479"]
        and earliest - limit == 1867
        and actual - limit == 31771,
        "理想或实收余量不同",
    )
    require(
        any(
            r["at_us"] == "23811771"
            and r["event"] == "receive"
            and r["seq"] == "1479"
            and "stale=1" in r["detail"]
            for r in read(folder / "debug.csv")
        ),
        "补片未被标为过期",
    )
    print(
        "第 309 帧第三次补发，空队列零抖动仍迟到、实际迟到 µs",
        earliest - limit,
        actual - limit,
    )


if __name__ == "__main__":
    schedule(compare(Path(sys.argv[1])))
