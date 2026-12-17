"""使用历史的开编记录按时间顺序重算报价。先预测，发布后才能观察开销。"""
import csv
import gzip
from pathlib import Path
import re
import runpy
from statistics import mean
from itertools import groupby

HERE = Path(__file__).resolve().parent
ARCHIVE = HERE.parent / "entropy"
IDLE_US = 500_000


def rows(path):
    with gzip.open(path, "rt", encoding="utf-8", newline="") as stream:
        return list(csv.DictReader(stream))


def codes(tag):
    with gzip.open(ARCHIVE / f"{tag}-encode.log.gz", "rt", encoding="utf-8") as stream:
        data = (dict(v.split("=", 1) for v in line.split() if "=" in v) for line in stream)
        return {r["frame_id"]: r for r in data if r.get("outcome") == "encoded"}


def lookup(prices, key, now):
    value = prices.get(key)
    return value[1] if value and now - value[0] < IDLE_US else None


def smooth(estimate, actual):
    if estimate is None:
        return actual
    step = (abs(actual - estimate) + 3) // 4
    return estimate + step if actual >= estimate else estimate - step


def playback(tag, integrated=False):
    frames = rows(ARCHIVE / f"{tag}-frames.csv.gz")
    details = codes(tag)
    controls = rows(HERE / f"{'prediction' if integrated else tag}-control.csv.gz")
    calls = {(r["at_us"], r["frame_id"]): r["detail"] for r in controls}
    return replay(frames, details, calls, integrated)


def replay(frames, details, calls=None, integrated=False):
    prices = {}
    previous = basis = None
    consecutive = []
    batch = None
    points = []
    for frame in frames:
        key = frame["frame_id"]
        request = calls[frame["captured_us"], key] if calls else None
        now = int(frame["captured_us"])
        fps = int(re.search(r"ceiling_fps: (\d+)", request).group(1)) if request else int(frame["fps"])
        ticks = ((now - previous) * fps + 500_000) // 1_000_000 if previous is not None else 0
        if request:
            raw = re.search(r"price: Some\(Price \{ bytes: (\d+),", request)
            assert (int(raw.group(1)) if raw else None) == batch, (key, batch, request)
        old = (batch + 2) // 3 if batch else None
        direct = lookup(prices, ticks, now)
        predicted = (direct or old) if old else None
        if integrated:
            stored = re.search(r"predicted_bytes: (?:Some\((\d+)\)|None)", request)
            assert stored
            reported = int(stored.group(1)) if stored.group(1) else None
            assert reported == predicted, (key, reported, predicted)

        # 到此为止，尚未读这一帧的大小、QP、尺寸或编码决定。
        size = int(frame["payload_bytes"])
        if predicted:
            points.append((now, size, old, predicted, direct is not None))
        code = details[key]
        if (frame["key"] != "false" or frame["rate_evidence"] == "stale"
                or code["cap"] == "NA" or frame["qp"] != code["cap"]
                or code["kind"] != "Change" or int(frame["budget_bytes"]) == 0):
            previous = basis = batch = None
            prices.clear()
            consecutive.clear()
            continue
        current = (frame["width"], frame["height"], frame["qp"])
        if basis != current or now - previous >= IDLE_US:
            prices.clear()
            consecutive.clear()
            batch = None
        elif ticks:
            prices[ticks] = (now, smooth(direct, size))
        previous, basis = now, current
        if size > int(frame["budget_bytes"]):
            consecutive.append(size)
            if len(consecutive) == 3:
                batch = sum(consecutive)
                consecutive.clear()
        else:
            consecutive.clear()
            batch = None
    return points


