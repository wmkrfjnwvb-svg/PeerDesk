"""只读复核固定采集、完整控制回放和未通过的 Wi-Fi 降档试验。"""
import csv
import gzip
import math
from pathlib import Path
import runpy
import statistics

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
    reports = [f for f in table("wifi-base-feedback") if f["processed_us"] != "NA"]
    sequences = [max((int(f["processed_us"]), int(f["seq"])) for f in reports
                     if int(f["processed_us"]) < int(row["captured_us"]))[1]
                 for row in selected]
    assert sequences == [88, 88, 89]
    capture = lambda name: [r["captured_us"] for r in table(name + "-frames")]
    a, b = capture("wifi-base"), capture("wifi-limit")
    assert a[:145] == b[:145] and a[145] != b[145]
    print("Wi-Fi 首个采集差异", a[145], b[145], "原片、扣排队后、扣排队前", *totals)


def intervals(tag):
    rows = table(tag + "-frames")
    shown = [int(r["shown_us"]) for r in rows if r["shown_us"] not in ("NA", "")]
    gaps = sorted(y - x for x, y in zip(shown, shown[1:]))
    values = [gaps[math.ceil(len(gaps) * p / 100) - 1] for p in (50, 95, 99, 100)]
    steady = [r for r in rows if int(r["captured_us"]) >= 3_000_000]
    body, share = [sum(int(r[k]) for r in steady) for k in ("payload_bytes", "budget_bytes")]
    print(tag, len(shown), "相邻间隔 µs", values, "后 3 秒", len(steady), body, share, f"{body/share:.2%}")
    return values


def picture(tag):
    def by_capture(name):
        return {r["captured_us"]: r for r in table(name + "-frames") if r["shown_us"] != "NA"}

    a, b = by_capture("base"), by_capture(tag)
    paired = a.keys() & b.keys()
    lower = sum(float(a[k]["luma_psnr_db"]) > float(b[k]["luma_psnr_db"]) for k in paired)
    later = sum(int(a[k]["shown_us"]) < int(b[k]["shown_us"]) for k in paired)
    print(tag, "同采集时点、亮度下降、显示推迟", len(paired), lower, later)
    return len(paired), lower, later


def blocked(tag):
    trains = {}
    for packet in table(tag + "-pacing"):
        if packet["group"] != "NA":
            trains.setdefault(packet["group"], []).append(int(packet["at_us"]))
    waits = {}
    for frame in table(tag + "-frames"):
        end, sent = (int(frame[k]) for k in ("encoded_us", "first_send_us"))
        for times in trains.values():
            if times[0] <= end < times[-1] <= sent:
                waits[int(frame["frame_id"])] = sent - end
    print(tag, "编码结束到首发，跨探测组尾部 µs", waits)
    return waits


def decode_cost(tag):
    rows = table(tag)
    if tag == "decode-simd":
        expected = {r["frame_id"]: r["baseline_yuv_digest"] for r in table("pair")}
        assert all(r["hash"] == expected[r["id"]] for r in rows)
    assert len(rows) == 2820
    for codec in ("0", "1"):
        sample = [r for r in rows if r["codec"] == codec]
        for turn in ("0", "1"):
            assert [int(r["id"]) for r in sample if r["round"] == turn] == list(range(8, 713))
        wall = sorted(int(r["wall_us"]) for r in sample)
        print("Baseline" if codec == "0" else "Main", "解码中位、P95 µs",
              statistics.median(wall), wall[math.ceil(len(wall) * 0.95) - 1])


def trains(tag):
    groups = {}
    padding = 0
    for row in table(tag + "-pacing"):
        if row["group"] == "NA":
            continue
        size = int(row["wire_bytes"])
        assert 0 < size <= 1200
        groups.setdefault(row["group"], []).append(row)
        if row["kind"] == "probe":
            padding += size
    with (HERE / (tag + ".csv")).open(encoding="utf-8") as f:
        session, = csv.DictReader(f)
    assert int(session["probe_bytes"]) == padding
    measures = table(tag + "-measures")
    original = {r["id"] for r in measures if r["probe"] == "false"}
    carried = set()
    for group, parts in groups.items():
        assert parts[0]["kind"] == parts[-1]["kind"] == "probe"
        sample, = [r for r in measures if r["probe"] == "true" and r["id"] == group]
        assert len(parts) == int(sample["sent"]) == int(sample["arrived"])
        assert int(sample["bytes"]) == sum(int(p["wire_bytes"]) for p in parts)
        assert int(sample["send_us"]) == int(parts[-1]["at_us"]) - int(parts[0]["at_us"])
        assert all(p["kind"] in {"probe", "original", "parity"} for p in parts)
        carried.update(p["frame"] for p in parts if p["kind"] == "original")
    assert not carried.intersection(original)
    print(tag, "组内图像", sorted(carried, key=int), "组数和实际填充", len(groups), padding)
    return sorted(map(int, carried))


def window_end(tag):
    frames = table(tag + "-frames")
    phase, = table(tag + "-freshness")
    seen = [r for r in frames if r["shown_us"] != "NA"]
    last = seen[-1]
    assert phase["frame_id"] == last["frame_id"]
    ages = sorted(int(r["shown_us"]) - int(r["captured_us"]) for r in seen)
    quantiles = tuple(ages[math.ceil(len(ages) * p / 100) - 1] for p in (50, 95, 99, 100))
    print(tag, "发布与实显", len(frames), len(seen), "采集到实显", quantiles,
          "末次未显示变化数", phase["pending_changes"], "对当时桌面", phase["shown_to_current_db"])
    return len(frames), len(seen), quantiles, int(phase["pending_changes"])


