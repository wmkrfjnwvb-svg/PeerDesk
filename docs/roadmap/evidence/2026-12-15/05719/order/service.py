"""离线对照历史排队样本与交网欠账。仿真真实队列仅用于给预测打分。"""

import sys
from pathlib import Path

from timeline import SEEDS, Trace, read, require, save


class History:
    """固定线路，序号从 0 起且不回绕。只读主机实际交网和收到的反馈。"""

    def __init__(self):
        self.packets = {}
        self.delay = None
        self.anchor = None

    def sent(self, packet):
        now = int(packet["at_us"])
        while self.packets:
            key = next(iter(self.packets))
            if now - self.packets[key][0] <= 10_000_000:  # 同 SendHistory 的保留期
                break
            del self.packets[key]
        self.packets[packet["seq"]] = (now, int(packet["wire_bytes"]))

    def report(self, report, delay):
        self.delay = delay
        for item in report["arrivals"].split("|"):
            key, _, arrival = item.partition(":")
            packet = self.packets.pop(key, None)
            if not packet or arrival == "NA":
                continue
            if self.anchor is None or int(key) > self.anchor[0]:
                # 区间最小值不是本包的精确延迟。这是待验证的近似，非已知的出瓶颈时刻。
                self.anchor = (int(key), packet[0] + delay)

    def predict(self, now, rate, anchored):
        """只用发送端时钟，按发送间隔扣除已完成的服务。最后统一去掉不足一微秒的部分。"""
        anchor = self.anchor if anchored else None
        finish = anchor[1] * rate if anchor else 0
        for key, (sent, size) in self.packets.items():
            if anchor and int(key) <= anchor[0]:
                continue
            finish = max(finish, sent * rate) + size * 8_000_000
        return max(0, finish - now * rate) // rate


def observations(trace):
    events = sorted(
        (
            (int(p["processed_us"]), p)
            for p in trace.feedback
            if p["processed_us"] != "NA"
        ),
        key=lambda event: event[0],
    )
    samples = read(trace.folder / "features.csv")
    for (at, report), sample in zip(events, samples, strict=True):
        require(at // 1000 == int(sample["t_ms"]), "报告与观测未对齐")
        yield at, report, int(sample["queue_us"])


def admissions(trace):
    sent = iter(trace.sent)
    feedback = iter(observations(trace))
    tx = History()
    packet = next(sent, None)
    obs = next(feedback, None)
    for frame in trace.frames:
        now = int(frame["captured_us"])
        while True:
            send_time = int(packet["at_us"]) if packet else now
            report_time = obs[0] if obs else now
            if min(send_time, report_time) >= now:
                break
            if send_time <= report_time:
                tx.sent(packet)
                packet = next(sent, None)
            else:
                tx.report(obs[1], obs[2])
                obs = next(feedback, None)
        # 不从同一微秒的其他帧发送或报告推断先后。
        if obs and obs[0] == now:
            continue
        if (
            packet
            and int(packet["at_us"]) == now
            and packet["frame"] != frame["frame_id"]
        ):
            continue
        observed = str(tx.delay) if tx.delay is not None else "NA"
        require(observed == frame["queue_delay_us"], "没有还原当时的预算输入")
        if tx.delay is None:
            continue
        yield frame, tx


def assess(trace):
    for frame, tx in admissions(trace):
        now = int(frame["captured_us"])
        rate = int(frame["link_bps"])
        yield {
            "frame": frame["frame_id"],
            "at_us": now,
            "link_bps": rate,
            "evidence": frame["rate_evidence"],
            "measured": tx.delay,
            "pending": tx.predict(now, rate, False),
            "anchored": tx.predict(now, rate, True),
            # 以下两列仅用于离线归因，均不得进入策略。
            "exact_rate": tx.predict(now, 8_000_000, True),
            "truth": trace.queue(now),
        }


def error(row, field):
    return abs(row[field] - row["truth"])


def score(rows, field):
    return {
        "model": field,
        "frames": len(rows),
        "empty": sum(r["truth"] == 0 for r in rows),
        "false_empty": sum(r[field] == 0 < r["truth"] for r in rows),
        "false_busy": sum(r[field] > 0 == r["truth"] for r in rows),
        "sum_abs_us": sum(error(r, field) for r in rows),
        "better": sum(error(r, field) < error(r, "measured") for r in rows),
        "worse": sum(error(r, field) > error(r, "measured") for r in rows),
    }


def missed_queue(trace):
    # 只查漏判的层次。用上一笔目标重算同一次查询，不倒改历史交网。
    updates = [
        m
        for m in read(trace.folder / "measures.csv")
        if m["capacity_before_bps"] != m["capacity_after_bps"]
    ]
    for f, tx in admissions(trace):
        at = int(f["captured_us"])
        if tx.predict(at, int(f["link_bps"]), True) or not trace.queue(at):
            continue
        previous, current = [m for m in updates if int(m["at_us"]) < at][-2:]
        require(
            current["rate_after_bps"] == f["link_bps"]
            and previous["capacity_after_bps"] == current["capacity_before_bps"],
            "目标与测量不连续",
        )
        yield {
            "frame": f["frame_id"],
            "captured_us": at,
            "update_us": current["at_us"],
            "source_frame": current["id"],
            "packets": current["arrived"],
            "send_us": current["send_us"],
            "recv_us": current["recv_us"],
            "jitter_us": current["jitter_us"],
            "verdict": current["verdict"],
            "previous_bps": previous["rate_after_bps"],
            "current_bps": f["link_bps"],
            "using_previous_us": tx.predict(at, int(previous["rate_after_bps"]), True),
            "using_current_us": 0,
            "truth_us": trace.queue(at),
        }


def run(front, rs, output):
    output.mkdir()
    scores, differences, misses = [], [], []
    for name, folder, seeds in (("front", front, range(1, 13)), ("rs", rs, SEEDS)):
        rows = []
        for seed in seeds:
            trace = Trace(folder / f"s{seed}", seed)
            misses.extend(dict(order=name, seed=seed, **r) for r in missed_queue(trace))
            rows.extend(dict(order=name, seed=seed, **r) for r in assess(trace))
        scores.extend(
            dict(order=name, **score(rows, k))
            for k in ("measured", "pending", "anchored", "exact_rate")
        )
        differences.extend(
            r
            for r in rows
            if error(r, "anchored") > error(r, "measured")
            or min(r["anchored"], r["pending"], r["measured"]) == 0 < r["truth"]
        )
    save(output / "misses.csv", misses)
    save(output / "service.csv", scores)
    save(output / "exceptions.csv", differences)


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
