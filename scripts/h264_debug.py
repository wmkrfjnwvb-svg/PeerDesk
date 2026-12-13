"""从单次 H.264 trace --departures 输出重建指定帧的调试日志或 Mermaid 时序图。"""
import argparse
import csv
from pathlib import Path
import re
import runpy
import sys
from typing import NamedTuple

ACK = runpy.run_path(str(Path(__file__).with_name("ack_evidence.py")))
rows, bit = ACK["rows"], ACK["bit"]


class Event(NamedTuple):
    at_us: int
    side: str
    event: str
    frame: int
    seq: str
    detail: str


def fields(row, keys):
    return " ".join(f"{k}={row[k]}" for k in keys.split() if k in row)


def fragments(value, frame):
    parts = []
    for pair in value.split("|"):
        if pair in ("", "NA"):
            continue
        fid, part = pair.split(":")
        if int(fid) == frame:
            parts.append(str(int(part)))
    return "|".join(parts)


def picture(frames, frame):
    r = frames[frame]
    yield Event(int(r["captured_us"]), "TX", "capture", frame, "",
                fields(r, "budget_bytes link_bps fps_cap interval_us frame_raw_bytes "
                       "after_fec_bytes after_profile_bytes queue_delay_us loss_permille "
                       "rate_evidence rate_age_us original_state original_bps"))
    yield Event(int(r["encoded_us"]), "TX", "encode", frame, "",
                fields(r, "key payload_bytes width height qp scale_permille rate_bps lost_ids key_reason"))
    if r["shown_us"] != "NA":
        yield Event(int(r["shown_us"]), "RX", "shown", frame, "",
                    fields(r, "trigger_frame luma_psnr_db"))
    if r["settled_us"] != "NA":
        if r["verdict"] not in ("ack", "timeout", "skipped"):
            raise ValueError("未知的帧结算")
        yield Event(int(r["settled_us"]), "TX", r["verdict"], frame, "", "")
    for follow, job in frames.items():
        if str(frame) in job["lost_ids"].split("|"):
            # 通知交付给下一项任务。没有证据证明一定由它触发独立帧。
            yield Event(int(job["captured_us"]), "TX", "repair", frame, "",
                        f"next_frame={follow} key={job['key']}")


def packets(root, frame):
    sent = {}
    for row in rows(root, "pacing", "seq frame kind at_us"):
        seq = int(row["seq"])
        sent[seq] = (int(row["at_us"]), row["frame"])
        if row["frame"] == str(frame):
            yield Event(int(row["at_us"]), "TX", "send", frame, row["seq"],
                        fields(row, "kind fragment wire_bytes rate_bps batch queued_packets tokens_after"))
    for row in rows(root, "arrivals", "seq arrived_us"):
        seq = int(row["seq"])
        if seq not in sent or sent[seq][0] > int(row["arrived_us"]):
            raise ValueError(f"包 {seq} 到达前没有对应出队记录")
        if sent[seq][1] == str(frame):
            yield Event(int(row["arrived_us"]), "RX", "arrive", frame, row["seq"], "")


def feedback(root, frame, encoded):
    first = None
    columns = "seq generated_us processed_us floor delivered progress nacks scheduled reason"
    for r in rows(root, "feedback", columns):
        start, seq = int(r["generated_us"]), r["seq"]
        if start < encoded:
            continue
        end = None if r["processed_us"] == "NA" else int(r["processed_us"])
        if end is not None and end < start:
            raise ValueError(f"回执 {seq} 先处理后生成")
        evidence = bit(int(r["floor"]), int(r["delivered"]), frame)
        parts = " ".join(f"{k}={v}" for k in ("progress", "nacks")
                         if (v := fragments(r[k], frame)))
        if evidence is None and not parts:
            continue
        summary = fields(r, "reason floor") + f" bit={evidence if evidence is not None else 'NA'}"
        yield Event(start, "RX", "report", frame, seq, (summary + " " + parts).strip())
        if end is None:
            continue
        scheduled = fragments(r["scheduled"], frame)
        yield Event(end, "TX", "process", frame, seq, summary + f" scheduled={scheduled}")
        if evidence is not None and (first is None or end < first.at_us):
            first = Event(end, "TX", "confirmed" if evidence else "negative", frame, seq,
                          f"generated_us={start}")
    if first is not None:
        yield first


