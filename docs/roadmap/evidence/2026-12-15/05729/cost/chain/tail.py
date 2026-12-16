"""根据真实发包和反馈核验恢复帧的首次差异。"""
from check import HERE, compare, load, require, trace
import csv

KEY = "310891c804ccafd4"


def record(run, table, index, value):
    rows = trace(run, KEY, table)
    return next(r for r in rows if r[index] == str(value))


def audit():
    old, new = "cost24", "paced24"
    packets = trace(old, KEY, "pacing")
    require(packets[:-1] == trace(new, KEY, "pacing"), "此前的发包历史有差异")
    last = packets[-1]
    require((last["kind"], last["frame"], last["fragment"]) == ("rtx", "381", "1"),
            "最后一片不匹配")
    first, tail = [record(old, "pacing", "seq", n) for n in (1171, 1172)]
    answer, request, receipt = [record(old, "feedback", "seq", n) for n in (924, 925, 926)]
    require(answer["arrivals"].startswith("1171:") and not request["arrivals"]
            and receipt["arrivals"].startswith("1172:"), "回报覆盖关系已变化")
    require(request["nacks"] == request["scheduled"] == "381:1", "旧版未重发")
    observed = int(answer["processed_us"]) - int(first["at_us"])
    age = int(request["processed_us"]) - int(tail["at_us"])
    require(observed - age == 569, "交网计时错误")
    before, after = [trace(arm, KEY, "feedback") for arm in (old, new)]
    require(before[:925] == after[:925] and len(before) == len(after), "早期反馈有差异")
    require(after[925]["nacks"] == "381:1" and not after[925]["scheduled"], "补片仍获批")
    for run, wait in [(old, 51000), (new, observed)]:
        with (HERE / f"{run}-3108-repair.csv").open(encoding="utf-8", newline="") as stream:
            decisions = [r for r in csv.DictReader(stream) if r["function"] == "repair.decision"]
        require(len(decisions) == 1 and f"wait_us: {wait}," in decisions[0]["detail"],
                "等待判据已变化")
        frame = record(run, "frames", "frame_id", 381)
        require(frame["shown_us"] == "32946976", "实显时刻已变化")
    a, b = [load(HERE / f"{run}-3108-result.csv") for run in (old, new)]
    saved = int(a[KEY]["sent_bytes"]) - int(b[KEY]["sent_bytes"])
    require(saved == int(last["wire_bytes"]) == 826, "发送量不符")
    outcome = compare(b)
    require(not outcome.losses and len(outcome.gains) == 5, "隔离对照未过")
    print("种子 8 第 381 帧，首片回报用时", observed, "µs，尾片已发", age,
          "µs，减少", saved, "B。相对横带 5 进 0 退。")


if __name__ == "__main__":
    audit()
