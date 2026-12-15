"""把采纳的低样本与实际发包轮次对齐，保留中间未被采纳的帧。"""

import csv
import sys
from pathlib import Path

from first import first, frame, session
from results import HERE, read, require, save


def actions(folder):
    with (folder / "network.csv").open() as f:
        for event in csv.DictReader(f):
            if event["function"] == "descent.mode":
                yield (
                    event["frame_id"],
                    dict(x.split("=") for x in event["detail"].split()),
                )


def audit(t):
    log = dict(actions(t.folder))
    observations = read(t.folder / "measures.csv")
    for start, end in [(353, 359), (370, 373)]:
        last = None
        rounds = 0
        for measure in observations:
            f = measure["id"]
            if not start <= int(f) <= end or measure["probe"] != "false":
                continue
            r = frame(t, f)
            sent = int(r["first_send_us"])
            now = int(measure["at_us"])
            signal = log.get(f, {})
            if signal and (last is None or sent > last):
                last = now
                rounds += 1
            yield {
                "frame": f,
                "sent": sent,
                "processed": now,
                "verdict": measure["verdict"],
                "send_us": measure["send_us"],
                "recv_us": measure["recv_us"],
                "jitter_us": measure["jitter_us"],
                "sample_bps": measure["sample_bps"],
                "before_bps": measure["capacity_before_bps"],
                "after_bps": measure["capacity_after_bps"],
                "low_count": signal.get("lows", "NA"),
                "direct": signal.get("direct", "NA"),
                "independent_rounds": rounds,
            }
        require(rounds == 2 and log[str(end)]["direct"] == "true", "没有复现重复计数")


def budgets(t, tag):
    log = (t.folder / "encode.log").read_text().splitlines()
    (encoder,) = (
        dict(part.split("=", 1) for part in line.split() if "=" in part)
        for line in log
        if line.startswith("frame_id=361 ")
    )
    signal = dict(actions(t.folder))["359"]
    (feedback,) = (r for r in read(t.folder / "feedback.csv") if r["seq"] == "487")
    r = frame(t, "361")
    threshold = int(feedback["recv_Bps"]) * 16
    require(
        (int(r["link_bps"]) <= threshold) == (encoder["limit"] == "rate"),
        "预算资格不一致",
    )
    return {
        "case": tag,
        "arrival": feedback["processed_us"],
        "delivery_x2_bps": threshold,
        "previous": signal["current_bps"],
        "sample": signal["measured_bps"],
        "lows": signal["lows"],
        "direct": signal["direct"],
        "target": r["link_bps"],
        "age_us": r["rate_age_us"],
        "budget": encoder["target"],
        "limit": encoder["limit"],
        "allowed": encoder["allowed"],
        "qp": encoder["final_qp"],
        "payload": r["payload_bytes"],
        "psnr": r["luma_psnr_db"],
    }


def run(old, new, dest):
    dest.mkdir()
    a, b = session(old), session(new)
    records = list(audit(a))
    save(dest / "rounds.csv", records)
    if (HERE / "rounds.csv").exists():
        require(read(HERE / "rounds.csv") == read(dest / "rounds.csv"), "轮次结果变化")
    x, y = first(
        read(old / "measures.csv"),
        read(new / "measures.csv"),
        lambda r: r["capacity_after_bps"],
    )
    require(x["id"] == y["id"] == "200", "首次容量分歧变化")
    require(
        first(a.frames, b.frames, lambda f: f["payload_bytes"])[0]["frame_id"] == "361",
        "编码分歧变化",
    )
    pa, pb = first(
        a.packets,
        b.packets,
        lambda p: (p["wire_bytes"], p["at_us"], p["kind"], p["frame"], p["fragment"]),
    )
    require(pa["frame"] == pb["frame"] == "361", "出现更早的线上变化")
    u, v = [
        next(r for r in read(t.folder / "feedback.csv") if r["seq"] == "487")
        for t in (a, b)
    ]
    require(u == v, "两次实际反馈内容不同")
    budgets_by_version = [budgets(a, "evidence"), budgets(b, "continuity")]
    save(dest / "budget-361.csv", budgets_by_version)
    if (HERE / "budget-361.csv").exists():
        require(
            read(HERE / "budget-361.csv") == read(dest / "budget-361.csv"),
            "预算核对不一致",
        )
    if (HERE / "continuity.csv").exists():
        r = next(r for r in read(HERE / "continuity.csv") if r["seed"] == "5")
        require(r["fingerprint"] == b.fingerprint, "批量与逐帧指纹不同")


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
