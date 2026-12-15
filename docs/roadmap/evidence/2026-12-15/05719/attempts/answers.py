"""验证按真实丢包网络发问、单帧反事实和携带原始回报三种运行的输入。"""

import csv
import sys
from pathlib import Path

from first import maximum, session
from silence import SWITCH, switch
from verify import HERE, read, require, save


def measurement(d, variant):
    answer = switch(d, variant)
    t = session(d)
    sent = []
    matched = []
    with (d / "network.csv").open() as f:
        for row in csv.DictReader(f):
            label = row["function"]
            if label == "sender.question" and row["phase"] == "enter":
                require(row["detail"] == "bytes=24", "没有计入完整控制报")
                sent.append((row["frame_id"], row["at_us"]))
            elif label == "history.resolve" and row["feedback_seq"] == "241":
                matched.append(row["media_seq"])
    require(sent[0] == ("196", "10750000"), "第一份问询变化")
    feedback = read(d / "feedback.csv")
    a, b = [next(r for r in feedback if r["seq"] == s) for s in ("240", "241")]
    require(
        a["processed_us"] == "NA" and b["reason"] == "confirmation",
        "问题没有经过反向丢包",
    )
    require(b["floor"] == "196" and b["processed_us"] == answer["settled_us"], "未结清")
    require(
        answer["key_197"] == "false" and answer["first"] == "197", "额外修复改变了输入"
    )
    if variant == "evidence":
        require(a["arrivals"] == b["arrivals"] and a["arrivals"], "接收时间不同")
        require(
            matched == [r.split(":")[0] for r in a["arrivals"].split("|")],
            "首次成功处理的历史报告未对齐",
        )
    else:
        require(not matched and not b["arrivals"], "仅结算的反馈被当成带宽观测")
    (log,) = (
        line
        for line in (d / "encode.log").read_text().splitlines()
        if line.startswith(f"frame_id=197 at_us={SWITCH} ")
    )
    fields = dict(x.split("=", 1) for x in log.split() if "=" in x)
    r = next(f for f in t.frames if f["frame_id"] == "197")
    return {
        "case": variant,
        "query_us": sent[0][1],
        "response_bytes": b["wire_bytes"],
        "settled_us": b["processed_us"],
        "reports": len(matched),
        "rate_age_us": r["rate_age_us"],
        "rate_limit_us": r["rate_stale_after_us"],
        "budget": fields["target"],
        "limit": fields["limit"],
        "allowed": fields["allowed"],
        "qp": fields["final_qp"],
        "bytes": answer["bytes"],
        "psnr": answer["luma_db"],
        "wait_us": answer["wait_us"],
        "max_us": maximum(t)["max_us"],
        "fingerprint": t.fingerprint,
    }


def check_cut(on_time, evidence):
    def sample(d):
        (row,) = (
            r
            for r in read(d / "measures.csv")
            if r["probe"] == "false" and r["id"] == "196"
        )
        at = row.pop("at_us")
        return at, row

    first, a = sample(on_time)
    second, b = sample(evidence)
    require(
        first == "10566387" and second == "10807670" and a == b,
        "同一个首发批次的带宽测量变了",
    )
    r = next(r for r in read(evidence / "feedback.csv") if r["seq"] == "241")
    with (evidence / "network.csv").open() as log:
        (event,) = (
            r
            for r in csv.DictReader(log)
            if r["function"] == "sender.feedback_receive"
            and r["phase"] == "enter"
            and r["feedback_seq"] == "241"
        )
    before = int(event["detail"].split("target_bps=")[1].split()[0])
    after = int(a["rate_after_bps"])
    boundary = int(r["recv_Bps"]) * 8 * 2
    require(after <= boundary < before, "测量没有改变速率证据资格")
    return {
        "direct_us": first,
        "recovered_us": second,
        "target_before_bps": before,
        "double_delivery_bps": boundary,
        **a,
    }


def run(query, forced, evidence, on_time, dest):
    dest.mkdir()
    save(dest / "cut.csv", [check_cut(on_time, evidence)])
    if (HERE / "cut.csv").exists():
        require(read(HERE / "cut.csv") == read(dest / "cut.csv"), "测量与归档不符")
    cases = [("question", query), ("limit", forced), ("evidence", evidence)]
    records = [measurement(path, name) for name, path in cases]
    for r in records[::2]:
        f = HERE / (r["case"] + ".csv")
        if f.exists():
            row = next(x for x in read(f) if x["seed"] == "5")
            require(row["fingerprint"] == r["fingerprint"], "批量指纹不同")
    a, b, _ = records
    require(
        all(
            a[k] == b[k]
            for k in ("budget", "settled_us", "rate_age_us", "response_bytes")
        ),
        "单点对照条件改变",
    )
    save(dest / "answers.csv", records)
    if (HERE / "answers.csv").exists():
        require(read(HERE / "answers.csv") == read(dest / "answers.csv"), "与归档不符")


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
