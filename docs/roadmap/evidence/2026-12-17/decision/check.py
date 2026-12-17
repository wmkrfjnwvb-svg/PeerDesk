"""从同一输入的存档核对成本、体验和改动边界，无需重新仿真。"""
import csv
import gzip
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


if __name__ == "__main__":
    motion(table("game3"))
    assert packets("game3", 73) == 855558 and packets("compact", 73) == 855571
    with tempfile.TemporaryDirectory() as folder:
        for archive in sorted(ROOT.glob("*-result.csv.gz")):
            verify(archive.name.split("-")[0], Path(folder) / "result.csv")
