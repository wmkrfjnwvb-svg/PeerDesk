"""复核同配置下的实际报价、传输账目、原片恢复能力和实显时序。"""
import csv
import gzip
import runpy
from pathlib import Path

HERE = Path(__file__).resolve().parent
RULE = runpy.run_path(str(HERE.parents[4] / "scripts/paired-compare.py"))


def read(folder, name):
    with gzip.open(folder / (name + ".csv.gz"), "rt", encoding="utf8", newline="") as src:
        return list(csv.DictReader(src))


def compare(tag, baseline, candidate=HERE):
    a, b = baseline / "base.csv", candidate / (tag + ".csv")
    first, second = map(RULE["load_strict"], (a, b))
    assert len(first) == 1 and first.keys() == second.keys()
    changes = RULE["regressions"]
    gained, lost = len(list(changes(second, first))), len(list(changes(first, second)))
    assert lost == 0
    print(tag, "严格改善与退步", gained, lost)
    return gained


def check(tag, baseline, previous, candidate=HERE):
    before, after = read(baseline, previous + "-frames"), read(candidate, tag + "-frames")
    quotes = read(candidate, tag + "-motion")
    invoices = {r["frame_id"]: r for r in quotes}
    assert len(quotes) == len(invoices)
    packets = read(baseline, previous + "-pacing")
    published = read(candidate, tag + "-pacing")
    gains = {}
    advances = {}
    data_costs = {}
    for a, b in zip(packets, published, strict=True):
        for key in ("at_us", "seq", "kind", "frame", "fragment"):
            assert a[key] == b[key]
        frame = b["frame"]
        saving = int(a["wire_bytes"]) - int(b["wire_bytes"])
        if b["kind"] == "parity" and saving:
            assert saving == 32
            gains[frame] = gains.get(frame, 0) + saving
        elif b["kind"] == "original":
            data_costs[frame] = data_costs.get(frame, 0) + saving
        else:
            assert saving == 0
    assert set(data_costs.values()) == {0}
    for a, b in zip(before, after, strict=True):
        for key in ("frame_id", "captured_us", "encoded_us", "qp", "payload_bytes",
                    "width", "height", "media_bytes", "retry_bytes", "luma_psnr_db"):
            assert a[key] == b[key], (key, a["frame_id"])
        frame = b["frame_id"]
        assert int(a["parity_bytes"]) - int(b["parity_bytes"]) == gains.get(frame, 0)
        lead = int(a["shown_us"]) - int(b["shown_us"])
        if lead:
            assert lead > 0
            advances[frame] = lead
        if frame in invoices:
            r = invoices[frame]
            assert r["quote_us"] == b["captured_us"] and r["publish_us"] == b["encoded_us"]
            assert r["publish_originals"] == b["media_bytes"]
            assert int(r["publish_protected"]) == int(b["media_bytes"]) + int(b["parity_bytes"])
        if frame in gains:
            r = invoices[frame]
            assert int(r["quote_protected"]) > int(r["quote_available"])
            assert r["publish_width"] == "1130" and r["publish_oldest"] == "None"
            at = int(r["publish_feedback_us"].removeprefix("Some(").removesuffix(")"))
            assert int(r["quote_us"]) < at <= int(r["publish_us"])
    assert read(baseline, previous + "-freshness") == read(candidate, tag + "-freshness")
    print(tag, "总帧数、报价数、提前帧、节省字节", len(before), len(quotes), len(advances), sum(gains.values()))
    return gains, advances


def timing(folder, tag, tick, feedback, packets, latency, intervals):
    reports = read(folder, tag + "-feedback")
    assert len(reports) == 299 and sum(int(r["wire_bytes"]) for r in reports) == feedback
    assert len(read(folder, tag + "-pacing")) == packets
    frames = read(folder, tag + "-frames")
    delays = [int(r["shown_us"]) - int(r["captured_us"]) for r in frames]
    gaps = [int(y["shown_us"]) - int(x["shown_us"]) for x, y in zip(frames, frames[1:])]
    for sample, expected in ((delays, latency), (gaps, intervals)):
        values = sorted(sample)
        assert [values[(len(values) * p - 1) // 100] for p in (50, 95, 99, 100)] == expected
    return {i for i, gap in enumerate(gaps, start=2) if gap < tick}


if __name__ == "__main__":
    base = HERE.parent / "entropy"
    assert compare("confirmed", base) == 1
    savings, earlier = check("confirmed", base, "base")
    assert len(savings) == 41 and sum(savings.values()) == 4928
    assert savings["92"] == 96 and earlier["92"] == 3
    assert savings.keys() == earlier.keys() and set(earlier.values()) == {2, 3, 4}
    quotes = read(HERE, "confirmed-motion")
    priced = {int(r["quote_us"]): r for r in quotes}
    assert len(quotes) == len(priced) == 622
    incomplete, = [r for r in quotes if not r["publish_us"]]
    assert (incomplete["frame_id"], incomplete["quote_us"]) == ("713", "5995543")
    assert read(HERE, "confirmed-freshness")[0]["end_us"] == "5998320"
    forecast = runpy.run_path(str(base.parent / "forecast/check.py"))
    points = forecast["playback"]("base", True)
    assert len(points) == 621
    for now, size, old, predicted, direct in points:
        assert int(priced[now]["quote_protected"]) == forecast["wire"](predicted)
    assert int(incomplete["quote_protected"]) == forecast["wire"](25_329)
    for run, tag in ((base, "base"), (HERE, "confirmed")):
        assert not timing(run, tag, 2777, 36_722, 17_618,
                          [8519, 12604, 16151, 91341], [8102, 12583, 17200, 93748])
    with (HERE / "equivalence.csv").open(encoding="utf8") as source:
        digests = list(csv.DictReader(source))
        assert len(digests) == 8 and all(r["initial"] == r["final"] for r in digests)

    for fps, costs, first_gain, quote_count, tick, response, packets, latency, intervals, short in (
        (240, (38, 4320), ("95", 96, 2), 557, 4166, 33_840, 15_226,
         [8474, 12610, 16105, 68897], [8455, 13860, 18647, 68342], 20),
        (144, (4, 416), ("247", 128, 3), 67, 6944, 29_998, 11_802,
         [8398, 13296, 27304, 73086], [10316, 16221, 28863, 78312], 92),
    ):
        nearby = HERE / f"lan-fast-1440p{fps}-s1"
        assert compare("confirmed", nearby, nearby) == 1
        savings, earlier = check("confirmed", nearby, "base", nearby)
        assert (len(savings), sum(savings.values())) == costs
        assert savings.keys() == earlier.keys() and set(earlier.values()) <= {2, 3, 4}
        frame = next(iter(savings))
        assert (frame, savings[frame], earlier[frame]) == first_gain
        quotes = read(nearby, "confirmed-motion")
        assert len(quotes) == quote_count and all(r["publish_us"] for r in quotes)
        assert {r["frame_id"] for r in quotes} <= {r["frame_id"] for r in read(nearby, "confirmed-frames")}
        near = [timing(nearby, tag, tick, response, packets, latency, intervals)
                for tag in ("base", "confirmed")]
        assert near[0] == near[1]
        assert len(near[0]) == short
