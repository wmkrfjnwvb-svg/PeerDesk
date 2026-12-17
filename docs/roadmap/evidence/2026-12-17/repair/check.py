"""仅回查真实交网、反馈前沿和实显。发送端不能使用这里的到达真值。"""
from collections import Counter
import csv
import gzip
from pathlib import Path
import re
import runpy

HERE = Path(__file__).resolve().parent
RULE = runpy.run_path(str(HERE.parents[4] / "scripts" / "paired-compare.py"))


def rows(tag, key):
    with gzip.open(HERE / f"{tag}-{key}.csv.gz", "rt", encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


def by_seq(tag, key):
    return {r["seq"]: r for r in rows(tag, key)}


def review(tag):
    evidence = rows(tag, "evidence")
    feedback = by_seq(tag, "feedback")
    sent = by_seq(tag, "pacing")
    arrived = by_seq(tag, "arrivals")
    pictures = {r["frame_id"]: r for r in rows(tag, "frames")}
    retries = {(r["frame"], r["fragment"]): r for r in sent.values() if r["kind"] == "rtx"}
    assert len(evidence) == len(retries) == sum(p["kind"] == "rtx" for p in sent.values())
    assert all(f["queue_dropped"] == f["link_lost"] == "0" for f in pictures.values())
    earlier = visible = late = 0
    protected = Counter()
    for event in evidence:
        seq = event["media_seq"]
        original = sent[seq]
        frame = event["frame_id"]
        report = feedback[event["feedback_seq"]]
        detail = event["detail"]
        limit = int(re.search(r"high=Some\((\d+)\)", detail).group(1))
        assert int(seq) > limit and "coverage=Ahead" in detail and "reported_us=None" in detail
        assert report["processed_us"] == event["at_us"]
        assert original["frame"] == frame and original["kind"] == "original"
        retry = retries.pop((frame, original["fragment"]))
        assert int(retry["at_us"]) >= int(event["at_us"])
        shown = int(pictures[frame]["shown_us"])
        earlier += int(arrived[seq]["arrived_us"]) < int(retry["at_us"])
        visible += shown < int(retry["at_us"])
        late += shown < int(arrived[retry["seq"]]["arrived_us"])
        progress = dict(item.split(":") for item in report["progress"].split("|") if item)
        parts = [p for p in sent.values() if p["frame"] == frame]
        total = sum(p["kind"] == "original" for p in parts)
        pending = sum(p["kind"] == "parity" and int(p["seq"]) > limit
                      and int(p["at_us"]) < int(event["at_us"]) for p in parts)
        if 0 < total - int(progress.get(frame, "0")) <= pending:
            protected[frame, report["seq"]] += 1
    print(tag, "报告前沿之外、已先到达、已先实显、副本晚于显示", len(evidence), earlier, visible, late)
    print(tag, "校验片数量足以覆盖剩余缺口的帧与反馈", dict(protected))
    return len(evidence), earlier, visible, late, sum(protected.values())


def trial(base, tag):
    a, b = [RULE["load_strict"](HERE / (name + ".csv")) for name in (base, tag)]
    assert a.keys() == b.keys() and len(a) == 1
    counts = tuple(len(list(RULE["regressions"](x, y))) for x, y in ((b, a), (a, b)))
    print(tag, "严格改善与退步", *counts)
    return counts


if __name__ == "__main__":
    assert review("office720") == (43, 38, 30, 43, 4)
    assert review("office2160") == (522, 416, 173, 522, 26)
    assert trial("office720", "covered") == (4, 5)
    assert trial("office720", "initial") == (6, 2)
    assert trial("office720", "quantized") == (4, 4)
    assert trial("office720", "onebatch") == (4, 3)
    assert trial("office720", "last") == (3, 0)
    before = rows("office720", "frames")
    after = rows("last", "frames")
    assert len(before) == len(after) == 141
    for a, b in zip(before, after):
        for key in ("frame_id", "captured_us", "encoded_us", "qp", "payload_bytes", "luma_psnr_db"):
            assert a[key] == b[key]
    for tag, frames, median, tail, seq in (
        ("office720", before, 26277, 3795004, "415"),
        ("last", after, 26318, 3795382, "414"),
    ):
        latencies = sorted(int(r["shown_us"]) - int(r["captured_us"]) for r in frames)
        assert latencies[70] == median and latencies[133] == 46699
        last = by_seq(tag, "pacing")[seq]
        assert (last["frame"], last["fragment"], last["at_us"]) == ("75", "1", "3773314")
        assert int(by_seq(tag, "arrivals")[seq]["arrived_us"]) == tail
        assert int(frames[74]["shown_us"]) == tail
        print(tag, "从采集到实显中位数", median, "第 75 帧尾片到达", tail)
