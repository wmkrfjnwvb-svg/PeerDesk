"""重建第二十四场停止时的三个首处分歧，仅读归档。"""
import csv
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from progress import compare, control, load
from audit_admission import read, require


def trace(arm, key, name):
    source = HERE / f"{arm}-{key[:4]}-{name}.csv"
    if name == "encode":
        with source.open(encoding="utf-8", newline="") as stream:
            return list(csv.DictReader(stream))
    return read(source.with_suffix(".csv.gz"))


def first(old, new):
    for a, b in zip(old, new):
        if any(a[k] != b[k] for k in a.keys() & b.keys()):
            return a, b
    raise ValueError("未找到分歧")


def inspect(key, frame, packet, report):
    fingerprint = (HERE / f"ref310-{key[:4]}-result.txt").read_text(encoding="utf-8").strip()
    require(fingerprint.endswith(control[key]["fingerprint"]), "310367b 未复现横带指纹")
    old, new = (trace(run, key, "pacing") for run in ("ref310", "repeat"))
    left, right = first(old, new)
    require(left["seq"] == right["seq"] == str(packet) and left["frame"] == str(frame),
            "首次交网差异错误")
    base, now = (trace(run, key, "feedback") for run in ("ref310", "repeat"))
    x, y = first(base, now)
    require(x["seq"] == y["seq"] == str(report), "首次反馈差异错误")
    job = next(e for e in trace("repeat", key, "encode")
               if e["frame_id"] == str(frame) and e["outcome"] in ("encoded", "defer_refine"))
    receipt = max((r for r in now if r["processed_us"] != "NA"
                   and int(r["processed_us"]) <= int(job["at_us"])),
                  key=lambda r: int(r["processed_us"]))
    print("种子", control[key]["seed"], "帧", frame, "开编前反馈", receipt["seq"],
          "确认下界", receipt["floor"], "首个不同包", packet, "首个不同反馈", report)
    return job, receipt


def audit():
    summary = compare(load(HERE.parent / "billing/repeat-24.csv"))
    require(summary.worlds == 24 and len(summary.gains) == 55 and len(summary.losses) == 29
            and len(summary.removed) == 14 and len(summary.added) == 23, "严格门槛有变化")
    a, f = inspect("916973ed3fbc1dcf", 128, 382, 280)
    require((a["final_bytes"], f["floor"], f["nacks"]) == ("1196", "125", "126:3"),
            "有更早的参考帧未补齐")
    b, f = inspect("310891c804ccafd4", 129, 395, 293)
    require((b["final_qp"], f["arrivals"], f["scheduled"]) == ("39", "", "127:2"),
            "空回报对应的请求变化")
    c, f = inspect("6fa7edf9abf2a5ca", 192, 588, 492)
    require((c["outcome"], c["center_bytes"], c["reserve_bytes"], f["floor"]) ==
            ("defer_refine", "1938", "6597", "191"), "静止后首帧证据变化")


if __name__ == "__main__":
    audit()
