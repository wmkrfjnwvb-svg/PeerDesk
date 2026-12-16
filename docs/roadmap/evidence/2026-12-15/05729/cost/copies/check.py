"""核对原片已结算、补发仍在途的边界。只读已有日志。"""
import csv
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from progress import compare, control, load
from audit_admission import read, require

KEY = "74e9bfbd0d2ea654"
BASE, OLD, NEW = "ref310", "reused64-stage", "copies68"


def rows(run, name):
    return read(HERE / f"{run}-{name}.csv.gz")


def encoded(run):
    with (HERE / f"{run}-encode.csv").open(encoding="utf-8", newline="") as stream:
        return {int(r["frame_id"]): r for r in csv.DictReader(stream) if r["outcome"] == "encoded"}


def verify_first(name, seq):
    original, before, after = [rows(run, name) for run in (BASE, OLD, NEW)]
    first = next(x for x, y in zip(original, before) if x != y)
    require(first["seq"] == str(seq), f"{name} 首次变化的序号不符")
    require(original == after, f"{name} 没有复原")


def audit():
    stop = compare(load(HERE.parent / "pressure/reused64-68.csv"))
    require((stop.worlds, len(stop.gains), len(stop.losses)) == (68, 60, 7), "停止点变化")
    require({k for k, _ in stop.losses} == {KEY}, "反例世界变化")
    require((HERE / "ref310-result.txt").read_text().strip().endswith(control[KEY]["fingerprint"]),
            "横带指纹不符")
    verify_first("pacing", 387)
    verify_first("feedback", 313)
    jobs = encoded(OLD)
    frame = jobs[134]
    at = int(frame["at_us"])
    require((frame["work"], frame["final_bytes"], frame["available_wire"]) ==
            ("Drained", "1733", "3382"), "报价或在途参考变化")
    sent = rows(OLD, "pacing")
    copies = [r for r in sent if r["frame"] == "133" and r["kind"] == "rtx"]
    require([r["seq"] for r in copies] == ["384", "385", "386"], "重发序号不符")
    require(sum(int(r["wire_bytes"]) for r in copies) == 3107, "重发字节不符")
    reports = rows(OLD, "feedback")
    receipt = {item.split(":")[0]: int(r["processed_us"]) for r in reports if r["processed_us"] != "NA"
               for item in r["arrivals"].split("|") if ":" in item}
    settled = next(int(r["processed_us"]) for r in reports if r["floor"] == "133")
    require(settled == 11946112 < at == 11966547, "原片尚未结算")
    require(all(int(r["at_us"]) < settled and receipt[r["seq"]] > at for r in copies),
            "补发已回报或未真实交网")
    for run, sizes, qp in [(OLD, [1068, 735, 1074], "35"), (NEW, [1194, 609, 1200], "36")]:
        sizes134 = [int(r["wire_bytes"]) for r in rows(run, "pacing") if r["frame"] == "134"]
        require(sizes134 == sizes, "原片和校验报价变化")
        require(encoded(run)[135]["final_qp"] == qp, "下一帧编码变化")
    row = load(HERE / f"{NEW}-result.csv")[KEY]
    require(all(row[k] == v for k, v in control[KEY].items() if k != "wall_ms"), "横带指标变化")
    print("ms-02626 种子 9 第 134 帧，三次重传共 3107 B 稍后确认，恢复横带", row["fingerprint"])


if __name__ == "__main__":
    audit()
