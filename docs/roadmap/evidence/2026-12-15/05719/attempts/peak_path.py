"""核对压缩跨度、首次改变线序的包和仅恢复回报的反例。"""

import csv
import sys
from pathlib import Path

from first import first, frame, maximum, session
from results import HERE, read, require, save


def draws(folder):
    with (folder / "network.csv").open() as f:
        for row in csv.DictReader(f):
            if row["function"] == "sim.draw":
                owner = row["media_seq"]
                if owner == "NA":
                    owner = "fb" + row["feedback_seq"]
                yield owner, row["detail"]


def difference(a, b, k):
    x, y = first(a, b, lambda r: r[k])
    return x.get("seq", x.get("frame_id")), x[k], y[k]


def record(t, tag):
    folder = t.folder
    measured = read(folder / "measures.csv")
    key = next(m for m in measured if m["id"] == "432" and m["probe"] == "false")
    later = next(m for m in measured if m["id"] == "437" and m["probe"] == "false")
    feedback = next(r for r in read(folder / "feedback.csv") if r["seq"] == "603")
    wire = {p["seq"]: p for p in t.packets}
    return {
        "trial": tag,
        "classified_us": 1307 if tag == "span" else 500,
        "verdict": key["verdict"],
        "peak_bps": key["capacity_after_bps"],
        "next_sample": later["sample_bps"],
        "next_capacity": later["capacity_after_bps"],
        "batch_credit": wire["4084"]["tokens_ready"],
        "out_4085": wire["4085"]["at_us"],
        "packet_4176": wire["4176"]["kind"],
        "out_4199": wire["4199"]["at_us"],
        "fb603": feedback["processed_us"],
        "shown_454": frame(t, "454")["shown_us"],
        "bytes_465": frame(t, "465")["payload_bytes"],
        "decreases": sum(
            int(r["capacity_before_bps"]) > int(r["capacity_after_bps"])
            for r in measured
        ),
        "frames": len(t.frames),
        "media_wire": sum(int(r["wire_bytes"]) for r in t.packets),
        "max_us": maximum(t)["max_us"],
        "fingerprint": t.fingerprint,
    }


def run(original, isolated, restored, dest):
    dest.mkdir()
    a, b, c = map(session, (original, isolated, restored))
    peak = next(
        r
        for r in read(HERE / "peaks.csv")
        if r["version"] == "evidence" and r["frame"] == "432"
    )
    require(
        peak["depart_us"] == "1307" and peak["report_us"] == "500",
        "第 432 帧的跨度不同",
    )
    require(
        difference(a.packets, b.packets, "at_us")[0] == "4085", "首个发送时间分歧变化"
    )
    require(
        difference(a.packets, b.packets, "frame")[0] == "4176", "首个包归属分歧变化"
    )
    x, y = first(draws(original), draws(isolated), lambda r: r)
    require(x[0] == "4199" and y[0] == "fb603" and x[1] == y[1], "第一处抽签变化不同")
    for name, number in [
        ("shown_us", "454"),
        ("payload_bytes", "465"),
        ("captured_us", "468"),
    ]:
        require(difference(a.frames, b.frames, name)[0] == number, "帧差异变化 " + name)
    require(
        len(a.packets) == len(c.packets) and len(a.frames) == len(c.frames),
        "恢复后包数或帧数变化",
    )
    for x, y in zip(a.packets, c.packets, strict=True):
        require(
            all(
                x[k] == y[k]
                for k in ("at_us", "frame", "seq", "wire_bytes", "fragment", "kind")
            ),
            "恢复影响了出队",
        )
    for x, y in zip(a.frames, c.frames, strict=True):
        require(
            all(
                x[k] == y[k]
                for k in ("captured_us", "shown_us", "payload_bytes", "luma_psnr_db")
            ),
            "恢复影响了用户画面",
        )
    changed = [
        x["frame_id"]
        for x, y in zip(a.frames, c.frames, strict=True)
        if x["settled_us"] != y["settled_us"]
    ]
    require(changed == ["451"], "反馈改变了其他帧的结算")
    rows = [record(t, k) for t, k in [(a, "evidence"), (b, "span"), (c, "feedback")]]
    save(dest / "peak-path.csv", rows)
    if (HERE / "peak-path.csv").exists():
        require(
            read(HERE / "peak-path.csv") == read(dest / "peak-path.csv"), "与归档不同"
        )


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
