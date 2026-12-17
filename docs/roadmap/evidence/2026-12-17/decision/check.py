"""从同一输入的存档核对成本、体验和改动边界，无需重新仿真。"""
import csv
import gzip
import hashlib
import re
import math
from pathlib import Path
import runpy
import tempfile

ROOT = Path(__file__).resolve().parent
OLD = ROOT.parent / "adaptive"
RULES = runpy.run_path(str(ROOT.parents[4] / "scripts/paired-compare.py"))


def table(name, label="frames"):
    folder = OLD if name == "game3" else ROOT
    with gzip.open(folder / f"{name}-{label}.csv.gz", "rt", encoding="utf-8") as src:
        return list(csv.DictReader(src))


def results(name, path):
    folder = OLD if name == "game3" else ROOT
    path.write_bytes(gzip.decompress((folder / f"{name}-result.csv.gz").read_bytes()))
    return RULES["load_strict"](path)


def total(rows, column):
    return sum(int(f[column]) for f in rows)


def timing(frames):
    stamps = [int(r["shown_us"]) for r in frames]
    gaps = sorted(y - x for x, y in zip(stamps, stamps[1:]))
    return [gaps[math.ceil(p * len(gaps) / 100) - 1] for p in (50, 95, 99, 100)]


def motion(frames):
    window = frames[65:68]
    assert [r["qp"] for r in window] == ["30"] * 3
    assert all(int(r["budget_bytes"]) < int(r["payload_bytes"]) <= 2 * int(r["budget_bytes"])
               for r in window)
    size = total(window, "payload_bytes")
    assert (size, total(window, "budget_bytes")) == (81767, 72581)
    assert total(window, "rate_bps") // (8 * size) == 77
    with (ROOT / "complexity.csv").open(encoding="utf-8") as src:
        rows = list(csv.DictReader(src))
    assert all(r["baseline_bytes"] == frames[int(r["frame_id"])-1]["payload_bytes"] for r in rows)
    assert all(r["baseline_bytes"] == r["changed_bytes"] for r in rows[:61])
    assert (total(rows[61:], "baseline_bytes"), total(rows[61:], "changed_bytes")) == (1093293, 1133656)


def packets(name, frame):
    with (ROOT / f"{name}-packets.csv").open(encoding="utf-8") as src:
        originals = [p for p in csv.DictReader(src)
                     if p["frame"] == str(frame) and p["kind"] == "original"]
    assert len({r["at_us"] for r in originals}) == 1
    arrival = int(originals[0]["at_us"]) + 1000
    for r in originals:
        arrival += int(r["wire_bytes"]) * 8_000_000 // 300_000_000
        assert arrival == int(r["arrived_us"])
    return arrival


def verify(name, tmp):
    old = results("game3", tmp)
    new = results(name, tmp)
    assert old.keys() == new.keys() and len(old) == 1
    gains = list(RULES["regressions"](new, old))
    losses = list(RULES["regressions"](old, new))
    before, after = table("game3"), table(name)
    prior, = old.values()
    row, = new.values()
    assert len(after) == int(row["frames"])
    steady = [f for f in after if int(f["captured_us"]) >= 3_000_000]
    ratio = total(steady, "payload_bytes") / total(steady, "budget_bytes")
    print(name, "严格改善", len(gains), "退步", len(losses),
          "显示", len(after), "后半原片/预算", round(ratio, 4), "间隔", timing(after))
    if name == "limit":
        assert (len(gains), len(losses)) == (1, 6)
        old_starts, new_starts = table("game3", "opportunities"), table("limit", "opportunities")
        a, b = next((x, y) for x, y in zip(old_starts, new_starts) if x != y)
        assert a["at_us"] == b["at_us"] == "813661"
        assert (a["due"], b["due"]) == ("true", "false")
        return
    assert (len(gains), len(losses)) == (1, 0)
    assert len(before) == len(after)
    same = ("frame_id", "captured_us", "encoded_us", "payload_bytes", "key",
            "width", "height", "qp", "media_bytes", "retry_bytes", "luma_psnr_db")
    assert all(a[k] == b[k] for a, b in zip(before, after) for k in same)
    saved = total(before, "parity_bytes") - total(after, "parity_bytes")
    assert saved == int(prior["sent_bytes"]) - int(row["sent_bytes"]) > 0
    delta = [int(b["shown_us"]) - int(a["shown_us"]) for a, b in zip(before, after)]
    print("节省校验字节", saved, "早到", sum(x < 0 for x in delta),
          "晚到", sum(x > 0 for x in delta), "最大延后微秒", max(delta))
    for frame in (73, 79):
        assert packets(name, frame) == int(after[frame-1]["shown_us"])
    if name == "compact":
        assert sum(x > 0 for x in delta) == 124 and saved == 13848
    else:
        assert max(delta) <= 0
        assert all(b <= a for a, b in zip(timing(before), timing(after)))


