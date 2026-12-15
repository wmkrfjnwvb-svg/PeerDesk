"""把已归档五次漏判上的三份证据按产生时间分开。只核对，不为未知容量补值。"""

import sys
from pathlib import Path

from causes import HERE, ORDER, read, require, save
from windows import evidence, packets


def clocks(case, folder):
    seed = case["seed"]
    frame = case["frame"]
    directory = folder / f"s{seed}"
    (job,) = [f for f in read(directory / "frames.csv") if f["frame_id"] == frame]
    now = int(job["captured_us"])
    seen = now - int(job["rate_age_us"])
    (feedback,) = [
        r for r in read(directory / "feedback.csv") if r["processed_us"] == str(seen)
    ]
    available = [
        r
        for r in read(directory / "measures.csv")
        if r["probe"] == "false"
        and r["verdict"] in ("Capacity", "AtLeast")
        and int(r["at_us"]) < now
    ]
    require(
        not any(int(r["at_us"]) > int(available[-1]["at_us"]) for r in available),
        "测量未排序",
    )
    (source,) = [r for r in available if r["id"] == case["source"]]
    require(
        source["sample_bps"] == case["capacity_bps"]
        and source["at_us"] == case["available_us"],
        "旧样本身份不同",
    )
    require(
        available[-1]["rate_after_bps"] == job["link_bps"] == case["target_bps"],
        "目标来源改变",
    )
    _, reports = packets(directory)

    def measure(m):
        rows = reports[m["id"]]
        kind, rate, _, width = evidence(m, rows)
        last = max(t for processed, t, _, _ in rows if processed <= int(m["at_us"]))
        return {
            "frame": m["id"],
            "verdict": m["verdict"],
            "kind": kind,
            "send_us": width,
            "bps": rate,
            "age_us": now - last,
        }

    latest = measure(available[-1])
    previous = measure(source)
    require(previous["age_us"] == int(case["age_us"]), "确认原片时龄不符")
    return dict(
        order=case["order"],
        seed=seed,
        frame=frame,
        at_us=now,
        target_bps=job["link_bps"],
        budget_state=job["rate_evidence"],
        budget_age_us=job["rate_age_us"],
        feedback=feedback["seq"],
        feedback_received_bps=int(feedback["recv_Bps"]) * 8,
        **{"latest_" + k: v for k, v in latest.items()},
        **{"source_" + k: v for k, v in previous.items()},
    )


def run(front, rs, dest):
    data = [
        clocks(case, front if case["order"] == "front" else rs)
        for case in read(ORDER / "capacity-misses.csv")
    ]
    require(
        len(data) == 5 and all(r["latest_kind"] == "Unconfirmed" for r in data),
        "最新测量类型变化",
    )
    require(
        sum(r["source_kind"] == "Capacity" for r in data) == 1, "存在其他独立容量样本"
    )
    save(dest, data)
    archive = HERE / "clocks.csv"
    if archive.exists():
        require(archive.read_bytes() == dest.read_bytes(), "三种时间的归档不一致")


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
