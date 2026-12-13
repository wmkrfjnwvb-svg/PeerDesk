"""用同次 trace --departures 的反馈、补片原因、出队和实显逐片对账。"""
import argparse
from collections import deque
import csv
from pathlib import Path
import runpy
import sys

rows = runpy.run_path(str(Path(__file__).with_name("ack_evidence.py")))["rows"]
COLUMNS = ("trace report frame fragment sent_us wait_us decision_us seq departed_us "
           "wire_bytes arrived_us shown_us status").split()


def verify(condition, description):
    if not condition:
        raise ValueError(description)


def details(folder):
    with (folder / "debug.csv").open(encoding="utf-8", newline="") as stream:
        log = csv.DictReader(stream)
        verify(log.fieldnames == "at_us event seq frame_id detail".split(), "debug.csv 列不符")
        for row in log:
            if row["event"] not in ("retry", "feedback"):
                continue
            verify(None not in row and None not in row.values(), f"debug.csv 第 {log.line_num} 行不完整")
            pairs = row["detail"].split()
            fields = dict(item.split("=", 1) for item in pairs)
            verify(len(fields) == len(pairs), f"debug.csv 第 {log.line_num} 行字段重复")
            yield row, fields


def check_deferred(report, batch, outstanding):
    for row, info in batch:
        if info["reason"] != "awaiting_receipt":
            continue
        key = row["frame_id"], info["fragment"], info["sent_us"]
        copy = outstanding.pop(key, None)
        verify(copy is not None, f"补片 {key} 未交网或已延后")
        arrivals = report.get("arrivals")
        verify(arrivals, f"反馈 {report['seq']} 缺少覆盖范围")
        through = int(arrivals.split("|")[-1].split(":")[0])
        verify(0 < (copy - through) % (1 << 32) < (1 << 31),
               f"反馈 {report['seq']} 已覆盖补片 {copy}")


def requested(folder, outstanding):
    reports = {r["seq"]: r for r in rows(folder, "feedback", "seq processed_us scheduled")
               if r["processed_us"] != "NA"}
    batch = []
    for row, info in details(folder):
        seq = row["seq"]
        verify(seq in reports and row["at_us"] == reports[seq]["processed_us"], f"反馈 {seq} 未处理或时钟不符")
        if row["event"] == "retry":
            batch.append((row, info))
            continue
        report = reports.pop(seq)
        selected = check_report(report, info, batch)
        check_deferred(report, batch, outstanding)
        yield from selected
        batch.clear()
    verify(not reports and not batch, "反馈表与调试表未配对")


def check_report(report, summary, batch):
    seq = report["seq"]
    totals = dict.fromkeys(("early", "unsent", "capped", "requested", "scheduled"), 0)
    selected = []
    for row, info in batch:
        verify(row["seq"] == seq and not totals["capped"], f"反馈 {seq} 请求顺序不符")
        reason = info["reason"]
        capped = int(info["capped"])
        used, limit = int(info["used_bytes"]), int(info["allowance_bytes"])
        verify(used >= 0 and limit > 0 and (used >= limit) == (reason == "capped"), f"反馈 {seq} 超额")
        if reason == "capped":
            verify(capped > 0, f"反馈 {seq} 截断数无效")
            totals["capped"] = capped
            totals["requested"] += capped
            continue
        verify(capped == 0, f"反馈 {seq} 错记截断")
        totals["requested"] += 1
        if reason in ("unknown_frame", "unknown_fragment", "original_queued", "retry_queued"):
            totals["unsent"] += 1
            continue
        verify(reason in ("schedule", "too_early", "awaiting_receipt"), f"未知决定 {reason}")
        age = int(row["at_us"]) - int(info["sent_us"])
        wait = int(info["wait_us"])
        verify(age >= 0 and wait > 0 and (age < wait) == (reason == "too_early"), f"反馈 {seq} 补片时限不符")
        if reason == "schedule":
            totals["scheduled"] += 1
            selected.append((row, info))
        else:
            totals["early"] += 1
    verify(all(int(summary[k]) == count for k, count in totals.items()), f"反馈 {seq} 请求数不符")
    keys = "|".join(r["frame_id"] + ":" + i["fragment"] for r, i in selected)
    verify(report["scheduled"] == keys, f"反馈 {seq} 调度顺序不符")
    return selected


def classify(departed, arrived, shown):
    if departed == "NA":
        return "no_departure"
    if shown == "NA":
        return "no_display"
    if int(departed) > int(shown):
        return "departed_after_display"
    if arrived == "NA":
        return "no_arrival"
    return "arrived_after_display" if int(arrived) > int(shown) else "arrived_by_display"


def audit(folder):
    displayed = {r["frame_id"]: r["shown_us"] for r in rows(folder, "frames", "frame_id shown_us")}
    arrivals = {r["seq"]: r["arrived_us"] for r in rows(folder, "arrivals", "seq arrived_us")}
    previous = {}
    retries = {}
    for packet in rows(folder, "pacing", "seq at_us kind frame fragment wire_bytes"):
        key = packet["frame"], packet["fragment"]
        if packet["kind"] == "original":
            verify(key not in previous, f"原片 {key} 重复")
            previous[key] = packet["at_us"]
        if packet["kind"] == "rtx":
            retries.setdefault(key, deque()).append(packet)
    outstanding = {}
    for row, info in requested(folder, outstanding):
        key = row["frame_id"], info["fragment"]
        verify(previous.get(key) == info["sent_us"], f"{key} 上次交网时刻不符")
        packet = retries[key].popleft() if retries.get(key) else None
        seq = departed = wire = arrived = "NA"
        if packet:
            seq, departed, wire = packet["seq"], packet["at_us"], packet["wire_bytes"]
            verify(int(departed) >= int(row["at_us"]), f"补片 {seq} 出队早于调度")
            outstanding[(*key, departed)] = int(seq)
            arrived = arrivals.get(seq, "NA")
            verify(arrived == "NA" or int(arrived) >= int(departed), f"补片 {seq} 到达早于交网")
        previous[key] = departed
        shown = displayed[key[0]]
        yield (folder.name, row["seq"], *key, info["sent_us"], info["wait_us"], row["at_us"],
               seq, departed, wire, arrived, shown, classify(departed, arrived, shown))
    verify(not any(retries.values()), "存在没有调度记录的补片")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("traces", nargs="+", type=Path)
    args = parser.parse_args()
    try:
        events = [event for folder in args.traces for event in audit(folder)]
    except (OSError, csv.Error, ValueError, KeyError) as error:
        print(f"invalid evidence: {error}", file=sys.stderr)
        return 2
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(COLUMNS)
    writer.writerows(events)
    return 0


if __name__ == "__main__":
    sys.exit(main())