def neighbors():
    root = ROOT / "neighbors"
    with (root / "sha256.csv").open(encoding="utf-8") as source:
        hashes = list(csv.DictReader(source))
    assert len(hashes) == 16
    for group, count in (("scenes", 3), ("startup", 4), ("rome", 1)):
        runs = [RULES["load_strict"](root / f"{group}-{side}.csv")
                for side in ("base", "candidate")]
        a, b = runs
        assert a.keys() == b.keys() and len(a) == count
        assert not list(RULES["regressions"](a, b))
        assert not list(RULES["regressions"](b, a))
        for key, result in a.items():
            assert all(result[f] == b[key][f] for f in result if f != "wall_ms")
            proof = {r["side"]: r for r in hashes if r["group"] == group
                     and r["world_hash"] == result["world_hash"]}
            assert set(proof) == {"base", "candidate"}
            first = proof["base"]
            assert all(first[t] == proof["candidate"][t] for t in first if t != "side")
            if group in ("scenes", "rome"):
                assert (root / (result["name"] + ".world")).is_file()
        print(group, count, "场，结果与七组记录摘要相同")


def limits():
    before = table("game3")
    after = table("header")
    keep = [r for r in after if int(r["captured_us"]) >= 3_000_000]
    assert len(keep) == 374
    assert all(r["rate_bps"] == "16790400" and r["qp"] == "30" for r in keep)
    assert total(keep, "payload_bytes") == 9239967
    assert total(keep, "budget_bytes") == 6285603
    affected = [int(y["frame_id"]) for x, y in zip(before, after)
                if x["parity_bytes"] != y["parity_bytes"]]
    assert (min(affected), len(affected)) == (79, 55)
    assert total(before, "parity_bytes") - total(after, "parity_bytes") == 6624
    print("后半三秒原片 9239967 B，帧份额 6285603 B。原片未减少。")


def windows():
    with gzip.open(ROOT / "archives.csv.gz", "rt", encoding="utf-8") as stream:
        counts = list(csv.DictReader(stream))
    with gzip.open(ROOT / "pressure.csv.gz", "rt", encoding="utf-8") as stream:
        data = list(csv.DictReader(stream))
    assert total(counts, "selected") == len(data)
    group = []
    for index in range(2, len(data)):
        three = data[index-2:index+1]
        if len({(r["archive"], r["world"], r["width"], r["height"]) for r in three}) != 1:
            continue
        if any(int(b["frame"]) != int(a["frame"]) + 1 for a, b in zip(three, three[1:])):
            continue
        group.append(three)
    lower = sum(any(int(r["payload"]) <= 2 * int(r["budget"]) for r in g) for g in group)
    present = [g for g in group if all(r["lag_us"] for r in g)]
    filled = [g for g in present if all(int(r["lag_us"]) >= 50000 for r in g)]
    waiting = [g for g in present if all(int(r["lag_us"]) >= int(r["interval_us"]) for r in g)]
    print("历史文件", len(counts), "帧", total(counts, "frames"), "基础字段缺失", total(counts, "missing"))
    print("连续窗口", len(group), "未达旧两倍条件", lower, "全有排队值", len(present),
          "持续排队一帧", len(waiting), "持续50ms", len(filled))
    assert (len(counts), total(counts, "frames"), total(counts, "missing")) == (4840, 182216, 24619)
    assert (len(group), lower, len(present), len(waiting), len(filled)) == (3185, 2934, 3185, 6, 0)
    print("满一帧的窗口末帧", [(g[-1]["world"], g[-1]["frame"]) for g in waiting])


