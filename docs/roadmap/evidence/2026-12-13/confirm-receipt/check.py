"""仅复盘三个固定的单会话世界。用双向逐包号与独立 batch 计数闭合后才判断丢失。"""

import csv
import gzip
from pathlib import Path

ROOT = Path(__file__).resolve().parent


def read(name):
    path = ROOT / name
    opener = gzip.open if name.endswith(".gz") else open
    with opener(path, "rt", encoding="utf-8", newline="") as stream:
        return list(csv.DictReader(stream))


def indexed(rows):
    index = {int(row["seq"]): row for row in rows}
    assert len(index) == len(rows)
    return index


def evidence(batch, side):
    key = batch["world_hash"] + "-" + side + "-"
    phase = (ROOT / (key + "phases.txt")).read_text(encoding="utf-8")
    assert batch["fingerprint"] in phase
    assert batch["rng_layout"] == "1" and int(batch["net_queue_dropped"]) == 0

    def load(name):
        return read(key + name + ".csv.gz")

    pacing = indexed(load("pacing"))
    arrivals = indexed(load("arrivals"))
    reports = load("feedback")
    assert set(pacing) == set(range(len(pacing)))
    assert set(indexed(reports)) == set(range(len(reports)))
    assert arrivals.keys() <= pacing.keys()
    assert sum(int(row["wire_bytes"]) for row in pacing.values()) == int(batch["sent_bytes"])
    forward = len(pacing) - len(arrivals)
    reverse = sum(row["processed_us"] == "NA" for row in reports)
    assert forward + reverse == int(batch["net_lost"])
    chains = [row for row in reports if row["reason"] == "chain"]
    for row in chains:
        i = int(row["seq"])
        first = reports[i - 1]
        assert first["reason"] == "settled" and first["floor"] == row["floor"]
        assert first["delivered"] == row["delivered"]
        assert row["wire_bytes"] == "40" and row["recv_Bps"] == "0"
        assert not (row["arrivals"] or row["progress"] or row["nacks"])
    print(key, "正向丢", forward, "反向丢", reverse, "回报包数", len(reports),
          "回报字节", sum(int(row["wire_bytes"]) for row in reports),
          "再确认", [row["seq"] for row in chains])
    return reports, load("opportunities"), load("frames"), pacing, arrivals


def count_before(reports):
    quiet, missing, requested = 0, 0, []
    for prev, row, nxt in zip(reports, reports[1:], reports[2:]):
        gap = int(nxt["generated_us"]) - int(row["generated_us"])
        if row["reason"] != "settled" or gap <= 20_000 or not int(row["delivered"]) & 1:
            continue
        quiet += 1
        missing += row["processed_us"] == "NA"
        head = int(prev["floor"]) + 1
        holes = [int(p.split(":")[0]) for p in prev["nacks"].split("|") if p]
        if prev["reason"] == "missing" and head in holes and int(row["floor"]) > head:
            if int(row["delivered"]) & 2:
                requested.append(int(row["seq"]))
    assert (quiet, missing, requested) == (202, 25, [176, 491, 535, 555, 628])


def compare_motion(old, new):
    # 同一世界按变化时刻匹配独立显示的采集图。不能据此判断用户输入已丢失。
    def changes(stream):
        return [row["at_us"] for row in stream[1] if row["source_changed"] == "true"]

    assert changes(old) == changes(new)
    times = {t for t in changes(old) if int(t) >= 7_999_920}

    def shown(stream):
        return {r["captured_us"]: int(r["shown_us"]) for r in stream[2]
                if r["captured_us"] in times and r["shown_us"] != "NA"}

    a, b = shown(old), shown(new)
    delta = [b[t] - a[t] for t in a.keys() & b.keys()]
    assert (len(a), len(b), len(delta)) == (322, 328, 278)
    assert (sum(d > 0 for d in delta), max(delta)) == (147, 98_262)
    assert old[0][:177] == new[0][:177]
    assert old[0][176]["processed_us"] == "NA"
    assert new[0][177]["processed_us"] == "7625243"


def compare_network(old, new):
    # 额外反向包生成后，两份反馈尚未抵达。先核对正向发包，再看抵达差别。
    assert old[0][:132] == new[0][:132]
    ack, extra = new[0][131:133]
    assert extra["reason"] == "chain" and extra["generated_us"] == "6960000"
    for seq in (376, 377):
        assert old[3][seq] == new[3][seq]
        sent = int(new[3][seq]["at_us"])
        assert int(extra["generated_us"]) < sent < min(int(ack["processed_us"]), int(extra["processed_us"]))
    assert old[4][376]["arrived_us"] == "6993750"
    assert new[4][376]["arrived_us"] == "6993891"
    assert old[4][377]["arrived_us"] == "6995085" and 377 not in new[4]


if __name__ == "__main__":
    before = {r["world_hash"]: r for r in read("before.csv")}
    after = {r["world_hash"]: r for r in read("ms.csv")}
    assert before.keys() == after.keys() and len(before) == 3
    for world in before:
        old_trace = evidence(before[world], "before")
        new_trace = evidence(after[world], "after")
        if world == "4470478e18e2e176":
            count_before(old_trace[0])
            compare_motion(old_trace, new_trace)
        elif world == "31dbc47f8f2e8a24":
            compare_network(old_trace, new_trace)