def prefix_cost():
    feedback = table("overlap-feedback")[33]
    assert feedback["seq"] == "33" and feedback["progress"] == "61:144"
    assert feedback["processed_us"] == "681007" and not feedback["scheduled"]
    seqs = {r.split(":")[0] for r in feedback["arrivals"].split("|") if r}
    prefix = [r for r in table("overlap-pacing") if r["frame"] == "61" and r["seq"] in seqs]
    assert [int(p["fragment"]) for p in prefix] == list(range(144))
    assert all(p["kind"] == "original" for p in prefix)
    credit = sum(int(p["wire_bytes"]) - 20 for p in prefix)
    assert credit == 169056
    calls = {r["at_us"]: r for r in table("overlap-opportunities")}
    assert int(calls["683142"]["recent_bytes"]) + credit == 208653
    assert calls["694250"]["recent_bytes"] == "243281"
    assert table("overlap-frames")[60]["settled_us"] == "701003"
    assert table("overlap-frames")[-1]["encoded_us"] == "5998270"
    assert table("overlap-freshness")[0]["end_us"] == "5998320"
    print("第 61 帧已确认的原片包体", credit)


if __name__ == "__main__":
    same_source()
    pulse()
    pressure()
    assert trial("base", "main") == (9, 2)
    assert trial("wifi-base", "wifi-limit") == (7, 6)
    assert trial("base", "refresh") == (11, 0)
    assert intervals("base") == [8102, 12583, 17200, 93748]
    assert intervals("refresh") == [8116, 12605, 17313, 49197]
    assert picture("refresh") == (259, 0, 132)
    assert blocked("refresh") == {2: 29667, 5: 27522, 8: 28912, 14: 29046}
    decode_cost("decode")
    decode_cost("decode-simd")
    assert trial("base", "train") == (11, 0)
    assert picture("train") == (252, 0, 131)
    assert intervals("train") == [8118, 12532, 17164, 80110]
    assert trains("train") == [2, 9, 15]
    assert trial("base", "reuse") == (11, 1)
    assert intervals("reuse") == [8118, 12530, 22941, 69413]
    assert picture("reuse") == (253, 1, 132)
    assert trains("reuse") == [2, 7, 15]
    assert trial("base", "overlap") == (11, 0)
    assert intervals("overlap") == [8085, 12562, 17160, 80110]
    assert trains("overlap") == [2, 9, 15]
    assert picture("overlap") == (229, 0, 98)
    assert window_end("base") == (712, 712, (8519, 12604, 16151, 91341), 3)
    assert window_end("overlap") == (718, 717, (8417, 11985, 15600, 51476), 4)
    prefix_cost()
    assert trial("base", "prefix") == (11, 0)
    assert intervals("prefix") == [8114, 12536, 16682, 80110]
    assert trains("prefix") == [2, 9, 15]
    assert picture("prefix") == (227, 0, 112)
    assert window_end("prefix") == (718, 718, (8415, 11970, 15573, 51476), 5)
    calls = {r["at_us"]: r for r in table("prefix-opportunities")}
    assert calls["685919"]["recent_bytes"] == "39597"
    call = calls["694250"]
    assert call["decision"] == "start" and call["rate_window_bytes"] == "139125"
    assert int(call["recent_bytes"]) == 243281 - 144 * (1194 - 20) == 74225
    assert table("prefix-frames")[62]["shown_us"] == "709530"
    assert table("prefix-frames")[60]["settled_us"] == "701003"
    assert trial("base", "preview") == (7, 2)
    assert intervals("preview") == [8112, 12529, 17161, 81720]
    assert picture("preview") == (677, 0, 30)
    assert window_end("preview") == (712, 712, (8400, 12485, 15857, 79313), 3)
    old, small = table("base-frames"), table("preview-frames")
    assert old[:7] == small[:7]
    assert small[7]["shown_us"] == "220940" and old[7]["shown_us"] == "232968"
    assert small[7]["settled_us"] == old[7]["settled_us"] == "241002"
    assert small[8]["captured_us"] == "252707" and old[8]["captured_us"] == "241599"
    train = [r for r in table("preview-pacing") if r["group"] == "1073741827"]
    assert (len(train), train[0]["at_us"], train[-1]["at_us"]) == (52, "225000", "254121")
    assert trial("base", "anchor") == (6, 3)
    assert intervals("anchor") == [8123, 12532, 23948, 81720]
    assert picture("anchor") == (709, 0, 33)
    assert window_end("anchor") == (712, 712, (8423, 12486, 16005, 79313), 3)
    follow = table("anchor-frames")
    assert follow[:7] == small[:7]
    assert follow[7] == dict(small[7], settled_us="241001")
    assert follow[8]["captured_us"] == old[8]["captured_us"] == "241599"
    deferred = [r for r in table("anchor-pacing") if r["group"] == "1073741827"]
    assert (len(deferred), deferred[0]["at_us"], deferred[-1]["at_us"]) == (52, "250000", "279121")
