"""对照两次同配置回放和确定性夹具，独立复查结算时刻、字节与交付。"""
import csv
import gzip
from pathlib import Path
import runpy

HERE = Path(__file__).resolve().parent
TICK = 6945


def read(name):
    path = HERE / name
    with (gzip.open(path, "rt") if name.endswith(".gz") else path.open()) as stream:
        return list(csv.DictReader(stream))


def flow():
    old, new = (read(f"fifo-{side}.csv.gz") for side in ("old", "new"))
    assert (len(old), len(new)) == (669, 830)
    assert [r["frame"] for r in old[:29]] == [r["frame"] for r in new[:29]]
    for a, b in zip(old[:29], new[:29]):
        assert (a["arrival_us"], a["wire_total"]) == (b["arrival_us"], b["wire_total"])
        assert int(b["step"]) >= int(a["step"])
    assert next(a["frame"] for a, b in zip(old, new) if a != b) == "11"
    for rows, peak, p95, steps in [
        (old, 121938, 158758, [120, 60, 30, 24, 30, 60, 120, 144]),
        (new, 109038, 136831, [120, 60, 30, 60, 120, 144]),
    ]:
        burst = [r for r in rows if int(r["step"]) < 144]
        assert len(burst) == 29 and int(burst[-1]["wire_total"]) == 88370
        assert max(int(r["wait_us"]) for r in rows) == peak
        latency = sorted(int(r["arrival_us"]) - int(r["step"]) * TICK for r in burst)
        assert latency[27] == p95
        switches = [b for a, b in zip(rows, rows[1:]) if a["fps"] != b["fps"]]
        assert [int(r["fps"]) for r in switches] == steps
        print("发布数、峰值排队、末原片 P95、恢复时刻、字节", len(rows), peak, p95,
              int(switches[-1]["step"]) * TICK, rows[-1]["wire_total"])


def worlds():
    baseline, final = (read(f"{name}.csv") for name in ("control", "final"))
    assert len(baseline) == len(final) == 4
    for a, b in zip(baseline, final):
        assert a.keys() == b.keys() and not a["error"] and not b["error"]
        assert [k for k in a if a[k] != b[k] and k != "wall_ms"] == []
        print(b["name"], b["frames"], b["fingerprint"])
    copies = read("retries.csv.gz")
    for case, count in (("office720", 43), ("office2160", 522)):
        for mode in ("control", "final"):
            subset = [r for r in copies if r["case"] == case and r["mode"] == mode]
            assert len(subset) == count
            assert all(int(r["arrived_us"]) > int(r["shown_us"]) for r in subset)
        print(case, "重传晚于显示", count)


def compression():
    game = read("game-frames.csv.gz")
    tail = game[338:]
    assert len(tail) == 374 and all(r["qp"] == "30" for r in tail)
    assert sum(int(r["payload_bytes"]) > int(r["budget_bytes"]) for r in tail) == 371
    assert sum(int(r["budget_bytes"]) for r in tail) == 6285623
    pairs = read("complexity.csv.gz")
    assert len(pairs) == len(game[7:]) == 705
    assert all((a["frame_id"], a["baseline_bytes"]) == (b["frame_id"], b["payload_bytes"])
               for a, b in zip(pairs, game[7:]))
    totals = [sum(int(x[k]) for x in pairs[-374:]) for k in
              ("baseline_bytes", "main_bytes", "high_bytes", "medium_bytes")]
    assert totals == [9239967, 7672975, 7921735, 7912184]
    for k, n in (("high_y_sse", 30), ("medium_y_sse", 38)):
        worse = [x["frame_id"] for x in pairs if int(x[k]) > int(x["base_y_sse"])]
        assert worse[0] == "9" and len(worse) == n
    print("相同采集后 374 帧的原片字节", totals)