def encoders():
    with (ROOT / "encoder-preset.csv").open(encoding="utf-8") as source:
        samples = list(csv.DictReader(source))
    original = table("game3")
    assert len(samples) == 107
    assert all(row["screen_bytes"] == row["baseline_bytes"] == original[i]["payload_bytes"]
               for i, row in enumerate(samples, start=7))
    stable = [r for r in samples if int(r["frame_id"]) >= 69]
    assert (total(stable, "screen_bytes"), total(stable, "camera_bytes")) == (1093293, 1206623)
    assert sum(int(r["camera_luma_sse"]) > int(r["screen_luma_sse"]) for r in stable) == 43
    print("第 69–114 帧相同采集与 QP 下，摄像头预设更费原片，43 帧亮度误差增加。")


def qp_prices():
    with (ROOT / "qp.csv").open(encoding="utf-8") as source:
        rows = list(csv.DictReader(source))
    reference = table("game3")
    assert len(rows) == 46
    for r in rows:
        frame = reference[int(r["frame"])-1]
        assert frame["budget_bytes"] == r["share"]
        assert frame["payload_bytes"] == r["bytes_30"]
    budget = total(rows, "share")
    assert budget == 835139 and total(rows, "bytes_31") == 844553
    for q in (30, 31, 34):
        size = total(rows, f"bytes_{q}")
        delta = [10*math.log10(int(r["luma_sse_30"])/int(r[f"luma_sse_{q}"])) for r in rows]
        print(f"QP {q}，{size} B，份额的 {size/budget:.4f} 倍，亮度下降 {sum(d < 0 for d in delta)} 帧，平均变化 {sum(delta)/len(delta):.4f} dB")


def replay():
    with (ROOT / "replay.csv").open(encoding="utf-8") as source:
        data = {r["label"]: r for r in csv.DictReader(source)}
    for old, new in (("game3", "exactbase"), ("header", "finalgame")):
        a, b = data[old], data[new]
        assert all(a[k] == b[k] for k in a if k not in ("label", "commit"))
        for kind in ("frames.csv", "opportunities.csv", "encode.log"):
            base = OLD if old == "game3" else ROOT
            raw = gzip.decompress((base / f"{old}-{kind}.gz").read_bytes())
            if kind == "encode.log":
                raw = re.sub(rb"\b(setup_us|first_us|retry_us)=\d+", rb"\1=<wall>", raw)
            assert hashlib.sha256(raw).hexdigest() == a[kind]
    with (ROOT / "decisions.csv").open(encoding="utf-8") as source:
        rows = list(csv.DictReader(source))
    assert rows[0]["frame_id"] == "69" and "affordable_fps: 77" in rows[0]["detail"]
    assert "backlogged: false" in rows[0]["detail"]
    print("开发起点与最终回放均核对七组记录摘要，另复算帧表、开编机会、编码决策。")


if __name__ == "__main__":
    motion(table("game3"))
    assert packets("game3", 73) == 855558 and packets("compact", 73) == 855571
    with tempfile.TemporaryDirectory() as folder:
        for archive in sorted(ROOT.glob("*-result.csv.gz")):
            verify(archive.name.split("-")[0], Path(folder) / "result.csv")
    limits()
    neighbors()
    windows()
    encoders()
    qp_prices()
    replay()
