"""在单路径的 H.264 机会表上独立复算尚未回报的数据报字节。"""
import argparse
from itertools import zip_longest
from pathlib import Path
import sys

from pair_receipts import receipts
from service_replay import read

KINDS = dict(original="original_bytes", parity="other_media_bytes",
             rtx="retry_bytes", probe="probe_bytes")
# cc/report.rs 只在交网时清理超期历史。
RETENTION_US = 10_000_000


def replay(pacing, feedback, samples):
    resolved = receipts(feedback)
    issued = iter(pacing)
    packet = next(issued, None)
    pending = {}
    last = -1
    for sample in samples:
        now, interval = int(sample["at_us"]), int(sample["interval_us"])
        if interval <= 0 or sample["previous_path_bytes"] != "0" or now < last:
            raise ValueError(f"{now} 需要有序的单路径记录与有效时长")
        last = now
        # 帧边界优先于同刻的交网和回程事件，见 session::drive。
        while packet and int(packet["at_us"]) < now:
            at = int(packet["at_us"])
            while pending and next(iter(pending.values()))[0] < at - RETENTION_US:
                del pending[next(iter(pending))]
            seq = packet["seq"]
            if seq in pending:
                raise ValueError(f"交网序号重复 {seq}")
            pending[seq] = at, KINDS[packet["kind"]], int(packet["wire_bytes"])
            packet = next(issued, None)
        totals = dict.fromkeys(KINDS.values(), 0)
        totals.update(older_bytes=0, previous_path_bytes=0)
        for seq, (at, field, size) in list(pending.items()):
            if seq in resolved and resolved[seq][1] < now:
                del pending[seq]
                continue
            totals[field if now - at < interval else "older_bytes"] += size
        yield dict(at_us=str(now), interval_us=str(interval),
                   **{field: str(value) for field, value in totals.items()})


def verify(pacing, feedback, slots, samples):
    if not samples:
        raise ValueError("没有未回报字节记录")
    expected = replay(pacing, feedback, samples)
    for line, (slot, actual, row) in enumerate(zip_longest(slots, samples, expected), 2):
        if not slot or not actual or not row or actual["at_us"] != slot["at_us"]:
            raise ValueError(f"第 {line} 行机会记录不齐")
        if actual != row:
            raise ValueError(f"第 {line} 行 {actual} 与离线结果 {row} 不一致")
    return len(samples)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("traces", nargs="+", type=Path)
    for root in parser.parse_args().traces:
        names = "pacing", "feedback", "opportunities", "unreported"
        print(root.name, verify(*(read(root, name) for name in names)))


if __name__ == "__main__":
    try:
        main()
    except (KeyError, ValueError, OSError) as error:
        sys.exit(str(error))
