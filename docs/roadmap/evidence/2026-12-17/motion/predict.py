"""按开编当时已经发布的记录复核供给，另与下一段实际开编周期比较。"""
import math
import re
import csv
import gzip
import runpy
from pathlib import Path
from statistics import mean

HERE = Path(__file__).resolve().parent
forecast = runpy.run_path(str(HERE.parent / "forecast/check.py"))
frames = forecast["rows"](HERE / "confirmed-frames.csv.gz")
encodes = forecast["codes"]("base")
clocks = runpy.run_path(str(HERE / "supply.py"))["archived"]()
clock = clocks["115b589e9ab387be"]
IDLE = forecast["IDLE_US"]


def basis(frame, codes):
    code = codes[frame["frame_id"]]
    if (frame["key"] == "false" and frame["rate_evidence"] != "stale"
            and frame["qp"] == code["cap"] != "NA" and code["kind"] == "Change"
            and int(frame["budget_bytes"]) and int(frame["rate_bps"])):
        return frame["width"], frame["height"], frame["qp"]
    return None


def expected(now, past, codes, slots):
    if not past:
        return None
    known = basis(past[-1], codes)
    if not known:
        return None
    window = []
    # 上一个成功发布的任务只提供最后一个周期的终点。
    for row in reversed(past[:-1]):
        index = int(row["frame_id"]) - 1
        cost = slots[index]
        assert cost["start"] == int(row["captured_us"])
        if now - cost["start"] >= IDLE or basis(row, codes) != known:
            break
        window.append(cost)
    if len(window) < 3:
        return None
    return (len(window), *(sum(c[k] for c in window) for k in ("busy", "next_tick", "gate")))


def review(controls):
    valid = []
    for i, row in enumerate(controls):
        assert int(row["frame"]) == i + 1
        now = int(row["at_us"])
        recorded = tuple(int(row[k]) for k in ("cycles", "occupied", "next", "gate")) if row["cycles"] else None
        baseline = expected(now, frames[:i], encodes, clock)
        assert recorded == baseline, (i + 1, now, recorded, baseline)
        if recorded:
            valid.append((i, now, recorded))
    return valid


def prediction(valid):
    differences = []
    for i, start, prior in valid:
        if start < 3_000_000 or start + IDLE > 5_998_320:
            continue
        cycles, busy, source, admission = prior
        upcoming = [s for s in clock[i:] if "step" in s and s["start"] + s["step"] <= start + IDLE]
        actual = 1_000_000 * len(upcoming) / sum(s["step"] for s in upcoming)
        candidates = (1_000_000 * cycles / busy, 850_000 * cycles / busy,
                      1_000_000 * cycles / (busy + source + admission))
        differences.append([abs(c - actual) for c in candidates])
    return len(differences), tuple(round(mean(d), 3) for d in zip(*differences))


def verify(tag):
    controls = forecast["rows"](HERE / f"{tag}-capacity.csv.gz")
    assert len(controls) == len(frames) + 1 == 713
    assert all(a["captured_us"] == b["at_us"] for a, b in zip(frames, controls))
    assert controls[-1]["at_us"] == "5995543"
    with (HERE / f"{tag}-tables.csv").open(encoding="utf8") as f:
        hashes = list(csv.DictReader(f))
    assert len(hashes) == 8 and all(r["confirmed"] == r[tag] for r in hashes)
    before, after = (next(csv.DictReader((HERE / f).open(encoding="utf8")))
                     for f in ("confirmed.csv", f"{tag}-metrics.csv"))
    assert before["world_hash"] == after["world_hash"] == "115b589e9ab387be"
    assert before["fingerprint"] == after["fingerprint"]
    valid = review(controls)
    assert valid[0] == (64, 772006, (3, 31472, 1852, 33324))
    print(tag, "开编、具备供给记录、未来半秒开编估计偏差", len(controls), len(valid), prediction(valid))
    return controls


def primary():
    with gzip.open(HERE.parent / 'forecast/prediction-control.csv.gz', 'rt') as src:
        old = list(csv.DictReader(src))
    prices = [m[1] if (m := re.search(r'affordable_fps: (\d+)', r['detail'])) else "" for r in old]
    end, = forecast["rows"](HERE / "confirmed-freshness.csv.gz")
    return horizons(frames, encodes, clock, prices, int(end["end_us"]))


