"""在相同的下一次源变化处，对齐发送端预算、编码选择和实显，帧号只在各自运行内使用。"""

import csv
import sys
from pathlib import Path

from line_waits import read


def first_after(folder, boundary):
    changes = read(folder / "opportunities.csv")
    if not any(
        int(r["at_us"]) == boundary and r["source_changed"] == "true" for r in changes
    ):
        raise ValueError(f"{folder} 该时刻无源变化")
    first = next(
        r for r in read(folder / "frames.csv") if int(r["captured_us"]) >= boundary
    )
    with (folder / "encode.log").open(encoding="utf-8") as stream:
        chosen = [
            dict(item.split("=", 1) for item in line.split())
            for line in stream
            if line.startswith("frame_id=" + first["frame_id"] + " ")
            and " outcome=encoded " in line
        ]
    (plan,) = chosen
    if plan["at_us"] != first["captured_us"] or int(plan["final_bytes"]) + 6 != int(
        first["payload_bytes"]
    ):
        raise ValueError(f"{folder} 编码结果与发布不符")
    frame = (
        "frame_id",
        "captured_us",
        "link_bps",
        "encoder_budget_bytes",
        "payload_bytes",
        "verdict",
        "shown_us",
        "luma_psnr_db",
    )
    decision = (
        "kind",
        "limit",
        "target",
        "allowed",
        "candidate",
        "step_top",
        "step_floor",
        "step_stop",
        "selected",
        "final_qp",
    )
    return {**{k: first[k] for k in frame}, **{k: plan.get(k, "NA") for k in decision}}


def pairs(root):
    for row in read(root / "exchange.csv"):
        seed = row["seed"]
        boundary = int(row["boundary_us"])
        for label in ("ledger", "silent"):
            frame = first_after(root / label / f"s{seed}", boundary)
            yield {"seed": seed, "boundary_us": boundary, "run": label, **frame}


if __name__ == "__main__":
    data = list(pairs(Path(sys.argv[1])))
    writer = csv.DictWriter(sys.stdout, fieldnames=data[0].keys(), lineterminator="\n")
    writer.writeheader()
    writer.writerows(data)
