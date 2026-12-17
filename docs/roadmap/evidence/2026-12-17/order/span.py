"""用反馈里实际携带的四分之一毫秒刻度复算同批降档。"""
from collections import defaultdict
from pathlib import Path
import runpy

table = runpy.run_path(str(Path(__file__).with_name("holes.py")))["table"]


def sample(seq_times):
    # 这两份回放没有序号回绕。跨报告回放按反馈实际处理的次序检查。
    latest = backward = 0
    prior = None
    for seq, at in seq_times:
        assert prior is None or prior < seq
        latest = max(latest, at)
        backward = max(backward, latest - at)
        prior = seq
    return backward


def lowered(stage):
    packets = {r["seq"]: r["frame"] for r in table("pacing", stage)
               if r["kind"] == "original"}
    received = defaultdict(list)
    reports = [r for r in table("feedback", stage) if r["processed_us"].isdigit()]
    for row in sorted(reports, key=lambda r: int(r["processed_us"])):
        for element in row["arrivals"].split("|"):
            if ":" not in element:
                continue
            seq, at = element.split(":")
            if seq in packets and at.isdigit():
                received[packets[seq]].append((int(seq), int(at)))
    for row in table("measures", stage):
        if row["probe"] != "false" or row["verdict"] != "Capacity":
            continue
        assert int(row["send_us"]) == 0
        times = received[row["id"]]
        assert int(row["arrived"]) == len(times)
        assert int(row["recv_us"]) == max(t for _, t in times) - min(t for _, t in times)
        yield int(row["id"]), int(row["recv_us"]), sample(times), int(row["sample_bps"])


if __name__ == "__main__":
    for name in ("current", "partial"):
        results = list(lowered(name))
        print(name, len(results), [r for r in results if r[0] in (21, 36, 123, 124, 126)])
        assert (36, 4750, 1500, 17104840) in results
    frames = {int(r["frame_id"]): r for r in table("frames", "skew")}
    for i in (149, 150, 151):
        frame = frames[i]
        wire = int(frame["media_bytes"]) + int(frame["parity_bytes"])
        raw = int(frame["link_bps"]) * int(frame["interval_us"]) // 8_000_000
        assert int(frame["payload_bytes"]) > 2 * int(frame["budget_bytes"])
        assert int(frame["queue_delay_us"]) == 92965 and wire < raw
        print(i, "原片/折后份额", frame["payload_bytes"], frame["budget_bytes"],
              "含校验的交网量/原始总额", wire, raw)
    assert frames[151]["fps_cap"] == "144" and frames[152]["fps_cap"] == "120"
