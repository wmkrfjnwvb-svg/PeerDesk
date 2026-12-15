"""离线对照同一世界的发包、到达和反馈。只检验给定发包序列，不能预测下一帧。"""
import argparse
import csv
import gzip
import hashlib
import json
from bisect import bisect_right
from collections import Counter
from dataclasses import dataclass
from pathlib import Path


def sample(seed, source, target, micros, ordinal):
    """以方向、时刻、同微秒内次序独立抽签，隔离另一个方向新增的数据报。"""
    key = f"{seed}/{source}/{target}/{micros}/{ordinal}".encode("ascii")
    return int.from_bytes(hashlib.blake2s(key, digest_size=8).digest(), "big") % 1000


def swap(a, threshold_a, b, threshold_b):
    """原始两次命中与交换抽签后的两次命中。阈值保留在各自链路。"""
    return a < threshold_a, b < threshold_b, b < threshold_a, a < threshold_b


def rows(folder, name):
    path = folder / (name + ".csv")
    stream = (path.open(encoding="utf-8", newline="") if path.exists()
              else gzip.open(str(path) + ".gz", "rt", encoding="utf-8", newline=""))
    with stream:
        yield from csv.DictReader(stream)


@dataclass(frozen=True)
class Draw:
    packet: str
    value: int
    threshold: int
    independent: int

    @property
    def lost(self):
        return self.value < self.threshold


def draws(folder):
    world = None
    key = None
    attempts = Counter()
    result = []
    for row in rows(folder, "network"):
        if row["function"] not in {"sim.link", "sim.draw"}:
            continue
        details = dict(token.split("=", 1) for token in row["detail"].split())
        if row["function"] == "sim.link":
            world = world or row["trace_id"]
            if world != row["trace_id"]:
                raise ValueError("同一归档中出现多个世界")
            key = (details["from"], details["to"], row["at_us"])
            ordinal = attempts[key]
            attempts[key] += 1
            continue
        if key is None or key[-1] != row["at_us"] or row["trace_id"] != world:
            raise ValueError("缺少同一世界同一时刻的链路记录")
        number = row["media_seq"]
        packet = ("feedback:" + row["feedback_seq"] if number == "NA" else "media:" + number)
        draw = Draw(packet, int(details["sample"]), int(details["threshold_permille"]),
                    sample(world, *key, ordinal))
        if draw.lost != (details["hit"] == "true"):
            raise ValueError("抽签与命中记录不一致")
        result.append(draw)
        key = None
    if not result:
        raise ValueError("没有抽签记录")
    return world, result


def media(folder):
    arrivals = {r["seq"]: int(r["arrived_us"]) for r in rows(folder, "arrivals")
                if r["arrived_us"] != "NA"}
    for packet in rows(folder, "pacing"):
        identity = tuple(packet[f] for f in ("seq", "frame", "kind", "fragment", "group"))
        yield identity, int(packet["wire_bytes"]), arrivals.get(packet["seq"])


def boundary(left, right):
    def clock(folder):
        return {(int(r["generated_us"]), int(r["seq"])) for r in rows(folder, "feedback")}

    common = sorted(clock(left) & clock(right))
    times = [t for t, _ in common]
    first = crossing = None
    for (key, size, a), (other, trial_size, b) in zip(media(left), media(right)):
        # 同号已经属于不同内容时，不能再对比其到达时刻。
        if key != other:
            return first, crossing, (int(key[0]), ":".join(key[1:4]), ":".join(other[1:4]))
        seq = int(key[0])
        if first is None and size != trial_size:
            first = (seq, size, trial_size)
        if crossing or a is None or b is None or a == b:
            continue
        pos = bisect_right(times, min(a, b))
        if pos < len(times) and times[pos] < max(a, b):
            t, feedback = common[pos]
            crossing = (seq, feedback, a, t, b)
    return first, crossing, None


def compare(left, right):
    world, a = draws(left)
    other, b = draws(right)
    if world != other:
        raise ValueError("世界不同")
    first, crossing, identity = boundary(left, right)
    result = dict(world=world, first_packet=first, first_crossing=crossing,
                  first_identity=identity, first_order=None, first_loss_move=None)
    for i, (x, y) in enumerate(zip(a, b), 1):
        if x.packet == y.packet:
            continue
        position = i, x.packet, y.packet
        if result["first_order"] is None:
            result["first_order"] = position
        if x.lost or y.lost:
            result["first_loss_move"] = position
            result["samples"] = (x.value, x.threshold, y.value, y.threshold)
            result["original_then_swapped"] = swap(*result["samples"])
            result["time_indexed"] = (x.independent < x.threshold, y.independent < y.threshold)
            # 同一抽签次序的样本往往相同。再固定反馈身份做一次双向交换。
            feedback = next((p for p in (x.packet, y.packet) if p.startswith("feedback:")), None)
            old = next((d for d in a if d.packet == feedback), None)
            trial = next((d for d in b if d.packet == feedback), None)
            if old and trial:
                control = swap(old.value, old.threshold, trial.value, trial.threshold)
                result["same_feedback"] = (feedback, old.value, trial.value, *control)
            break
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("left", type=Path)
    parser.add_argument("right", type=Path)
    args = parser.parse_args()
    print(json.dumps(compare(args.left, args.right), ensure_ascii=False, indent=2))
