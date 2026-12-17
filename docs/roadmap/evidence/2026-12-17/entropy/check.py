"""只读复核固定采集、完整控制回放和未通过的 Wi-Fi 降档试验。"""
import csv
import gzip
import math
from pathlib import Path
import runpy

HERE = Path(__file__).resolve().parent
RULE = runpy.run_path(str(HERE.parents[4] / "scripts" / "paired-compare.py"))


def table(name):
    with gzip.open(HERE / f"{name}.csv.gz", "rt", encoding="utf-8", newline="") as src:
        return list(csv.DictReader(src))


def trial(base, candidate):
    a, b = [RULE["load_strict"](HERE / f"{tag}.csv") for tag in (base, candidate)]
    assert a.keys() == b.keys() and len(a) == 1
    compare = RULE["regressions"]
    counts = len(list(compare(b, a))), len(list(compare(a, b)))
    print(candidate, "严格改善与退步", *counts)
    return counts


def same_source():
    rows = table("pair")
    original = table("base-frames")
    assert len(rows) == 705 and len(original) == 712
    for n, (row, source) in enumerate(zip(rows, original[7:], strict=True), 8):
        assert int(row["frame_id"]) == n
        for key in ("frame_id", "captured_us", "qp", "budget_bytes"):
            assert row[key] == source[key]
        assert row["baseline_bytes"] == source["payload_bytes"]
        assert row["baseline_y_sse"] == row["main_y_sse"]
        assert row["baseline_yuv_digest"] == row["main_yuv_digest"]
        assert len(row["ffmpeg_main_sha256"]) == 64
        assert row["ffmpeg_baseline_sha256"] == row["ffmpeg_main_sha256"]
    for start, end in ((8, 712), (69, 114), (339, 712)):
        part = rows[start - 8:end - 7]
        sums = [sum(int(r[k]) for r in part) for k in ("budget_bytes", "baseline_bytes", "main_bytes")]
        budget, before, now = sums
        print(start, end, *sums, f"少 {1 - now / before:.2%}，原片占份额 {now / budget:.2%}")


def pulse():
    rows = table("pulse")
    main = table("main-frames")
    by_qp = {q: [r for r in rows if int(r["input_qp61"]) == q] for q in (30, 29, 28)}
    for q, seq in by_qp.items():
        assert len(seq) == 100
        for n, row in enumerate(seq, 6):
            assert int(row["frame"]) == n
            assert row["baseline_bytes"] == main[n - 1]["payload_bytes"]
            assert int(row["luma_sse"]) == int(row["static_sse"]) + int(row["motion_sse"])
            if n < 61 or q == 30:
                assert row["baseline_bytes"] == row["bytes"]
            if n < 61:
                assert row["luma_sse"] == by_qp[30][n - 6]["luma_sse"]
        first = seq[55]
        psnr = 10 * math.log10(255**2 * 2560 * 1440 / int(first["luma_sse"]))
        print("第 61 帧 QP", q, first["bytes"], f"B，亮度 {psnr:.3f} dB，静止区误差", first["static_sse"])


def pressure():
    frames = table("wifi-base-frames")
    selected = frames[142:145]
    assert [r["frame_id"] for r in selected] == ["143", "144", "145"]
    assert all(r["qp"] == "51" and int(r["queue_delay_us"]) >= 50000 for r in selected)
    totals = [sum(int(r[k]) for r in selected)
              for k in ("payload_bytes", "budget_bytes", "after_profile_bytes")]
    assert totals == [5644, 4668, 18678]
    capture = lambda name: [r["captured_us"] for r in table(name + "-frames")]
    a, b = capture("wifi-base"), capture("wifi-limit")
    assert a[:145] == b[:145] and a[145] != b[145]
    print("Wi-Fi 首个采集差异", a[145], b[145], "原片、扣排队后、扣排队前", *totals)


if __name__ == "__main__":
    same_source()
    pulse()
    pressure()
    assert trial("base", "main") == (9, 2)
    assert trial("wifi-base", "wifi-limit") == (7, 6)
