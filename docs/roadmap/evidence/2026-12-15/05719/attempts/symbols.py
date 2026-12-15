"""固定交网时刻、抽签和抖动，核算每一帧最早收齐 k 种不同分片的时刻。
只适用于 8 Mbps 这 12 个 RS 世界。不能据此给完整会话打分。
"""

import sys
from collections import Counter, defaultdict
from pathlib import Path

sys.path[:0] = [
    str(Path(__file__).resolve().parents[1] / sub) for sub in ("causes", "order")
]
from causes import Trace
from verify import HERE, read, require, rows, save


def ready(k, arrivals):
    distinct = set()
    for at, identity in sorted(arrivals):
        distinct.add(identity)
        if len(distinct) == k:
            return at
    return None


def grants(folder):
    return {
        r["media_seq"]: (d["coverage"], d["kind"], int(r["at_us"]))
        for r, d in rows(folder)
        if d["reason"] == "Schedule"
    }


def shapes(trace):
    sizes = {}
    frames = defaultdict(Counter)
    for p in trace.sent:
        counts = frames[p["frame"]]
        counts[p["kind"]] += 1
        if p["kind"] == "parity":
            sizes[p["frame"]] = int(p["wire_bytes"])
    for event in read(trace.folder / "debug.csv"):
        if event["event"] == "publish":
            fields = dict(s.split("=") for s in event["detail"].split())
            f = frames[event["frame_id"]]
            require(
                all(f[k] == int(fields[k]) for k in ("original", "parity")),
                "首轮包未全部发出",
            )
    return frames, sizes


class Replay:
    def __init__(self, trace, queued_only):
        self.trace = trace
        self.queued_only = queued_only
        self.shapes, self.sizes = shapes(trace)
        self.initial = defaultdict(list)
        self.used = Counter()
        self.grants = grants(trace.folder)
        self.last = {}
        self.busy = 0
        self.new_busy = 0
        self.incoming = defaultdict(lambda: ([], [], []))

    def replacement(self, packet, identity):
        f, g = packet["frame"], packet["fragment"]
        n = self.shapes[f]
        k, m = n["original"], n["parity"]
        if packet["kind"] != "rtx":
            self.initial[f].append(int(packet["at_us"]))
            if packet["kind"] == "original":
                self.last[f, g] = packet["seq"]
            return identity
        coverage, kind, decided = self.grants[self.last[f, g]]
        self.last[f, g] = packet["seq"]
        require(decided <= int(packet["at_us"]), "先出队后审批")
        if coverage != "Ahead" or self.sizes.get(f) != int(packet["wire_bytes"]) + 6:
            return identity
        if self.queued_only:
            require(
                decided not in self.initial[f], "同微秒审批和首轮出队必须按 step 判定"
            )
            backlog = k + m - sum(t < decided for t in self.initial[f])
            if kind != "Media" or backlog == 0:
                return identity
            index = m + int(g)
        else:
            index = m + self.used[f]
        if index >= min(k, 256 - k):
            return identity
        self.used[f] += 1
        return (True, index)

    def move(self, p):
        seq, kind = p["seq"], p["kind"]
        identity = (kind == "parity", int(p["fragment"]) if kind != "probe" else -1)
        new = self.replacement(p, identity) if kind != "probe" else identity
        if seq not in self.trace.arrive:
            return
        at = int(p["at_us"])
        n = int(p["wire_bytes"])
        require(self.new_busy - at <= 200000, "增加的字节改变队列丢弃")
        self.busy = max(self.busy, at) + n
        self.new_busy = max(self.new_busy, at) + n + 6 * (new != identity)
        arrival = self.trace.arrive[seq]
        if kind != "probe":
            old, free, paid = self.incoming[p["frame"]]
            old.append((arrival, identity))
            free.append((arrival, new))
            paid.append((arrival + self.new_busy - self.busy, new))

    def frames(self, seed):
        for packet in self.trace.sent:
            self.move(packet)
        for frame, lists in self.incoming.items():
            k = self.shapes[frame]["original"]
            a, b, c = (ready(k, group) for group in lists)
            require(a is None or b is not None and a >= b, "固定大小时秩下降")
            if self.used[frame] or a != c:
                require(a and b and c, "有缺失完成事件，需单列")
                yield {
                    "seed": seed,
                    "frame": frame,
                    "k": k,
                    "m": self.shapes[frame]["parity"],
                    "changed": self.used[frame],
                    "before_us": a,
                    "equal_size_us": b,
                    "paid_us": c,
                    "saving_us": a - c,
                }


def summary(name, items):
    count = sum(d["changed"] for d in items)
    return {
        "rule": name,
        "changed_frames": sum(d["changed"] > 0 for d in items),
        "changed_packets": count,
        "extra_bytes": count * 6,
        "faster": sum(d["saving_us"] > 0 for d in items),
        "slower": sum(d["saving_us"] < 0 for d in items),
        "saved_us": sum(max(0, d["saving_us"]) for d in items),
        "added_us": sum(max(0, -d["saving_us"]) for d in items),
    }


def run(live, dest):
    dest.mkdir()
    overview = []
    for queued_only, name in ((False, "all_ahead"), (True, "queued")):
        result = []
        for seed in range(1, 13):
            result.extend(
                Replay(Trace(live / f"s{seed}", seed), queued_only).frames(seed)
            )
        overview.append(summary(name, result))
        save(dest / f"{name}.csv", result)
    save(dest / "symbols.csv", overview)
    for name in ("symbols.csv", "queued.csv"):
        if (HERE / name).exists():
            require(
                (HERE / name).read_bytes() == (dest / name).read_bytes(),
                f"{name} 与归档不同",
            )


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
