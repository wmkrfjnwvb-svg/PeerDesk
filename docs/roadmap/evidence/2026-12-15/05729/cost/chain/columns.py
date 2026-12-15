"""对照种子 5 的步长、降速、分片、收片与显示，仅读归档。"""
import csv
from check import HERE, compare, first, load, require, trace

KEY = "6fa7edf9abf2a5ca"


def sample(arm, frame, value):
    with (HERE / f"{arm}-6fa7-receipt.csv").open(encoding="utf-8", newline="") as stream:
        receipts = list(csv.DictReader(stream))
    require(any(r["frame_id"] == str(frame) and f"target_bps={value} " in r["detail"]
                and "ReceiverOnly" in r["detail"] for r in receipts), "未找到相应降速")
    return next(r for r in trace(arm, KEY, "frames") if r["frame_id"] == str(frame))


def columns(arm):
    packets = trace(arm, KEY, "pacing")
    tail = packets[-3:]
    require([r["kind"] for r in tail] == ["original", "original", "parity"]
            and all(r["frame"] == "327" and r["at_us"] == "32733006" for r in tail),
            "发布布局或时刻变化")
    a, b, parity = [int(r["wire_bytes"]) for r in tail]
    require(a + b == 1766 and parity == a + 6, "原片总量或校验长度变化")
    require(a + 2 * b + parity == 3538, "计一次尾片重传后不等价")
    frame = trace(arm, KEY, "frames")[-1]
    feedback = trace(arm, KEY, "feedback")[-1]
    require(frame["shown_us"] == "NA" and feedback["nacks"] == "327:1"
            and feedback["processed_us"] == "NA", "观察窗口末尾状态变化")
    return b, parity


def audit():
    a = sample("chain24", 323, 321225)
    b = sample("paced24", 324, 324442)
    require((a["payload_bytes"], b["payload_bytes"]) == ("1984", "2233"),
            "未还原两次降速的帧长度")
    old, new = "charge24", "trim24"
    x, y = first(*(trace(arm, KEY, "pacing") for arm in (old, new)))
    require(x["seq"] == y["seq"] == "956", "第一个发包差异提前")
    require(columns(old) == (572, 1200) and columns(new) == (675, 1097), "列宽变化")
    before, after = [load(HERE / f"{arm}-6fa7-result.csv") for arm in (old, new)]
    require(int(before[KEY]["sent_bytes"]) - int(after[KEY]["sent_bytes"]) == 103,
            "整场节省应全部来自校验")
    result = compare(after)
    require(not result.losses and len(result.gains) == 3 and after[KEY]["rate_cuts"] == "3",
            "隔离门槛变化")
    print("种子 5 第 327 帧节省校验 103 B，加上一次尾片补发后的总量不变。"
          "窗口内未实显。相对横带 3 进 0 退。")


if __name__ == "__main__":
    audit()
