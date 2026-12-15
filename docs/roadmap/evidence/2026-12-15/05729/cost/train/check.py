"""逐包核对探测、开编和真实显示。只读取本目录。"""
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from progress import compare, control, load
from audit_admission import read, require

BASE = "ref310"
TRIAL = "still36-stage"
CURRENT = "train44"


def rows(seed, run, name):
    return read(HERE / str(seed) / f"{run}-{name}.csv.gz")


def coexisting(seed, packets):
    key = rows(seed, BASE, "frames")[1]
    require(key["key"] == "true" and key["encoded_us"] == "99999", "关键帧发布时刻变化")
    remaining = [int(p["wire_bytes"]) for p in packets if p["frame"] == "2"
                 and p["kind"] in ("original", "parity") and int(p["at_us"]) >= 100000]
    train = [int(p["wire_bytes"]) for p in packets if p["group"] == packets[11]["group"]]
    require(len(remaining) == 10 and train == [1200] * 16, "剩余原片或试发组大小变化")
    available = int(key["link_bps"]) * (250000 - int(key["queue_delay_us"]) - 1) // 8000000
    bill = sum(remaining) + sum(train)
    require(bill <= available, "传输期限不足")
    require(int(key["shown_us"]) - int(key["captured_us"]) <= 250000, "实显过期")
    print("种子", seed, "剩余关键帧与试发合计 B", bill, "可用 B", available,
          "实显 µs", key["shown_us"])


def occupied(seed, packets):
    batch = [int(p["at_us"]) for p in packets if p["group"] == packets[67]["group"]]
    gap = batch[1] - batch[0]
    left = sum(t >= 633327 for t in batch)
    us = gap * left
    old = 1180 * left * 8000000 // int(packets[67]["rate_bps"])
    require(left == 12 and us <= 33333 < old, "节奏器占用不符合原始分歧")
    for run in [BASE, TRIAL, CURRENT]:
        attempt = next(r for r in rows(seed, run, "opportunities") if r["at_us"] == "633327")
        require(attempt["decision"] == ("pacer" if run == TRIAL else "start"), "开编时刻变化")
    print("种子", seed, "按视频速率占用 µs", old, "按派发间隔占用 µs", us)


def audit():
    old = compare(load(HERE / "still36-44.csv"))
    require((old.worlds, len(old.gains), len(old.losses)) == (44, 79, 37), "停止位置变化")
    for seed, seq in [(12, 11), (2, 11), (4, 67)]:
        before, changed = [rows(seed, run, "pacing") for run in [BASE, TRIAL]]
        first = next(x for x, y in zip(before, changed) if x != y)
        require(first["seq"] == str(seq), "发包首差变化")
        key = next(k for k, r in control.items() if r["name"] == "ms-02605" and int(r["seed"]) == seed)
        prior = (HERE / str(seed) / "ref310-result.txt").read_text().strip()
        require(prior.endswith(control[key]["fingerprint"]), "旧指纹变化")
        if seed == 4:
            occupied(seed, before)
        else:
            coexisting(seed, before)
        for name in ["pacing", "feedback", "arrivals"]:
            require(rows(seed, CURRENT, name) == rows(seed, BASE, name), f"{seed} 的 {name} 未恢复")
        after = load(HERE / str(seed) / f"{CURRENT}-result.csv")[key]
        require(all(after[k] == v for k, v in control[key].items() if k != "wall_ms"), "指标未恢复")


if __name__ == "__main__":
    audit()
