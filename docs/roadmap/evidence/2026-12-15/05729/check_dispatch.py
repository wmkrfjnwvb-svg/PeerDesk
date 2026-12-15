"""按同一次派发的队列变化和令牌支出复核撤队，不把探测填充算入媒体。"""
import csv
import gzip
import re
from collections import Counter
from pathlib import Path

from audit_admission import HERE, load, require


def verify(path):
    counts = Counter()
    released = []
    with gzip.open(path, "rt", newline="") as trace:
        for row in csv.DictReader(trace):
            world, clock = row["world"], int(row["at_us"])
            queued = int(row["queued_before"]) - int(row["queued_after"])
            paid = int(row["ready"]) - int(row["after"])
            require(0 <= paid <= queued, f"{world} {clock} 队列和令牌冲突")
            counts[world] += 1
            if queued > paid:
                released.append((world, clock, queued - paid))
    return counts, released


def from_log(path):
    """从 batch 的原始 network.csv.gz 取同一调用号的两次记录。"""
    pending = None
    with gzip.open(path, "rt", newline="") as trace:
        for row in csv.reader(line for line in trace
                              if ",pacer.dispatch," in line or ",pacer.credit," in line):
            identity = row[0], row[2], row[5]
            if row[4] == "enter" and row[7] == "pacer.dispatch":
                require(pending is None, "缺上一份派发结果")
                pending = identity
                before = re.search(r"queued_bytes=(\d+)", row[-1])[1]
            elif row[4] == "decision" and row[7] == "pacer.credit":
                require(pending == identity, "调用号或时刻不匹配")
                after = re.search(r"queued_bytes=(\d+)", row[-1])[1]
                credit = re.search(r"ready: (-?\d+), after: (-?\d+)", row[-1])
                yield (*identity, before, after, *credit.groups())
                pending = None
    require(pending is None, "派发记录不完整")


def extract(root, target):
    with gzip.open(target, "xt", newline="") as output:
        writer = csv.writer(output, lineterminator="\n")
        writer.writerow(["world", "at_us", "call_id", "queued_before", "queued_after",
                         "ready", "after"])
        for log in sorted(Path(root).glob("**/traces/*/network.csv.gz")):
            writer.writerows(from_log(log))


if __name__ == "__main__":
    counts, events = verify(HERE / "horizon-dispatch.csv.gz")
    require(set(counts) == set(load(HERE / "horizon-gate.csv")), "派发世界不完整")
    require(sum(counts.values()) == 100328, "派发次数不同")
    require(events == [("513f2901ec789db8", 21140000, 1174)], "出队前撤销位置不同")
    print("世界数、派发次数和派发前撤下的包体", len(counts), sum(counts.values()), events)
