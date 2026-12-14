"""同一世界按交网次序找首个差异，另列相同位置的速率首次不同。"""
import csv
from itertools import zip_longest
from pathlib import Path
import sys

from service_replay import read


def signature(p):
    return tuple(p[k] for k in ("seq", "at_us", "kind", "frame", "fragment",
                                "wire_bytes", "rate_bps")) if p else None


def check(packets):
    seq = [int(p["seq"]) for p in packets]
    if seq != sorted(set(seq)):
        raise ValueError("交网序号倒退或重复")


def split(prior, current):
    for stream in (prior, current):
        check(stream)
    row = dict(index="NA", prior_us="NA", current_us="NA", rate_change_us="NA",
               prior_kind="NA", current_kind="NA")
    for i, (a, b) in enumerate(zip_longest(prior, current)):
        if row["index"] == "NA" and signature(a) != signature(b):
            row["index"] = i
            for label, pkt in (("prior", a), ("current", b)):
                if pkt:
                    row[label + "_us"] = int(pkt["at_us"])
                    row[label + "_kind"] = pkt["kind"]
        if a and b and a["rate_bps"] != b["rate_bps"]:
            row["rate_change_us"] = int(b["at_us"])
            break
    return row


def worlds(root):
    rows = read(root, "summary")
    by_hash = {row["world_hash"]: row for row in rows}
    if len(rows) != len(by_hash) or "" in by_hash:
        raise ValueError("世界哈希缺失或重复")
    return by_hash


def compare(prior, current):
    a, b = map(worlds, (prior, current))
    if a.keys() != b.keys():
        raise ValueError("输入集合不一致")
    for key, old in a.items():
        new = b[key]
        name = old["case"]
        if name != new["case"]:
            raise ValueError("名称不一致")
        streams = [read(root / name, "pacing") for root in (prior, current)]
        yield dict(world_hash=key, name=name, prior_shown_us=old["shown_us"],
                   current_shown_us=new["shown_us"], **split(*streams))


if __name__ == "__main__":
    rows = list(compare(*map(Path, sys.argv[1:])))
    writer = csv.DictWriter(sys.stdout, fieldnames=list(rows[0]), lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)
