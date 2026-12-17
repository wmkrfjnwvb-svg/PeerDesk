"""核对每拍输入、码流、帧号、实际预算和解码颜色。"""
import csv
from pathlib import Path

ROOT = Path(__file__).resolve().parent


def verify(rows):
    assert [int(r["step"]) for r in rows] == list(range(40))
    out = [r for r in rows if int(r["bytes"])]
    assert [int(r["frame"]) for r in out] == [1, 2, 3, 4]
    assert [int(r["charged"]) for r in out] == [50_000, 8_000, 6_000, 6_000]
    assert all(len(r["sha256"]) == 64 for r in out)
    assert [r["changed"] for r in rows] == ["true"] * 3 + ["false"] * 37
    assert [int(r["at_us"]) for r in rows] == [i * 33_333 for i in range(40)]
    assert [int(r["decoded_gray"]) for r in out] == [255, 0, 254, 254]
    assert rows[-1]["needs_work"] == "false"
    return out


with (ROOT / "retry.csv").open(encoding="utf-8") as data:
    records = list(csv.DictReader(data))
before, after = [[r for r in records if r["build"] == tag] for tag in ("before", "after")]
old, new = verify(before), verify(after)
assert all(left["grant"] == right["grant"] for left, right in zip(before, after))
assert [r["sha256"] for r in old] == [r["sha256"] for r in new]
assert all(int(a["at_us"]) <= int(b["at_us"]) for b, a in zip(old, new))
assert next(i for i, (b, a) in enumerate(zip(before, after)) if b["bytes"] != a["bytes"]) == 3
print("每组帧数、总字节", len(old), sum(int(r["bytes"]) for r in old))
for result in (old, new):
    print("白色重新出现耗时（µs）", int(result[2]["at_us"]) - int(result[1]["at_us"]))


def check_reactions():
    from statistics import median

    with (ROOT / "loop.csv").open(encoding="utf-8") as data:
        cases = list(csv.DictReader(data))
    assert len(cases) == 24
    for tag in ("old1", "new1"):
        selected = [r for r in cases if r["version"] == tag]
        assert [int(r["pair"]) for r in selected] == list(range(1, 13))
        correct = 0
        for r in selected:
            assert r["bad"] == r["expired"] == "0"
            assert r["published"] == r["received"] == "6" and r["video_bytes"] == "833"
            assert [r[k] for k in ("first_seq", "first_inputs", "next_seq", "next_inputs")] == ["0", "1", "1", "2"]
            colors = list(map(int, r["gray"].split()))
            assert len(colors) == 6 and r["first_stamp"] == r["first_shown"] == "4"
            assert colors[3] < 30 and colors[4] > 200
            assert r["next_stamp"] == r["next_shown"]
            correct += int(colors[int(r["next_shown"]) - 1] > 200)
        assert correct == (12 if tag == "new1" else 0)
        print(tag, "第二次输入匹配白色", correct, "记录时延中位（µs）",
              median(int(r["next_total"]) for r in selected))


check_reactions()
