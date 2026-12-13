"""只验证 09235/12 的历史反例，不要求修复后的版本重现超时。"""

import argparse
import csv
from pathlib import Path


def rows(root, name):
    with (root / (name + ".csv")).open(encoding="utf-8", newline="") as stream:
        return list(csv.DictReader(stream))


def confirms(row, frame):
    distance = int(row["floor"]) - frame
    return 0 <= distance < 32 and int(row["delivered"]) & (1 << distance) != 0


def encoding(root):
    with (root / "encode.log").open(encoding="utf-8") as stream:
        attempts = (dict(word.split("=", 1) for word in line.split()) for line in stream)
        return {int(item["at_us"]): item for item in attempts}


def first_difference(left, right, table):
    return next((a, b) for a, b in zip(rows(left, table), rows(right, table)) if a != b)


def verify(main, early):
    a, b = first_difference(main, early, "feedback")
    assert a["seq"] == b["seq"] == "9" and a["progress"] == b["progress"] == "6:5"
    assert (a["nacks"], b["nacks"]) == ("", "6:1")
    a, b = first_difference(main, early, "pacing")
    assert a["seq"] == b["seq"] == "62"
    assert (a["kind"], a["frame"], b["kind"], b["frame"]) == ("original", "8", "rtx", "6")

    # 用同一采集动作定位。分叉后两边的帧号已经不同。
    ref, trial = ({int(f["frame_id"]): f for f in rows(root, "frames")} for root in (main, early))
    assert ref[169]["captured_us"] == trial[170]["captured_us"] == "10199898"
    assert (ref[169]["shown_us"], ref[169]["verdict"], ref[169]["settled_us"]) == (
        "10230811", "timeout", "11033223")
    assert (trial[170]["shown_us"], trial[170]["verdict"], trial[170]["settled_us"]) == (
        "10231525", "ack", "10265545")

    feedback = rows(main, "feedback")
    timely = [f for f in feedback if int(f["generated_us"]) <= 11033223 and confirms(f, 169)]
    assert [(f["seq"], f["processed_us"]) for f in timely] == [
        ("193", "NA"), ("194", "NA")]
    later = next(f for f in feedback if f["seq"] == "195")
    assert confirms(later, 169) and later["generated_us"] == "11040000" and later["processed_us"] == "NA"
    arrived = min(int(f["processed_us"]) for f in feedback
                  if f["processed_us"] != "NA" and confirms(f, 169))
    assert arrived == 11087758

    received = rows(early, "feedback")
    receipt = next(f for f in received if f["seq"] == "198")
    assert confirms(receipt, 170) and receipt["processed_us"] == "10265545"
    assert not any(10265545 < int(f["processed_us"]) < 10999890 for f in received
                   if f["processed_us"] != "NA")
    idle = [slot for slot in rows(early, "opportunities")
            if 10466567 <= int(slot["at_us"]) < 10999890]
    assert idle and all(slot["decision"] == "unchanged" for slot in idle)

    old, new = encoding(main), encoding(early)
    assert old[11033223]["force_key"] == "true" and old[11033223]["frame_id"] == "172"
    assert old[11199888]["fresh"] == "true" and old[11199888]["frame_id"] == "173"
    assert ref[172]["key"] == ref[173]["key"] == "true"
    assert ref[172]["settled_us"] == "11166762"
    assert new[11033223]["outcome"] == new[11199888]["outcome"] == "wait"
    assert [i for i, f in trial.items() if f["key"] == "true"] == [1]
    for root, expected in [(main, True), (early, False)]:
        trace = (root / "trace.txt").read_text(encoding="utf-8")
        assert ("编码分辨率 500‰ → 1000‰" in trace) == expected


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("main", type=Path)
    parser.add_argument("early", type=Path)
    args = parser.parse_args()
    if not __debug__:
        parser.error("请启用 Python 断言")
    verify(args.main, args.early)
    print("09235/12 成对反例通过")
