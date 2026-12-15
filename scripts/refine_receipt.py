"""Join one H.264 trace (--departures --encode) in simulated time, without inferring display from ACKs."""
import argparse
from collections import defaultdict
import csv
from pathlib import Path
import sys

from ack_evidence import bit, rows

NA = "NA"


def encoded(lines):
    frames = {}
    waits = defaultdict(int)
    for line in lines:
        fields = dict(part.split("=", 1) for part in line.split() if "=" in part)
        frame = int(fields["frame_id"])
        if fields["outcome"] == "wait":
            waits[frame] += 1
        if fields["outcome"] != "encoded":
            continue
        if frame in frames:
            raise ValueError(f"重复编码结果 {frame}")
        fields["wait_calls"] = waits[frame]
        frames[frame] = fields
    return frames


def receipt(frame, published, reports):
    positive = [r for r in reports if int(r["generated_us"]) >= published
                and bit(int(r["floor"]), int(r["delivered"]), frame)]
    generated = min(positive, key=lambda r: int(r["generated_us"]), default={})
    processed = min((r for r in positive if r["processed_us"] != NA),
                    key=lambda r: int(r["processed_us"]), default={})
    return (generated.get("seq", NA), generated.get("generated_us", NA),
            processed.get("seq", NA), processed.get("processed_us", NA))


def retries(sent, shown):
    total = sum(int(p["wire_bytes"]) for p in sent)
    after = NA if shown == NA else sum(int(p["wire_bytes"]) for p in sent
                                         if int(p["at_us"]) > int(shown))
    return len(sent), total, after


def inspect(folder):
    with (folder / "encode.log").open(encoding="utf-8") as stream:
        logs = encoded(stream)
    slots = {r["at_us"]: r for r in rows(folder, "opportunities",
             "at_us pending_change encoder_request loss_notice decision")}
    reports = list(rows(folder, "feedback", "seq generated_us processed_us floor delivered"))
    sent = defaultdict(list)
    for p in rows(folder, "pacing", "seq frame kind at_us wire_bytes"):
        if p["kind"] == "rtx":
            sent[p["frame"]].append(p)
    for f in rows(folder, "frames", "frame_id captured_us encoded_us shown_us retry_bytes"):
        key = f["frame_id"]
        frame = int(key)
        plan = logs.pop(frame)
        slot = slots[f["captured_us"]]
        if plan["at_us"] != f["captured_us"] or slot["decision"] != "start":
            raise ValueError(f"采集和编码不匹配 {key}")
        packets, wire, after = retries(sent[key], f["shown_us"])
        if wire != int(f["retry_bytes"]):
            raise ValueError(f"实际补片字节不匹配 {key}")
        first, made, used, at = receipt(frame, int(f["encoded_us"]), reports)
        yield dict(frame_id=key, captured_us=f["captured_us"],
                   pending_change=slot["pending_change"], encoder_request=slot["encoder_request"],
                   loss_notice=slot["loss_notice"], kind=plan["kind"], wait_calls=plan["wait_calls"],
                   target=plan["target"], step_top=plan.get("step_top", NA),
                   step_stop=plan.get("step_stop", NA), selected=plan["selected"],
                   final_qp=plan.get("final_qp", NA), converged=plan["converged"],
                   payload_bytes=f["payload_bytes"], retry_packets=packets, retry_bytes=wire,
                   retry_after_display_bytes=after, shown_us=f["shown_us"],
                   trigger_frame=f["trigger_frame"], luma_psnr_db=f["luma_psnr_db"],
                   first_positive_seq=first, generated_us=made, first_processed_seq=used,
                   processed_us=at, verdict=f["verdict"], settled_us=f["settled_us"])
    if logs:
        raise ValueError(f"编码结果缺少发送记录 {len(logs)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    data = list(inspect(parser.parse_args().folder))
    if not data:
        raise ValueError("缺少已发布帧")
    out = csv.DictWriter(sys.stdout, fieldnames=data[0], lineterminator="\n")
    out.writeheader()
    out.writerows(data)


if __name__ == "__main__":
    main()