def debug(root, frame, events):
    """先按方向和真实包号找出相关的本地决策，旧版没有此表。"""
    path = root / "debug.csv"
    if not path.exists():
        return
    targets = {"receive": "arrive", "feedback": "process", "retry": "process"}
    matches = {(e.at_us, e.event, e.seq) for e in events if e.event in targets.values()}
    with path.open(encoding="utf-8", newline="") as stream:
        reader = csv.DictReader(stream)
        if reader.fieldnames != ["at_us", "event", "seq", "frame_id", "detail"]:
            raise ValueError("debug.csv 列不匹配")
        for row in reader:
            if None in row or None in row.values():
                raise ValueError(f"debug.csv 第 {reader.line_num} 行不完整")
            kind, seq, when = row["event"], row["seq"], int(row["at_us"])
            if kind in targets:
                if kind == "retry" and int(row["frame_id"]) != frame:
                    continue
                if (when, targets[kind], seq) not in matches:
                    continue
            elif kind in ("publish", "display", "decode"):
                if int(row["frame_id"]) != frame or kind == "display":
                    continue
            else:
                raise ValueError(f"debug.csv 第 {reader.line_num} 行事件未知")
            side = "RX" if kind in ("receive", "decode") else "TX"
            yield Event(when, side, kind, frame, seq if seq != "NA" else "", row["detail"])


def trace(root, frame):
    columns = ("frame_id captured_us encoded_us key lost_ids settled_us verdict shown_us "
               "trigger_frame luma_psnr_db")
    frames = {int(r["frame_id"]): r for r in rows(root, "frames", columns)}
    if frame not in frames:
        raise ValueError(f"没有帧 {frame}")
    job = frames[frame]
    start, ready = int(job["captured_us"]), int(job["encoded_us"])
    if not 0 <= start <= ready:
        raise ValueError("编码早于采集")
    events = list(picture(frames, frame))
    events.extend(packets(root, frame))
    # 位图会在后续帧中反复携带同一位。只展示到首次明确结论和该帧的最后事件。
    reports = list(feedback(root, frame, ready))
    finish = max(e.at_us for e in events + [r for r in reports if r.event in ("confirmed", "negative")])
    if job["settled_us"] == "NA":
        finish = None
    events.extend(e for e in reports if finish is None or e.at_us <= finish)
    for row in rows(root, "opportunities", "at_us decision pending_change key_pending queued_bytes"):
        at = int(row["at_us"])
        if at >= start and (finish is None or at <= finish):
            events.append(Event(at, "TX", "context", frame, "",
                                fields(row, "decision pending_change encoder_request loss_notice "
                                       "view_change restore_native encoding due pacer_busy key_pending "
                                       "recent_bytes rate_window_bytes frame_floor_bytes queued_bytes "
                                       "input_slot_busy awaiting_input_receipt")))
    events.extend(debug(root, frame, events))
    # 同帧编码成功才能分片发布，再进入出队。只排列这个确定的依赖，
    # 不从相同微秒的跨端时间猜测其他先后关系。
    order = {"encode": 0, "publish": 1, "send": 2}
    timeline = sorted(events, key=lambda e: e.at_us)
    own = [i for i, e in enumerate(timeline) if e.at_us == ready and e.event in order]
    stages = sorted((timeline[i] for i in own), key=lambda e: order[e.event])
    for i, event in zip(own, stages):
        timeline[i] = event
    return timeline


def diagram(events):
    yield "sequenceDiagram"
    yield "    participant TX as 发送端"
    yield "    participant RX as 接收端"
    seen = set()
    for event in events:
        kind = event.event
        if kind in ("context", "process", "feedback", "receive"):
            continue
        if kind == "retry":
            group = (kind, next((s for s in event.detail.split() if s.startswith("reason=")), ""))
            if group in seen:
                continue
            seen.add(group)
        if kind in ("send", "arrive", "report"):
            # 同样由 floor 推进触发的两份回报，可能只有后者覆盖目标帧。
            group = (kind, event.detail.split(" ")[0],
                     next((v for v in event.detail.split() if v.startswith("bit=")), ""))
            if group in seen:
                continue
            seen.add(group)
        # 不把自由文本、文件名和控制符拼入图语法。
        facts = " ".join(s for s in event.detail.split() if re.fullmatch(
            r"(?:key|payload_bytes|budget_bytes|qp|kind|trigger_frame|next_frame|reason|bit|generated_us|original|parity|result|fragment)"
            r"=[a-zA-Z0-9_.-]+", s))
        seq = f" seq={int(event.seq)}" if event.seq else ""
        arrow = {"arrive": "TX->>RX", "confirmed": "RX-->>TX", "negative": "RX-->>TX"}
        step = arrow.get(kind, f"Note over {event.side}")
        yield f"    {step}: F{event.frame} {event.at_us} us {kind}{seq} {facts}".rstrip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace_dir", type=Path)
    parser.add_argument("--frame", type=int, required=True)
    parser.add_argument("--mermaid", action="store_true", help="仅输出关键事件，同类出队和回报取首条")
    args = parser.parse_args()
    events = trace(args.trace_dir, args.frame)
    if args.mermaid:
        print("\n".join(diagram(events)))
    else:
        writer = csv.writer(sys.stdout, lineterminator="\n")
        writer.writerow(Event._fields)
        writer.writerows(events)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, csv.Error) as error:
        sys.exit(f"调试日志输入检查失败 {error}")
