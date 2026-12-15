"""只读复核最近的 Capacity 样本。未到、过期、未确认的样本不补值。"""

import sys
from bisect import bisect_left
from pathlib import Path

from service import SEEDS, Trace, admissions, read, require, save, score

HERE = Path(__file__).resolve().parent


def offers(trace):
    # 按报告实际到达顺序取本端已知的最后原片交网时刻，不从仿真真值补包。
    by_frame = {}
    for feedback in sorted(
        (r for r in trace.feedback if r["processed_us"] != "NA"),
        key=lambda r: int(r["processed_us"]),
    ):
        for item in feedback["arrivals"].split("|"):
            key, _, time = item.partition(":")
            if not time or time == "NA":
                continue
            packet = trace.sent[int(key)]
            if packet["kind"] == "original":
                by_frame.setdefault(packet["frame"], []).append(
                    (int(feedback["processed_us"]), int(packet["at_us"]))
                )
    newest = None
    for m in read(trace.folder / "measures.csv"):
        if m["probe"] != "false" or m["verdict"] != "Capacity":
            continue
        at = int(m["at_us"])
        sent = max(t for processed, t in by_frame[m["id"]] if processed <= at)
        identity = (sent, int(m["id"]))
        if newest is None or identity > newest:
            newest = identity
            yield at, sent, m["id"], int(m["sample_bps"])


def observe(trace):
    evidence = list(offers(trace))
    stamps = [r[0] for r in evidence]
    require(stamps == sorted(stamps), "测量发生乱序")
    for f, tx in admissions(trace):
        now = int(f["captured_us"])
        pos = bisect_left(stamps, now)
        if not pos:
            yield None
            continue
        at, sent, source, rate = evidence[pos - 1]
        if now - sent > int(f["rate_stale_after_us"]):
            yield None
            continue
        yield {
            "frame": f["frame_id"],
            "source": source,
            "available_us": at,
            "sent_us": sent,
            "age_us": now - sent,
            "capacity_bps": rate,
            "target_bps": f["link_bps"],
            "measured": tx.delay,
            "target": tx.predict(now, int(f["link_bps"]), True),
            "capacity": tx.predict(now, rate, True),
            "truth": trace.queue(now),
        }


def burst(trace):
    """种子 5 的第 464 帧测量及其后第 483 帧开编。只在离线复核中使用丢失真值。"""
    first = trace.sent[4580:4584]
    require(
        all(
            p["frame"] == "464" and p["kind"] == "original" and p["at_us"] == "26166405"
            for p in first
        ),
        "第 464 帧原片已变",
    )
    report = trace.feedback[636]
    times = dict(item.split(":") for item in report["arrivals"].split("|"))
    arrivals = [trace.arrive[p["seq"]] for p in first]
    stamps = [int(times[p["seq"]]) for p in first]
    require(
        arrivals.index(min(arrivals)) == 0 and arrivals.index(max(arrivals)) == 2,
        "到达顺序已变",
    )
    span = max(stamps) - min(stamps)
    bits = sum(int(p["wire_bytes"]) for p in first[1:]) * 8
    rate = bits * 1_000_000 // span
    require(rate == 5_112_000, "单批样本复算错误")
    frame = trace.capture(27_399_726)
    require(
        frame["frame_id"] == "483"
        and int(trace.feedback[668]["processed_us"]) > 27_399_726,
        "开编顺序变化",
    )
    packets = trace.sent[4902:4966]
    start = int(packets[0]["at_us"])
    now = int(frame["captured_us"])
    require(
        trace.queue(start) == 0 and int(trace.sent[4966]["at_us"]) >= now,
        "未覆盖开编前的连续批次",
    )
    missing = [p for p in packets if p["seq"] not in trace.arrive]
    require(
        [p["seq"] for p in missing] == ["4947", "4952"]
        and all(p["kind"] == "parity" for p in missing),
        "丢失位置变化",
    )
    total = sum(int(p["wire_bytes"]) for p in packets)
    lost = sum(int(p["wire_bytes"]) for p in missing)
    elapsed = now - start
    truth = trace.queue(now)
    require(total - lost - elapsed == truth and truth == 6445, "瓶颈服务不连续")
    return {
        "measured_frame": 464,
        "first_us": min(arrivals),
        "last_us": max(arrivals),
        "report_span_us": span,
        "capacity_bps": rate,
        "admission_frame": 483,
        "start_us": start,
        "elapsed_us": elapsed,
        "sent": len(packets),
        "wire_bytes": total,
        "lost_bytes": lost,
        "old_rate_us": total * 8_000_000 // rate - elapsed,
        "exact_rate_us": total - elapsed,
        "truth_us": truth,
        "feedback_after_admission_us": int(trace.feedback[668]["processed_us"]) - now,
    }


def evaluate(front, rs, dest):
    dest.mkdir()
    save(dest / "burst.csv", [burst(Trace(rs / "s5", 5))])
    scores, examples = [], []
    for order, folder, seeds in (("front", front, range(1, 13)), ("rs", rs, SEEDS)):
        unavailable = 0
        rows = []
        for seed in seeds:
            for row in observe(Trace(folder / f"s{seed}", seed)):
                if row is None:
                    unavailable += 1
                else:
                    rows.append(dict(order=order, seed=seed, **row))
        for model in ("measured", "target", "capacity"):
            scores.append(
                dict(order=order, unavailable=unavailable, **score(rows, model))
            )
        examples.extend(
            r for r in rows if min(r["target"], r["capacity"]) == 0 < r["truth"]
        )
    save(dest / "capacity.csv", scores)
    save(dest / "capacity-misses.csv", examples)


def check():
    cases = read(HERE / "capacity-misses.csv")
    require(
        {(r["order"], r["seed"], r["frame"]) for r in cases}
        == {(r["order"], r["seed"], r["frame"]) for r in read(HERE / "misses.csv")},
        "与原有漏判清单不一致",
    )
    (event,) = read(HERE / "burst.csv")
    (record,) = [
        r
        for r in cases
        if r["order"] == "rs" and r["seed"] == "5" and r["frame"] == "483"
    ]
    require(
        event["old_rate_us"] == record["capacity"]
        and event["truth_us"] == record["truth"],
        "第 483 帧分解与整组结果不符",
    )
    for row in read(HERE / "capacity.csv"):
        total = 6531 if row["order"] == "front" else 3247
        require(int(row["frames"]) + int(row["unavailable"]) == total, "样本覆盖不全")
        if row["model"] == "capacity":
            require(int(row["false_empty"]) == 0, "出现新漏判")


if __name__ == "__main__":
    if sys.argv[1:]:
        evaluate(*map(Path, sys.argv[1:]))
        for path in Path(sys.argv[3]).glob("*.csv"):
            require(path.read_bytes() == (HERE / path.name).read_bytes(), str(path))
    check()
