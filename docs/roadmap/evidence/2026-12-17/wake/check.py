"""复核同一批源画面下的两种采集时钟。绝不跨输入计算升级得分。"""
from collections import Counter
import csv
import gzip
import hashlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
PERIOD = 1_000_000 // 360
COUNT = 2160


def rows(path):
    opener = gzip.open if path.suffix == ".gz" else open
    with opener(path, "rt", encoding="utf8", newline="") as f:
        return list(csv.DictReader(f))


def evidence(name):
    first, final = [r for r in rows(HERE / "tables.csv") if r["model"] == name]
    assert first["stage"] == "first" and final["stage"] == "cleaned-session"
    keys = "encoder frames pacing arrivals feedback measures opportunities features freshness".split()
    assert all(first[k] == final[k] for k in keys + ["world"])
    summary, = rows(HERE / f"{name}.csv")
    assert summary["world_hash"] == final["world"] and not summary["error"]
    if name == "original":
        saved = rows(HERE.parent / "cpu/tables.csv")[0]
        assert all(saved[k] == final[k] for k in keys + ["world"])
        base, = rows(HERE.parent / "cpu/base.csv")
        assert all(summary[k] == x for k, x in base.items() if k != "wall_ms")

    def table(key):
        file = HERE / f"{name}-{key}.csv.gz"
        assert hashlib.sha256(gzip.decompress(file.read_bytes())).hexdigest() == final[key]
        return rows(file)

    return summary, table("frames"), table("opportunities")


def capture(name):
    summary, frames, attempts = evidence(name)
    times = [int(row["at_us"]) for row in attempts]
    assert times == sorted(set(times)) and times[-1] < PERIOD * COUNT
    assert [t for t in times if t % PERIOD == 0] == [i * PERIOD for i in range(COUNT)]
    extras = [row for row in attempts if int(row["at_us"]) % PERIOD]
    for row in extras:
        assert row["source_changed"] == row["encoding"] == "false"
        assert row["pending_change"] == "true"
    if name == "changed":
        assert [r["at_us"] for r in extras] == [f["encoded_us"] for f in frames]
    else:
        assert not extras
    starts = [int(r["at_us"]) for r in attempts if r["decision"] == "start"]
    assert starts[:-1] == [int(f["captured_us"]) for f in frames]
    assert all(int(row["encoded_us"]) <= t for row, t in zip(frames, starts[1:], strict=True))
    assert len(frames) == int(summary["frames"]) == sum(f["shown_us"] != "NA" for f in frames)
    assert all(int(f["encoded_us"]) <= int(f["shown_us"]) for f in frames)
    print(name, "采集总次数、额外采集及结果、开编、实显",
          len(times), len(extras), Counter(r["decision"] for r in extras), len(starts), len(frames))
    for floor in (0, 3_000_000):
        part = [f for f in frames if floor <= int(f["captured_us"]) < floor + 3_000_000]
        payload, budget = (sum(int(f[k]) for f in part) for k in ("payload_bytes", "budget_bytes"))
        print(floor, "发布数、原片字节、份额、超支", len(part), payload, budget, f"{payload/budget-1:.2%}")
    return frames


def interval_cost(frames):
    # 本片段的速率不变。重算开编间隔只检查降档依据，不修改原始预算和超额。
    current = frames[244:247]
    steps = [int(r["captured_us"])-int(prev["captured_us"])
             for prev, r in zip(frames[243:246], current, strict=True)]
    assert steps == [5215, 3591, 10136]
    assert all(r["rate_bps"] == "16784640" for r in current)
    amounts = [sum(int(r[k]) for r in current) for k in ("payload_bytes", "budget_bytes")]
    assert amounts == [68086, 31511]
    size, budget = amounts
    observed = sum(dt * int(r["rate_bps"]) for dt, r in zip(steps, current, strict=True)) / 8_000_000
    print("第 245–247 帧，实际采集间隔与报价间隔 µs", sum(steps),
          sum(int(r["interval_us"]) for r in current), "对应倍率", round(size/observed, 3),
          round(size/budget, 3))


def elapsed_trial(base):
    trial, = rows(HERE / "elapsed.csv")
    current, = rows(HERE / "changed.csv")
    assert trial["world_hash"] == current["world_hash"]
    frames = rows(HERE / "elapsed-frames.csv.gz")
    first = next(i for i, (r, s) in enumerate(zip(base, frames))
                 if r["captured_us"] != s["captured_us"])
    assert first == 256 and frames[247]["fps_cap"] == "360"
    for row in (base[first], frames[first]):
        start = int(row["captured_us"])
        print("第 257 帧采集、最近源拍、源画面年龄、显示 µs",
              start, start // PERIOD, start % PERIOD, row["shown_us"])
    for data in (base, frames):
        last = [f for f in data if int(f["captured_us"]) >= 3_000_000]
        payload, budget = (sum(int(f[k]) for f in last) for k in ("payload_bytes", "budget_bytes"))
        print("后半程原片、份额、超支", payload, budget, f"{payload/budget-1:.2%}")
    print("实显、发送、画面变化到显示 P50")
    for r in (current, trial):
        print(r["frames"], r["sent_bytes"], r["picture_latency_p50_ms"])


def main():
    before = (HERE.parent / "adaptive/game.world").read_bytes()
    after = (HERE / "game.world").read_bytes()
    assert before.replace(b"rng_layout ", b"completion_wake 1\nrng_layout ") == after
    a, b = (rows(HERE / f"{name}-events.csv") for name in ("original", "changed"))
    assert len(a) == len(b) == 52 and a[:-1] == b[:-1]
    assert a[-1]["function"] == b[-1]["function"] == "flight.expiry"
    assert (a[-1]["at_us"], b[-1]["at_us"]) == ("5554", "5257")
    old, new = map(capture, ("original", "changed"))
    assert old[:3] == new[:3]
    assert (old[3]["captured_us"], new[3]["captured_us"]) == ("69425", new[2]["encoded_us"])
    assert all(row["fps_cap"] == "360" for row in old)
    assert [r["fps_cap"] for r in new] == ["360"] * 247 + ["240"] * 585
    for frame in new[244:247]:
        assert frame["qp"] == "30" and int(frame["payload_bytes"]) > 2 * int(frame["budget_bytes"])
    interval_cost(new)
    elapsed_trial(new)
    print("首次不同采集，第 4 帧", old[3]["captured_us"], new[3]["captured_us"])


if __name__ == "__main__":
    main()
