"""从逐包原始记录复算切窗、出队、反馈和开编时刻。仅读取 ms-05719 的离线日志。"""

import csv
import sys
from bisect import bisect_left, bisect_right
from pathlib import Path

from cross import SEEDS, WORLDS, require, save

SWITCH = 10_999_890
ADMISSION = 11_266_554


def read(path):
    with path.open(encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f))


class Trace:
    def __init__(self, folder, seed):
        self.folder = folder
        self.frames = read(folder / "frames.csv")
        self.sent = read(folder / "pacing.csv")
        self.arrive = {
            r["seq"]: int(r["arrived_us"]) for r in read(folder / "arrivals.csv")
        }
        self.feedback = read(folder / "feedback.csv")
        self.switch = self.capture(SWITCH)
        self.load_link(seed)

    def capture(self, stamp):
        (row,) = [r for r in self.frames if int(r["captured_us"]) == stamp]
        return row

    def load_link(self, seed):
        links = [
            dict(x.split("=") for x in l.split()[1:])
            for l in WORLDS[seed].read_text().splitlines()
            if l.startswith("link.")
        ]
        require(
            links
            and all(
                (l["rate_bps"], l["delay_us"], l["jitter_us"])
                == ("8000000", "25000", "3000")
                for l in links
            ),
            "仅适用于固定 8 Mbps 线路",
        )
        self.departures = []
        self.busy = [0]
        for i, p in enumerate(self.sent):
            require(p["seq"] == str(i), "出队日志不连续")
            if p["seq"] not in self.arrive:
                continue
            at = int(p["at_us"])
            # 该线路每字节串行化 1 微秒，链路随机丢包发生在入队之前。
            done = max(at, self.busy[-1]) + int(p["wire_bytes"])
            require(
                25000 <= self.arrive[p["seq"]] - done <= 28000, "到达不符合链路模型"
            )
            self.departures.append(at)
            self.busy.append(done)
        debug = [r for r in read(self.folder / "debug.csv") if r["event"] == "feedback"]
        samples = read(self.folder / "features.csv")
        for event, obs in zip(debug, samples, strict=True):
            now = int(event["at_us"])
            require(
                now // 1000 == int(obs["t_ms"])
                and self.queue(now, True) == int(obs["true_queue_us"]),
                f"反馈现场与复算不符 {self.folder} {now}",
            )
        self.checks = len(debug)

    def queue(self, now, include_now=False):
        index = (bisect_right if include_now else bisect_left)(self.departures, now)
        return max(0, self.busy[index] - now)

    def order(self):
        frame = self.switch
        shown = int(frame["shown_us"])
        packets = [p for p in self.sent if p["frame"] == frame["frame_id"]]
        (hit,) = [p for p in packets if self.arrive.get(p["seq"]) == shown]
        return {
            "frame": frame["frame_id"],
            "bytes": frame["payload_bytes"],
            "psnr": frame["luma_psnr_db"],
            "wait_us": shown - SWITCH,
            "trigger": hit["seq"],
            "kind": hit["kind"],
            "fragment": hit["fragment"],
            "checked": self.checks,
        }

    def prefix(self):
        packets = self.sent[1316:1436]
        require(
            len(packets) == 120 and all(p["frame"] == "192" for p in packets),
            "种子 8 片段错位",
        )
        success = [p for p in packets if p["seq"] in self.arrive]
        lost = [p["seq"] for p in packets if p["seq"] not in self.arrive]
        distinct = {(p["kind"] == "parity", p["fragment"]) for p in success}
        return {
            "wire": sum(int(p["wire_bytes"]) for p in packets),
            "lost": "|".join(lost),
            "arrivals": len(success),
            "distinct": len(distinct),
        }

    def queue_sample(self):
        (report,) = [p for p in self.feedback if p["seq"] == "253"]
        stop = int(report["generated_us"])
        start = int(self.feedback[252]["generated_us"])
        require(start == 11200000 and stop == 11220000, "反馈窗口已改变")
        samples = [
            (arrived - int(self.sent[int(seq)]["at_us"]), arrived, seq)
            for seq, arrived in self.arrive.items()
            if arrived < stop
        ]
        # 这时尚未发生第二次 10 秒桶轮换，基线覆盖从会话开始以来的全部包。
        base = min(samples)[0]
        minimum, arrival, seq = min(s for s in samples if s[1] >= start)
        p = self.sent[int(seq)]
        require(
            p["frame"] == "192" and p["kind"] == "rtx" and seq == "1495",
            "最小延迟来源发生变化",
        )
        return {
            "seq": seq,
            "sent_us": p["at_us"],
            "arrived_us": arrival,
            "base_us": base,
            "delay_us": minimum,
            "sample_us": minimum - base,
            "processed_us": report["processed_us"],
            "backlog_on_feedback_us": self.queue(int(report["processed_us"])),
            "backlog_on_encode_us": self.queue(ADMISSION),
        }

    def encoding(self):
        (row,) = [
            dict(word.split("=", 1) for word in line.split())
            for line in (self.folder / "encode.log").read_text().splitlines()
            if f" at_us={ADMISSION} " in line
        ]
        frame = self.capture(ADMISSION)
        require(
            row["kind"] == "Refine"
            and frame["loss_permille"] == "0"
            and frame["frame_id"] == "194",
            "补清晰输入错误",
        )
        capacity = (
            int(frame["encoder_raw_bytes"]) * int(frame["safety_permille"]) // 1000
        )
        q = int(frame["queue_delay_us"])
        size = capacity * max(12500, 50000 - q) // 50000
        require(
            size == int(frame["encoder_budget_bytes"])
            and size * 8 * 30 == int(row["bps"]),
            "计划与编码器入口不符",
        )
        return {
            "input_us": q,
            "link_bps": frame["link_bps"],
            "budget": size,
            "bps": row["bps"],
            "target": row["target"],
            "qp": row["selected"],
            "payload": frame["payload_bytes"],
            "psnr": frame["luma_psnr_db"],
        }


