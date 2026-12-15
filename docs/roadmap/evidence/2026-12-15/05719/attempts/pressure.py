"""仅统计开编时，最老的未结算帧上已有肯定收包证据的首发包体字节。"""

import csv
import re
import sys
from collections import Counter
from pathlib import Path

from verify import HERE, read, require, save

HEADER = 20  # crates/core/src/proto.rs HEADER_LEN
SLOTS = (31_433_019, 31_466_352)


def number(detail, name):
    return int(re.search(rf"\b{name}(?:=|: )(\d+)", detail)[1])


def opportunities(folder):
    packets = {p["seq"]: p for p in read(folder / "pacing.csv")}
    seen = set()
    received = Counter()
    payments = Counter()
    last = None
    with (folder / "network.csv").open() as f:
        for event in csv.DictReader(f):
            label, detail = event["function"], event["detail"]
            if label == "history.resolve":
                seq = event["media_seq"]
                require(seq not in seen, "同一交网包重复入账")
                seen.add(seq)
                packet = packets[seq]
                require(
                    int(packet["at_us"]) == number(detail, "sent_us"),
                    "匹配到了不同的包",
                )
                frame = packet["frame"]
                if (
                    packet["kind"] in ("original", "parity")
                    and "recv_us=Some(" in detail
                ):
                    size = number(detail, "bytes")
                    require(
                        size == int(packet["wire_bytes"]), "交网和发送历史包长不一致"
                    )
                    received[frame] += size - HEADER
                    payments[frame] += 1
            if label == "admission" and all(
                s in detail
                for s in (
                    "changed=true",
                    "wanted: true",
                    "due: true",
                    "encoding: false",
                    "pacer_busy: false",
                    "key_pending: false",
                    "input_slot_busy: false",
                    "awaiting_input_receipt: false",
                )
            ):
                limit = max(
                    number(detail, "rate_window_bytes"),
                    number(detail, "frame_floor_bytes"),
                )
                total = number(detail, "recent_bytes")
                if total > limit and number(detail, "flight_bytes") == total:
                    require(
                        last is not None
                        and last["function"] == "flight.expiry"
                        and last["at_us"] == event["at_us"],
                        "未能确认队首",
                    )
                    frame = last["frame_id"]
                    charge = number(last["detail"], "bytes")
                    require(received[frame] <= charge <= total, "帧账和准入账不一致")
                    yield {
                        "at_us": int(event["at_us"]),
                        "step": event["step"],
                        "oldest": frame,
                        "recent": total,
                        "limit": limit,
                        "head_bytes": charge,
                        "confirmed": payments[frame],
                        "paid": received[frame],
                        "remaining": total - received[frame],
                        "fits": int(total - received[frame] <= limit),
                    }
            last = event


def run(old, new, dest):
    dest.mkdir()
    summary = []
    for label, base in [("base", old), ("coded", new)]:
        for seed in range(1, 13):
            folder = base / f"s{seed}"
            if label == "coded" and str(seed) not in {
                r["seed"] for r in read(HERE / "queued.csv")
            }:
                continue
            cases = list(opportunities(folder))
            summary.append(
                {
                    "version": label,
                    "seed": seed,
                    "blocked": len(cases),
                    "with_receipts": sum(r["paid"] > 0 for r in cases),
                    "fits": sum(r["fits"] for r in cases),
                }
            )
            if label == "coded" and seed == 5:
                slots = [r for r in cases if r["at_us"] in SLOTS]
                require(
                    len(slots) == 2
                    and all(
                        (r["oldest"], r["paid"], r["fits"]) == ("534", 16632, 1)
                        for r in slots
                    ),
                    "干预没有证据",
                )
                save(dest / "slots.csv", slots)
    save(dest / "pressure.csv", summary)
    for name in ("pressure.csv", "slots.csv"):
        if (HERE / name).is_file():
            require(
                (HERE / name).read_bytes() == (dest / name).read_bytes(),
                name + " 复算结果变化",
            )


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
