"""只从同一世界的归档核对服务时间、接收端积压和画面时点。"""
import csv
from pathlib import Path

ROOT = Path(__file__).resolve().parent


def rows(folder, name):
    with (folder / (name + ".csv")).open(encoding="utf-8") as f:
        return list(csv.DictReader(f))


def quantile(values, pct):
    return sorted(values)[(len(values) * pct - 1) // 100]


def inspect(folder, replay=False):
    frames = rows(folder, "frames")
    shown = [r for r in frames if r["shown_us"] != "NA"]
    lag = [int(r["shown_us"]) - int(r["captured_us"]) for r in shown]
    times = [int(r["shown_us"]) for r in shown]
    gaps = [b - a for a, b in zip(times, times[1:])]
    totals, = rows(folder, "decode_totals")
    result, = rows(folder, "result")
    work = rows(folder, "decode")
    reports = rows(folder, "decode_receipts")
    assert result["world_hash"] == ("5d8ede0378df0eda" if replay else "abddf5ca2062f4de")
    assert int(result["frames"]) == len(frames)
    assert len(reports) == int(totals["accepted"])
    assert len(shown) == sum(r["shown"] == "true" for r in work)
    jobs = {r["frame_id"]: r for r in work}
    assert all(int(jobs[r["frame_id"]]["ready_us"]) == int(r["shown_us"]) for r in shown)
    for job, r in enumerate(work, 1):
        cost = (150_703 if job == 13 else 50_013) if replay else max(50_013, int(r["wall_us"]))
        assert int(r["charged_us"]) == cost
    for r in reports:
        done = jobs[r["frame_id"]]
        assert done["completed"] == "true"
        assert int(done["ready_us"]) <= int(r["sent_us"]) <= int(r["received_us"])
    latest = sum(r["latest"] == "true" for r in reports)
    before = sum(int(r["received_us"]) <= int(frames[int(r["frame_id"])]["captured_us"])
                 for r in reports if int(r["frame_id"]) < len(frames))
    print(folder.relative_to(ROOT), "发布", len(frames), "实显", len(shown), "未完成", totals["unfinished"],
          "接收报告", len(reports), "同末帧", latest, "下一帧开编前已收到", before)
    print("采集到显示 P50/P95/最大值（µs）", *(quantile(lag, p) for p in (50, 95, 100)),
          "显示间隔 P95/P99/最大值", *(quantile(gaps, p) for p in (95, 99, 100)))
    print("正向 B", result["sent_bytes"], "反向 B", totals["feedback_bytes"],
          "其中阶段增量 B", totals["stage_added_wire_bytes"], "亮度 P10", result["shown_psnr_p10_min"])
    return frames, lag, latest, before


if __name__ == "__main__":
    baseline, wait, matches, early = inspect(ROOT / "base")
    assert (len(baseline), len(wait), matches, early) == (178, 118, 1, 0)
    assert quantile(wait, 95) == 1_901_563

    paced, after, _, _ = inspect(ROOT / "pace")
    assert (len(paced), len(after)) == (120, 118)
    assert quantile(after, 95) == 118_072
    assert all(a <= b for a, b in zip(after, wait, strict=True))
    assert sum(a < b for a, b in zip(after, wait)) == 110
    assert all(a["shown_us"] == b["shown_us"] for a, b in zip(baseline, paced))
    old = rows(ROOT / "base", "opportunities")
    new = rows(ROOT / "pace", "opportunities")
    a, b = next((a, b) for a, b in zip(old, new) if a != b)
    assert a["at_us"] == b["at_us"] == "333330"
    print("首次决策差异（µs）", a["at_us"], a["decision"], "→", b["decision"])
    changes = []
    for name in ("base", "pace"):
        features = rows(ROOT / name, "features")
        events = [(row["t_ms"], row["rate_bps"]) for i, row in enumerate(features)
                  if not i or row["rate_bps"] != features[i-1]["rate_bps"]]
        changes.append(events)
        rank = len(features) * 50 // 1000
        p5 = sorted(int(row["rate_bps"]) // 1000 for row in features)[rank]
        print(name, "有效网络观察", len(features), "按条 P5 取第", rank + 1, "项", p5, "kbps")
        result, = rows(ROOT / name, "result")
        assert int(result["rate_p5_kbps"]) == p5
        assert result["rate_time_p5_kbps"] == "16871"
    assert changes[0] == changes[1]
    print("两版估计值变化相同（ms，bps）", changes[0])

    # 另存第一轮实际服务超过下界的失败，不能用配对结果覆盖。
    slow, waits, _, _ = inspect(ROOT / "slow")
    costly = [r for r in rows(ROOT / "slow", "decode") if int(r["charged_us"]) > 50_013]
    assert [(r["frame_id"], r["charged_us"]) for r in costly] == [("13", "150703")]
    assert (len(slow), len(waits)) == (173, 116)

    slow_ops = rows(ROOT / "slow", "opportunities")
    a, b = next((a, b) for a, b in zip(new, slow_ops) if a != b)
    assert (a["at_us"], a["decision"], b["decision"]) == ("766659", "cadence", "start")
    print("慢服务后第一次开编分歧", a["at_us"], a["decision"], "→", b["decision"])
    for name, frames in (("pace", paced), ("slow", slow)):
        reports = rows(ROOT / name, "decode_receipts")
        eligible = []
        for opportunity in rows(ROOT / name, "opportunities"):
            t = int(opportunity["at_us"])
            ids = [int(r["frame_id"]) for r in reports if int(r["received_us"]) <= t][-2:]
            if len(ids) < 2:
                continue
            ages = [t - int(frames[i-1]["first_send_us"]) for i in ids]
            if max(ages) <= 250_000:
                eligible.append(t)
            if t == 766_659:
                print(name, "最近两个已接收帧号", ids, "首次发送距今", ages)
        print(name, "两份同时满足 250ms 的最后一次机会", max(eligible))
        if name == "slow":
            assert max(eligible) == 733_326


    # 相同的慢服务时序分别交给原版和独立核对设备信号时效的补丁。
    jitter = ROOT / "jitter"
    plain, waits, _, _ = inspect(jitter / "base", replay=True)
    paced, latest, _, _ = inspect(jitter / "pace", replay=True)
    assert (len(plain), len(paced), len(waits), len(latest)) == (178, 118, 116, 116)
    assert all(a["shown_us"] == b["shown_us"] for a, b in zip(plain, paced))
    assert all(a <= b for a, b in zip(latest, waits, strict=True))
    assert sum(a < b for a, b in zip(latest, waits)) == 108
    assert (quantile(waits, 95), quantile(latest, 95)) == (1_968_893, 150_163)
    a, b = next((a, b) for a, b in zip(slow_ops, rows(jitter / "pace", "opportunities")) if a != b)
    assert (a["at_us"], a["decision"], b["decision"]) == ("766659", "start", "cadence")
    for side in ("base", "pace"):
        frames = rows(jitter / side, "frames")
        tasks = rows(jitter / side, "decode")
        # 终点 180 次采集，每次间隔 33,333 微秒。以实际的首次入队和头三个任务的空闲为准。
        elapsed = 180 * 33_333
        idle = sum(int(task["started_us"]) - int(prev["ready_us"])
                   for task, prev in zip(tasks[1:3], tasks[:2]))
        capacity = (elapsed - int(tasks[0]["started_us"]) - idle - (150_703 - 50_013)) // 50_013
        media = sum(int(r["media_bytes"]) for r in frames if r["shown_us"] == "NA")
        assert capacity == 116
        print(side, "保留起步空闲时最多完成", capacity, "终点尚未显示的原片 B", media)
