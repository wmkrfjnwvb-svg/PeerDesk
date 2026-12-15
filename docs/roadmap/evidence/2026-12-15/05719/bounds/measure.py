"""核对交付证据与试发目标。真实出队和 8 Mbps 只用于事后分组。"""

import csv
import sys
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "receipts"))
from verify_rates import arrival_clocks, read, require, sample


def save(path, rows):
    with path.open("x", encoding="utf-8", newline="") as f:
        w = csv.DictWriter(f, fieldnames=rows[0], lineterminator="\n")
        w.writeheader()
        w.writerows(rows)


def proof(row, packets):
    recv, raw = sample(packets, 0)
    depart, service = sample(packets, 1)
    actual, _ = sample(packets, 3)
    require(
        len(packets) == int(row["arrived"]) and recv == int(row["recv_us"]),
        "确认窗口不同",
    )
    first = min(packets, key=lambda packet: packet[0])
    n = sum(p[2] for p in packets) - first[2]
    uncertainty = 3 * int(row["jitter_us"])
    matched = int(row["matched_send_bps"])
    require(matched == n * 1_000_000 // int(row["send_us"]) * 8, "独立发送测量错误")
    return {
        "bytes": n,
        "depart_us": depart,
        "actual_us": actual,
        "recv_us": recv,
        "jitter_range_us": uncertainty,
        "matched_bps": matched,
        "service_bps": service,
        "old_bps": min(raw, matched),
        "bound_bps": min(matched, n * 1_000_000 // (recv + uncertainty) * 8),
    }


def usage(events, frames):
    """到下一次调速为止，实收线路每微秒可出队 1 B。这里不计补发和别的流量。"""
    changes = [r for r in events if r["capacity_after_bps"] != r["capacity_before_bps"]]
    for i, r in enumerate(changes):
        if r["probe"] == "true" or int(r["capacity_after_bps"]) <= int(
            r["capacity_before_bps"]
        ):
            continue
        start = int(r["at_us"])
        end = int(changes[i + 1]["at_us"]) if i + 1 < len(changes) else 33_000_000
        selected = [f for f in frames if start < int(f["captured_us"]) <= end]
        row = {"captures": len(selected), "over_interval": "", "queued": ""}
        if int(r["rate_after_bps"]) > 8_000_000:
            require(
                all(f["link_bps"] == r["rate_after_bps"] for f in selected),
                "目标与实用码率不一致",
            )
            row["over_interval"] = " ".join(
                f["frame_id"]
                for f in selected
                if int(f["media_bytes"]) + int(f["parity_bytes"])
                > int(f["interval_us"])
            )
            row["queued"] = " ".join(
                f["frame_id"] for f in selected if int(f["queued_bytes"]) > 0
            )
        yield row


def compare(arm, old, new, proofs, events):
    for name in ("frames.csv", "pacing.csv"):
        require(
            (old / name).read_bytes() == (new / name).read_bytes(),
            f"{arm} {name} 发生变化",
        )
    prior, current = [read(d / "measures.csv") for d in (old, new)]
    groups = arrival_clocks(new)
    spent = usage(current, read(new / "frames.csv"))
    for a, b in zip(prior, current, strict=True):
        fields = {"arm": arm, "frame": b["id"], "at_us": b["at_us"]}
        if b["evidence"] == "LowerBound":
            require(b["sent"] == b["arrived"], "缺失原片不能证实下界")
            checks = proof(b, groups[b["id"]])
            require(
                int(a["evidence_bps"]) == checks["old_bps"]
                and int(b["evidence_bps"]) == checks["bound_bps"],
                f"{arm} 两端测量不同",
            )
            proofs.append(
                fields
                | checks
                | {"trial_bps": b["sample_bps"], "target_bps": b["rate_after_bps"]}
            )
            a["evidence_bps"] = b["evidence_bps"]
        require(a == b, f"{arm} 帧 {b['id']} 证据以外的测量有变")
        if b["probe"] == "true" or int(b["capacity_after_bps"]) <= int(
            b["capacity_before_bps"]
        ):
            continue
        events.append(
            fields
            | next(spent)
            | {
                k: b[k]
                for k in (
                    "sent",
                    "lost",
                    "send_us",
                    "recv_us",
                    "jitter_us",
                    "evidence",
                    "capacity_before_bps",
                    "capacity_after_bps",
                    "rate_after_bps",
                )
            }
        )
    return len(current)


def summarize(events):
    over = [r for r in events if int(r["rate_after_bps"]) > 8_000_000]
    return (
        len(events),
        len(over),
        sum(int(r["recv_us"]) < 4000 for r in over),
        sum(int(r["recv_us"]) <= 3 * int(r["jitter_us"]) for r in over),
        sum(r["evidence"] == "Unconfirmed" for r in over),
    )


def check(proofs, events):
    counts = Counter(r["arm"] for r in events)
    require(len(counts) == 13 and len(proofs) == 13, "必须包含完整的 12 场和问答种子 5")
    line = [r for r in events if r["arm"] != "exchange"]
    exchange = [r for r in events if r["arm"] == "exchange"]
    peaks = [r for r in exchange if int(r["capacity_after_bps"]) > 8_000_000]
    require(
        len(peaks) == 42
        and [r["frame"] for r in peaks if r["evidence"] == "LowerBound"] == ["496"],
        "问答峰值集合不同",
    )
    (frame,) = [r for r in proofs if r["arm"] == "exchange" and r["frame"] == "496"]
    require(
        [
            int(frame[k])
            for k in (
                "bytes",
                "depart_us",
                "actual_us",
                "recv_us",
                "trial_bps",
                "bound_bps",
                "target_bps",
            )
        ]
        == [18522, 18522, 15917, 15750, 9408000, 6746616, 6585600],
        "第 496 帧时钟或速率不同",
    )
    for rows, expected in (
        (line, (729, ["s3/444 445", "s11/387", "s11/395"], ["s11/397"])),
        (exchange, (65, [], [])),
    ):
        over = [r for r in rows if int(r["rate_after_bps"]) > 8_000_000]
        workload = sum(int(r["captures"]) for r in over)
        heavy, queued = (
            [r["arm"] + "/" + r[field] for r in over if r[field]]
            for field in ("over_interval", "queued")
        )
        require(
            (workload, heavy, queued) == expected,
            f"编码负载有变化 {workload} {heavy} {queued}",
        )
    for name, rows, expected in (
        ("横带 12 场", line, (500, 128, 128, 124, 128)),
        ("问答种子 5", exchange, (46, 11, 11, 11, 11)),
    ):
        result = summarize(rows)
        require(
            result == expected,
            f"{name} 统计不一致 {result}",
        )
        print(
            name, "原片上调、目标超过线路、短于 4 ms、不超过三倍抖动、未证实", *result
        )


def main():
    if len(sys.argv) == 1:
        check(read(HERE / "proof.csv"), read(HERE / "rises.csv"))
        return
    old, new, before, after, dest = map(Path, sys.argv[1:])
    proofs, events = [], []
    count = sum(
        compare(f"s{i}", old / f"s{i}", new / f"s{i}", proofs, events)
        for i in range(1, 13)
    )
    print("横带 12 场逐条核对", count)
    print("问答种子 5 逐条核对", compare("exchange", before, after, proofs, events))
    check(proofs, events)
    dest.mkdir(parents=True, exist_ok=True)
    save(dest / "proof.csv", proofs)
    save(dest / "rises.csv", events)


if __name__ == "__main__":
    main()
