"""从原始轨迹核对第 392 帧单点干预的六项退步，统计口径与 batch 保持一致。"""

import sys
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
ORDER = HERE.parent / "order"
sys.path.insert(0, str(ORDER))
import itertools

from cross import check_trace, events, require, save
from timeline import Trace, read

VIDEO = 28_999_710
EDGES = (0, 24_500_000, 28_975_000, VIDEO, 33_000_000)
WIRE = ("original", "parity", "rtx", "probe")
FIELDS = (
    "frames",
    "probe_bytes",
    "sent_bytes",
    "retransmitted",
    "net_lost",
    "picture_latency_p95_ms",
)


def waits(trace):
    changes = [
        (int(r["at_us"]), None)
        for r in read(trace.folder / "opportunities.csv")
        if r["source_changed"] == "true"
    ]
    shown = [(int(r["shown_us"]), r) for r in trace.frames if r["shown_us"] != "NA"]
    start = None
    result = []
    for at, picture in sorted(changes + shown, key=lambda event: event[0]):
        if picture is None:
            if start is None:
                start = at
        elif start is not None and int(picture["captured_us"]) >= start:
            result.append((at - start, start, int(picture["frame_id"])))
            start = None
    return sorted(result[1:])  # 首幅画面单列。


def stage(trace, low, high):
    counts = Counter()
    for pkt in trace.sent:
        if low <= int(pkt["at_us"]) < high:
            counts[pkt["kind"]] += int(pkt["wire_bytes"])
            counts["tx_lost"] += pkt["seq"] not in trace.arrive
            counts["rtx_sent"] += pkt["kind"] == "rtx"
            counts["tx"] += 1
    for msg in trace.feedback:
        if low <= int(msg["generated_us"]) < high:
            counts["rx_lost"] += msg["processed_us"] == "NA"
            counts["rx"] += 1
        if msg["processed_us"] != "NA" and low <= int(msg["processed_us"]) < high:
            counts["scheduled"] += (
                len(msg["scheduled"].split("|")) if msg["scheduled"] else 0
            )
    counts["frames"] = sum(low <= int(f["captured_us"]) < high for f in trace.frames)
    return counts


def packet_draw(trace, case):
    check_trace(trace.folder, 11, case)
    draws = 0
    for at, reverse, seq, arrived in events(trace.folder):
        if draws + 1 == 8960:
            require(arrived is None, "第 8960 次抽签未丢失")
            return {
                "draw": draws + 1,
                "at_us": at,
                "channel": "feedback" if reverse else "media",
                "seq": seq,
            }
        draws += 1 + int(arrived is not None)
    raise ValueError("抽签位置没有对应事件")


def encoder(trace):
    lines = (
        dict(s.split("=", 1) for s in line.split() if "=" in s)
        for line in (trace.folder / "encode.log").read_text().splitlines()
    )
    records = [
        r for r in lines if r["outcome"] == "encoded" and int(r["at_us"]) < VIDEO
    ]
    change = next(r for r in records if r["frame_id"] == "396")
    last = records[-1]
    require(last["kind"] == "Refine" and last["selected"] == "12", "细化终点不符")
    stop = next(
        r
        for r in read(trace.folder / "opportunities.csv")
        if int(r["at_us"]) > int(last["at_us"])
    )
    require(
        stop["decision"] == "unchanged" and stop["encoder_request"] == "false",
        "仍有细化请求",
    )
    due = int(last["at_us"]) + 2_000_000
    return {
        "budget_396": change["target"],
        "qp_396": change["selected"],
        "payload_396": trace.capture(24_633_087)["payload_bytes"],
        "last_refine": last["frame_id"],
        "last_refine_us": last["at_us"],
        "probe_due_us": due,
    }


def diagnosis(case, folder, reference, dest):
    trace = Trace(folder, 11)
    require(
        (folder / "phases.txt").read_text().split()[-1] == reference["fingerprint"],
        "会话指纹不同",
    )
    latency = waits(trace)
    rank = ((len(latency) - 1) * 95 + 99) // 100
    p95, _, frame = latency[rank]
    total = Counter()
    cursor = 0
    for low, high in itertools.pairwise(EDGES):
        part = stage(trace, low, high)
        total.update(part)
        cursor += 2 * (part["tx"] + part["rx"]) - part["tx_lost"] - part["rx_lost"]
        fields = (
            *WIRE,
            "frames",
            "scheduled",
            "rtx_sent",
            "tx",
            "rx",
            "tx_lost",
            "rx_lost",
        )
        dest.append(
            dict(
                case=case,
                start_us=low,
                end_us=high,
                **{k: part[k] for k in fields},
                draw_count=cursor,
                above_old_p95=sum(
                    us > 78359 and low <= at < high for us, at, _ in latency
                ),
            )
        )
    metrics = (
        total["frames"],
        total["probe"],
        sum(total[k] for k in WIRE),
        total["scheduled"],
        total["tx_lost"] + total["rx_lost"],
        f"{p95 / 1000:.1f}",
    )
    for key, value in zip(FIELDS, metrics, strict=True):
        require(str(value) == reference[key], f"{case} {key} 计算不符")
    return dict(
        case=case,
        **encoder(trace),
        **packet_draw(trace, case),
        waits=len(latency),
        index=rank,
        p95_us=p95,
        p95_frame=frame,
        **dict(zip(FIELDS, metrics, strict=True)),
    )


def baseline(path):
    (row,) = [r for r in read(path) if r["seed"] == "11" and r["name"] == "ms-05719"]
    return row


def run(front, single, corrected, dest):
    dest.mkdir()
    stages = []
    summary = []
    for case, folder, ref in [
        ("base", front, ORDER / "front.csv"),
        ("cap", single, ORDER / "dispatch/single.csv"),
        ("split", corrected, ORDER / "front.csv"),
    ]:
        summary.append(diagnosis(case, folder, baseline(ref), stages))
    save(dest / "stages.csv", stages)
    save(dest / "effects.csv", summary)
    for name in ("stages.csv", "effects.csv"):
        if (HERE / name).exists():
            require(
                (dest / name).read_bytes() == (HERE / name).read_bytes(),
                f"{name} 与归档不同",
            )


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
