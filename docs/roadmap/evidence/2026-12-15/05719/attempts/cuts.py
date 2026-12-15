"""从发送历史重算每次降档的帧样本。链路真实出队只作离线比较。"""

import csv
import re
import sys
from bisect import bisect_right
from collections import defaultdict
from pathlib import Path

from compare import matrix
from results import HERE, read, require, save


def intervals(folder):
    departures = {}
    received = defaultdict(list)
    with (folder / "network.csv").open() as f:
        for row in csv.DictReader(f):
            frame, seq, detail = row["frame_id"], row["media_seq"], row["detail"]
            if row["function"] == "sim.schedule" and seq != "NA":
                departures[seq] = int(re.search(r"depart_us=(\d+)", detail)[1])
            if (
                row["function"] == "history.resolve"
                and frame != "NA"
                and "recv_us=Some" in detail
            ):
                size = int(re.search(r"bytes=(\d+)", detail)[1])
                at = int(re.search(r"recv_us=Some\((\d+)\)", detail)[1])
                received[frame].append((at, departures[seq], size))
    return received


def sample(rows, column):
    duration = max(r[column] for r in rows) - min(r[column] for r in rows)
    lead = min(rows, key=lambda r: r[column])
    remaining = sum(r[2] for r in rows) - lead[2]
    return duration, remaining * 1_000_000 // duration * 8


def cuts(folder, version, peaks):
    received = intervals(folder)
    sent = defaultdict(list)
    for packet in read(folder / "pacing.csv"):
        if packet["kind"] == "original":
            sent[packet["frame"]].append(int(packet["wire_bytes"]))
    ends = [int(r["end_us"]) for r in read(folder / "freshness.csv")]
    for r in read(folder / "measures.csv"):
        pre, post = int(r["capacity_before_bps"]), int(r["capacity_after_bps"])
        if post > pre and post > 8_000_000 and r["probe"] == "false":
            frame = r["id"]
            rows = received[frame]
            rx, arrival = sample(rows, 0)
            service, output = sample(rows, 1)
            limit = int(r["trial_limit_bytes_per_s"]) * 8
            admitted = min(arrival, limit)
            require(
                rx == int(r["recv_us"]) and admitted == int(r["sample_bps"]),
                "上调输入变化",
            )
            require(
                r["verdict"] == "AtLeast" and r["evidence"] == "Unconfirmed",
                "采信种类变化",
            )
            require(post == min(admitted, pre * 1500 // 1000), "不是原有上调幅度")
            peaks.append(
                {
                    "version": version,
                    "at_us": r["at_us"],
                    "frame": frame,
                    "arrived": len(rows),
                    "lost": r["lost"],
                    "send_us": r["send_us"],
                    "depart_us": service,
                    "report_us": rx,
                    "depart_bps": output,
                    "measured_bps": arrival,
                    "trial_bps": limit,
                    "sample": admitted,
                    "capacity_before": pre,
                    "capacity_after": post,
                }
            )
        if pre <= post:
            continue
        frame = r["id"]
        rows = received[frame]
        require(
            r["probe"] == "false" and r["verdict"] == "Capacity", "并非原片容量样本"
        )
        require(
            len(rows) == int(r["arrived"])
            and len(sent[frame]) == int(r["sent"])
            and sum(sent[frame]) == int(r["bytes"]),
            f"未对齐首发 {version} {frame}",
        )
        rx, arrival = sample(rows, 0)
        service, output = sample(rows, 1)
        require(rx == int(r["recv_us"]), "接收跨度变化")
        require(
            arrival == int(r["sample_bps"]),
            f"速率变化 {version} {frame} {arrival} {r['sample_bps']}",
        )
        yield {
            "version": version,
            "phase": bisect_right(ends, int(r["at_us"])),
            "at_us": r["at_us"],
            "frame": frame,
            "evidence": r["evidence"],
            "arrived": len(rows),
            "lost": r["lost"],
            "send_us": r["send_us"],
            "depart_us": service,
            "report_us": rx,
            "delta_us": rx - service,
            "depart_bps": output,
            "measured_bps": arrival,
            "capacity_before": pre,
            "capacity_after": post,
            "target_after": r["rate_after_bps"],
        }


def run(base, question, evidence, dest):
    dest.mkdir()
    trials = matrix(HERE)
    table = []
    peaks = []
    for version, folder in [
        ("base", base),
        ("question", question),
        ("evidence", evidence),
    ]:
        t = next(r for r in trials[version].values() if r["seed"] == "5")
        require(
            (folder / "phases.txt").read_text().split()[-1] == t["fingerprint"],
            "批量指纹不符",
        )
        rows = list(cuts(folder, version, peaks))
        require(len(rows) == int(t["rate_cuts"]), "容量降低次数与整场计数不一致")
        table.extend(rows)
    save(dest / "peaks.csv", peaks)
    if (HERE / "peaks.csv").exists():
        require(
            read(HERE / "peaks.csv") == read(dest / "peaks.csv"), "上调核对结果变化"
        )
    save(dest / "cuts.csv", table)
    if (HERE / "cuts.csv").exists():
        require(read(HERE / "cuts.csv") == read(dest / "cuts.csv"), "降档核对结果变化")


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
