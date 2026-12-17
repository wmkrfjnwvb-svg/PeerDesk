"""复核同场的编码调用、八张表的摘要以及主机派工结果。"""
import csv
from collections import Counter
from pathlib import Path
from statistics import median

ROOT = Path(__file__).resolve().parent


def load(name):
    with (ROOT / f"{name}.csv").open(encoding="utf-8", newline="") as src:
        return list(csv.DictReader(src))


def summary(name):
    [item] = load(name)
    item.pop("wall_ms")
    return item


def timeline():
    before, rejected, current = [summary(key) for key in ("base", "first", "local")]
    assert before == current
    assert before["world_hash"] == rejected["world_hash"] == "f359122615778b69"
    entries = load("timeline")
    hashes = load("tables")
    all_tables = {}
    for name in ("base", "first", "local"):
        attempts = [r for r in entries if r["version"] == name]
        assert len(attempts) == 180
        all_tables[name] = {r["name"]: r["sha256"] for r in hashes if r["version"] == name}
        print(name, "准入", sum(r["gate"] == "start" for r in attempts), "编码器返回", Counter(r["worker"] for r in attempts if r["worker"]))
        first = next(r for r in attempts if r["frame_id"] == "5" and r["worker"] == "encoded")
        print("第 5 帧派工与完成", first["at_us"], first["encoded_us"])
    assert len(all_tables["base"]) == 8 and all_tables["base"] == all_tables["local"]
    assert all_tables["first"] != all_tables["base"]
    old, new = [[r for r in entries if r["version"] == key] for key in ("base", "local")]
    changes = [(a, b) for a, b in zip(old, new) if a["worker"] != b["worker"]]
    assert len(changes) == 34
    for a, b in changes:
        assert a["at_us"] == b["at_us"] and a["pending"] == b["pending"] == "false"
        assert a["worker"] == "wait" and not b["worker"]
    print("八张表一致，指纹", current["fingerprint"], "首次就地结算", changes[0][0]["at_us"])


def sessions():
    records = load("loopback")
    assert len(records) == 72
    for local in ("0", "1"):
        group = [r for r in records if r["local"] == local]
        assert len(group) == 36
        for row in group:
            assert row["video_bytes"] == "994" and row["sent"] == row["delivered"] == "6"
            assert row["bad"] == row["expired"] == "0"
        metrics = []
        for frame in ("1", "4", "5"):
            rows = [r for r in group if r["frame"] == frame]
            assert sorted(int(r["pair"]) for r in rows) == list(range(1, 13))
            metrics.append(median(int(r["source_to_pixel_us"]) for r in rows))
        empty = sum(int(r["empty"]) for r in group if r["frame"] == "1")
        print("就地结算", local, "空回调", empty, "首幅、变白、变黑中位数 µs", metrics)


if __name__ == "__main__":
    timeline()
    sessions()
