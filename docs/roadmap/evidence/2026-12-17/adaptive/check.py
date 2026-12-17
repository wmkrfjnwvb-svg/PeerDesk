"""从该目录的冻结记录复核单场，不运行仿真，不改变世界或评分规则。"""
from collections import Counter
import csv
import gzip
import math
from pathlib import Path
import runpy
import tempfile

ROOT = Path(__file__).resolve().parent
RULES = runpy.run_path(str(ROOT.parents[4] / 'scripts/paired-compare.py'))


def read(trial, table):
    with gzip.open(ROOT / f"{trial}-{table}.csv.gz", "rt", encoding="utf-8") as source:
        return list(csv.DictReader(source))


def percentile(sample, pct):
    return sorted(sample)[math.ceil(len(sample) * pct / 100) - 1]


def collect(label, temp):
    path = temp / "result.csv"
    path.write_bytes(gzip.decompress((ROOT / f"{label}-result.csv.gz").read_bytes()))
    values = RULES["load_strict"](path)
    row, = values.values()
    frames = read(label, "frames")
    shown = sorted(int(frame["shown_us"]) for frame in frames if frame["shown_us"] != "NA")
    assert len(shown) == int(row["frames"])
    gap = [b - a for a, b in zip(shown, shown[1:])]
    enc = [int(f["encoded_us"]) - int(f["captured_us"]) for f in frames]
    caps = [f"{f['frame_id']}@{f['captured_us']}={f['fps_cap']}"
            for i, f in enumerate(frames) if not i or f["fps_cap"] != frames[i-1]["fps_cap"]]
    info = dict(row)
    info["shown_fps"] = round(len(shown) / float(row["sim_s"]), 2)
    info["limits"] = "|".join(caps)
    for pct in (50, 95, 99):
        info[f"gap{pct}_us"] = percentile(gap, pct)
        info[f"encode{pct}_us"] = percentile(enc, pct)
    return values, info, frames



