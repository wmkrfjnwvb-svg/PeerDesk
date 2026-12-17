"""只读复核启动时的开编机会、费用与清晰度。"""
import csv
import gzip
from pathlib import Path
import runpy

ROOT = Path(__file__).resolve().parent
RULE = runpy.run_path(str(ROOT.parents[4] / "scripts/paired-compare.py"))


def read(tag, table="frames"):
    with gzip.open(ROOT / f"{tag}-{table}.csv.gz", "rt", encoding="utf8") as src:
        return list(csv.DictReader(src))


def screen():
    with (ROOT / "screen.csv").open(encoding="utf8") as src:
        windows = list(csv.DictReader(src))
    assert len(windows) == len(set(r["world"] for r in windows)) == 75
    late = set()
    for row in windows:
        t = int(row["at"])
        assert t < int(row["last"]) + 181_000 <= t + int(row["tick"])
        assert row["decision"] == "key_pending"
        assert int(row["wait"]) == int(row["ack"]) - t
        timely = int(row["busy"]) >= int(row["wait"])
        assert int(timely) == int(row["would_finish_after_ack"])
        if not timely:
            late.add(row["link"])
    assert late == {"01237", "03301", "05800"}
    clean = [r for r in windows if r["clean"] == "1"]
    assert len(clean) == 67 and max(int(r["wait"]) for r in clean) == 112348
    assert sum(int(r["lost"]) > 0 for r in clean) == 6
    assert late.isdisjoint(r["link"] for r in clean)


def timing(tag):
    a, b = (RULE["load_strict"](ROOT / (s + ".csv")) for s in ("base", tag))
    assert len(a) == 1 and a.keys() == b.keys()
    paired = RULE["regressions"]
    gains = len(list(paired(b, a)))
    losses = len(list(paired(a, b)))
    frames = read(tag)
    shown = [int(f["shown_us"]) for f in frames if f["shown_us"] != "NA"]
    assert len(shown) == len(frames) == int(next(iter(b.values()))["frames"])
    gaps = sorted(y - x for x, y in zip(shown, shown[1:]))
    delays = sorted(int(r["shown_us"]) - int(r["captured_us"]) for r in frames)
    times = [next(int(f["shown_us"]) for f in frames if float(f["luma_psnr_db"]) >= q)
             for q in (36, 38)]
    medians = [v[(len(v) - 1) // 2] for v in (gaps, delays)]
    result = (gains, losses, len(shown), *times, *medians)
    print(tag, "严格进退、实显、首次 36/38 dB、间隔与帧延迟中位数", result)
    return result



def tail():
    with (ROOT / "tails.csv").open(encoding="utf8") as src:
        all_rows = list(csv.DictReader(src))
    assert len(all_rows) == 220
    stable = [r for r in all_rows if int(r["age"]) < int(r["max_gap"]) < 10_000]
    assert len(stable) == 27 and sum(int(r["rtx"]) for r in stable) == 26
    assert all(int(r["age"]) + int(r["next_wait"]) <= int(r["max_gap"]) for r in stable)
    target, = (r for r in stable if r["world"] == "e7fdfdd1dd60cbcd")
    assert (target["at"], target["frame"], target["next_wait"]) == ("640000", "2", "44")
    arrivals = {r["seq"]: int(r["arrived_us"]) for r in read("base", "arrivals") if r["arrived_us"] != "NA"}
    order = sorted(arrivals[str(i)] for i in range(21, 39))
    assert max(b - a for a, b in zip(order, order[1:])) == int(target["max_gap"]) == 5478
    assert 640000 - order[-1] == int(target["age"]) == 4224
    assert arrivals["39"] == 640044 and arrivals["40"] == 640094
    before = read("base", "feedback")
    assert before[6]["scheduled"] == "2:18" and before[7]["floor"] == "2"
    for tag, fired in (("gap", "640094"), ("exact", "640044")):
        assert timing(tag) == (2, 5, 27, 3101395, 3413803, 154316, 275133)
        fb = read(tag, "feedback")
        assert fb[:6] == before[:6]
        assert fb[6]["generated_us"] == fired and fb[6]["floor"] == "2"
        assert not fb[6]["scheduled"] and fb[7]["generated_us"] == "660000"
        frames = read(tag)
        assert frames[2]["captured_us"] == "733326"
        assert frames[2]["retry_bytes"] == "5583"
        assert all(int(b["shown_us"]) < int(a["shown_us"])
                   for a, b in zip(read("base")[2:], frames[2:], strict=True))
    assert read("exact")[1]["settled_us"] == "732014"
    assert read("base")[2]["retry_bytes"] == "0"


if __name__ == "__main__":
    tail()
    screen()
    assert timing("base") == (0, 0, 27, 3133440, 3446704, 167949, 274734)
    assert timing("fresh") == (6, 0, 27, 3100626, 3413670, 171552, 275315)
    assert timing("tick") == (5, 1, 25, 2855207, 3258226, 177373, 267195)
    prefix = read("tick", "feedback")[4]
    assert (prefix["processed_us"], prefix["progress"]) == ("690573", "2:8")
    assert [int(r.split(":")[0]) for r in prefix["arrivals"].split("|")] == list(range(21, 29))
    assert read("tick")[1]["settled_us"] == "750304"
    assert read("tick")[2]["captured_us"] == "699993"
    assert read("tick")[3]["payload_bytes"] == "51172"
    assert timing("accel") == (4, 2, 26, 2848337, 3377630, 168145, 259180)
    assert read("tick")[3]["qp"] == "40" and read("accel")[3]["qp"] == "41"
    assert read("accel")[6]["qp"] == "35" and read("base")[6]["qp"] == "34"
    for tag in ("tick", "accel"):
        chance, = [r for r in read(tag, "opportunities") if r["at_us"] == "699993"]
        assert (chance["decision"], chance["key_pending"]) == ("start", "true")
    for a, b in zip(read("base"), read("fresh"), strict=True):
        assert (a["payload_bytes"], a["luma_psnr_db"]) == (b["payload_bytes"], b["luma_psnr_db"])
        assert int(a["shown_us"]) >= int(b["shown_us"])
