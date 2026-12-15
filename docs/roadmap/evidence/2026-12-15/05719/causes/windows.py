"""用 pacing、feedback 独立复算原片速率，核对新旧版轨迹并对照单批风险。"""

import re
import runpy
import sys
from collections import Counter, defaultdict
from pathlib import Path

from causes import HERE, read, require, save

OLD = HERE.parents[2] / "2026-12-14/05719/feedback-chain/band"
events = runpy.run_path(str(OLD / "compare.py"))["events"]


def check_files(old, new):
    names = {p.name for p in old.iterdir()}
    require(len(names) == 12 and names == {p.name for p in new.iterdir()}, "缺少日志")
    for name in names - {"measures.csv", "trace.txt"}:
        require(events(old / name) == events(new / name), f"{new} {name} 行为变化")
    # 只替换两条旧的诊断文字，保留所有时间、数值、行序。
    text = (new / "trace.txt").read_text()
    text = re.sub(
        r"试发上调（(\d+) kbps），未证实独立下界",
        r"一帧收得和发得一样快（\1 kbps），链路至少这么宽",
        text,
    )
    text = re.sub(
        r"接收侧降速（(\d+) kbps，拉长 (\d+) ms），未证实独立容量",
        r"一帧收得比发得慢（\1 kbps，拉长 \2 ms），瓶颈在限速",
        text,
    )
    require(text == (old / "trace.txt").read_text(), f"{new} 控制时间线变化")


def packets(folder):
    originals = {}
    first = {}
    reports = defaultdict(list)
    for p in read(folder / "pacing.csv"):
        if p["kind"] == "original":
            originals[p["seq"]] = p
            first.setdefault(p["frame"], p)
    msgs = (m for m in read(folder / "feedback.csv") if m["processed_us"] != "NA")
    seen = set()
    for m in sorted(msgs, key=lambda r: int(r["processed_us"])):
        for item in m["arrivals"].split("|"):
            key, _, stamp = item.partition(":")
            if key in seen or key not in originals:
                continue
            seen.add(key)
            if stamp and stamp != "NA":
                p = originals[key]
                reports[p["frame"]].append(
                    (
                        int(m["processed_us"]),
                        int(p["at_us"]),
                        int(stamp),
                        int(p["wire_bytes"]),
                    )
                )
    return first, reports


def evidence(m, all_arrivals):
    delivered = [r for r in all_arrivals if r[0] <= int(m["at_us"])]
    require(len(delivered) == int(m["arrived"]), f"{m['id']} 已确认数量不符")
    sends = [s for _, s, _, _ in delivered]
    receives = [r for _, _, r, _ in delivered]
    duration = max(receives) - min(receives)
    width = max(sends) - min(sends)
    require(duration == int(m["recv_us"]) and duration > 0, "接收跨度不符")
    leading = min(delivered, key=lambda r: r[2])
    volume = (sum(r[3] for r in delivered) - leading[3]) * 1_000_000
    received = volume // duration * 8
    matched = volume // width * 8 if width >= 2000 else None
    if m["verdict"] == "Capacity":
        kind = "Capacity" if matched else "ReceiverOnly"
    else:
        require(m["verdict"] == "AtLeast", "无控制决定")
        kind = "LowerBound" if matched and m["arrived"] == m["sent"] else "Unconfirmed"
    rate = min(received, matched) if kind == "LowerBound" else received
    return kind, rate, str(matched) if matched else "NA", width


def check_seed(old, new, seed):
    check_files(old, new)
    first, reports = packets(new)
    counts = Counter()
    before = read(old / "measures.csv")
    current = read(new / "measures.csv")
    for prior, m in zip(before, current, strict=True):
        pace = prior.pop("pace_bytes_per_s")
        require(all(m[k] == v for k, v in prior.items()), f"{seed} {m['id']} 控制改变")
        if m["probe"] == "true":
            require(
                all(
                    m[k] == "NA"
                    for k in (
                        "dispatch_bps",
                        "trial_limit_bytes_per_s",
                        "pace_bytes_per_s",
                        "evidence",
                    )
                ),
                "探测混入媒体",
            )
            continue
        release = first[m["id"]]["rate_bps"]
        require(
            m["dispatch_bps"] == release
            and int(m["pace_bytes_per_s"]) == int(release) // 8,
            "批次错配",
        )
        require(m["trial_limit_bytes_per_s"] == pace, "试发上限改变")
        counts["frames"] += 1
        counts["changed_pace"] += pace != m["pace_bytes_per_s"]
        if m["evidence"] == "NA":
            require(m["evidence_bps"] == "NA", "未发布却有速率")
            counts["no_observation"] += 1
            continue
        kind, bps, matched, _ = evidence(m, reports[m["id"]])
        actual = (m["evidence"], int(m["evidence_bps"]), m["matched_send_bps"])
        require(
            actual == (kind, bps, matched),
            f"{seed} {m['id']} {actual} 与 {(kind, bps, matched)} 不符",
        )
        counts[kind] += 1
    return dict(
        seed=seed,
        **{
            k: counts[k]
            for k in (
                "frames",
                "changed_pace",
                "Capacity",
                "LowerBound",
                "ReceiverOnly",
                "Unconfirmed",
                "no_observation",
            )
        },
    )


def run(before, current, dest):
    rows = [check_seed(before / f"s{s}", current / f"s{s}", s) for s in range(1, 13)]
    require(sum(r["frames"] for r in rows) == 6422, "非探测测量数变化")
    save(dest, rows)
    if (HERE / "windows.csv").exists():
        require(
            dest.read_bytes() == (HERE / "windows.csv").read_bytes(),
            "逐种子统计与归档不同",
        )


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
