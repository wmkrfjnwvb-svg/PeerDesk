"""复核隔离的四个世界。横带与历史冻结分别计分。"""
import csv
import gzip
import hashlib
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from progress import compare, load
from audit_admission import read, require

SEED_3 = "b27c975a770c74fa"
SEED_10 = "f3f389e3932af873"


def table(name):
    with (HERE / name).open(encoding="utf-8", newline="") as source:
        return list(csv.DictReader(source))


def check_versions():
    for row in table("runs.csv"):
        patch = HERE / (row["run"] + ".patch.gz")
        if row["run"] == "transit":
            patch = patch.parent.parent / patch.name
        content = gzip.decompress(patch.read_bytes())
        require(hashlib.sha256(content).hexdigest() == row["patch_sha256"], "试验补丁不符")
    before = load(HERE / "transit.csv")
    after = load(HERE / "bill.csv")
    require(before.keys() == after.keys() and len(before) == 4, "世界不一致")
    require({r["seed"] for r in after.values()} == {"3", "9", "10", "12"}, "种子不一致")
    first = compare(before)
    last = compare(after)
    require(first.losses == {(SEED_3, "frames")}, "前次失败未复现")
    require(len(last.gains) == 20 and not last.losses, "四场相对横带计分变化")
    require(len(last.before) == 30 and not last.added and last.removed == {
        (SEED_3, "net_queue_dropped"), (SEED_10, "rate_cuts"), (SEED_10, "rate_deep_cuts")
    }, "历史退步变化")
    for key in before.keys() - {SEED_3}:
        require(all(v == after[key][k] for k, v in before[key].items() if k != "wall_ms"),
                "其他种子的轨迹变化")
    print("四场对横带 20 进 0 退。对冻结 30 → 27，消除 3 项，新增 0 项。")


def check_charge():
    previous, current = (table(n + "-end.csv") for n in ("transit", "bill"))
    require(previous[:-1] == current[:len(previous) - 1], "改变更早的细化")
    charged = current[-4]
    old, new = previous[-1], current[-3]
    require(old["frame_id"] == new["frame_id"] == "291" and
            old["at_us"] == new["at_us"] == "32533008", "第 291 帧时刻不符")
    samples = read(HERE / "bill-feedback.csv.gz")
    latest = max((r for r in samples if r["processed_us"] != "NA"
                  and int(r["processed_us"]) <= int(new["at_us"])),
                 key=lambda r: int(r["processed_us"]))
    require((latest["seq"], latest["arrivals"], latest["scheduled"]) ==
            ("835", "", "290:1|290:2"), "最后一份报告必须只有补片请求")
    total = int(new["target"]) - max(0, int(charged["final_bytes"]) - int(charged["target"]))
    require(total == 1057 and int(new["step_accepted_bytes"]) <= total <
            int(old["step_accepted_bytes"]), "多步额度计算变化")
    require((old["final_qp"], new["final_qp"], old["final_bytes"], new["final_bytes"]) ==
            ("15", "17", "4932", "2564"), "编码结果变化")
    frames = [read(HERE / (n + "-frames.csv.gz")) for n in ("transit", "bill")]
    require([next(r["retry_bytes"] for r in items if r["frame_id"] == "291")
             for items in frames] == ["9324", "2306"], "重传量变化")
    print("第 291 帧原目标 3269 B，扣掉前次多用的 2212 B，试算额度 1057 B。")


if __name__ == "__main__":
    check_versions()
    check_charge()