def horizons(trace, codes, slots, prices, end):
    for i, current in enumerate(trace):
        t = int(current["captured_us"])
        if t + IDLE > end:
            break
        if not prices[i]:
            continue
        span = expected(t, trace[:i], codes, slots)
        assert span
        count, *_ = span
        recent = trace[i-count:i]
        limit = int(current["rate_bps"])
        if current["rate_evidence"] == "stale" or not limit:
            continue
        def cost(rows):
            return sum(int(x["payload_bytes"]) for x in rows)
        predicted = limit * count // (8 * cost(recent))
        shifted = limit * count // (8 * cost(trace[i-1-count:i-1]))
        # 当期和后续帧到这里才结算。后续预算由未来可用净速率的平均值决定。
        future = [r for r in trace[i:] if int(r["captured_us"]) < t + IDLE]
        actual = sum(int(r["rate_bps"]) for r in future) / (8 * cost(future))
        yield i+1, t, int(prices[i]), shifted, predicted, actual


def errors(points):
    values = []
    for pos in (2,3,4):
        delta = sorted(abs(v[pos] - v[-1]) for v in points)
        quantiles = [delta[math.ceil(len(delta) * p) - 1] for p in (.95, .99, 1)]
        values.append(tuple(round(x, 3) for x in (mean(delta), *quantiles)))
    return len(points), values



def check_cost(controls):
    invoices = forecast["rows"](HERE / "confirmed-motion.csv.gz")
    quoted = {int(r["frame_id"]) for r in invoices}
    assert {int(r["frame"]) for r in controls if r["affordable"]} == quoted
    assert controls[-1]["affordable"] == "Some(85)" and not invoices[-1]["publish_us"]
    priced = 0
    for i, r in enumerate(controls):
        if not r["cycles"]:
            assert not r["payload"] and not r["affordable"]
            continue
        count = int(r["cycles"])
        total = sum(int(f["payload_bytes"]) for f in frames[i-count:i])
        assert int(r["payload"]) == total
        if i+1 in quoted and i < len(frames):
            expected_fps = int(frames[i]["rate_bps"]) * count // (8 * total)
            assert r["affordable"] == f"Some({expected_fps})"
            priced += 1
    print("半秒费用有完整发布记录的报价", priced)
    assert priced == 621


def neighbor(hz):
    folder = HERE / f"lan-fast-1440p{hz}-s1"
    trace = forecast["rows"](folder / "confirmed-frames.csv.gz")
    detail = forecast["rows"](folder / "rates.csv.gz")
    fees = forecast["rows"](folder / "confirmed-motion.csv.gz")
    end, = forecast["rows"](folder / "confirmed-freshness.csv.gz")
    with (folder / "confirmed.csv").open(encoding="utf8") as source:
        run, = csv.DictReader(source)
    slots = clocks[run["world_hash"]]
    assert len(slots) == len(trace) == len(detail)
    assert all(r["frame_id"] == f["frame_id"] and r["at_us"] == f["captured_us"]
               for r, f in zip(detail, trace))
    assert [(r["frame_id"], r["at_us"]) for r in detail if r["affordable_fps"]] == [
        (f["frame_id"], f["quote_us"]) for f in fees]
    points = list(horizons(trace, {r["frame_id"]: r for r in detail}, slots,
                           [r["affordable_fps"] for r in detail], int(end["end_us"])))
    print(hz, "历史报价和完整窗口", len(fees), errors(points))
    return errors(points)


if __name__ == "__main__":
    verify("clock")
    check_cost(verify("next"))
    horizon = list(primary())
    assert horizon[0][:5] == (69, 813661, 77, 37, 76)
    assert errors(horizon) == (563, [
        (3.781, 8.756, 11.628, 14.877),
        (3.216, 17.205, 40.176, 50.142),
        (1.649, 2.834, 9.176, 11.142),
    ])
    late = [v for v in horizon if v[1] >= 3_000_000]
    assert errors(late) == (307, [
        (3.684, 8.749, 10.032, 14.877),
        (1.357, 2.674, 2.835, 3.0),
        (1.354, 2.674, 2.835, 3.0),
    ])
    print("可负担帧率的绝对偏差，与后半程单列", errors(horizon), errors(late))
    assert neighbor(240) == (500, [
        (4.399, 10.914, 13.38, 14.95),
        (2.718, 18.437, 37.072, 43.359),
        (1.579, 4.213, 12.103, 13.359),
    ])
    assert neighbor(144) == (67, [
        (6.077, 10.568, 10.785, 10.785),
        (1.488, 3.266, 22.334, 22.334),
        (1.22, 3.266, 4.334, 4.334),
    ])