def score(points, index):
    errors = sorted(abs(r[1] - r[index]) for r in points)
    q = lambda p: errors[(len(errors) * p + 99) // 100 - 1]
    return (round(mean(errors)), q(95), q(99), max(errors),
            sum(max(0, r[1] - r[index]) for r in points),
            sum(5 * r[1] > 6 * r[index] for r in points))


def inspect(tag, expected):
    points = playback(tag)
    assert (len(points), sum(r[-1] for r in points)) == expected
    for start in (0, 3_000_000):
        selected = [r for r in points if r[0] >= start]
        before, after = score(selected, 2), score(selected, 3)
        print(tag, start, len(selected), before, "→", after)
        assert after[0] < before[0] and all(b <= a for a, b in zip(before, after))
    return points


def validation(base):
    assert playback("base", integrated=True) == base
    with (HERE / "equality.csv").open(encoding="utf-8") as source:
        checks = list(csv.DictReader(source))
    assert {r["table"] for r in checks} == {
        "frames", "pacing", "feedback", "measures", "opportunities", "arrivals", "freshness", "features",
    }
    assert all(r["base_sha256"] == r["prediction_sha256"] for r in checks)
    rule = runpy.run_path(str(HERE.parents[4] / "scripts" / "paired-compare.py"))
    a, b = (rule["load_strict"](p) for p in (ARCHIVE / "base.csv", HERE / "prediction.csv"))
    assert a.keys() == b.keys() and len(a) == 1
    assert not list(rule["regressions"](a, b))
    assert not list(rule["regressions"](b, a))
    print("实际开编记录全部吻合，八组明细摘要一致，传输与画面评分持平")


def previous_sessions():
    # 摸排版没有预测功能。只在已有数据上比较两种算法，不修改历史偏好。
    data = rows(HERE / "past.csv.gz")
    combined = []
    seen = set()
    for key, group in groupby(data, lambda r: r["world"]):
        frames = list(group)
        points = replay(frames, {r["frame_id"]: r for r in frames})
        assert key not in seen
        seen.add(key)
        combined.extend(points)
        before, after = score(points, 2), score(points, 3)
        assert after[0] < before[0] and all(b <= a for a, b in zip(before, after)), key
        print(key, frames[0]["name"], len(points), sum(r[-1] for r in points), before, after)
    assert (len(seen), len(combined), sum(r[-1] for r in combined)) == (17, 3177, 3127)
    print("历史控制记录离线估算", score(combined, 2), score(combined, 3))


def wire(payload):
    data = (payload + 1161) // 1162
    repairs = min((data * 150 + 999) // 1000, data, 256 - data)
    return payload + 32 * data + (38 + min(1162, payload)) * repairs


def price_wire():
    values = playback("base", True)
    frames = {int(r["captured_us"]): r for r in rows(ARCHIVE / "base-frames.csv.gz")}
    points = []
    actual_over = set()
    forecast_over = set()
    sums = [0] * 5
    for now, size, old, predicted, direct in values:
        row = frames[now]
        assert (row["base_fec_permille"], row["extra_fec_permille"]) == ("150", "0")
        assert row["queued_bytes"] == "0" and row["retry_bytes"] == "0"
        actual = int(row["media_bytes"]) + int(row["parity_bytes"])
        us = int(row["interval_us"]) - int(row["queue_delay_us"])
        available = int(row["link_bps"]) * max(us, 0) // 8_000_000
        if row["frame_id"] == "92":
            assert (now, predicted, wire(predicted), available) == (1016382, 20934, 25142, 21123)
            assert row["encoded_us"] == "1023753"
            prior = [r for r in frames.values() if 89 <= int(r["frame_id"]) <= 91]
            assert len(prior) == 3 and all(r["settled_us"] == "1021003" for r in prior)
            receipt = rows(ARCHIVE / "base-feedback.csv.gz")[50]
            assert (receipt["processed_us"], receipt["floor"]) == ("1021003", "91")
            assert int(receipt["delivered"]) & 7 == 7
        costs = size, int(row["media_bytes"]) - size, int(row["parity_bytes"]), available, actual
        sums = [a + b for a, b in zip(sums, costs)]
        points.append((now, actual, wire(old), wire(predicted), direct))
        if actual > available:
            actual_over.add(now)
        if wire(predicted) > available:
            forecast_over.add(now)
    before, after = score(points, 2), score(points, 3)
    print("原片、原片头、校验、可用量、交网量", sums)
    print("保护后误差", before, "→", after)
    print("实际超支、预判超支、多报、漏报", len(actual_over), len(forecast_over),
          len(forecast_over - actual_over), len(actual_over - forecast_over))
    assert sums == [15273792, 429984, 2712576, 13054052, 18416352]
    assert before[:2] == (2688, 6048) and after[:2] == (806, 2524)
    assert len(actual_over) == 612 and len(forecast_over) == 618
    assert actual_over <= forecast_over


if __name__ == "__main__":
    base = inspect("base", (621, 612))
    inspect("train", (565, 542))
    validation(base)
    previous_sessions()

    price_wire()