def congestion():
    versions = read("burst.csv")
    assert [r["variant"] for r in versions] == ["burst-control", "burst-final", "guard1", "guard3"]
    assert [r["frames"] for r in versions] == ["758", "657", "787", "758"]
    for group in [versions, read("pressure.csv")]:
        control, current = group[0], group[-1]
        assert control["fingerprint"] and not current["error"]
        assert all(k in ("wall_ms", "variant") or control[k] == current[k] for k in control)
        print("真实编解码限速", current["name"], current["frames"], current["fingerprint"])
    flat = read("pressure-frames.csv.gz")
    assert {int(r["scale_permille"]) for r in flat} == {500}
    assert max(int(r["queue_delay_us"]) for r in flat if r["queue_delay_us"].isdigit()) == 49820
    table = read("burst-frames.csv.gz")
    def frames(name):
        return [{k: v for k, v in r.items() if k != "variant"} for r in table if r["variant"] == name]

    before = frames("burst-control")
    assert frames("guard3") == before
    for case, first in (("burst-final", "107"), ("guard1", "120")):
        assert next(a["frame_id"] for a, b in zip(before, frames(case)) if a != b) == first
    group = before[103:106]
    assert [int(r["payload_bytes"]) for r in group] == [1835, 1630, 1111]
    assert all(1012 < int(r["payload_bytes"]) <= int(r["budget_bytes"]) * 2 for r in group)
    assert all(int(r["payload_bytes"]) > int(r["budget_bytes"]) * 2 for r in before[116:119])
    assert before[119]["fps_cap"] == "120" and before[346]["fps_cap"] == "144"
    reports = read("burst-feedback.csv.gz")
    assert all("1858:NA|1859:NA" in r["arrivals"] for r in reports
               if r["seq"] == "132" and r["variant"] in ("burst-control", "guard3"))


def repair():
    rows = read("repair.csv")
    assert [int(r["retransmitted"]) for r in rows] == [43, 29, 35, 1, 13, 39]
    assert [int(r["third_budget_bytes"]) for r in rows] == [9907, 9907, 2476, 2476, 9907, 9907]
    assert rows[3]["third_queue_delay_us"] == "40899"
    assert int(rows[4]["third_shown_us"]) - int(rows[0]["third_shown_us"]) == 353
    assert all(r["fingerprint"] != rows[0]["fingerprint"] for r in rows[1:])
    print("五个补发候选均有回归，未采用")


def static_cost():
    rows = read("static.csv.gz")
    frames = read("static-frames.csv.gz")
    assert len(rows) == 64 and len(frames) == 64 * 15

    def series(group, field):
        values = {int(r["pair"]): int(r[field]) for r in rows if r["arm"] == group}
        return [values[i] for i in range(32)]

    base, trial = (series(g, "tx") for g in ("base", "trial"))
    assert [sorted(v)[30] for v in (base, trial)] == [802032, 739781]
    assert sum(b < a for a, b in zip(base, trial)) == 27
    assert [sorted(series(g, "rx"))[30] for g in ("base", "trial")] == [211110, 118926]
    waits = series("trial", "wait")
    assert sorted(waits)[30:] == [4865, 18224]
    assert max(w for _, w in sorted(zip(trial, waits))[-5:]) < 1000
    late = [int(r["wall"]) for r in frames if r["tick"] == "12"]
    assert len(late) == 64 and min(late) > 16667
    print("静止分段 32 对，第 12 拍全部超过 16,667 µs")


if __name__ == "__main__":
    static_cost()
    flow()
    congestion()
    repair()
    worlds()
    compression()
    rows = read("drag.csv.gz")
    assert len(rows) == 400
    reference = {}
    for r in rows:
        key = (r["case"], int(r["iteration"]))
        group = reference.setdefault(key, [])
        assert int(r["id"]) == len(group)
        group.append((r["width"], r["height"], r["bytes"], r["qp"], r["psnr"]))
    assert len(reference) == 16 and all(0 <= n < 4 for _, n in reference)
    assert all(t == reference[("baseline", 0)] and len(t) == 25 for t in reference.values())
    assert sum(int(r[2]) for r in reference[("baseline", 0)]) == 679275
    runpy.run_path(str(HERE / "bench.py"))["report"](rows)
    runpy.run_path(str(HERE / "codec.py"))["check"](HERE)
