"""只读复核 temporal_motion 相邻切换，区分同步对照与跨周期发布。"""
import csv
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent.parent))
from audit_admission import read, require

BASE, OLD, NEW = "clean21", "default60", "period60"


def trace(arm, name):
    return read(HERE / f"{arm}-{name}.csv.gz")


def result(arm):
    with (HERE / f"{arm}-result.csv").open(encoding="utf-8", newline="") as f:
        return next(csv.DictReader(f))


def verify():
    initial, before, now = (result(arm) for arm in (BASE, OLD, NEW))
    require(initial["world_hash"] == before["world_hash"] == "f2fc88672adcc78c", "输入不是原切换场景")
    require(all(now[k] == v for k, v in initial.items() if k != "wall_ms"), "未对齐主线")
    require((before["skipped"], now["skipped"], now["bad"]) == ("0", "1", "0"), "缺参考未重现")
    for table in ("frames", "pacing", "arrivals", "opportunities", "feedback"):
        baseline = trace(BASE, table)
        require(baseline == trace(NEW, table), f"{table} 仍有时序差异")
        if table in ("pacing", "feedback"):
            changed = trace(OLD, table)
            x, y = next((x, y) for x, y in zip(baseline, changed) if x != y)
            if table == "pacing":
                require((x["seq"], x["queued_packets"], y["queued_packets"]) ==
                        ("85", "9", "10"), "发包首差位置变化")
            else:
                require(x["seq"] == "35" and int(y["processed_us"]) - int(x["processed_us"]) == 2,
                        "反馈首差变化")
    base_frame, old_frame = (trace(arm, "frames")[6] for arm in (BASE, OLD))
    require((base_frame["frame_id"], base_frame["parity_bytes"], old_frame["parity_bytes"])
            == ("7", "2400", "3600"), "第 7 帧校验片错误")
    require(base_frame["shown_us"] == old_frame["shown_us"] == "2967455", "第 7 帧实显变化")
    packets = trace(BASE, "pacing")
    different = []
    for frame in trace(BASE, "frames"):
        n = frame["frame_id"]
        kinds = [p["kind"] for p in packets if p["frame"] == n]
        k = kinds.count("original")
        ratio = int(frame["base_fec_permille"]) + int(frame["extra_fec_permille"])
        quoted = min(k, max(0, 256 - k), (k * ratio + 999) // 1000)
        if kinds.count("parity") != quoted:
            duration = int(frame["encoded_us"]) - int(frame["captured_us"])
            require(duration >= int(frame["interval_us"]), "周期内的报价被变更")
            different.append(n)
    require(len(different) == 16 and different[0] == "7", "跨周期间的差异数量变化")
    print("ms24-03598，45 帧，16 帧校验数变化。与主线一致，指纹", now["fingerprint"])


if __name__ == "__main__":
    verify()
