"""摘取最早分叉、帧控制与链路事件。墙上时间留在原始文件。"""

import csv
import sys
from pathlib import Path

HERE = Path(__file__).parent


def selected(folder):
    with (folder / "network.csv").open(encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f):
            if int(r["at_us"]) < 24_499_755:
                continue
            if int(r["at_us"]) > 24_700_000:
                break
            name = r["function"]
            if (
                (
                    r["frame_id"] == "392"
                    and name
                    in (
                        "framecc.first_release",
                        "framecc.window",
                        "framecc.result",
                        "display",
                    )
                )
                or (r["frame_id"] == "392" and name.endswith("::control_limit"))
                or (
                    r["feedback_seq"] == "536"
                    and (
                        name in ("feedback.evidence", "feedback.policy")
                        or name.endswith(
                            (
                                "::bound",
                                "::classify",
                                "::adjust",
                                "::probe_on_bound",
                                "::on_frame_bound",
                                "::confirm_pixels",
                                "::dispatch_bps",
                            )
                        )
                    )
                )
                or (r["frame_id"] == "396" and name == "encoder.budget")
                or (
                    name == "sim.draw"
                    and (r["media_seq"] == "4128" or r["feedback_seq"] == "542")
                )
            ):
                del r["elapsed_ns"]
                yield r


def main(base, cap, dest):
    data = []
    for label, folder, limit in [("split", base, 2294560), ("cap", cap, 2072260)]:
        rows = list(selected(folder))
        returned = [
            r
            for r in rows
            if r["phase"] == "exit" and r["function"].endswith("::control_limit")
        ]
        stages = [
            r["function"].rsplit("::", 1)[-1] for r in rows if r["phase"] == "enter"
        ]
        if stages != [
            "bound",
            "control_limit",
            "classify",
            "control_limit",
            "adjust",
            "probe_on_bound",
            "dispatch_bps",
        ]:
            raise ValueError(f"控制或像素资格路径改变 {stages}")
        if len(returned) != 2 or any(
            r["detail"] != f"return={limit}" or r["feedback_seq"] != "536"
            for r in returned
        ):
            raise ValueError("第 392 帧对应的控制上限或反馈来源不同")
        (lost,) = [
            r for r in rows if r["function"] == "sim.draw" and "hit=true" in r["detail"]
        ]
        which = "media_seq" if label == "split" else "feedback_seq"
        if lost[which] != ("4128" if label == "split" else "542"):
            raise ValueError("未复现同一抽签在两个方向的分配变化")
        data.extend(dict(case=label, **row) for row in rows)
    with dest.open("x", encoding="utf-8", newline="") as f:
        out = csv.DictWriter(f, fieldnames=list(data[0]), lineterminator="\n")
        out.writeheader()
        out.writerows(data)
    archive = HERE / "trace.csv"
    if archive.exists() and dest.read_bytes() != archive.read_bytes():
        raise ValueError("轨迹摘要与归档不符")


if __name__ == "__main__":
    main(*map(Path, sys.argv[1:]))