def first_change(seed, front, rs):
    p, q = next((p, q) for p, q in zip(front.sent, rs.sent) if p != q)
    require(
        all(p[k] == q[k] for k in ("seq", "at_us", "frame"))
        and (p["kind"], q["kind"]) == ("rtx", "original"),
        "首个差异不在排序",
    )
    x, y = next(
        (x, y)
        for x, y in zip(front.frames, rs.frames)
        if x["encoder_budget_bytes"] != y["encoder_budget_bytes"]
    )
    require(
        x["captured_us"] == y["captured_us"] and x["frame_id"] == y["frame_id"],
        "首个预算差异已错帧",
    )
    before, after = front.order(), rs.order()
    require(
        all(before[k] == after[k] for k in ("bytes", "psnr", "frame"))
        and p["frame"] == before["frame"],
        "首帧不同",
    )
    require(after["wait_us"] < before["wait_us"], "直接实显没有改善")
    row = {
        "seed": seed,
        "seq": p["seq"],
        "first_us": p["at_us"],
        "rtx": p["fragment"],
        "original": q["fragment"],
        "next_id": x["frame_id"],
        "next_us": x["captured_us"],
    }
    for label, event, frame, trace in (
        ("front", before, x, front),
        ("rs", after, y, rs),
    ):
        row.update({f"{label}_{k}": v for k, v in event.items()})
        row.update(
            {
                f"{label}_{k}": frame[k]
                for k in (
                    "link_bps",
                    "queue_delay_us",
                    "loss_permille",
                    "encoder_budget_bytes",
                    "payload_bytes",
                )
            }
        )
        row[label + "_backlog_us"] = trace.queue(int(frame["captured_us"]))
    return row


def prior(trace):
    # 排除在同一帧开编以后的送达和结算结果。
    packets = [p for p in trace.sent if int(p["at_us"]) < ADMISSION]
    frames = [
        (f["captured_us"], f["frame_id"], f["encoder_budget_bytes"], f["payload_bytes"])
        for f in trace.frames
        if int(f["captured_us"]) < ADMISSION
    ]
    return packets, frames


def intervention(traces):
    results = {}
    for name, t in traces.items():
        evidence = t.queue_sample()
        encoding = t.encoding()
        if name.startswith("swap-"):
            own = traces[name[5:]]
            other = traces["rs" if name == "swap-front" else "front"]
            require(
                own.queue_sample() == evidence and encoding == other.encoding(),
                "单字段干预未能互换编码结果",
            )
            require(prior(own) == prior(t), "更早的交网或开编已经变化")
        else:
            require(
                evidence["sample_us"] == encoding["input_us"], "预算不是由对应观测生成"
            )
        results[name] = dict(order=name, **evidence, **encoding)
    return list(results.values())


def approvals(trace):
    rounds = [(244, 11067334, [3, 4, *range(12, 30)]), (245, 11085619, range(30, 38))]
    for seq, at, ids in rounds:
        row = trace.feedback[seq]
        require(
            int(row["seq"]) == seq
            and int(row["processed_us"]) == at
            and row["scheduled"].split("|") == [f"192:{fragment}" for fragment in ids],
            "审批输入已改变，不能归因给出队次序",
        )
    tail = {
        p["fragment"] for p in trace.sent if p["frame"] == "192" and p["kind"] == "rtx"
    }
    require({"31", "33"} <= tail, "真正的尾部补片未发送")


def audit(front, runs, output):
    output.mkdir()
    changes = []
    for seed in SEEDS:
        before = Trace(front / f"s{seed}", seed)
        after = Trace(runs / f"rs/s{seed}", seed)
        changes.append(first_change(seed, before, after))
    save(output / "first.csv", changes)
    traces = {
        name: Trace(runs / name / "s8", 8)
        for name in ("front", "data", "rs", "swap-front", "swap-rs")
    }
    for trace in traces.values():
        approvals(trace)
    rank = [
        dict(order=name, **traces[name].order(), **traces[name].prefix())
        for name in ("front", "data", "rs")
    ]
    require(
        len({r["lost"] for r in rank}) == 1
        and [r["distinct"] for r in rank] == [90, 95, 106],
        "首批有效行数变化",
    )
    save(output / "prefix.csv", rank)
    save(output / "swap.csv", intervention(traces))


if __name__ == "__main__":
    audit(*map(Path, sys.argv[1:]))