def prediction(frames, prices):
    # 预估只读取此前 3 次同尺寸、同上限的连续变化。当前帧只用来核对误差。
    history = []
    last_errors, avg_errors, median_errors, rate = [], [], [], []
    for frame in frames:
        previous = None
        if len(history) == 3:
            spent = [r[1] for r in history]
            previous = spent[-1], (sum(spent) + 2) // 3, sorted(spent)[1]
        row = prices[(frame["frame_id"], frame["captured_us"])]
        if row["kind"] != "Change" or row["cap"] == "NA" or row["cap"] != frame["qp"]:
            history.clear()
            continue
        identity = frame["width"], frame["height"], row["cap"]
        if history and history[-1][0] != identity:
            history.clear()
            previous = None
        actual = int(frame["payload_bytes"])
        if previous is not None:
            last, avg, median = previous
            last_errors.append(abs(last - actual))
            avg_errors.append(abs(avg - actual))
            median_errors.append(abs(median - actual))
            rate.append(sum(h[2] for h in history) // (8 * sum(h[1] for h in history)))
        history.append((identity, actual, int(frame["rate_bps"])))
        history = history[-3:]
    if not rate:
        return
    errors = [round(sum(values) / len(values)) for values in (last_errors, avg_errors, median_errors)]
    print(f"  同条件可核对 {len(rate)} 帧，上一帧、三帧均值、三帧中位数的平均绝对误差 {errors} B，"
          f"按前三帧总价折算的帧率中位数 {percentile(rate, 50)} fps")


def quality_cost(label, frames):
    # 没有发布的最后一项也可能留在编码日志中，按帧号和开编时刻关联。
    prices = {}
    with gzip.open(ROOT / f"{label}-encode.log.gz", "rt", encoding="utf-8") as log:
        for line in log:
            row = dict(kv.split("=", 1) for kv in line.split() if "=" in kv)
            if row.get("outcome") == "encoded":
                key = (row["frame_id"], row["at_us"])
                assert key not in prices
                prices[key] = row

    limited = []
    for frame in frames:
        row = prices[(frame["frame_id"], frame["captured_us"])]
        assert row["final_qp"] == frame["qp"]
        if row["kind"] == "Change" and row["cap"] == frame["qp"]:
            limited.append(frame)
    over = sum(int(f["payload_bytes"]) > int(f["budget_bytes"]) for f in limited)
    total = sum(int(f["payload_bytes"]) for f in limited)
    budget = sum(int(f["budget_bytes"]) for f in limited)
    gates = Counter(f["decision"] for f in read(label, "opportunities"))
    print(f"{label}  变化帧达到上限 {len(limited)}，超过本帧份额 {over}，"
          f"载荷 {total} B，份额 {budget} B，编码忙 {gates['encoding']}，"
          f"等待帧间隔 {gates['cadence']}")
    prediction(frames, prices)


def startup(temp):
    with (ROOT / "startup.csv").open(encoding="utf-8") as stream:
        table = list(csv.DictReader(stream))
    assert len(table) == len({r["trial"] for r in table}) == 14
    assert table[0]["trial"] == "initial"
    path = temp / "result.csv"
    for expected in table:
        label = expected["trial"]
        path.write_bytes(gzip.decompress((ROOT / f"{label}-result.csv.gz").read_bytes()))
        current = RULES["load_strict"](path)
        if label == "initial":
            original = current
        row, = current.values()
        assert row["world_hash"] == "e7fdfdd1dd60cbcd"
        info = dict(row)
        info["losses"] = len(list(RULES["regressions"](original, current)))
        info["gains"] = len(list(RULES["regressions"](current, original)))
        assert label == "initial" or info["losses"] > 0
        frames = read(label, "frames")
        info["first36_us"] = next(f["shown_us"] for f in frames
                                  if f["shown_us"] != "NA" and f["luma_psnr_db"] != "NA"
                                  and float(f["luma_psnr_db"]) >= 36)
        for key, value in expected.items():
            if key != "trial":
                assert str(info[key]) == value, (label, key, info[key], value)
        for kind in ("measures", "feedback"):
            assert read(label, kind)
    print("启动档案已核对，13 个候选均有退步。")


def shown(rows):
    return [r for r in rows if r["shown_us"] != "NA" and r["luma_psnr_db"] != "NA"]


def display_deltas(before, after):
    assert [f["frame_id"] for f in before] == [f["frame_id"] for f in after]
    def gaps(rows):
        times = [int(f["shown_us"]) for f in rows]
        return [b - a for a, b in zip(times, times[1:])]
    def count(key, predicate):
        return sum(predicate(float(a[key]), float(b[key])) for a, b in zip(before, after))
    shifts = [percentile(gaps(after), p) - percentile(gaps(before), p) for p in (50, 95, 100)]
    return (*shifts, count("qp", float.__ne__), count("luma_psnr_db", float.__gt__),
            count("shown_us", float.__lt__))


def prices(tmp):
    base = ROOT / "price"
    original = {}
    shifts = {"08519": (3603, 0, -33333, 0, 0, 0), "01214": (626, 0, -33333, 1, 13, 0),
              "02266": (0,) * 6, "03242": (0,) * 6}
    with (base / "results.csv").open(encoding="utf-8") as stream:
        rows = list(csv.DictReader(stream))
    cases = {(trial, t) for trial in ("baseline", "error", "scoped", "fresh") for t in shifts}
    cases.add(("price", "08519"))
    assert len(rows) == len(cases) and {(r["trial"], r["trace"]) for r in rows} == cases
    for expected in rows:
        label, trace = expected["trial"], expected["trace"]
        d = base / f"{label}-{trace}"
        path = tmp / "result.csv"
        path.write_bytes(gzip.decompress((d / "result.csv.gz").read_bytes()))
        values = RULES["load_strict"](path)
        info, = values.values()
        assert info["name"].startswith(f"ms24-{trace}-")
        with gzip.open(d / "frames.csv.gz", "rt", encoding="utf-8") as stream:
            frames = shown(csv.DictReader(stream))
        if label == "baseline":
            original[trace] = values, frames
        before, previous = original[trace]
        assert values.keys() == before.keys()
        info = dict(info)
        info["losses"] = len(list(RULES["regressions"](before, values)))
        info["gains"] = len(list(RULES["regressions"](values, before)))
        for target in (36, 38):
            info[f"first{target}_us"] = next(r["shown_us"] for r in frames
                                              if float(r["luma_psnr_db"]) >= target)
        for k, v in expected.items():
            if k not in ("trial", "trace"):
                assert str(info[k]) == v, (label, trace, k, info[k], v)
        if label == "fresh":
            assert not info["losses"] and display_deltas(previous, frames) == shifts[trace]
            print(f"{label} {trace}  改善 {info['gains']}  退步 {info['losses']}  "
                  f"另查间隔 P50 变化 {shifts[trace][0]} µs，亮度 PSNR 下降 {shifts[trace][4]} 帧")


def main():
    seen = {}
    with tempfile.TemporaryDirectory() as tmp, (ROOT / "high.csv").open() as table:
        startup(Path(tmp))
        prices(Path(tmp))
        for expected in csv.DictReader(table):
            label = expected.pop("version")
            values, actual, frames = collect(label, Path(tmp))
            for k, v in expected.items():
                assert str(actual[k]) == v, (label, k, v, actual[k])
            assert label not in seen
            seen[label] = values
            quality_cost(label, frames)
    assert set(seen) == {"reference", "office", "game", "game2", "office3", "game3"}
    for new in sorted(seen.keys() - {"reference", "game"}):
        policy = "office" if new.startswith("office") else "game"
        old = "reference" if policy == "office" else "game"
        assert (ROOT / f"{new}.world").read_bytes() == (ROOT / f"{policy}.world").read_bytes()
        assert seen[old].keys() == seen[new].keys()
        losses = list(RULES["regressions"](seen[old], seen[new]))
        gains = list(RULES["regressions"](seen[new], seen[old]))
        print(f"{old} → {new}  改善 {len(gains)}  退步 {len(losses)}")
        for item in losses:
            print(item)
        for key, row in seen[old].items():
            delta = [k for k in row if k != "wall_ms" and row[k] != seen[new][key][k]]
            assert not delta, (old, new, delta)
        for kind in ("frames", "opportunities"):
            assert read(old, kind) == read(new, kind), (old, new, kind)
    assert seen["reference"].keys() != seen["game"].keys()
    before = (ROOT / "office.world").read_bytes()
    after = (ROOT / "game.world").read_bytes()
    assert before.replace(b"policy office\n", b"policy game\n") == after
    print("两种偏好使用不同输入，只核对各自记录。")


if __name__ == "__main__":
    main()
